//! Access control (docs/access-control.md): who is calling, and the `@read` / `@allow` rules
//! objects declare. Rules are checked before anything is loaded (`"member"` reads the
//! object's list of members, without loading it), and every refusal looks the same, so a
//! caller cannot learn which objects or methods exist.

use super::protocol::Caller;
use super::Runtime;
use crate::vm::value::Value;
use serde_json::Value as Json;
use std::rc::Rc;

/// The words a rule may use besides role names.
pub const RULE_WORDS: &[&str] = &["anyone", "signedIn", "owner", "member", "none"];
/// The rule word for the people an object lists, and the field that lists their ids.
pub const MEMBER: &str = "member";
pub const MEMBERS: &str = "members";

/// Who a running call belongs to; it lives on the call's fiber (see `vm::interp::Fiber`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Who {
    /// Timers, boot and trusted hosts on a server: `{ id: "system", roles: ["system"] }`.
    #[default]
    System,
    /// A device's own user, as the host signed them in (`Input::Identity`): `{ id, roles }`,
    /// or `{ id: "", roles: [] }` before anyone signs in. For showing the right screen only:
    /// the device cannot verify it, so the server checks every call itself.
    Local { id: Rc<str>, roles: Rc<[Rc<str>]> },
    /// A verified (or anonymous, with an empty id) remote caller; the rules apply.
    Remote { id: Rc<str>, roles: Rc<[Rc<str>]> },
}

impl Who {
    /// Whether this is a verified caller the object belongs to. Not the user on their own
    /// device: reads there come from tools (inspectors, agents), which see personal data
    /// masked; the app's own screen reads its objects directly.
    pub fn owns(&self, object_id: &str) -> bool {
        matches!(self, Who::Remote { id, .. } if owns(id, object_id))
    }

    /// A protocol caller, as a server (`trusted` is the server itself) or a device sees it.
    pub fn from_caller(c: &Caller, server: bool) -> Who {
        match c {
            Caller::Trusted(_) if server => Who::System,
            Caller::Trusted(_) => Who::Local { id: Rc::from(""), roles: Rc::from([]) },
            Caller::Remote { id, roles } => Who::Remote { id: Rc::from(id.as_str()), roles: roles.iter().map(|r| Rc::from(r.as_str())).collect() },
        }
    }

    /// The `caller` record app code sees. A fresh record each time, so code cannot change it.
    pub fn record(&self) -> Value {
        let (id, roles): (&str, Vec<Value>) = match self {
            Who::System => ("system", vec![Value::str("system")]),
            Who::Local { id, roles } => (id, roles.iter().map(|r| Value::Str(r.clone())).collect()),
            Who::Remote { id, roles } => (id, roles.iter().map(|r| Value::Str(r.clone())).collect()),
        };
        Value::rec([(Rc::from("id"), Value::str(id)), (Rc::from("roles"), Value::arr(roles))].into_iter().collect())
    }

    /// How an alarm remembers who scheduled it: `None` for the system.
    pub fn to_caller(&self) -> Option<Caller> {
        match self {
            Who::Remote { id, roles } => Some(Caller::Remote { id: id.to_string(), roles: roles.iter().map(|r| r.to_string()).collect() }),
            Who::System | Who::Local { .. } => None,
        }
    }
}

/// The words of an `@read` / `@allow` rule.
pub type Rule = Rc<[Rc<str>]>;

/// Whether the caller with id `caller_id` owns the object with id `object_id`: the object
/// is theirs. Anonymous callers own nothing, even an object with an empty id, and wildcards
/// (`*`, `prefix*`) are never owned.
pub fn owns(caller_id: &str, object_id: &str) -> bool {
    !caller_id.is_empty() && !object_id.contains('*') && caller_id == object_id
}

/// Whether `rule` lets `who` act on the object with id `object_id`, whoever its members are.
fn allows(rule: &[Rc<str>], who: &Who, object_id: &str) -> bool {
    allows_named(rule, who, object_id, "", false)
}

/// Whether `rule` lets in the people the object lists.
pub(crate) fn admits_members(rule: &[Rc<str>]) -> bool {
    rule.iter().any(|w| &**w == MEMBER)
}

/// [`allows`], for a field's rule: `"self"` is the person whose id the field holds (`named`),
/// and `"member"` depends on whether the object lists `who` (`member`).
fn allows_named(rule: &[Rc<str>], who: &Who, object_id: &str, named: &str, member: bool) -> bool {
    let Who::Remote { id, roles } = who else { return true };
    rule.iter().any(|word| match &**word {
        "anyone" => true,
        "signedIn" => !id.is_empty(),
        "owner" => owns(id, object_id),
        "self" => !id.is_empty() && **id == *named,
        MEMBER => member,
        "none" => false,
        role => roles.iter().any(|r| **r == *role),
    })
}

