//! Durable objects: loading, field access rules, events, alarms and persistence.

use super::access::Who;
use super::protocol::{Caller, Output};
#[cfg(feature = "server")]
use super::{By, Entry};
use super::{BootError, Runtime, TimerKind};
use crate::vm::interp::Fiber;
use crate::vm::value::{Closure, Exc, ObjRef, Record, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};
use std::cell::RefCell;
use std::rc::Rc;

/// `tj:alarm/<Class/id>`: an object with pending alarms, to load at boot.
const ALARM_PREFIX: &str = "tj:alarm/";
/// Before each had a record of its own, one list held them all.
const OLD_ALARMS_KEY: &str = "tj:alarms";
/// The last change number handed out, so numbers keep growing across restarts.
const CHANGE_SEQ_KEY: &str = "tj:seq";
/// `tj:message/<id>`: a durable message that has not done its work yet.
#[cfg(feature = "server")]
const MESSAGE_PREFIX: &str = "tj:message/";
#[cfg(feature = "server")]
const OLD_MESSAGES_KEY: &str = "tj:messages";
#[cfg(feature = "server")]
pub(crate) const MAX_PENDING_MESSAGES: usize = 10_000;
#[cfg(feature = "server")]
const MESSAGE_BATCH_LIMIT: usize = 16;
const MAX_ID_LEN: usize = 128;
/// How many objects a class stream starts with, newest changes first.
pub(crate) const CLASS_STREAM_CAP: usize = 1000;
/// How many stored copies a device asks about at each start (see `check_copies`).
const COPIES_CHECKED: usize = 10;
/// How many recent call ids an object remembers, so retries of them do not run twice.
const MAX_CALL_RECORDS: usize = 100;
/// How long the result of a call made once is kept for repeats (72 hours). After that,
/// repeating the call id runs it again.
pub(crate) const CALL_RECORD_MS: f64 = 72.0 * 3_600_000.0;

pub(crate) struct Instance {
    pub(crate) handle: Rc<ObjRef>,
    /// A device-side replica of an `@server` object: methods run on the server.
    pub(crate) remote: bool,
    pub(crate) state: Rc<RefCell<Record>>,
    pub(crate) alarms: Vec<Alarm>,
    /// The change number of the current state: assigned here for objects this runtime owns,
    /// the server's for replicas. Streams resume from it and replicas ignore older states.
    pub(crate) seq: u64,
    /// Results of recent calls made with an id (see `calls.rs`), oldest first.
    pub(crate) calls: Vec<CallRecord>,
    /// The last persisted record, to skip unchanged writes.
    pub(crate) saved: String,
    /// The state part of it: only a new state gets a change number and is broadcast.
    state_text: String,
    /// When it was created and last changed (epoch ms), for `@retain` and `@legalHold`.
    pub(crate) created: f64,
    pub(crate) changed: f64,
    /// Just erased or deleted: saving the blank does not start its clock; the next change
    /// does.
    pub(crate) cleared: bool,
    /// A replica the server said was deleted: not in `Class.all()` until it comes back.
    gone: bool,
}

/// A call made with an id: who made it and with what, so a repeat is recognised, and its
/// result (see `calls.rs`).
#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct CallRecord {
    id: String,
    /// Who made it: a keyed hash of the caller's id (`Runtime::caller_tag`), so shared
    /// objects keep no readable ids.
    by: String,
    /// When it was made (epoch ms); kept for `CALL_RECORD_MS`.
    #[serde(default)]
    at: f64,
    method: String,
    /// A hash of the arguments.
    args: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<Json>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
}

impl CallRecord {
    pub(crate) fn new(id: &str, by: String, method: &str, args: &[Json], at: f64) -> CallRecord {
        let text = serde_json::to_string(args).expect("JSON values serialize");
        // FNV-1a: telling one call's arguments from another's, not hiding them.
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        CallRecord { id: id.to_string(), by, at, method: method.to_string(), args: format!("{hash:016x}"), ok: None, error: None, field: None, status: None }
    }

    fn expired(&self, now: f64) -> bool {
        self.at + CALL_RECORD_MS < now
    }

    /// The same caller, method and arguments.
    pub(crate) fn same_call(&self, other: &CallRecord) -> bool {
        self.by == other.by && self.method == other.method && self.args == other.args
    }

    pub(crate) fn with_result(mut self, r: &Result<Json, (String, Option<String>)>, status: Option<u16>) -> CallRecord {
        match r {
            Ok(v) => self.ok = Some(v.clone()),
            Err((e, f)) => {
                self.error = Some(e.clone());
                self.field = f.clone();
                self.status = status;
            }
        }
        self
    }

    pub(crate) fn status(&self) -> Option<u16> {
        self.status
    }

    pub(crate) fn result(&self) -> Result<Json, (String, Option<String>)> {
        match &self.error {
            Some(e) => Err((e.clone(), self.field.clone())),
            None => Ok(self.ok.clone().unwrap_or(Json::Null)),
        }
    }
}

#[cfg(feature = "server")]
impl Instance {
    /// Whether it differs from its stored record. Running one of its methods is no change.
    pub(crate) fn unsaved(&self) -> bool {
        let stored: Option<Stored> = serde_json::from_str(&self.saved).ok();
        let (alarms, calls) = stored.map(|s| (s.alarms, s.calls)).unwrap_or_default();
        let same = |a, b| serde_json::to_string(&a).ok() == serde_json::to_string(&b).ok();
        let state = Value::Rec(self.state.clone().into()).to_json().map(|j| j.to_string());
        self.cleared || state.ok().as_ref() != Some(&self.state_text) || !same((&self.alarms, &self.calls), (&alarms, &calls))
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Alarm {
    /// The handle `this.schedule` returned, kept across restarts so `this.unschedule` finds
    /// it. Records from before handles were saved read as 0 and get a new one.
    #[serde(default)]
    id: u64,
    /// Optional key (`this.schedule("key", ms, "method", ...)`): rescheduling the same key
    /// replaces the previous pending alarm, and `this.unschedule("key")` cancels it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    at: f64,
    pub method: String,
    pub args: Vec<Json>,
    /// Who scheduled it, if a remote caller: the alarm runs as them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<Caller>,
}

#[cfg(feature = "server")]
#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct DurableMessage {
    pub id: u64,
    pub from: String,
    pub to: String,
    pub method: String,
    pub args: Vec<Json>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<Caller>,
    /// After a failure of the store: when it may be delivered again, and how long it waited.
    #[serde(skip)]
    after: f64,
    #[serde(skip)]
    waited: f64,
    /// Its method has started and not yet saved anything.
    #[serde(skip)]
    running: bool,
}

#[cfg(feature = "server")]
fn message_key(id: u64) -> String {
    format!("{MESSAGE_PREFIX}{id}")
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Stored {
    pub(crate) state: Map<String, Json>,
    #[serde(default)]
    pub(crate) alarms: Vec<Alarm>,
    #[serde(default)]
    seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) calls: Vec<CallRecord>,
    /// When the object was created and last changed (epoch ms); 0 in records from before
    /// they were kept, which then count from the first time they are seen.
    #[serde(default)]
    pub(crate) created: f64,
    #[serde(default)]
    pub(crate) changed: f64,
}

/// What a turn saves of one object, and what follows once the store has it.
struct Save {
    key: (u16, Rc<str>),
    /// Empty: the record is deleted.
    text: String,
    state_text: String,
    /// Subscribers hear of it.
    share: bool,
    gone: bool,
    record: Stored,
}

/// Whether this can leave memory and come back from JSON as it was: plain data, and nothing
/// else refers to this list or record, or to one inside it. `by`: the references known of.
#[cfg(feature = "server")]
fn unshared(v: &Value, by: usize) -> bool {
    match v {
        Value::Null | Value::Bool(_) | Value::Str(_) => true,
        Value::Num(n) => n.is_finite(),
        Value::Arr(a) => !a.readonly && Rc::strong_count(a) == by && a.borrow().iter().all(|v| unshared(v, 1)),
        Value::Rec(r) => !r.readonly && Rc::strong_count(r) == by && r.borrow().values().all(|v| unshared(v, 1)),
        _ => false,
    }
}

impl Runtime {
    /// Returns the handle of `Class/id`, loading or creating the instance.
    pub(crate) fn instance(&mut self, class: u16, id: &str) -> Result<Rc<ObjRef>, Exc> {
        // `*` is reserved for wildcard topic streams (`Slot/*`, `Room/studio:*`).
        if id.is_empty() || id.len() > MAX_ID_LEN || id.contains('/') || id.contains('*') || id.chars().any(char::is_control) {
            return Err(Exc::msg(format!("invalid object id {id:?}: use 1-{MAX_ID_LEN} characters without '/' or '*'")));
        }
        let key = (class, Rc::<str>::from(id));
        if let Some(inst) = self.instances.get(&key) {
            return Ok(inst.handle.clone());
        }
        let program = self.program.clone();
        let def = &program.objects[class as usize];
        let handle = Rc::new(ObjRef { class, class_name: def.name.clone(), id: key.1.clone() });
        let state = self.defaults(class)?;
        let mut alarms = Vec::new();
        let mut seq = 0;
        let mut calls = Vec::new();
        let mut saved = String::new();
        let (mut created, mut changed) = (self.now, self.now);
        let mut dated = true;
        if let Some(text) = self.store.load(&handle.key()).map_err(|e| Exc::busy(format!("{} could not be read: {e}", handle.key())))? {
            let stored: Stored = serde_json::from_str(&text).map_err(|e| Exc::fault(format!("{} has unreadable stored state: {e}", handle.key())))?;
            // Stored fields override defaults; fields no longer declared are dropped.
            let mut s = state.borrow_mut();
            for (k, v) in &stored.state {
                if let Some(slot) = s.get_mut(k.as_str()) {
                    *slot = Value::from_json(v);
                }
            }
            alarms = stored.alarms;
            seq = stored.seq;
            calls = stored.calls.into_iter().filter(|c| !c.expired(self.now)).collect();
            saved = text;
            dated = stored.created > 0.0 && stored.changed > 0.0;
            if dated {
                (created, changed) = (stored.created, stored.changed);
            } else if alarms.is_empty() && Value::Rec(self.defaults(class)?.into()).to_json().ok() == Some(Json::Object(stored.state.clone())) {
                // An erased or deleted record: no clock until it holds something again, and
                // reading it writes nothing. A deleted one may keep the records of its calls.
                (created, changed, dated) = (0.0, 0.0, true);
            }
        }
        let remote = self.is_remote_class(class);
        if remote {
            // Timers and alarms of a replica run on the server, not here.
            alarms.clear();
            self.outputs.push(Output::Subscribe { object: handle.key(), seq });
        } else {
            for (name, m) in &def.methods {
                if let Some(interval) = m.every {
                    let kind = TimerKind::Every { obj: handle.clone(), method: name.clone(), interval };
                    self.push_timer(self.now + interval, kind);
                }
            }
            for a in &mut alarms {
                self.keep_alarm_id(a);
                self.push_timer(a.at, TimerKind::Alarm { obj: handle.clone(), alarm: a.id });
            }
        }
        let state_text = Value::Rec(state.clone().into()).to_json().map(|j| j.to_string()).unwrap_or_default();
        self.instances.insert(key.clone(), Instance { handle: handle.clone(), remote, state, alarms, seq, calls, saved, state_text, created, changed, cleared: false, gone: false });
        if !dated && !remote && self.server {
            // Saved with the times from now on, so retention never counts from zero.
            self.touched.insert(key);
        }
        Ok(handle)
    }

