//! Durable messages whose method failed (docs/host-protocol.md, "Failed messages"). A failure
//! would repeat if the message were delivered again at once, so it leaves the queue, in the
//! same save, for a list. Someone fixes the cause and sends it again, or drops it.
//!
//! The list is bounded: `MAX_PER_METHOD` of each method, so one method that always fails
//! cannot push out the others, and `KEPT_MS`. What leaves it unsent is named in the log.

use super::objects::{DurableMessage, MAX_PENDING_MESSAGES};
use super::protocol::Caller;
use super::{Runtime, TimerKind};
use crate::vm::interp::Fiber;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};

const PREFIX: &str = "tj:failed/";
const MAX_PER_METHOD: usize = 1000;
const KEPT_MS: f64 = 30.0 * 86_400_000.0;
const MAX_ERROR_CHARS: usize = 300;
/// How many `failed_messages` describes; it counts the rest.
const LISTED: usize = 200;
/// Sending many again leaves the rest of the queue to what the app sends meanwhile.
const MAX_SENT_AGAIN: usize = MAX_PENDING_MESSAGES / 2;

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct FailedMessage {
    pub(super) message: DurableMessage,
    error: String,
    at: f64,
    /// It failed after an `await`: what its method saved before that stays.
    #[serde(default)]
    partly: bool,
}

impl FailedMessage {
    /// `Job.answered`: what it would run.
    fn method(&self) -> String {
        format!("{}.{}", self.message.to.split('/').next().unwrap_or_default(), self.message.method)
    }
}

fn key(id: u64) -> String {
    format!("{PREFIX}{id}")
}

/// Where one that cannot be read is stored: under its id or, when an encrypted store cannot
/// tell that, under a name the store gave.
fn unread_key(id: &str) -> String {
    if id.parse::<u64>().is_ok() { format!("{PREFIX}{id}") } else { id.to_string() }
}

/// Whether `v` holds the person's id, or the key of an object that has it, anywhere.
pub(super) fn names(v: &Json, person: &str) -> bool {
    let is = |s: &str| s == person || s.split_once('/').is_some_and(|(_, id)| id == person);
    match v {
        Json::String(s) => is(s),
        Json::Array(a) => a.iter().any(|v| names(v, person)),
        Json::Object(m) => m.iter().any(|(k, v)| is(k) || names(v, person)),
        _ => false,
    }
}

impl Runtime {
    /// The message `f` answers has failed: the next commit lists it.
    pub(crate) fn message_failed(&mut self, f: &Fiber, error: &str) {
        if let Some(m) = &f.sent {
            self.list_failed(m, error, f.message.is_none());
        }
    }

    pub(crate) fn list_failed(&mut self, m: &DurableMessage, error: &str, partly: bool) {
        self.failing.push(FailedMessage { message: m.clone(), error: error.chars().take(MAX_ERROR_CHARS).collect(), at: self.now, partly });
    }

    /// What the call for a message did could not be saved. It is delivered again, unless an
    /// earlier part of it was saved: that would repeat, so it is listed instead.
    pub(crate) fn message_not_saved(&mut self, f: &Fiber) {
        if f.message.is_some() {
            self.deliver_again(f.message);
        } else {
            self.message_failed(f, "the server could not save what it changed");
        }
    }

    /// Adds to a commit what it changes in the list: `failing` joins it, and `unlisted`
    /// leaves it, as does the oldest of a method that has too many. Returns those that leave.
    pub(crate) fn failed_writes(&mut self, failing: &[FailedMessage], writes: &mut Vec<(String, Option<String>)>) -> Vec<u64> {
        let mut leave = std::mem::take(&mut self.unlisted);
        let mut methods: Vec<String> = failing.iter().map(FailedMessage::method).collect();
        methods.sort();
        methods.dedup();
        for method in methods {
            let again = |id: &u64| failing.iter().any(|f| f.message.id == *id);
            let listed: Vec<u64> = self.failed.iter().filter(|(id, f)| !leave.contains(id) && !again(id) && f.method() == method).map(|(id, _)| *id).collect();
            let joining = failing.iter().filter(|f| f.method() == method).count();
            let over = (listed.len() + joining).saturating_sub(MAX_PER_METHOD).min(listed.len());
            if over > 0 {
                self.log("error", format!("{MAX_PER_METHOD} failed messages to {method} are waiting to be sent again; the oldest {over} are dropped"));
                leave.extend(&listed[..over]);
            }
        }
        writes.extend(leave.iter().map(|id| (key(*id), None)));
        writes.extend(failing.iter().map(|f| (key(f.message.id), Some(serde_json::to_string(f).expect("messages serialize")))));
        leave
    }

