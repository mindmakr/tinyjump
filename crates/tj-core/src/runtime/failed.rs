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

/// Whether `v` holds the person's id, or the key of an object that has it, anywhere.
fn names(v: &Json, person: &str) -> bool {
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
            let listed: Vec<u64> = self.failed.iter().filter(|(id, f)| !leave.contains(id) && f.method() == method).map(|(id, _)| *id).collect();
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
    }

    /// Arguments stay in the store only: many large ones would fill the memory.
    fn remember_failed(&mut self, mut f: FailedMessage) {
        f.message.args = Vec::new();
        self.push_timer(f.at + KEPT_MS, TimerKind::Failed);
        self.failed.insert(f.message.id, f);
    }

    /// Drops those that nobody sent again in time.
    pub(crate) fn expire_failed(&mut self) {
        let old: Vec<u64> = self.failed.iter().filter(|(_, f)| f.at + KEPT_MS <= self.now).map(|(id, _)| *id).collect();
        if old.is_empty() {
            return;
        }
        for id in &old {
            let what = self.failed[id].method();
            self.log("error", format!("failed message {id} to {what} was not sent again in 30 days and is dropped"));
        }
        self.unlisted.extend(old);
        if !self.flush_from(self.outputs.len()) {
            self.push_timer(self.now + 60_000.0, TimerKind::Failed);
        }
        self.store.scrub();
    }

    /// At boot. One that cannot be read is reported and left alone: it must not stop the server.
    pub(crate) fn restore_failed(&mut self) -> Result<(), String> {
        for key in self.store.keys(PREFIX)? {
            let read = self.store.load(&key).and_then(|text| text.map(|t| serde_json::from_str(&t).map_err(|e| e.to_string())).transpose());
            match read {
                Ok(Some(f)) => self.remember_failed(f),
                Ok(None) => {}
                Err(e) => self.log("error", format!("{key} cannot be read, so it cannot be sent again: {e}")),
            }
        }
        Ok(())
    }

    fn load_failed(&mut self, id: u64) -> Result<FailedMessage, String> {
        let text = self.store.load(&key(id))?.ok_or("its record is gone")?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }

    /// `{ total, messages: [{ id, from, to, method, caller, error, at, partly }] }`, the latest
    /// first. Without the arguments, which can hold what people wrote.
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
        json!({ "total": self.failed.len(), "messages": messages })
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
    /// many, which is fewer when the queue is full.
    pub fn send_failed(&mut self, which: &str) -> Result<usize, (u16, String)> {
        let mut ids = self.failed_named(which)?;
        ids.truncate(MAX_PENDING_MESSAGES.saturating_sub(self.messages.len()));
        if ids.is_empty() {
            return Err((503, "too many messages are waiting to be delivered; try again shortly".into()));
        }
        let mut messages = Vec::new();
        for id in &ids {
            messages.push(self.load_failed(*id).map_err(|e| (503, format!("failed message {id} cannot be read: {e}")))?.message);
        }
        self.staged_messages.extend(messages);
        self.unlisted.extend(&ids);
        self.save_list()?;
        Ok(ids.len())
    }

    /// Gives up on failed messages (see `failed_named`). Returns how many.
    pub fn drop_failed(&mut self, which: &str) -> Result<usize, (u16, String)> {
        let ids = self.failed_named(which)?;
        self.unlisted.extend(&ids);
        self.save_list()?;
        self.store.scrub();
        Ok(ids.len())
    }

    fn save_list(&mut self) -> Result<(), (u16, String)> {
        if self.flush_from(self.outputs.len()) { Ok(()) } else { Err((503, "the change could not be saved; try again".into())) }
    }

    /// Erasing `person`: drops what `belongs` says is theirs, and what names them in its
    /// arguments, where `tj:ask` puts who answered. One being carried out is not listed later.
    pub(crate) fn drop_failed_of(&mut self, person: &str, belongs: impl Fn(&DurableMessage) -> Option<bool>) -> Result<(), String> {
        let theirs = |m: &DurableMessage| belongs(m).unwrap_or_else(|| m.args.iter().any(|a| names(a, person)));
        self.failing.retain(|f| !theirs(&f.message));
        let ids: Vec<u64> = self.failed.keys().copied().collect();
        for id in ids {
            let mine = match belongs(&self.failed[&id].message) {
                Some(mine) => mine,
                None => theirs(&self.load_failed(id)?.message),
            };
            if mine {
                self.unlisted.push(id);
            }
        }
        let waiting = self.waiting.values_mut().map(|(f, _)| f);
        for f in waiting.chain(super::exclusive::waiting_fibers(&mut self.locks, &mut self.ready)) {
            if f.sent.as_ref().is_some_and(|m| theirs(m)) {
                f.sent = None;
            }
        }
        Ok(())
    }

    /// The failed messages that name `person` or are from them, for an export.
    pub(crate) fn failed_about(&mut self, person: &str, out: &mut Map<String, Json>) -> Result<(), String> {
        let ids: Vec<u64> = self.failed.keys().copied().collect();
        for id in ids {
            let f = self.load_failed(id)?;
            let by = matches!(&f.message.caller, Some(Caller::Remote { id, .. }) if id == person);
            if by || names(&json!([f.message.from, f.message.to, f.message.args]), person) {
                out.insert(key(id), json!({ "from": f.message.from, "to": f.message.to, "method": f.message.method, "args": f.message.args, "at": f.at }));
            }
        }
        Ok(())
    }
}