    /// Whether `Class/id` is loaded already (so a request for it adds nothing to memory).
    pub(crate) fn is_loaded(&self, key: &str) -> bool {
        let Some((class, id)) = key.split_once('/') else { return false };
        self.program.object(class).is_some_and(|c| self.instances.contains_key(&(c, Rc::from(id))))
    }

    /// Makes room on a full server: unloads every object that is idle, as its record brings it
    /// back. Whether there is room now. Busy are those something refers to (a call, a timer, a
    /// variable, another object), to the object itself or to a list or record inside it.
    #[cfg(feature = "server")]
    pub(crate) fn unload_idle(&mut self) -> bool {
        // Looking through all of them for every refused request would be slow.
        if self.now >= self.unload_after {
            let touched = &self.touched;
            self.instances.retain(|key, i| i.remote || !i.alarms.is_empty() || Rc::strong_count(&i.handle) > 1 || touched.contains(key) || !unshared(&Value::Rec(i.state.clone().into()), 2));
            if self.instances.len() >= self.max_objects {
                self.unload_after = self.now + 1000.0;
            }
        }
        self.instances.len() < self.max_objects
    }

    /// Whether a deleted object of this class needs no blank record: no device can have read
    /// it, so none has to learn that it is gone, and no `@every` timer would start again.
    #[cfg(feature = "server")]
    pub(crate) fn forgets_deleted(&self, class: u16) -> bool {
        let def = &self.program.objects[class as usize];
        self.server && def.read.is_none() && def.methods.values().all(|m| m.every.is_none())
    }

    /// A fresh record of the default state of class `class`.
    pub(crate) fn defaults(&mut self, class: u16) -> Result<Rc<RefCell<Record>>, Exc> {
        let init = Rc::new(Closure { proto: self.program.objects[class as usize].init, upvals: Vec::new(), this: None });
        let f = self.fiber_for(&Value::Func(init), Vec::new())?;
        let prev = self.in_server_init;
        self.in_server_init = self.program.objects[class as usize].server;
        let run = self.run_sync(f);
        self.in_server_init = prev;
        match run.map_err(|fail| {
            #[cfg(feature = "server")]
            if fail.fault {
                return Exc::fault(fail.message);
            }
            Exc::msg(fail.message)
        })? {
            Value::Rec(state) => Ok(Rc::clone(&state)),
            _ => Err(Exc::fault("object init must return a record")),
        }
    }

    /// Resets the device's own objects (drafts, screen state, anything not `@server`) to their
    /// defaults, loaded or only stored, after a signed-in user signed out or another signed
    /// in: what one person typed or viewed must not stay for the next on a shared device.
    pub(crate) fn clear_device_objects(&mut self) {
        for class in 0..self.program.objects.len() as u16 {
            let def = &self.program.objects[class as usize];
            if def.server {
                continue;
            }
            let prefix = format!("{}/", def.name);
            let mut ids: Vec<String> = self.store.keys(&prefix).unwrap_or_default().into_iter().filter_map(|k| k.strip_prefix(&prefix).map(str::to_string)).collect();
            ids.extend(self.instances.values().filter(|i| i.handle.class == class).map(|i| i.handle.id.to_string()));
            ids.sort();
            ids.dedup();
            for id in ids {
                let (Ok(o), Ok(fresh)) = (self.instance(class, &id), self.defaults(class)) else { continue };
                let fresh = fresh.borrow().clone();
                let inst = self.inst_mut(&o);
                *inst.state.borrow_mut() = fresh;
                // Its alarms were set for the person who left; their timers find nothing.
                inst.alarms.clear();
                self.ran_code = true;
                // The record goes, key and all (keys can name the person: `Screen/user:ana`).
                // It is saved again only when it changes. A store that cannot delete keeps
                // the blank instead.
                self.touched.shift_remove(&(class, o.id.clone()));
                if self.store.remove(&o.key()).is_err() {
                    self.touch(&o);
                }
            }
        }
    }

    /// Resets every replica to its defaults and resubscribes from scratch, after the device's
    /// user changed: what one user could read must not stay for the next.
    pub(crate) fn clear_replicas(&mut self) {
        // Class and topic streams start over too: the screen asks again for what this user may list.
        self.topic_streams.clear();
        let replicas: Vec<Rc<ObjRef>> = self.instances.values().filter(|i| i.remote).map(|i| i.handle.clone()).collect();
        for o in replicas {
            let Ok(fresh) = self.defaults(o.class) else { continue };
            let inst = self.inst_mut(&o);
            let fresh = fresh.borrow().clone();
            *inst.state.borrow_mut() = fresh;
            inst.seq = 0;
            self.touch(&o);
            self.ran_code = true;
            self.outputs.push(Output::Subscribe { object: o.key(), seq: 0 });
        }
    }

    pub(crate) fn is_remote_class(&self, class: u16) -> bool {
        let def = &self.program.objects[class as usize];
        if !def.server {
            return false;
        }
        if !self.server {
            return true;
        }
        #[cfg(feature = "server")]
        {
            self.remote_classes.contains(&class)
        }
        #[cfg(not(feature = "server"))]
        {
            false
        }
    }

    #[cfg(feature = "server")]
    pub(crate) fn is_remote_key(&self, key: &str) -> bool {
        self.server && key.split('/').next().and_then(|c| self.program.object(c)).is_some_and(|c| self.is_remote_class(c))
    }

    pub(crate) fn is_remote(&self, o: &ObjRef) -> bool {
        self.inst(o).remote
    }

    /// Calls a method of a replica on the server: returns a promise for the result.
    pub(crate) fn remote_call(&mut self, o: &ObjRef, method: &str, args: &[Value]) -> Result<Value, Exc> {
        let (_, private) = self.method(o.class, method)?;
        if private {
            return Err(Exc::msg(format!("'{method}' is private to {}", o.class_name)));
        }
        let args = args.iter().map(Value::to_json).collect::<Result<Vec<_>, _>>().map_err(|e| Exc::msg(format!("arguments to a server call must be data: {e}")))?;
        Ok(Value::Promise(self.queue_call(o.key(), method.to_string(), args)))
    }

    /// The record of call `id` on `o`, if it already ran.
    pub(crate) fn call_record(&self, o: &ObjRef, id: &str) -> Option<CallRecord> {
        self.inst(o).calls.iter().find(|c| c.id == id).cloned()
    }

    /// Remembers a finished call; it is saved with the object's state.
    pub(crate) fn record_call(&mut self, o: &ObjRef, record: CallRecord) {
        let now = self.now;
        let calls = &mut self.inst_mut(o).calls;
        calls.retain(|c| !c.expired(now));
        calls.push(record);
        if calls.len() > MAX_CALL_RECORDS {
            calls.remove(0);
        }
        self.touch(o);
    }