    /// The commit with `failed_writes` was saved.
    pub(crate) fn failed_saved(&mut self, failing: Vec<FailedMessage>, left: &[u64]) {
        for id in left {
            self.failed.remove(id);
        }
        for f in failing {
            self.remember_failed(f);
        }
        self.time_failed();
    }

    /// Arguments stay in the store only: many large ones would fill the memory.
    fn remember_failed(&mut self, mut f: FailedMessage) {
        f.message.args = Vec::new();
        self.failed.insert(f.message.id, f);
    }

    /// One timer for the whole list, at the end of the oldest's time.
    fn time_failed(&mut self) {
        let oldest = self.failed.values().map(|f| f.at).reduce(f64::min);
        if let Some(at) = oldest.filter(|_| !self.failed_timed) {
            self.failed_timed = true;
            self.push_timer(at + KEPT_MS, TimerKind::Failed);
        }
    }

    /// Drops those that nobody sent again in time.
    pub(crate) fn expire_failed(&mut self) {
        self.failed_timed = false;
        let old: Vec<u64> = self.failed.iter().filter(|(_, f)| f.at + KEPT_MS <= self.now).map(|(id, _)| *id).collect();
        if old.is_empty() {
            return self.time_failed();
        }
        for id in &old {
            let what = self.failed[id].method();
            self.log("error", format!("failed message {id} to {what} was not sent again in 30 days and is dropped"));
        }
        self.unlisted.extend(old);
        if self.flush_from(self.outputs.len()) {
            self.time_failed();
        } else {
            self.failed_timed = true;
            self.push_timer(self.now + 60_000.0, TimerKind::Failed);
        }
        self.store.scrub();
    }

    /// At boot. One that cannot be read is reported and left alone: it must not stop the server.
    pub(crate) fn restore_failed(&mut self) -> Result<(), String> {
        for key in self.store.keys_and_damaged(PREFIX)? {
            match self.read_failed(&key) {
                Ok(Some(f)) => self.remember_failed(f),
                Ok(None) => {}
                Err(e) => self.unread_failed(key, &e),
            }
        }
        self.time_failed();
        Ok(())
    }

    fn read_failed(&mut self, key: &str) -> Result<Option<FailedMessage>, String> {
        let text = self.store.load(key)?;
        text.map(|t| serde_json::from_str(&t).map_err(|e| e.to_string())).transpose()
    }

    fn unread_failed(&mut self, key: String, e: &str) {
        let id = key.strip_prefix(PREFIX).unwrap_or(&key).to_string();
        self.log("error", format!("failed message {id} cannot be read, so it cannot be sent again: {e}; restore it from a backup, or drop it (tj messages drop {id})"));
        self.unread.insert(id);
    }

    /// The listed messages with their arguments. One that cannot be read (any more) moves to
    /// `unread`, and one there that can be read again moves back.
    fn read_all_failed(&mut self) -> Vec<FailedMessage> {
        for id in std::mem::take(&mut self.unread) {
            match self.read_failed(&unread_key(&id)) {
                Ok(Some(f)) => self.remember_failed(f),
                Ok(None) => {}
                Err(_) => _ = self.unread.insert(id),
            }
        }
        self.time_failed();
        let ids: Vec<u64> = self.failed.keys().copied().collect();
        ids.into_iter().filter_map(|id| self.load_failed(id).ok()).collect()
    }

    fn load_failed(&mut self, id: u64) -> Result<FailedMessage, String> {
        let read = self.read_failed(&key(id)).and_then(|f| f.ok_or_else(|| "its record is gone".into()));
        if let Err(e) = &read {
            self.failed.remove(&id);
            self.unread_failed(key(id), e);
        }
        read
    }

