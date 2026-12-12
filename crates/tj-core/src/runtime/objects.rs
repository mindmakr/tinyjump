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

const ALARM_INDEX_KEY: &str = "tj:alarms";
/// The last change number handed out, so numbers keep growing across restarts.
const CHANGE_SEQ_KEY: &str = "tj:seq";
#[cfg(feature = "server")]
pub(crate) const MESSAGES_KEY: &str = "tj:messages";
#[cfg(feature = "server")]
const MAX_PENDING_MESSAGES: usize = 10_000;
#[cfg(feature = "server")]
const MESSAGE_BATCH_LIMIT: usize = 64;
const MAX_ID_LEN: usize = 128;
/// How many objects a class stream starts with, newest changes first.
pub(crate) const CLASS_STREAM_CAP: usize = 1000;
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
    /// The disk may hold what it changed already, so it is not stored: a restart must not
    /// deliver it a second time.
    #[serde(skip)]
    unsure: bool,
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
            self.mend();
            let (touched, unsure) = (&self.touched, &self.unsure);
            self.instances.retain(|key, i| i.remote || !i.alarms.is_empty() || Rc::strong_count(&i.handle) > 1 || touched.contains(key) || unsure.contains_key(key) || !unshared(&Value::Rec(i.state.clone().into()), 2));
            if self.instances.len() >= self.max_objects {
                self.unload_after = self.now + 1000.0;
            }
        }
        self.instances.len() < self.max_objects
    }

    /// After a failed save: whether the disk still holds what memory does (`saved`).
    #[cfg(feature = "server")]
    fn check_disk(&mut self, key: &(u16, Rc<str>)) {
        let Some(inst) = self.instances.get(key) else { return };
        if self.store.load(&inst.handle.key()).is_ok_and(|text| text.unwrap_or_default() == inst.saved) {
            self.unsure.remove(key);
            return;
        }
        // What an erasure may have blanked stays so: the erasure is tried again by itself.
        let mend = !self.erasing && self.unsure.get(key).map_or(true, |m| *m);
        self.unsure.insert(key.clone(), mend);
        if mend && !std::mem::replace(&mut self.mending, true) {
            self.push_timer(self.now, TimerKind::Mend);
        }
    }

    /// Writes what memory holds over records that a failed save left different, so a refused
    /// change does not come back after a restart. Whether none is left to write.
    #[cfg(feature = "server")]
    pub(crate) fn mend(&mut self) -> bool {
        let mut all = true;
        for key in self.unsure.iter().filter(|(_, mend)| **mend).map(|(key, _)| key.clone()).collect::<Vec<_>>() {
            let Some(inst) = self.instances.get(&key) else { continue };
            let object = inst.handle.key();
            let done = if inst.saved.is_empty() { self.store.remove(&object) } else { self.store.save(&object, &inst.saved) };
            if done.is_ok() {
                self.unsure.remove(&key);
            } else {
                all = false;
            }
        }
        all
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
        match self.run_sync(f).map_err(|fail| {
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
    /// that commits atomically with the current turn into `tj:messages` and runs independently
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
            unsure: false,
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

    /// Delivers up to `MESSAGE_BATCH_LIMIT` persisted durable messages, removing each from
    /// `tj:messages` before invoking its target so a target error never rolls back the sender
    /// or causes an infinite retry loop. One whose change could not be saved, or whose target
    /// could not be read, waits (a second, then longer), and later ones to that object behind it.
    #[cfg(feature = "server")]
    pub(crate) fn deliver_pending_messages(&mut self) {
        self.mend();
        for _ in 0..self.messages.len().min(MESSAGE_BATCH_LIMIT) {
            let Some(at) = self.next_message() else { break };
            let Some(msg) = self.messages.remove(at) else { break };
            if let Err(e) = self.save_messages() {
                self.messages.insert(at, msg);
                self.outputs.push(Output::Error { message: format!("could not save durable messages: {e}"), trace: Vec::new() });
                self.push_timer(self.now + 1000.0, TimerKind::Message);
                return;
            }
            let target = match msg.to.split_once('/').and_then(|(c, id)| Some((self.program.object(c)?, id))).map(|(c, id)| self.instance(c, id)) {
                Some(Ok(t)) => t,
                // The store failed to read it: nothing ran yet.
                Some(Err(e)) if e.status() == Some(503) => {
                    self.outputs.push(Output::Error { message: e.message(), trace: Vec::new() });
                    self.deliver_again(Some(Box::new(msg)));
                    continue;
                }
                e => {
                    let e = e.and_then(Result::err).map_or_else(|| "no such object type".into(), |e| e.message());
                    self.outputs.push(Output::Error { message: format!("could not deliver message to {}: {e}", msg.to), trace: Vec::new() });
                    continue;
                }
            };
            if self.is_remote(&target) || !self.program.objects[target.class as usize].server {
                self.outputs.push(Output::Error {
                    message: format!("could not deliver message to {}: target is not a local @server object", msg.to),
                    trace: Vec::new(),
                });
                continue;
            }
            match self.method(target.class, &msg.method) {
                Ok((_, private)) if private && msg.from != msg.to => {
                    self.outputs.push(Output::Error {
                        message: format!("could not deliver message to {}.{}: method is private", msg.to, msg.method),
                        trace: Vec::new(),
                    });
                    continue;
                }
                Err(e) => {
                    self.outputs.push(Output::Error {
                        message: format!("could not deliver message to {}.{}: {}", msg.to, msg.method, e.message()),
                        trace: Vec::new(),
                    });
                    continue;
                }
                Ok(_) => {}
            }
            let args = msg.args.iter().map(Value::from_json).collect();
            let who = msg.caller.as_ref().map_or(Who::System, |c| Who::from_caller(c, self.server));
            match self.method_fiber(target, &msg.method, args, false) {
                Ok(mut f) => {
                    f.message = Some(Box::new(msg));
                    self.start(f, None, Entry { who, chain: 0, by: By::Message, call_id: None });
                }
                Err(e) => self.outputs.push(Output::Error { message: e.message(), trace: Vec::new() }),
            }
        }
        if self.next_message().is_some() {
            self.push_timer(self.now, TimerKind::Message);
        }
    }

    /// The first message that may go now: not one that waits after a failed save, nor a later
    /// one to the same object.
    #[cfg(feature = "server")]
    fn next_message(&self) -> Option<usize> {
        let mut held = std::collections::HashSet::new();
        self.messages.iter().position(|m| {
            let wait = m.after > self.now || held.contains(&m.to);
            if wait {
                held.insert(&m.to);
            }
            !wait
        })
    }

    #[cfg(feature = "server")]
    pub(crate) fn save_messages(&mut self) -> Result<(), String> {
        let stored: Vec<&DurableMessage> = self.messages.iter().filter(|m| !m.unsure).collect();
        let text = serde_json::to_string(&stored).expect("messages serialize");
        self.store.save(MESSAGES_KEY, &text)
    }

    /// Puts back, in its place, a message that changed nothing as the store failed.
    #[cfg(feature = "server")]
    pub(crate) fn deliver_again(&mut self, message: Option<Box<DurableMessage>>) {
        let Some(mut m) = message else { return };
        m.waited = (m.waited * 2.0).clamp(1000.0, 60_000.0);
        m.after = self.now + m.waited;
        m.unsure = !self.unsure.is_empty();
        self.push_timer(m.after, TimerKind::Message);
        let at = self.messages.iter().position(|other| other.id > m.id).unwrap_or(self.messages.len());
        self.messages.insert(at, *m);
        // If this fails too, it is delivered again while the server runs.
        let _ = self.save_messages();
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

    /// For a server resuming a client's stream: the current state of each of `objects` that
    /// changed after change number `since`, oldest change first. Unknown objects are skipped.
    pub fn changed_since(&mut self, objects: &[String], since: u64) -> Vec<Output> {
        let mut out = Vec::new();
        // A class/topic stream (`Slot/*` or `Room/studio:*`) starts with matching objects that
        // changed: the most recent CLASS_STREAM_CAP of them, so a client resuming never misses a change.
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
            if seq > since {
                let state = if self.is_gone(&o) { Ok(Json::Null) } else { self.object_state(&o) };
                if let Ok(state) = state {
                    out.push((seq, Output::Changed { object: o.key(), state, seq }));
                }
            }
        }
        out.sort_by_key(|(seq, _)| *seq);
        // Over the cap: drop the oldest changes of class streams, never a listed object.
        let in_class = |o: &Output| matches!(o, Output::Changed { object, .. } if streamed.iter().any(|p| object.starts_with(p.as_str())));
        let mut extra = out.iter().filter(|(_, o)| in_class(o)).count().saturating_sub(CLASS_STREAM_CAP);
        out.retain(|(_, o)| {
            let drop = extra > 0 && in_class(o);
            extra -= usize::from(drop);
            !drop
        });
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
        let mut touched = std::mem::take(&mut self.touched);
        let consumed = std::mem::take(&mut self.consumed_alarms);
        let mut index_changed = false;
        let mut seq_changed = false;
        let mut failed = false;
        #[cfg(feature = "server")]
        let multi = touched.len() > 1 || !self.staged_messages.is_empty();
        #[cfg(feature = "server")]
        let mut saved_before = Vec::new();
        // Deleted objects whose blank can go too, once the whole turn is saved.
        #[cfg(feature = "server")]
        let mut forget: Vec<(u16, Rc<str>)> = Vec::new();
        // An object that now has alarms goes into the alarm index before it is saved, so a
        // restart always finds it. If the index cannot be saved, nothing is.
        let joining: Vec<String> = touched.iter().filter_map(|k| self.instances.get(k)).filter(|i| !i.alarms.is_empty()).map(|i| i.handle.key()).filter(|o| !self.alarm_index.contains(o)).collect();
        if !joining.is_empty() {
            self.alarm_index.extend(joining.iter().cloned());
            let text = serde_json::to_string(&self.alarm_index).expect("strings serialize");
            if let Err(e) = self.store.save(ALARM_INDEX_KEY, &text) {
                for o in &joining {
                    self.alarm_index.remove(o);
                }
                self.outputs.push(Output::Error { message: format!("could not save the alarm index: {e}"), trace: Vec::new() });
                for key in std::mem::take(&mut touched) {
                    self.revert(&key, &consumed, true);
                }
                failed = true;
            }
        }
        for key in touched {
            // Deleted or erased, and still blank: sent as `null`. Written to since: alive.
            let gone = match self.instances.get(&key).filter(|i| i.cleared).map(|i| i.handle.clone()) {
                Some(o) => self.is_gone(&o),
                None => false,
            };
            let Some(inst) = self.instances.get(&key) else { continue };
            let object = inst.handle.key();
            let state = match Value::Rec(inst.state.clone().into()).to_json() {
                Ok(Json::Object(m)) => m,
                Ok(_) => unreachable!("state is a record"),
                Err(e) => {
                    self.outputs.push(Output::Error { message: format!("{object}: object state must be data ({e})"), trace: Vec::new() });
                    continue;
                }
            };
            let has_alarms = !inst.alarms.is_empty();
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
            #[cfg(feature = "server")]
            let prev_saved = multi.then(|| (inst.saved.clone(), inst.seq));
            // Alarms and call records are bookkeeping; only a new state is a change to share.
            if state_changed && !remote {
                // A new state of an object this runtime owns gets the next change number.
                self.change_seq += 1;
                seq_changed = true;
                record.seq = self.change_seq;
                if !gone {
                    record.changed = self.now;
                    if record.created <= 0.0 {
                        record.created = self.now;
                    }
                }
                text = serde_json::to_string(&record).expect("JSON values serialize");
            }
            if let Err(e) = self.store.save(&object, &text) {
                // The change did not happen: back to the last saved record, and the turn's
                // answers become errors below, so nobody is told it worked.
                self.outputs.push(Output::Error { message: format!("{object}: could not save: {e}"), trace: Vec::new() });
                self.revert(&key, &consumed, true);
                #[cfg(feature = "server")]
                self.check_disk(&key);
                failed = true;
                continue;
            }
            #[cfg(feature = "server")]
            {
                self.unsure.remove(&key);
                if gone && !remote && record.calls.is_empty() && self.forgets_deleted(key.0) {
                    forget.push(key.clone());
                }
            }
            if let Some(inst) = self.instances.get_mut(&key) {
                inst.saved = text;
                inst.seq = record.seq;
                inst.state_text = state_text;
                inst.changed = record.changed;
                inst.created = record.created;
                inst.cleared = false;
            }
            #[cfg(feature = "server")]
            if let Some((prev, prev_seq)) = prev_saved {
                saved_before.push((key, object.clone(), prev, prev_seq));
            }
            // Objects joined the index above; leaving it can wait, as a stale entry only loads
            // an object without alarms at boot.
            index_changed |= !has_alarms && self.alarm_index.remove(&object);
            if state_changed && (!remote || !self.server) {
                let state = if gone { Json::Null } else { Json::Object(record.state) };
                self.outputs.push(Output::Changed { object, state, seq: record.seq });
            }
        }
        #[cfg(feature = "server")]
        if !self.staged_messages.is_empty() {
            if failed {
                self.staged_messages.clear();
            } else {
                let staged = std::mem::take(&mut self.staged_messages);
                let prev_len = self.messages.len();
                self.messages.extend(staged);
                if let Err(e) = self.save_messages() {
                    self.messages.truncate(prev_len);
                    // A save can fail with the file in place: not to be sent after a restart.
                    let _ = self.save_messages();
                    self.outputs.push(Output::Error { message: format!("could not save durable messages: {e}"), trace: Vec::new() });
                    failed = true;
                } else {
                    self.push_timer(self.now, TimerKind::Message);
                }
            }
        }
        if failed {
            // What an erasure did save stays erased; trying it again does the rest.
            #[cfg(feature = "server")]
            let erasing = self.erasing;
            #[cfg(not(feature = "server"))]
            let erasing = false;
            #[cfg(feature = "server")]
            if !erasing {
                for (prev_key, prev_obj, prev_saved, prev_seq) in saved_before.into_iter().rev() {
                    if prev_saved.is_empty() {
                        let _ = self.store.remove(&prev_obj);
                    } else {
                        let _ = self.store.save(&prev_obj, &prev_saved);
                    }
                    if let Some(inst) = self.instances.get_mut(&prev_key) {
                        inst.saved = prev_saved;
                        inst.seq = prev_seq;
                    }
                    self.revert(&prev_key, &consumed, true);
                    self.check_disk(&prev_key);
                    if self.instances.get(&prev_key).is_some_and(|i| !i.alarms.is_empty()) {
                        index_changed |= self.alarm_index.insert(prev_obj);
                    }
                }
            }
            let mut i = 0;
            self.outputs.retain(|o| {
                let keep = i < mark || erasing || !matches!(o, Output::Changed { .. } | Output::Emit { .. } | Output::Effect { .. });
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
        #[cfg(feature = "server")]
        for key in forget.into_iter().filter(|_| !failed) {
            if let Some(inst) = self.instances.get_mut(&key) {
                // If it cannot be removed, the blank stays.
                if self.store.remove(&inst.handle.key()).is_ok() {
                    inst.saved = String::new();
                }
            }
        }
        if seq_changed {
            if let Err(e) = self.store.save(CHANGE_SEQ_KEY, &self.change_seq.to_string()) {
                self.outputs.push(Output::Error { message: format!("could not save the change number: {e}"), trace: Vec::new() });
            }
        }
        if index_changed {
            let text = serde_json::to_string(&self.alarm_index).expect("strings serialize");
            if let Err(e) = self.store.save(ALARM_INDEX_KEY, &text) {
                self.outputs.push(Output::Error { message: format!("could not save the alarm index: {e}"), trace: Vec::new() });
            }
        }
        !failed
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

    /// Loads instances that have timers: every stored instance of a type with `@every`
    /// methods, and every instance with pending alarms.
    pub(crate) fn restore(&mut self) -> Result<(), BootError> {
        let boot_err = |e: Exc| BootError { message: e.message(), trace: Vec::new() };
        // Change numbers start from the clock (x1000), so they keep growing even if the stored
        // counter is lost, as long as fewer than 1000 changes happen per millisecond.
        let read = |e: String| BootError { message: format!("could not read the store: {e}"), trace: Vec::new() };
        let stored_seq = self.store.load(CHANGE_SEQ_KEY).map_err(read)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        self.change_seq = stored_seq.max((self.now.max(0.0) as u64).saturating_mul(1000));
        if let Some(text) = self.store.load(ALARM_INDEX_KEY).map_err(read)? {
            // Without it, sleeping objects' alarms would silently never fire.
            self.alarm_index = serde_json::from_str(&text).map_err(|e| read(format!("{ALARM_INDEX_KEY} is damaged ({e}); restore it from a backup")))?;
        }
        let mut keys: Vec<String> = self.alarm_index.iter().cloned().collect();
        let program = self.program.clone();
        for def in program.objects.iter().filter(|d| d.methods.values().any(|m| m.every.is_some())) {
            keys.extend(self.store.keys(&format!("{}/", def.name)).map_err(read)?);
        }
        for key in keys {
            let Some((class, id)) = key.split_once('/') else { continue };
            if let Some(c) = program.object(class) {
                self.instance(c, id).map_err(boot_err)?;
            }
        }
        #[cfg(feature = "server")]
        if self.server {
            if let Some(text) = self.store.load(MESSAGES_KEY).map_err(read)? {
                self.messages = serde_json::from_str(&text)
                    .map_err(|e| read(format!("{MESSAGES_KEY} is damaged ({e}); restore it from a backup")))?;
                if let Some(max_id) = self.messages.iter().map(|m| m.id).max() {
                    self.next_message_id = self.next_message_id.max(max_id);
                }
                if !self.messages.is_empty() {
                    self.push_timer(self.now, TimerKind::Message);
                }
            }
        }
        Ok(())
    }
}