    /// Applies the server's state to a replica; it is cached locally and re-rendered.
    /// A state numbered `seq` no newer than the replica's is stale (it was overtaken in
    /// flight) and is ignored.
    pub(crate) fn sync(&mut self, key: &str, state: &Json, seq: Option<u64>) -> Result<(), String> {
        // A deletion of something this device never held (a class stream catching up): there
        // is nothing to load, only a stored copy to forget, if any.
        let replica = key.split_once('/').and_then(|(c, _)| self.program.object(c)).is_some_and(|c| self.is_remote_class(c));
        if state.is_null() && replica && !self.is_loaded(key) {
            let _ = self.store.remove(key);
            return Ok(());
        }
        let o = self.resolve_object(key)?;
        if !self.is_remote(&o) {
            return Err(format!("{key} is not a replica of a server object"));
        }
        if !matches!(state, Json::Object(_) | Json::Null) {
            return Err(format!("state for {key} must be a record, or null for a deleted object"));
        }
        if let Some(seq) = seq {
            let inst = self.inst_mut(&o);
            if seq <= inst.seq {
                return Ok(());
            }
            inst.seq = seq;
        }
        self.ran_code = true;
        let Json::Object(fields) = state else {
            // Deleted on the server: the device forgets its copy.
            let fresh = self.defaults(o.class).map_err(|e| e.message())?;
            let inst = self.inst_mut(&o);
            (inst.state, inst.gone) = (fresh, true);
            self.touched.shift_remove(&(o.class, o.id.clone()));
            // A store that cannot remove keeps the blank instead, as at sign-out.
            if self.store.remove(key).is_err() {
                self.touch(&o);
            }
            return Ok(());
        };
        self.inst_mut(&o).gone = false;
        let inst = self.inst(&o);
        let mut s = inst.state.borrow_mut();
        for (k, v) in fields {
            if let Some(slot) = s.get_mut(k.as_str()) {
                *slot = Value::from_json(v);
            }
        }
        drop(s);
        self.touch(&o);
        Ok(())
    }

    /// Parses `"Class/id"` and loads the instance.
    pub(crate) fn resolve_object(&mut self, key: &str) -> Result<Rc<ObjRef>, String> {
        let (class, id) = key.split_once('/').ok_or_else(|| format!("object must be \"Class/id\", got {key:?}"))?;
        let c = self.program.object(class).ok_or_else(|| format!("no object type named {class}"))?;
        self.instance(c, id).map_err(|e| e.message())
    }

    pub(crate) fn inst(&self, o: &ObjRef) -> &Instance {
        self.instances.get(&(o.class, o.id.clone())).expect("object handles always refer to loaded instances")
    }

    fn inst_mut(&mut self, o: &ObjRef) -> &mut Instance {
        self.instances.get_mut(&(o.class, o.id.clone())).expect("object handles always refer to loaded instances")
    }

    pub(crate) fn method(&self, class: u16, name: &str) -> Result<(Rc<Closure>, bool), Exc> {
        let def = &self.program.objects[class as usize];
        match def.methods.get_full(name) {
            Some((i, _, m)) => Ok((self.methods[class as usize][i].clone(), m.private)),
            None => {
                let list: Vec<&str> = def.methods.keys().map(|k| &**k).collect();
                Err(Exc::msg(format!("{} has no method '{name}' (methods: {})", def.name, list.join(", "))))
            }
        }
    }

    pub(crate) fn method_fiber(&mut self, obj: Rc<ObjRef>, name: &str, args: Vec<Value>, external: bool) -> Result<Fiber, Exc> {
        let (closure, private) = self.method(obj.class, name)?;
        if external && private {
            return Err(Exc::msg(format!("'{name}' is private to {}", obj.class_name)));
        }
        if self.is_remote(&obj) {
            return Err(Exc::msg(format!("{} lives on the server; call it there", obj.key())));
        }
        self.touch(&obj);
        let mut f = Fiber::default();
        f.stat = self.program.objects[obj.class as usize].methods.get_index_of(name).map(|m| (obj.class, m as u16));
        if let Some(slot) = f.stat {
            self.count_call(slot);
        }
        f.stack.push(Value::Obj(obj.clone()));
        f.stack.extend(args);
        self.push_frame(&mut f, closure, 0, 0, Some(obj))?;
        Ok(f)
    }

    pub(crate) fn touch(&mut self, o: &ObjRef) {
        self.touched.insert((o.class, o.id.clone()));
    }

    /// A field of `o`, read by code running in `this`'s methods (or none). Only `o`'s own
    /// methods get containers they can change; everyone else gets a read-only view.
    pub(crate) fn obj_field(&mut self, this: Option<&ObjRef>, o: &Rc<ObjRef>, name: &str) -> Result<Value, Exc> {
        if name == "id" {
            return Ok(Value::Str(o.id.clone()));
        }
        let v = self.inst(o).state.borrow().get(name).cloned();
        match v {
            Some(v) if this != Some(&**o) || self.in_invariant => Ok(v.read_only()),
            Some(v) => {
                // Containers can be changed in place, so the object may need saving.
                if matches!(v, Value::Arr(_) | Value::Rec(_)) {
                    self.touch(o);
                }
                Ok(v)
            }
            None if self.program.objects[o.class as usize].methods.contains_key(name) => {
                Err(Exc::msg(format!("'{name}' is a method; call it: .{name}()")))
            }
            None => Err(Exc::msg(format!("{} has no field '{name}'", o.class_name))),
        }
    }

    /// What a method of `o` returns to code outside `o`: every container of `o`'s state in it,
    /// at any depth (`this.items`, `this.items[0]`, `{ list: this.items }`), becomes a
    /// read-only view. New containers around them stay the caller's to change.
    pub(crate) fn protect_returned(&self, o: &ObjRef, v: Value) -> Value {
        if !matches!(v, Value::Arr(_) | Value::Rec(_)) {
            return v;
        }
        let Some(inst) = self.instances.get(&(o.class, o.id.clone())) else { return v };
        // Containers can refer to themselves in memory (`w.self = w`): each is visited once.
        type Seen = std::collections::HashSet<usize>;
        fn owned(v: &Value, out: &mut Seen) {
            match v {
                Value::Arr(a) if out.insert(Rc::as_ptr(a) as *const () as usize) => a.borrow().iter().for_each(|x| owned(x, out)),
                Value::Rec(r) if out.insert(Rc::as_ptr(r) as *const () as usize) => r.borrow().values().for_each(|x| owned(x, out)),
                _ => {}
            }
        }
        fn protect(v: Value, own: &Seen, seen: &mut Seen) -> Value {
            match &v {
                Value::Arr(a) if !a.readonly => {
                    let ptr = Rc::as_ptr(a) as *const () as usize;
                    if own.contains(&ptr) {
                        return v.read_only();
                    }
                    if seen.insert(ptr) {
                        let items: Vec<Value> = a.borrow().iter().cloned().collect();
                        *a.borrow_mut() = items.into_iter().map(|x| protect(x, own, seen)).collect();
                    }
                    v
                }
                Value::Rec(r) if !r.readonly => {
                    let ptr = Rc::as_ptr(r) as *const () as usize;
                    if own.contains(&ptr) {
                        return v.read_only();
                    }
                    if seen.insert(ptr) {
                        let fields: Vec<(Rc<str>, Value)> = r.borrow().iter().map(|(k, x)| (k.clone(), x.clone())).collect();
                        *r.borrow_mut() = fields.into_iter().map(|(k, x)| (k, protect(x, own, seen))).collect();
                    }
                    v
                }
                _ => v,
            }
        }
        let mut own = Seen::new();
        owned(&Value::Rec(inst.state.clone().into()), &mut own);
        protect(v, &own, &mut Seen::new())
    }

    pub(crate) fn set_obj_field(&mut self, this: Option<&ObjRef>, o: &Rc<ObjRef>, name: &str, v: Value) -> Result<(), Exc> {
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot modify object state"));
        }
        if this != Some(&**o) {
            return Err(Exc::msg(format!("only {}'s own methods can change its fields; call one of its methods instead", o.class_name)));
        }
        #[cfg(feature = "server")]
        let v = self.own_members(o, name, v);
        let state = self.inst(o).state.clone();
        let mut s = state.borrow_mut();
        match s.get_mut(name) {
            Some(slot) => *slot = v,
            None => return Err(Exc::msg(format!("{} has no field '{name}'; declare it in the object", o.class_name))),
        }
        drop(s);
        self.touch(o);
        Ok(())
    }

    /// A `members` list decides who may read its object, so it is never shared with another
    /// object, whose people it would let in here: such a list is copied.
    #[cfg(feature = "server")]
    fn own_members(&self, o: &ObjRef, name: &str, v: Value) -> Value {
        let members = |i: &Instance, l: &Rc<RefCell<Vec<Value>>>| matches!(i.state.borrow().get(super::access::MEMBERS), Some(Value::Arr(m)) if Rc::ptr_eq(m, l));
        match &v {
            Value::Arr(l)
                if name == super::access::MEMBERS
                    && self.program.objects[o.class as usize].has_members()
                    && (l.readonly || Rc::strong_count(l) > 1 && self.instances.values().any(|i| *i.handle != *o && members(i, l))) =>
            {
                Value::arr(l.borrow().clone())
            }
            _ => v,
        }
    }