fn describe(rule: &[Rc<str>]) -> String {
    rule.iter().map(|w| if RULE_WORDS.contains(&&**w) { w.to_string() } else { format!("role {w}") }).collect::<Vec<_>>().join(" or ")
}

impl Runtime {
    /// Checks a remote request on `Class/id` (reading it, or calling `method`) before anything
    /// is loaded. `None` if allowed; otherwise the refusal (403), the same for anything that
    /// does not exist, is private or has no rule, or 503 when its members cannot be read.
    /// Explaining runtimes (`tj dev`) add the reason.
    pub(crate) fn refusal(&mut self, key: &str, method: Option<&str>, who: &Who) -> Option<(u16, String)> {
        if !matches!(who, Who::Remote { .. }) {
            return None;
        }
        #[cfg(feature = "server")]
        if self.is_remote_key(key) {
            return Some((403, if self.explain { format!("not allowed: {key} lives on another server") } else { "not allowed".to_string() }));
        }
        let rule = self.rule_for(key, method);
        #[cfg(feature = "server")]
        if matches!(&rule, Ok((rule, id)) if admits_members(rule) && !allows(rule, who, id)) {
            match self.is_member(key, who) {
                Ok(true) => return None,
                Ok(false) => {}
                Err(e) => return Some((503, e)),
            }
        }
        let reason = match rule {
            Ok((rule, id)) if allows(&rule, who, id) => return None,
            Ok((rule, _)) => format!("{key}{} needs {}", method.map(|m| format!(".{m}")).unwrap_or_default(), describe(&rule)),
            Err(why) => why,
        };
        Some((403, if self.explain { format!("not allowed: {reason}") } else { "not allowed".to_string() }))
    }

    /// Whether the object `key` lists `who` in its `members`. One that is not loaded is only
    /// looked up in the store, so asking for many ids fills no memory. Nobody is a member of
    /// an object that does not exist, or of a class stream.
    #[cfg(feature = "server")]
    fn is_member(&mut self, key: &str, who: &Who) -> Result<bool, String> {
        let Who::Remote { id, .. } = who else { return Ok(false) };
        if id.is_empty() || key.contains('*') {
            return Ok(false);
        }
        let loaded = key.split_once('/').and_then(|(class, object)| self.instances.get(&(self.program.object(class)?, Rc::from(object))));
        if let Some(inst) = loaded {
            return Ok(matches!(inst.state.borrow().get(MEMBERS), Some(Value::Arr(l)) if l.borrow().iter().any(|m| matches!(m, Value::Str(m) if m == id))));
        }
        let record = match self.store.load(key) {
            Ok(Some(text)) => match serde_json::from_str::<Json>(&text) {
                Ok(record) => record,
                // Nobody can read it, and only the log says so.
                Err(e) => {
                    if self.damaged.insert(key.to_string()) {
                        self.outputs.push(super::protocol::Output::Error { message: format!("{key} is damaged ({e}); restore it from a backup"), trace: Vec::new() });
                    }
                    return Ok(false);
                }
            },
            Ok(None) => return Ok(false),
            Err(_) if self.store.is_erased(key).unwrap_or(false) => return Ok(false),
            Err(_) => return Err("the store could not be read; try again".into()),
        };
        Ok(lists(&record["state"], id))
    }