    /// `{ total, messages: [{ id, from, to, method, caller, error, at, partly }], unreadable: [id] }`,
    /// the latest first. Without the arguments, which can hold what people wrote.
    pub fn failed_messages(&self) -> Json {
        let messages: Vec<Json> = self
            .failed
            .iter()
            .rev()
            .take(LISTED)
            .map(|(id, f)| {
                let caller = match &f.message.caller {
                    Some(Caller::Remote { id, .. }) => Json::from(id.as_str()),
                    _ => Json::Null,
                };
                // Ids are text, as JavaScript would round larger ones.
                json!({ "id": id.to_string(), "from": f.message.from, "to": f.message.to, "method": f.message.method, "caller": caller, "error": f.error, "at": f.at, "partly": f.partly })
            })
            .collect();
        json!({ "total": self.failed.len(), "messages": messages, "unreadable": self.unread })
    }

    /// For statistics: how many wait to be delivered, and how many failed, per method.
    pub(crate) fn messages_json(&self) -> Json {
        let mut failed: Map<String, Json> = Map::new();
        for f in self.failed.values() {
            let n = failed.entry(f.method()).or_insert(json!(0));
            *n = json!(n.as_u64().unwrap_or(0) + 1);
        }
        json!({ "waiting": self.messages.len(), "failed": failed })
    }

    /// The failed messages `which` names: an id, a method (`Job.answered`) or `all`.
    fn failed_named(&self, which: &str) -> Result<Vec<u64>, (u16, String)> {
        let ids: Vec<u64> = self.failed.iter().filter(|(id, f)| which == "all" || id.to_string() == which || f.method() == which).map(|(id, _)| *id).collect();
        if ids.is_empty() {
            return Err((404, format!("no failed message matches {which:?}: give an id, a method such as Job.answered, or all")));
        }
        Ok(ids)
    }

    /// Puts failed messages (see `failed_named`) back in the queue, oldest first, as they were:
    /// same id, arguments and caller. They are delivered from the next input on. Returns how
    /// many: at most as many as leave half of the queue free, and none that cannot be read.
    pub fn send_failed(&mut self, which: &str) -> Result<usize, (u16, String)> {
        let mut ids = self.failed_named(which)?;
        ids.truncate(MAX_SENT_AGAIN.saturating_sub(self.messages.len()));
        if ids.is_empty() {
            return Err((503, "too many messages are waiting to be delivered; try again shortly".into()));
        }
        let mut messages = Vec::new();
        let mut unread = None;
        for id in ids {
            match self.load_failed(id) {
                Ok(f) => messages.push(f.message),
                Err(e) => unread = Some((503, format!("failed message {id} cannot be read: {e}"))),
            }
        }
        if let Some(e) = unread.filter(|_| messages.is_empty()) {
            return Err(e);
        }
        let sent = messages.len();
        self.unlisted.extend(messages.iter().map(|m| m.id));
        self.staged_messages.extend(messages);
        self.save_list()?;
        Ok(sent)
    }

    /// Gives up on failed messages (see `failed_named`), those that cannot be read too.
    /// Returns how many.
    pub fn drop_failed(&mut self, which: &str) -> Result<usize, (u16, String)> {
        let unread: Vec<String> = self.unread.iter().filter(|id| which == "all" || *id == which).cloned().collect();
        let ids = match self.failed_named(which) {
            Err(_) if !unread.is_empty() => Vec::new(),
            ids => ids?,
        };
        for id in &unread {
            self.store.remove(&unread_key(id)).map_err(|e| (503, format!("failed message {id} could not be dropped: {e}; try again")))?;
            self.unread.remove(id);
        }
        self.unlisted.extend(&ids);
        self.save_list()?;
        self.store.scrub();
        Ok(ids.len() + unread.len())
    }

    fn save_list(&mut self) -> Result<(), (u16, String)> {
        if self.flush_from(self.outputs.len()) { Ok(()) } else { Err((503, "the change could not be saved; try again".into())) }
    }

    /// Erasing a person: drops the messages that are `theirs`, the failed ones and those on
    /// their way. One being carried out is not listed later.
    pub(crate) fn drop_messages(&mut self, theirs: impl Fn(&DurableMessage) -> bool) {
        self.staged_messages.retain(|m| !theirs(m));
        self.done_messages.extend(self.messages.iter().filter(|m| theirs(m)).map(|m| m.id));
        self.failing.retain(|f| !theirs(&f.message));
        let failed = self.read_all_failed();
        self.unlisted.extend(failed.iter().filter(|f| theirs(&f.message)).map(|f| f.message.id));
        let waiting = self.waiting.values_mut().map(|(f, _)| f);
        for f in waiting.chain(super::exclusive::waiting_fibers(&mut self.locks, &mut self.ready)) {
            if f.sent.as_ref().is_some_and(|m| theirs(m)) {
                f.sent = None;
            }
        }
    }