    /// `this.emit(name, data?)`
    pub(crate) fn emit_event(&mut self, o: &ObjRef, args: &[Value]) -> Result<(), Exc> {
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot emit events"));
        }
        let Some(Value::Str(name)) = args.first() else {
            return Err(Exc::msg("emit(name, data) needs an event name"));
        };
        let data = args.get(1).unwrap_or(&Value::Null).to_json().map_err(|e| Exc::msg(format!("emit data: {e}")))?;
        self.outputs.push(Output::Emit { object: o.key(), name: name.to_string(), data });
        Ok(())
    }

    /// `this.schedule(delayMs, "method", ...args)` or
    /// `this.schedule("key", delayMs, "method", ...args)`: a durable one-shot timer.
    /// Returns its handle, for `this.unschedule(handle)`. With a key, any earlier pending
    /// alarm with the same key on this object is replaced, and `this.unschedule("key")`
    /// cancels it without storing a handle field.
    pub(crate) fn schedule_alarm(&mut self, o: &Rc<ObjRef>, args: &[Value], who: &Who) -> Result<Value, Exc> {
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot schedule alarms"));
        }
        let (key, delay, method, rest) = match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(k)), Some(Value::Num(delay)), Some(Value::Str(method))) => {
                if k.is_empty() {
                    return Err(Exc::msg("schedule key must not be empty"));
                }
                (Some(k.to_string()), *delay, method, &args[3..])
            }
            (Some(Value::Num(delay)), Some(Value::Str(method)), _) => (None, *delay, method, &args[2..]),
            _ => return Err(Exc::msg("schedule(delayMs, \"method\", ...args) or schedule(\"key\", delayMs, \"method\", ...args) needs a delay and a method name")),
        };
        if !delay.is_finite() || delay < 0.0 {
            return Err(Exc::msg("schedule delay must be a non-negative number of milliseconds"));
        }
        self.method(o.class, method)?;
        let args = rest.iter().map(Value::to_json).collect::<Result<Vec<_>, _>>().map_err(|e| Exc::msg(format!("schedule arguments: {e}")))?;
        if let Some(k) = &key {
            self.inst_mut(o).alarms.retain(|a| a.key.as_deref() != Some(k.as_str()));
        }
        let alarm = Alarm { id: self.new_alarm_id(), key, at: self.now + delay, method: method.to_string(), args, caller: who.to_caller() };
        let handle = alarm.id;
        self.push_timer(alarm.at, TimerKind::Alarm { obj: o.clone(), alarm: alarm.id });
        self.inst_mut(o).alarms.push(alarm);
        self.touch(o);
        Ok(Value::Num(handle as f64))
    }

    /// `this.unschedule(handleOrKey)`: cancels by handle (number), key (string), or method
    /// name (for unkeyed alarms). Returns false when none matched.
    pub(crate) fn unschedule_alarm(&mut self, o: &Rc<ObjRef>, handle: &Value) -> Result<Value, Exc> {
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot unschedule alarms"));
        }
        let inst = self.inst_mut(o);
        let before = inst.alarms.len();
        match handle {
            Value::Num(h) => inst.alarms.retain(|a| a.id as f64 != *h),
            Value::Str(k) => inst.alarms.retain(|a| !(a.key.as_deref() == Some(&**k) || (a.key.is_none() && a.method == **k))),
            _ => return Ok(Value::Bool(false)),
        }
        let removed = inst.alarms.len() < before;
        if removed {
            // Its timer still fires, finds nothing and does nothing.
            self.touch(o);
        }
        Ok(Value::Bool(removed))
    }

    /// Brings a pending keyed alarm forward to now; it still runs as whoever scheduled it.
    /// Whether there was one.
    pub(crate) fn hasten_alarm(&mut self, o: &Rc<ObjRef>, key: &str) -> bool {
        let now = self.now;
        let Some(alarm) = self.inst_mut(o).alarms.iter_mut().find(|a| a.key.as_deref() == Some(key)) else { return false };
        alarm.at = now;
        let id = alarm.id;
        self.push_timer(now, TimerKind::Alarm { obj: o.clone(), alarm: id });
        self.touch(o);
        true
    }

    /// A handle no alarm had before, not even before a restart: at least the time in
    /// microseconds, as handles are saved with their alarms.
    fn new_alarm_id(&mut self) -> u64 {
        self.next_alarm = (self.next_alarm + 1).max((self.now * 1000.0) as u64);
        self.next_alarm
    }

    /// A loaded alarm keeps its handle; one saved before handles were saved gets one.
    fn keep_alarm_id(&mut self, a: &mut Alarm) {
        if a.id == 0 {
            a.id = self.new_alarm_id();
        } else {
            self.next_alarm = self.next_alarm.max(a.id);
        }
    }

    /// The alarm `id`, if it is due: one brought forward by a change that was not saved is
    /// back at its own time, and its early timer finds nothing.
    pub(crate) fn take_alarm(&mut self, o: &ObjRef, id: u64) -> Option<Alarm> {
        let now = self.now;
        let inst = self.instances.get_mut(&(o.class, o.id.clone()))?;
        let i = inst.alarms.iter().position(|a| a.id == id && a.at <= now)?;
        let a = inst.alarms.remove(i);
        self.consumed_alarms.push(((o.class, o.id.clone()), id));
        self.touch(o);
        Some(a)
    }

    #[cfg(feature = "server")]
    fn new_message_id(&mut self) -> u64 {
        self.next_message_id = (self.next_message_id + 1).max((self.now.max(0.0) * 1000.0) as u64);
        self.next_message_id
    }

    /// `this.deliver(target, "method", ...args)`: stages a durable cross-object server message
    /// that commits atomically with the current turn and runs independently
    /// of the sender's locks or success after commit.
    #[cfg(feature = "server")]
    pub(crate) fn deliver_message(&mut self, o: &Rc<ObjRef>, args: &[Value], who: &Who) -> Result<(), Exc> {
        if !self.server || !self.program.objects[o.class as usize].server {
            return Err(Exc::msg("deliver() is only available inside @server objects"));
        }
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot deliver messages"));
        }
        let (Some(Value::Obj(target)), Some(Value::Str(method))) = (args.first(), args.get(1)) else {
            return Err(Exc::msg("deliver(target, \"method\", ...args) needs a target object and a method name"));
        };
        self.check_deliverable(o, target, method)?;
        self.stage_message(o.key(), target, method, &args[2..], who)
    }

    /// Whether a durable message from `o` (or from `tj:ask`, whose own object it never is) may
    /// run `method` on `target`.
    #[cfg(feature = "server")]
    fn check_deliverable(&self, o: &ObjRef, target: &ObjRef, method: &str) -> Result<(), Exc> {
        if self.is_remote(target) {
            return Err(Exc::msg(format!("cannot deliver() to remote replica {}; use await target.{method}(...) instead", target.key())));
        }
        if !self.program.objects[target.class as usize].server {
            return Err(Exc::msg(format!("deliver() target {} must be an @server object", target.key())));
        }
        let (_, private) = self.method(target.class, method)?;
        if private && target != o {
            return Err(Exc::msg(format!("'{method}' is private to {}", target.class_name)));
        }
        Ok(())
    }

    /// `tj:ask` only: the object an answer goes to is kept as its key, `"Order/o1"`, until the
    /// answer comes, as a handle does not outlive a restart. Without a `value`, checks that
    /// `method` can be delivered to the handle `target` and returns its key; with one, sends
    /// the value to the object that key names, as a durable message. Only a handle starts one,
    /// so a name that came from data never becomes a target. With `null` and a number, runs
    /// `method` on the asking record itself after that many milliseconds.
    ///
    /// Neither runs as a person: an `ask` made for an answer would be the answerer's, and a
    /// timer of whoever asked would go when they are erased. An answer comes from outside, so
    /// what it starts is the server's without its rights: `invoke`, and so an agent, may do
    /// there only what the rules let any caller do.
    #[cfg(feature = "server")]
    pub(crate) fn callback(&mut self, from: &Rc<ObjRef>, target: &Value, method: &str, value: Option<&Value>) -> Result<Value, Exc> {
        let to = match (target, value) {
            (Value::Null, Some(delay)) => {
                let name = Value::str(method);
                return self.schedule_alarm(from, &[name.clone(), delay.clone(), name], &Who::System);
            }
            (Value::Obj(o), None) => {
                let def = &self.program.objects[o.class as usize];
                if def.methods.get(method).is_some_and(|m| m.allow.is_some()) {
                    return Err(Exc::msg(format!("{}.{method} has @allow, so callers could forge an answer; give answers a method without it", def.name)));
                }
                o.clone()
            }
            (Value::Str(key), Some(_)) => self.resolve_object(key).map_err(Exc::msg)?,
            (other, _) => return Err(Exc::msg(format!("an answer goes to an @server object, such as `this`, not {}", other.type_name()))),
        };
        self.check_deliverable(from, &to, method)?;
        if let Some(value) = value {
            self.stage_message(from.key(), &to, method, std::slice::from_ref(value), &Who::Remote { id: "system".into(), roles: Rc::from([]) })?;
        }
        Ok(Value::str(&to.key()))
    }

    #[cfg(feature = "server")]
    fn stage_message(&mut self, from: String, target: &ObjRef, method: &str, args: &[Value], who: &Who) -> Result<(), Exc> {
        if self.messages.len() + self.staged_messages.len() >= MAX_PENDING_MESSAGES {
            return Err(Exc::msg("too many pending durable messages; try again shortly"));
        }
        let json_args = args
            .iter()
            .map(Value::to_json)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| Exc::msg(format!("deliver arguments: {e}")))?;
        let msg = DurableMessage {
            id: self.new_message_id(),
            from,
            to: target.key(),
            method: method.to_string(),
            args: json_args,
            caller: who.to_caller(),
            after: 0.0,
            waited: 0.0,
            running: false,
        };
        if self.max_object_bytes > 0 {
            let len = serde_json::to_string(&msg).map(|s| s.len()).unwrap_or(0);
            if len > self.max_object_bytes {
                return Err(Exc::msg(format!(
                    "durable message to {} exceeds the object size limit ({len} > {} bytes)",
                    target.key(),
                    self.max_object_bytes
                )));
            }
        }
        self.staged_messages.push(msg);
        Ok(())
    }

    /// Delivers up to `MESSAGE_BATCH_LIMIT` durable messages. Each leaves the store in the same
    /// commit as what its method changed (`message_done`), so a crash either finds both done or
    /// delivers it again. One whose change could not be saved, or whose target could not be
    /// read, waits (a second, then longer), and later ones to that object behind it.
    #[cfg(feature = "server")]
    pub(crate) fn deliver_pending_messages(&mut self) {
        for _ in 0..self.messages.len().min(MESSAGE_BATCH_LIMIT) {
            let Some(at) = self.next_message() else { break };
            self.messages[at].running = true;
            let msg = self.messages[at].clone();
            let f = match self.message_fiber(&msg) {
                Ok(f) => f,
                // The store failed to read the target: nothing ran yet.
                Err(e) if e.status() == Some(503) => {
                    self.outputs.push(Output::Error { message: e.message(), trace: Vec::new() });
                    self.deliver_again(Some(msg.id));
                    continue;
                }
                // Its class or method is gone, perhaps until the next version of the app.
                Err(e) => {
                    self.outputs.push(Output::Error { message: format!("could not deliver message to {}.{}: {}", msg.to, msg.method, e.message()), trace: Vec::new() });
                    self.list_failed(&msg, &e.message(), false);
                    self.message_done(Some(msg.id));
                    if !self.flush_from(self.outputs.len()) {
                        self.deliver_again(Some(msg.id));
                    }
                    continue;
                }
            };
            let who = msg.caller.as_ref().map_or(Who::System, |c| Who::from_caller(c, self.server));
            // Delivered again, it has the same `crypto.idempotencyKey`s: other services see one call.
            self.start(f, None, Entry { who, chain: 0, by: By::Message, call_id: Some(Rc::from(format!("message:{}", msg.id))) });
        }
        if self.next_message().is_some() {
            self.push_timer(self.now, TimerKind::Message);
        }
    }

    /// The call a message asks for, if its target and method are still there.
    #[cfg(feature = "server")]
    fn message_fiber(&mut self, msg: &DurableMessage) -> Result<Fiber, Exc> {
        let (class, id) = msg.to.split_once('/').and_then(|(c, id)| Some((self.program.object(c)?, id))).ok_or_else(|| Exc::msg("no such object type"))?;
        let target = self.instance(class, id)?;
        if self.is_remote(&target) || !self.program.objects[class as usize].server {
            return Err(Exc::msg("target is not a local @server object"));
        }
        let (_, private) = self.method(class, &msg.method)?;
        if private && msg.from != msg.to {
            return Err(Exc::msg("method is private"));
        }
        let mut f = self.method_fiber(target, &msg.method, msg.args.iter().map(Value::from_json).collect(), false)?;
        f.message = Some(msg.id);
        f.sent = Some(Rc::new(msg.clone()));
        Ok(f)
    }

    /// The first message that may go now: not one that runs or waits after a failed save, nor
    /// a later one to the same object as one that waits.
    #[cfg(feature = "server")]
    fn next_message(&self) -> Option<usize> {
        let mut held = std::collections::HashSet::new();
        self.messages.iter().position(|m| {
            let wait = !m.running && (m.after > self.now || held.contains(&m.to));
            if wait {
                held.insert(&m.to);
            }
            !wait && !m.running
        })
    }

    /// The message has done its work, or never will: it leaves the store with the next commit.
    #[cfg(feature = "server")]
    pub(crate) fn message_done(&mut self, id: Option<u64>) {
        self.done_messages.extend(id);
    }

    /// Sends a message again later, as it changed nothing: the store failed.
    #[cfg(feature = "server")]
    pub(crate) fn deliver_again(&mut self, id: Option<u64>) {
        let now = self.now;
        let Some(m) = self.messages.iter_mut().find(|m| Some(m.id) == id) else { return };
        // Still in the queue, so it has not failed yet.
        self.failing.retain(|f| f.message.id != m.id);
        m.waited = (m.waited * 2.0).clamp(1000.0, 60_000.0);
        m.after = now + m.waited;
        m.running = false;
        let at = m.after;
        self.push_timer(at, TimerKind::Message);
    }

    pub(crate) fn object_state(&self, o: &ObjRef) -> Result<Json, String> {
        Value::Rec(self.inst(o).state.clone().into()).to_json()
    }

    /// Parses `"Class/*"` or `"Class/prefix*"` into `(class, prefix)`. Rejects extra `*`, `/`,
    /// control characters, or prefixes reaching `MAX_ID_LEN`.
    pub(crate) fn stream_prefix(key: &str) -> Option<(&str, &str)> {
        let (class, pat) = key.split_once('/')?;
        let prefix = pat.strip_suffix('*')?;
        if class.is_empty()
            || prefix.len() >= MAX_ID_LEN
            || prefix.contains('/')
            || prefix.contains('*')
            || prefix.chars().any(char::is_control)
        {
            return None;
        }
        Some((class, prefix))
    }

    /// The number of the latest change.
    #[cfg(feature = "server")]
    pub fn last_change(&self) -> u64 {
        self.change_seq
    }

    /// For a server resuming a client's stream: the current state of each of `objects`, oldest
    /// change first, unless the client `has` it as of its change number. Unknown objects are
    /// skipped.
    pub fn changed_unless(&mut self, objects: &[String], has: impl Fn(&str, u64) -> bool) -> Vec<Output> {
        let mut out = Vec::new();
        // A class/topic stream (`Slot/*` or `Room/studio:*`) starts with matching objects that
        // changed: the most recent CLASS_STREAM_CAP of each stream.
        let mut keys: Vec<String> = Vec::new();
        let mut streamed: Vec<String> = Vec::new();
        for key in objects {
            #[cfg(feature = "server")]
            if self.is_remote_key(key) {
                continue;
            }
            match Self::stream_prefix(key).and_then(|(c, pref)| self.program.object(c).map(|class| (c, pref, class))) {
                Some((name, prefix, class)) => {
                    streamed.push(format!("{name}/{prefix}"));
                    keys.extend(
                        self.class_ids(class)
                            .into_iter()
                            .filter(|id| id.starts_with(prefix))
                            .map(|id| format!("{name}/{id}")),
                    );
                }
                None => keys.push(key.clone()),
            }
        }
        keys.sort();
        keys.dedup();
        for key in &keys {
            let Ok(o) = self.resolve_object(key) else { continue };
            let seq = self.inst(&o).seq;
            // 0: never saved, so there is nothing to send.
            if seq > 0 && !has(key, seq) {
                let state = if self.is_gone(&o) { Ok(Json::Null) } else { self.object_state(&o) };
                if let Ok(state) = state {
                    out.push((seq, Output::Changed { object: o.key(), state, seq }));
                }
            }
        }
        // Over the cap: the oldest changes of a class stream are dropped, never a listed object.
        out.sort_by_key(|(seq, _)| std::cmp::Reverse(*seq));
        let mut room = vec![CLASS_STREAM_CAP; streamed.len()];
        out.retain(|(_, o)| {
            let Output::Changed { object, .. } = o else { return true };
            if objects.contains(object) {
                return true;
            }
            let Some(i) = streamed.iter().position(|p| object.starts_with(p.as_str())) else { return true };
            let keep = room[i] > 0;
            room[i] -= usize::from(keep);
            keep
        });
        out.reverse();
        out.into_iter().map(|(_, o)| o).collect()
    }

    /// The ids of a class's objects: stored or loaded, never an erased person's blank, sorted.
    pub(crate) fn class_ids(&mut self, class: u16) -> Vec<String> {
        let prefix = format!("{}/", self.program.objects[class as usize].name);
        let mut ids: Vec<String> = self.store.keys(&prefix).unwrap_or_default().into_iter().filter_map(|k| k.strip_prefix(&prefix).map(str::to_string)).collect();
        ids.extend(self.instances.values().filter(|i| i.handle.class == class).map(|i| i.handle.id.to_string()));
        ids.sort();
        ids.dedup();
        ids.retain(|id| !self.store.is_erased(&format!("{prefix}{id}")).unwrap_or(true));
        ids
    }

    /// `Class.all(prefix?)`: every object of the class (or those whose id starts with `prefix`).
    /// On a device, a server class's replicas, and the first call for an uncovered prefix subscribes
    /// to that class or topic stream (`Class/*` or `Class/prefix*`), so the list fills live.
    pub(crate) fn all_objects(&mut self, class: u16, prefix: &str) -> Result<Vec<Rc<ObjRef>>, Exc> {
        if !prefix.is_empty()
            && (prefix.len() >= MAX_ID_LEN || prefix.contains('/') || prefix.contains('*') || prefix.chars().any(char::is_control))
        {
            return Err(Exc::msg(format!("invalid prefix {prefix:?}: use fewer than {MAX_ID_LEN} characters without '/' or '*'")));
        }
        let def = &self.program.objects[class as usize];
        if self.is_remote_class(class) {
            let key = format!("{}/{prefix}", def.name);
            let covered = self.topic_streams.iter().any(|p| key.starts_with(p.as_str()));
            if !covered {
                let stream = format!("{key}*");
                self.topic_streams.retain(|p| !p.starts_with(&key));
                self.topic_streams.push(key);
                // The replicas kept on the device come first, so the list shows offline too.
                for id in self.class_ids(class).into_iter().filter(|id| id.starts_with(prefix)) {
                    self.instance(class, &id)?;
                }
                self.outputs.push(Output::Subscribe { object: stream, seq: 0 });
            }
            // A replica the server never sent (seq 0) is not a member: one left blank by a
            // change of user, or asked for by id and not there.
            let mut list: Vec<Rc<ObjRef>> = self
                .instances
                .values()
                .filter(|i| i.handle.class == class && i.remote && i.seq > 0 && !i.gone && i.handle.id.starts_with(prefix))
                .map(|i| i.handle.clone())
                .collect();
            list.sort_by(|a, b| a.id.cmp(&b.id));
            return Ok(list);
        }
        let mut list = Vec::new();
        for id in self.class_ids(class) {
            if !id.starts_with(prefix) {
                continue;
            }
            let o = self.instance(class, &id)?;
            if !self.is_gone(&o) {
                list.push(o);
            }
        }
        Ok(list)
    }

    /// Whether `o` was deleted or erased and holds nothing since: its defaults, no alarms, no
    /// clock. It is no member of its class, and streams send it as `null`.
    pub(crate) fn is_gone(&mut self, o: &ObjRef) -> bool {
        let i = self.inst(o);
        if i.created != 0.0 || !i.alarms.is_empty() {
            return false;
        }
        let state = Value::Rec(i.state.clone().into()).to_json().ok();
        self.defaults(o.class).ok().and_then(|d| Value::Rec(d.into()).to_json().ok()) == state
    }

    /// `this.delete()`: the object goes back to its defaults with no alarms and no clock, as if
    /// it never was. Its call records stay, so a retried call is still answered once.
    pub(crate) fn delete_object(&mut self, o: &ObjRef) -> Result<(), Exc> {
        if self.in_invariant {
            return Err(Exc::msg("@invariant methods cannot delete objects"));
        }
        let fresh = self.defaults(o.class)?;
        self.blank(o, fresh);
        Ok(())
    }

    /// Gives `o` the state `state`, no alarms and no clock; the next change starts the clock.
    fn blank(&mut self, o: &ObjRef, state: Rc<RefCell<Record>>) {
        let inst = self.inst_mut(o);
        inst.state = state;
        inst.alarms.clear();
        inst.created = 0.0;
        inst.changed = 0.0;
        inst.cleared = true;
        self.touched.insert((o.class, o.id.clone()));
    }

    /// Every loaded object, for tools: personal data is always masked here.
    pub(crate) fn object_states(&self) -> Json {
        let state = |i: &Instance| {
            let mut s = Value::Rec(i.state.clone().into()).to_json().unwrap_or(Json::Null);
            for g in self.program.objects[i.handle.class as usize].guards.iter().filter(|g| g.pii || g.names_a_person()) {
                if let Some(v) = s.get_mut(&*g.field) {
                    *v = if g.pii || v.as_str().is_some_and(|t| !t.is_empty()) {
                        Json::from(super::privacy::MASK)
                    } else {
                        Json::from("")
                    };
                }
            }
            s
        };
        let mut list: Vec<(String, Json)> = self.instances.values().map(|i| (i.handle.key(), state(i))).collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        Json::Array(list.into_iter().map(|(object, state)| json!({ "object": object, "state": state })).collect())
    }

    /// Gives an object a new state and drops its alarms and call records (erasure). A failed
    /// save puts all of it back (see `revert`).
    #[cfg(feature = "server")]
    pub(crate) fn reset(&mut self, o: &ObjRef, state: Rc<RefCell<Record>>) {
        self.inst_mut(o).calls.clear();
        // No clock until it holds something again, so a person who comes back starts afresh.
        self.blank(o, state);
    }

    /// Whether `o` holds nothing: default state, no alarms, no call records.
    #[cfg(feature = "server")]
    pub(crate) fn is_blank(&self, o: &ObjRef, defaults: &Json) -> Result<bool, String> {
        let inst = self.inst(o);
        Ok(inst.alarms.is_empty() && inst.calls.is_empty() && &Value::Rec(inst.state.clone().into()).to_json()? == defaults)
    }

    /// Checks every `@invariant` method on `o` synchronously, forbidding mutations and I/O.
    fn check_object_invariants(&mut self, o: &Rc<ObjRef>) -> Result<(), String> {
        let invariants: Vec<(Rc<str>, usize)> = self.program.objects[o.class as usize]
            .methods
            .iter()
            .enumerate()
            .filter(|(_, (_, m))| m.invariant)
            .map(|(i, (name, _))| (name.clone(), i))
            .collect();
        if invariants.is_empty() {
            return Ok(());
        }
        let prev = self.in_invariant;
        self.in_invariant = true;
        let out_mark = self.outputs.len();
        let mut res = Ok(());
        for (name, idx) in invariants {
            let closure = self.methods[o.class as usize][idx].clone();
            let mut f = Fiber::default();
            f.stack.push(Value::Obj(o.clone()));
            if let Err(e) = self.push_frame(&mut f, closure, 0, 0, Some(o.clone())) {
                res = Err(format!("{}.{name} invariant failed: {}", o.class_name, e.message()));
                break;
            }
            match self.run_sync(f) {
                Ok(Value::Bool(true)) => {}
                Ok(Value::Bool(false)) => {
                    res = Err(format!("{}.{name} invariant failed on {}", o.class_name, o.key()));
                    break;
                }
                Ok(other) => {
                    res = Err(format!("{}.{name} invariant must return true or false, got a {}", o.class_name, other.type_name()));
                    break;
                }
                Err(fail) => {
                    res = Err(format!("{}.{name} invariant failed on {}: {}", o.class_name, o.key(), fail.message));
                    break;
                }
            }
        }
        self.in_invariant = prev;
        if self.outputs.len() > out_mark {
            self.outputs.truncate(out_mark);
            if res.is_ok() {
                res = Err(format!("{} @invariant cannot perform I/O or side effects", o.class_name));
            }
        }
        res
    }

    /// Checks `@invariant` methods on every modified, owned, live object in `self.touched`.
    pub(crate) fn check_touched_invariants(&mut self) -> Result<(), String> {
        let keys: Vec<(u16, Rc<str>)> = self.touched.iter().cloned().collect();
        for key in keys {
            let Some((o, remote, cleared)) = self.instances.get(&key).map(|i| (i.handle.clone(), i.remote, i.cleared)) else {
                continue;
            };
            if remote || (cleared && self.is_gone(&o)) {
                continue;
            }
            self.check_object_invariants(&o)?;
        }
        Ok(())
    }

    /// Loads every stored object of classes that declare `@invariant` and checks all of them.
    /// Used by shadow-boot upgrades before promoting a new app version.
    #[cfg(feature = "server")]
    pub fn check_invariants(&mut self) -> Result<usize, String> {
        let classes: Vec<u16> = self
            .program
            .objects
            .iter()
            .enumerate()
            .filter(|(i, d)| !self.is_remote_class(*i as u16) && d.methods.values().any(|m| m.invariant))
            .map(|(i, _)| i as u16)
            .collect();
        let mut checked = 0;
        for c in classes {
            for id in self.class_ids(c) {
                let o = self.instance(c, &id).map_err(|e| e.message())?;
                if !self.is_gone(&o) {
                    self.check_object_invariants(&o)?;
                    checked += 1;
                }
            }
        }
        Ok(checked)
    }

    /// Reverts every object touched in the current turn back to its last saved record, drops
    /// uncommitted `emit` and `effect` outputs from indices `>= mark`, and persists any
    /// consumed-alarm removal so a failing alarm never re-fires or resurrects.
    pub(crate) fn rollback_turn(&mut self, mark: usize) {
        #[cfg(feature = "server")]
        self.staged_messages.clear();
        let touched = std::mem::take(&mut self.touched);
        let consumed = std::mem::take(&mut self.consumed_alarms);
        for key in &touched {
            self.revert(key, &consumed, false);
        }
        let mut had_consumed = false;
        for (key, id) in &consumed {
            if let Some(inst) = self.instances.get_mut(key) {
                let before = inst.alarms.len();
                inst.alarms.retain(|a| a.id != *id);
                if inst.alarms.len() < before {
                    let handle = inst.handle.clone();
                    self.touch(&handle);
                    had_consumed = true;
                }
            }
        }
        // Only trim outputs emitted by THIS failed sub-turn (indices >= mark).
        let mut i = 0;
        self.outputs.retain(|o| {
            let keep = i < mark || !matches!(o, Output::Emit { .. } | Output::Effect { .. });
            i += 1;
            keep
        });
        // Persist consumed-alarm removal right away so inst.saved drops the fired alarm before
        // any later timer in the same tick runs.
        if had_consumed {
            self.flush_from(mark);
        }
    }

    /// Checks that every modified, owned object in `self.touched` can be saved, and its size
    /// against `self.max_object_bytes`.
    /// Shrinking or erasing an already-oversized object (even when a device `Idempotency-Key`
    /// `CallRecord` makes the wrapper slightly larger while `state` strictly shrinks) is always allowed.
    #[cfg(feature = "server")]
    pub(crate) fn check_touched_object_sizes(&self) -> Result<(), String> {
        if self.max_object_bytes == 0 && !self.server {
            return Ok(());
        }
        for key in &self.touched {
            let Some(inst) = self.instances.get(key) else { continue };
            if inst.remote {
                continue;
            }
            // State that cannot be saved fails the call, so nobody is told it worked.
            let state_val = Value::Rec(inst.state.clone().into()).to_json().map_err(|e| format!("{}: object state must be data ({e})", inst.handle.key()))?;
            if self.max_object_bytes == 0 {
                continue;
            }
            let state_len = state_val.to_string().len();
            let Json::Object(state) = state_val else { continue };
            let record = Stored { state, alarms: inst.alarms.clone(), seq: inst.seq, calls: inst.calls.clone(), created: inst.created, changed: inst.changed };
            let len = serde_json::to_string(&record).map(|s| s.len()).unwrap_or(0);
            let already_over = inst.saved.len() > self.max_object_bytes;
            // Allow shrinking an already-oversized record even if an `Idempotency-Key` `CallRecord`
            // adds wrapper bytes, but never allow alarm bloat (`without_calls_len` must stay below `saved`).
            let shrinking = already_over
                && (len <= inst.saved.len()
                    || (state_len < inst.state_text.len() && {
                        let bare = Stored { state: record.state, alarms: record.alarms, seq: record.seq, calls: Vec::new(), created: record.created, changed: record.changed };
                        serde_json::to_string(&bare).map(|s| s.len()).unwrap_or(len) < inst.saved.len()
                    }));
            if len > self.max_object_bytes && !shrinking {
                return Err(format!("{} exceeds the object size limit ({len} > {} bytes); prune old entries or split into separate objects", inst.handle.key(), self.max_object_bytes));
            }
        }
        Ok(())
    }

    /// Persists every object touched by the last input whose record changed. Whether every
    /// save worked.
    pub(crate) fn flush(&mut self) -> bool {
        self.flush_from(0)
    }

    /// Like [`flush`], scoping any disk-save error reply rewrite to outputs at indices `>= mark`.
    pub(crate) fn flush_from(&mut self, mark: usize) -> bool {
        // Defense-in-depth for non-`settle` flushes: enforce per-object byte cap before saving.
        #[cfg(feature = "server")]
        if let Err(msg) = self.check_touched_object_sizes() {
            self.rollback_turn(mark);
            let mut replied = false;
            for o in self.outputs.iter_mut().skip(mark) {
                if let Output::Reply { ok, error, field, status, .. } = o {
                    if error.is_none() {
                        *ok = None;
                        *error = Some(msg.clone());
                        *field = None;
                        *status = Some(413);
                    }
                    replied = true;
                }
            }
            if !replied {
                self.outputs.push(Output::Error { message: msg, trace: Vec::new() });
            }
            return false;
        }
        let touched = std::mem::take(&mut self.touched);
        let consumed = std::mem::take(&mut self.consumed_alarms);
        // Everything goes to the store as one change. Objects that now have alarms are listed
        // before they are saved, so that a restart finds them even in a store that writes one
        // record after another (a device's).
        let mut writes: Vec<(String, Option<String>)> = Vec::new();
        let mut joined: Vec<String> = Vec::new();
        for key in &touched {
            if let Some(o) = self.instances.get(key).filter(|i| !i.alarms.is_empty()).map(|i| i.handle.key()) {
                if !self.alarm_index.contains(&o) {
                    writes.push((format!("{ALARM_PREFIX}{o}"), Some("1".into())));
                    joined.push(o);
                }
            }
        }
        let mut left: Vec<String> = Vec::new();
        let mut saves: Vec<Save> = Vec::new();
        let last_seq = self.change_seq;
        for key in &touched {
            // Deleted or erased, and still blank: sent as `null`. Written to since: alive.
            let gone = match self.instances.get(key).filter(|i| i.cleared).map(|i| i.handle.clone()) {
                Some(o) => self.is_gone(&o),
                None => false,
            };
            let Some(inst) = self.instances.get(key) else { continue };
            let object = inst.handle.key();
            let state = match Value::Rec(inst.state.clone().into()).to_json() {
                Ok(Json::Object(m)) => m,
                Ok(_) => unreachable!("state is a record"),
                Err(e) => {
                    self.outputs.push(Output::Error { message: format!("{object}: object state must be data ({e})"), trace: Vec::new() });
                    continue;
                }
            };
            if inst.alarms.is_empty() && self.alarm_index.contains(&object) {
                left.push(object.clone());
            }
            let state_text = serde_json::to_string(&state).expect("JSON values serialize");
            // Deleted or erased while already at its defaults is still news to replicas.
            let state_changed = state_text != inst.state_text || gone;
            let remote = inst.remote;
            let mut record = Stored { state, alarms: inst.alarms.clone(), seq: inst.seq, calls: inst.calls.clone(), created: inst.created, changed: inst.changed };
            let mut text = serde_json::to_string(&record).expect("JSON values serialize");
            // An erased record is written even if it was blank before: its key is gone.
            if text == inst.saved && !inst.cleared {
                continue;
            }
            // Alarms and call records are bookkeeping; only a new state is a change to share.
            if state_changed && !remote {
                // A new state of an object this runtime owns gets the next change number.
                self.change_seq += 1;
                record.seq = self.change_seq;
                if !gone {
                    record.changed = self.now;
                    if record.created <= 0.0 {
                        record.created = self.now;
                    }
                }
                text = serde_json::to_string(&record).expect("JSON values serialize");
            }
            // A deleted object's blank record goes too, when nobody needs it.
            #[cfg(feature = "server")]
            let forget = gone && !remote && record.calls.is_empty() && self.forgets_deleted(key.0);
            #[cfg(not(feature = "server"))]
            let forget = false;
            if forget {
                text.clear();
            }
            writes.push((object, (!forget).then(|| text.clone())));
            saves.push(Save { key: key.clone(), text, state_text, share: state_changed && (!remote || !self.server), gone, record });
        }
        #[cfg(feature = "server")]
        {
            for m in &self.staged_messages {
                writes.push((message_key(m.id), Some(serde_json::to_string(m).expect("messages serialize"))));
            }
            writes.extend(self.done_messages.iter().map(|id| (message_key(*id), None)));
        }
        #[cfg(feature = "server")]
        let failing = std::mem::take(&mut self.failing);
        #[cfg(feature = "server")]
        let unlisted = self.failed_writes(&failing, &mut writes);
        if self.change_seq != last_seq {
            writes.push((CHANGE_SEQ_KEY.into(), Some(self.change_seq.to_string())));
        }
        writes.extend(left.iter().map(|o| (format!("{ALARM_PREFIX}{o}"), None)));
        if let Err(e) = if writes.is_empty() { Ok(()) } else { self.store.commit(&writes) } {
            self.outputs.push(Output::Error { message: format!("could not save {}: {e}", saves.iter().map(|s| self.object_key(&s.key)).collect::<Vec<_>>().join(", ")), trace: Vec::new() });
            if !self.server {
                // A device's store deletes one after another: some are gone already.
                for o in &left {
                    let _ = self.store.save(&format!("{ALARM_PREFIX}{o}"), "1");
                }
            }
            self.undo_turn(mark, &touched, &consumed, &saves);
            #[cfg(feature = "server")]
            {
                self.failing = failing;
            }
            return false;
        }
        self.alarm_index.extend(joined);
        for o in &left {
            self.alarm_index.remove(o);
        }
        for s in saves {
            let Some(inst) = self.instances.get_mut(&s.key) else { continue };
            inst.saved = s.text;
            inst.seq = s.record.seq;
            inst.state_text = s.state_text;
            inst.changed = s.record.changed;
            inst.created = s.record.created;
            inst.cleared = false;
            if s.share {
                let state = if s.gone { Json::Null } else { Json::Object(s.record.state) };
                self.outputs.push(Output::Changed { object: inst.handle.key(), state, seq: s.record.seq });
            }
        }
        #[cfg(feature = "server")]
        {
            self.failed_saved(failing, &unlisted);
            let done = std::mem::take(&mut self.done_messages);
            if !done.is_empty() {
                self.messages.retain(|m| !done.contains(&m.id));
            }
            if !self.staged_messages.is_empty() {
                self.messages.extend(std::mem::take(&mut self.staged_messages));
                self.push_timer(self.now, TimerKind::Message);
            }
        }
        true
    }

    fn object_key(&self, key: &(u16, Rc<str>)) -> String {
        format!("{}/{}", self.program.objects[key.0 as usize].name, key.1)
    }

    /// The store kept nothing of a turn, so it did not happen: objects go back to their last
    /// saved records, and its answers become errors, so nobody is told it worked.
    fn undo_turn(&mut self, mark: usize, touched: &indexmap::IndexSet<(u16, Rc<str>)>, consumed: &[((u16, Rc<str>), u64)], saves: &[Save]) {
        for key in touched {
            self.revert(key, consumed, true);
        }
        if !self.server {
            // A device's store may have written some of it before it failed.
            for s in saves {
                let Some(saved) = self.instances.get(&s.key).map(|i| i.saved.clone()) else { continue };
                let object = self.object_key(&s.key);
                let _ = if saved.is_empty() { self.store.remove(&object) } else { self.store.save(&object, &saved) };
            }
        }
        #[cfg(feature = "server")]
        {
            self.staged_messages.clear();
            self.done_messages.clear();
        }
        let mut i = 0;
        self.outputs.retain(|o| {
            let keep = i < mark || !matches!(o, Output::Changed { .. } | Output::Emit { .. } | Output::Effect { .. });
            i += 1;
            keep
        });
        for o in self.outputs.iter_mut().skip(mark) {
            if let Output::Reply { ok, error, field, status, .. } = o {
                if error.is_none() {
                    *ok = None;
                    *error = Some(super::NOT_SAVED.into());
                    *field = None;
                    *status = Some(503);
                }
            }
        }
    }

    /// Puts an object's state, metadata, call records and alarms back to its last saved record.
    /// Existing pending alarms already sit in `self.timers`, so only alarms popped during this
    /// turn (`consumed`) are re-queued on a disk-save failure (`restore_consumed == true`),
    /// avoiding duplicate heap growth.
    fn revert(&mut self, key: &(u16, Rc<str>), consumed: &[((u16, Rc<str>), u64)], restore_consumed: bool) {
        let Some(inst) = self.instances.get(key) else { return };
        let (class, saved) = (inst.handle.class, inst.saved.clone());
        let fresh = match self.defaults(class) {
            Ok(f) => f,
            Err(_) => return,
        };
        let stored: Option<Stored> = serde_json::from_str(&saved).ok();
        {
            let mut s = fresh.borrow_mut();
            for (k, v) in stored.iter().flat_map(|st| st.state.iter()) {
                if let Some(slot) = s.get_mut(k.as_str()) {
                    *slot = Value::from_json(v);
                }
            }
        }
        let (calls, mut alarms, created, changed) = stored
            .map(|s| (s.calls, s.alarms, s.created, s.changed))
            .unwrap_or_default();
        let Some(inst) = self.instances.get_mut(key) else { return };
        // Unchanged, it keeps its lists and records: another call that waits may hold one.
        let json = |s: &Rc<RefCell<Record>>| Value::Rec(s.clone().into()).to_json().ok();
        if json(&inst.state) != json(&fresh) {
            let restored = fresh.borrow().clone();
            *inst.state.borrow_mut() = restored;
        }
        inst.calls = calls;
        inst.created = created;
        inst.changed = changed;
        inst.cleared = false;
        inst.state_text = Value::Rec(inst.state.clone().into()).to_json().map(|j| j.to_string()).unwrap_or_default();
        let handle = inst.handle.clone();
        if restore_consumed {
            for a in &mut alarms {
                self.keep_alarm_id(a);
                if consumed.iter().any(|(k, id)| k == key && *id == a.id) {
                    // Not at once: a full disk would keep the server busy with nothing else.
                    self.push_timer(self.now + 1000.0, TimerKind::Alarm { obj: handle.clone(), alarm: a.id });
                }
            }
        }
        if let Some(inst) = self.instances.get_mut(key) {
            inst.alarms = alarms;
        }
        self.ran_code = true;
    }

    /// On a device: asks about the stored copies of objects that members read, even those no
    /// screen shows, so that one whose person was taken off the list while away is deleted.
    /// A few at each start, other ones each time: they share one stream with the screens.
    pub(crate) fn check_copies(&mut self) {
        let program = self.program.clone();
        let mut copies = Vec::new();
        for (class, def) in program.objects.iter().enumerate() {
            if self.is_remote_class(class as u16) && def.read.as_ref().is_some_and(|r| super::access::admits_members(r)) {
                copies.extend(self.store.keys(&format!("{}/", def.name)).unwrap_or_default());
            }
        }
        copies.retain(|key| !self.is_loaded(key));
        let from = (self.now as u64 % copies.len().max(1) as u64) as usize;
        for key in copies.iter().cycle().skip(from).take(copies.len().min(COPIES_CHECKED)) {
            // One that cannot be read now is asked about another time.
            let Ok(Some(text)) = self.store.load(key) else { continue };
            let seq = serde_json::from_str::<Stored>(&text).map_or(0, |s| s.seq);
            self.outputs.push(Output::Subscribe { object: key.clone(), seq });
        }
    }

    /// Another person signed in on this device: the stored copies of what the last one could
    /// read go, also those that are not loaded.
    pub(crate) fn clear_copies(&mut self) {
        let program = self.program.clone();
        for (class, def) in program.objects.iter().enumerate() {
            if !self.is_remote_class(class as u16) {
                continue;
            }
            for key in self.store.keys(&format!("{}/", def.name)).unwrap_or_default() {
                if !self.is_loaded(&key) && self.store.remove(&key).is_err() {
                    self.outputs.push(Output::Error { message: format!("a {} copy of the last user could not be deleted", def.name), trace: Vec::new() });
                }
            }
        }
    }

    /// Asks again for everything on this device's screens: the host starts its stream over
    /// when someone signs in.
    pub(crate) fn follow_replicas(&mut self) {
        self.topic_streams.clear();
        self.ran_code = true;
        for i in self.instances.values().filter(|i| i.remote) {
            self.outputs.push(Output::Subscribe { object: i.handle.key(), seq: i.seq });
        }
    }

    /// Loads instances that have timers: every stored instance of a type with `@every`
    /// methods, and every instance with pending alarms.
    pub(crate) fn restore(&mut self) -> Result<(), BootError> {
        let boot_err = |e: Exc| BootError { message: e.message(), trace: Vec::new() };
        // Change numbers start from the clock (x1000), so they keep growing even if the stored
        // counter is lost, as long as fewer than 1000 changes happen per millisecond.
        let read = |e: String| BootError { message: format!("could not read the store: {e}"), trace: Vec::new() };
        let stored_seq = self.store.load(CHANGE_SEQ_KEY).map_err(read)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        self.change_seq = stored_seq.max((self.now.max(0.0) as u64).saturating_mul(1000));
        if let Some(text) = self.store.load(OLD_ALARMS_KEY).map_err(read)? {
            // Without it, sleeping objects' alarms would silently never fire.
            let old: Vec<String> = serde_json::from_str(&text).map_err(|e| read(format!("{OLD_ALARMS_KEY} is damaged ({e}); restore it from a backup")))?;
            let mut writes: Vec<_> = old.iter().map(|o| (format!("{ALARM_PREFIX}{o}"), Some("1".to_string()))).collect();
            writes.push((OLD_ALARMS_KEY.into(), None));
            if let Err(e) = self.store.commit(&writes) {
                if self.server {
                    return Err(read(e));
                }
                // A device with a full store must start all the same: the list stays for the
                // next start.
                self.outputs.push(Output::Error { message: format!("could not save the list of alarms: {e}"), trace: Vec::new() });
                self.alarm_index.extend(old);
            }
        }
        let listed = self.store.keys(ALARM_PREFIX).map_err(read)?;
        self.alarm_index.extend(listed.iter().filter_map(|k| k.strip_prefix(ALARM_PREFIX).map(str::to_string)));
        let mut keys: Vec<String> = self.alarm_index.iter().cloned().collect();
        let program = self.program.clone();
        for def in program.objects.iter().filter(|d| d.methods.values().any(|m| m.every.is_some())) {
            keys.extend(self.store.keys(&format!("{}/", def.name)).map_err(read)?);
        }
        let mut erased = 0;
        for key in keys {
            let Some((class, id)) = key.split_once('/') else { continue };
            if let Some(c) = program.object(class) {
                if let Err(e) = self.instance(c, id) {
                    // One erased person's record, back from a backup, must not stop the server.
                    if !self.store.is_erased(&key).map_err(read)? {
                        return Err(boot_err(e));
                    }
                    erased += 1;
                }
            }
        }
        if erased > 0 {
            self.outputs.push(Output::Error { message: format!("the keys of {erased} stored objects with timers were destroyed, as erasing a person does: they cannot be read and their timers do not run; if nobody was erased, restore the folder of keys"), trace: Vec::new() });
        }
        #[cfg(feature = "server")]
        if self.server {
            let damaged = |key: &str, e: serde_json::Error| read(format!("{key} is damaged ({e}); restore it from a backup"));
            if let Some(text) = self.store.load(OLD_MESSAGES_KEY).map_err(read)? {
                let old: Vec<DurableMessage> = serde_json::from_str(&text).map_err(|e| damaged(OLD_MESSAGES_KEY, e))?;
                let mut writes: Vec<_> = old.iter().map(|m| (message_key(m.id), Some(serde_json::to_string(m).expect("messages serialize")))).collect();
                writes.push((OLD_MESSAGES_KEY.into(), None));
                self.store.commit(&writes).map_err(read)?;
            }
            for key in self.store.keys(MESSAGE_PREFIX).map_err(read)? {
                let Some(text) = self.store.load(&key).map_err(read)? else { continue };
                self.messages.push(serde_json::from_str(&text).map_err(|e| damaged(&key, e))?);
            }
            // In the order they were sent.
            self.messages.sort_by_key(|m| m.id);
            self.restore_failed().map_err(read)?;
            self.next_message_id = self.messages.last().map(|m| m.id).max(self.failed.keys().next_back().copied()).unwrap_or(0);
            if !self.messages.is_empty() {
                self.push_timer(self.now, TimerKind::Message);
            }
        }
        Ok(())
    }
}