    /// The rule that guards reading `key` (no method) or calling its method, and the object id.
    fn rule_for<'k>(&self, key: &'k str, method: Option<&str>) -> Result<(Rule, &'k str), String> {
        let (class, id) = key.split_once('/').ok_or_else(|| format!("{key:?} is not \"Class/id\""))?;
        if id.contains('*') {
            if method.is_some() {
                return Err(format!("cannot call wildcard {key:?}"));
            }
            if Self::stream_prefix(key).is_none() {
                return Err(format!("invalid wildcard {key:?}"));
            }
        }
        let def = self.program.object(class).map(|c| &self.program.objects[c as usize]).ok_or_else(|| format!("no object type {class}"))?;
        let rule = match method {
            None => def.read.clone().ok_or_else(|| format!("{class} has no @read rule"))?,
            Some(m) => match def.methods.get(m) {
                Some(md) if md.private => return Err(format!("{class}.{m} is private")),
                Some(md) => md.allow.clone().ok_or_else(|| format!("{class}.{m} has no @allow rule"))?,
                None => return Err(format!("{class} has no method {m}")),
            },
        };
        Ok((rule, id))
    }

    /// The fields of `state`, an object of class `class` with id `id`, that `who` may not
    /// see, as indexes into the class's guards: those whose rule does not admit a remote
    /// reader, and personal data for tools (anyone else).
    pub(crate) fn hidden(&self, class: u16, id: &str, state: &Json, who: &Who) -> Vec<usize> {
        let guards = self.program.objects[class as usize].guards.iter().enumerate();
        let member = matches!(who, Who::Remote { id, .. } if lists(state, id));
        guards
            .filter(|(_, g)| match who {
                Who::Remote { .. } => !allows_named(&g.rule, who, id, state.get(&*g.field).and_then(Json::as_str).unwrap_or(""), member),
                _ => g.pii || g.names_a_person(),
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// [`Runtime::hidden`] for `object` (`Class/id`) read by `caller` (`None`: a tool, such
    /// as the admin's stream). Empty for anything else, which is shown whole.
    pub fn hidden_from(&self, object: &str, state: &Json, caller: Option<&Caller>) -> Vec<usize> {
        let who = caller.map_or(Who::System, |c| Who::from_caller(c, self.server));
        match object.split_once('/').and_then(|(c, id)| Some((self.program.object(c)?, id))) {
            Some((class, id)) => self.hidden(class, id, state, &who),
            None => Vec::new(),
        }
    }

    /// Whether a remote caller may read `key` now; if not, the status and why (for the
    /// server's change streams).
    #[cfg(feature = "server")]
    pub fn may_read(&mut self, key: &str, caller: &Caller) -> Result<(), (u16, String)> {
        if self.is_remote_key(key) {
            return Err((403, if self.explain { format!("not allowed: {key} lives on another server") } else { "not allowed".to_string() }));
        }
        self.refusal(key, None, &Who::from_caller(caller, self.server)).map_or(Ok(()), Err)
    }

    /// Whether a stream for `caller` may list `key`: they may read it, or could once it lists
    /// them as a member. What it then carries is up to [`Runtime::may_read`].
    #[cfg(feature = "server")]
    pub fn may_follow(&self, key: &str, caller: &Caller) -> bool {
        let who = Who::from_caller(caller, self.server);
        let Who::Remote { id, .. } = &who else { return !self.is_remote_key(key) };
        !self.is_remote_key(key) && matches!(self.rule_for(key, None), Ok((rule, object)) if allows(&rule, &who, object) || admits_members(&rule) && !id.is_empty() && !object.contains('*'))
    }

    /// Whether a change of `key` to `state` may be sent to `caller`: they may read it now, and
    /// if that is as a member, they were one at that change already.
    #[cfg(feature = "server")]
    pub fn may_receive(&mut self, key: &str, state: &Json, caller: &Caller) -> bool {
        let who = Who::from_caller(caller, self.server);
        let always = matches!(self.rule_for(key, None), Ok((rule, id)) if allows(&rule, &who, id));
        self.may_read(key, caller).is_ok() && (always || matches!(&who, Who::Remote { id, .. } if lists(state, id)))
    }

    /// Whether the record of `key` was found damaged: nobody is a member of it, yet it is not
    /// gone, so copies of it are kept.
    #[cfg(feature = "server")]
    pub fn is_damaged(&self, key: &str) -> bool {
        self.damaged.contains(key)
    }

    /// Whether who may read `key` depends on the members it lists, and so can change.
    #[cfg(feature = "server")]
    pub fn read_by_members(&self, key: &str) -> bool {
        matches!(self.rule_for(key, None), Ok((rule, _)) if admits_members(&rule))
    }
}

/// Whether an object's `state` lists `id` as a member.
fn lists(state: &Json, id: &str) -> bool {
    !id.is_empty() && state.get(MEMBERS).and_then(Json::as_array).is_some_and(|l| l.iter().any(|m| m.as_str() == Some(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(words: &[&str]) -> Vec<Rc<str>> {
        words.iter().map(|w| Rc::from(*w)).collect()
    }

    fn remote(id: &str, roles: &[&str]) -> Who {
        Who::Remote { id: Rc::from(id), roles: roles.iter().map(|r| Rc::from(*r)).collect() }
    }

    #[test]
    fn rule_words_and_roles() {
        let anon = remote("", &[]);
        let ana = remote("user:ana", &[]);
        let staff = remote("key:sync", &["staff"]);
        assert!(allows(&rule(&["anyone"]), &anon, "x"));
        assert!(!allows(&rule(&["signedIn"]), &anon, "x") && allows(&rule(&["signedIn"]), &ana, "x"));
        assert!(allows(&rule(&["owner"]), &ana, "user:ana") && !allows(&rule(&["owner"]), &ana, "user:bo"));
        assert!(!allows(&rule(&["owner"]), &anon, ""), "anonymous callers own nothing, even an empty id");
        assert!(allows(&rule(&["owner", "staff"]), &staff, "user:ana") && !allows(&rule(&["staff"]), &ana, "x"));
        assert!(allows_named(&rule(&["self"]), &ana, "x", "user:ana", false) && !allows_named(&rule(&["self"]), &ana, "x", "user:bo", false));
        assert!(!allows_named(&rule(&["self"]), &anon, "x", "", false), "anonymous callers are named by no field");
        assert!(allows(&rule(&[]), &Who::Local { id: Rc::from(""), roles: Rc::from([]) }, "x") && allows(&rule(&[]), &Who::System, "x"), "local and system code is not checked");
    }
}