    /// Takes `person` out of the errors of the messages that stay: a method can throw anything.
    pub(crate) fn clear_errors_naming(&mut self, person: &str) {
        let clear = |f: &mut FailedMessage| f.error = "(it named a person who was erased)".into();
        self.failing.iter_mut().filter(|f| f.error.contains(person)).for_each(clear);
        let ids: Vec<u64> = self.failed.iter().filter(|(id, f)| f.error.contains(person) && !self.unlisted.contains(id)).map(|(id, _)| *id).collect();
        for id in ids {
            if let Ok(mut f) = self.load_failed(id) {
                clear(&mut f);
                self.failing.push(f);
            }
        }
    }

    /// Why an erasure cannot be called complete: a message that cannot be read may name anyone.
    pub(crate) fn unread_error(&self) -> Option<String> {
        let ids: Vec<&str> = self.unread.iter().map(String::as_str).collect();
        (!ids.is_empty()).then(|| format!("the erasure was done, but failed messages that cannot be read may name the person: {}; restore them from a backup or drop them (tj messages drop <id>), then erase again", ids.join(", ")))
    }

    /// The failed messages that name `person` or are from them, for an export, and which ones
    /// cannot be read.
    pub(crate) fn failed_about(&mut self, person: &str, out: &mut Map<String, Json>) {
        for f in self.read_all_failed() {
            let by = matches!(&f.message.caller, Some(Caller::Remote { id, .. }) if id == person);
            if by || names(&json!([f.message.from, f.message.to, f.message.args]), person) || f.error.contains(person) {
                out.insert(key(f.message.id), json!({ "from": f.message.from, "to": f.message.to, "method": f.message.method, "args": f.message.args, "error": f.error, "at": f.at }));
            }
        }
        for id in &self.unread {
            out.insert(unread_key(id), json!({ "unreadable": true }));
        }
    }

    /// A new version of the app takes over from `old`, whose calls end here. A message whose
    /// method had saved a part is listed; one that had saved nothing is still in the store,
    /// and is delivered again.
    pub fn take_over(&mut self, old: &mut Runtime) {
        let waiting = old.waiting.values_mut().map(|(f, _)| f);
        let cut: Vec<_> = waiting.chain(super::exclusive::waiting_fibers(&mut old.locks, &mut old.ready)).filter_map(|f| f.sent.take()).collect();
        for m in cut {
            if !self.messages.iter().any(|w| w.id == m.id) && !self.failed.contains_key(&m.id) {
                self.list_failed(&m, "the app was updated while this was running", true);
            }
        }
        if !self.failing.is_empty() {
            self.flush_from(self.outputs.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::runtime::protocol::{Caller, Input};
    use crate::{compile, MemStore, Options, Runtime};

    #[test]
    fn the_list_has_one_timer_however_many_fail() {
        let src = r#"@server @read("anyone") object D { @allow("anyone") go() { this.deliver(D.get("t"), "run") }  run() { throw new Error("bug") } }"#;
        let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
        let before = rt.timers.len();
        for i in 1..=50 {
            rt.handle(i as f64 * 10.0, Input::Call { object: "D/a".into(), method: "go".into(), args: vec![], reply: Some(1), call: None, caller: Some(Caller::trusted()) });
            rt.handle(i as f64 * 10.0 + 1.0, Input::Tick);
        }
        assert_eq!((rt.failed.len(), rt.timers.len()), (50, before + 1));
        rt.drop_failed("all").unwrap();
        // The next that fails still goes in its time, though the timer was for an earlier one.
        rt.handle(1e6, Input::Call { object: "D/a".into(), method: "go".into(), args: vec![], reply: Some(1), call: None, caller: Some(Caller::trusted()) });
        rt.handle(1e6 + 1.0, Input::Tick);
        rt.handle(super::KEPT_MS + 1000.0, Input::Tick);
        assert_eq!((rt.failed.len(), rt.timers.len()), (1, before + 1));
        rt.handle(super::KEPT_MS + 1e6 + 1000.0, Input::Tick);
        assert_eq!((rt.failed.len(), rt.timers.len()), (0, before));
    }
}
