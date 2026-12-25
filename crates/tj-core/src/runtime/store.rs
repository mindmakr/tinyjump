//! Durable storage interface. Hosts back it with files, localStorage, SQLite, etc.

use std::collections::BTreeMap;

/// A synchronous key-value store of JSON strings. Keys look like `Class/id`.
///
/// A record that exists but cannot be read is an error, never `None`: an object that
/// started empty would overwrite it on its next save.
pub trait Store {
    fn load(&mut self, key: &str) -> Result<Option<String>, String>;
    fn save(&mut self, key: &str, value: &str) -> Result<(), String>;
    /// Writes (`Some`) and deletes (`None`) records as one change: everything one turn did.
    /// A server's store keeps all of it or, on an error or a crash, none: a message leaves
    /// with the change it made, and nothing is half done after a restart. This default, for
    /// devices, does one after another, and the runtime puts back what a failure left behind.
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        writes.iter().try_for_each(|(key, value)| match value {
            Some(v) => self.save(key, v),
            None => self.remove(key),
        })
    }
    /// All keys starting with `prefix`.
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String>;
    /// Like `keys`, but a record that cannot be opened is listed too, under the name it is
    /// stored by when its key cannot be told: `load` fails for that name and `remove` takes it.
    /// For a list that one damaged record must not hide.
    #[cfg(feature = "server")]
    fn keys_and_damaged(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.keys(prefix)
    }
    /// Deletes a record.
    fn remove(&mut self, _key: &str) -> Result<(), String> {
        Err("this store cannot delete records".into())
    }
    /// Makes what was stored for `key` unreadable, copies in backups included, where the
    /// store can: an encrypted store destroys the record's own key. Others do nothing, and
    /// erasing then blanks the live record only.
    fn forget(&mut self, _key: &str) -> Result<(), String> {
        Ok(())
    }
    /// Clears erased text out of the store's own working files, such as a database's log.
    /// Called once the blanks are saved. A store that cannot do it yet does it later.
    fn scrub(&mut self) {}
    /// Whether the record of `key` cannot be read because its key was destroyed (`forget`):
    /// an erasure that could not finish, or a copy restored from a backup. Any other failure
    /// to read is an error, never this.
    fn is_erased(&mut self, _key: &str) -> Result<bool, String> {
        Ok(false)
    }
}

/// In-memory store, for tests and ephemeral runs.
#[derive(Default, Debug, Clone)]
pub struct MemStore {
    pub data: BTreeMap<String, String>,
}

impl Store for MemStore {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        Ok(self.data.get(key).cloned())
    }

    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.data.insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        Ok(self.data.range(prefix.to_string()..).take_while(|(k, _)| k.starts_with(prefix)).map(|(k, _)| k.clone()).collect())
    }

    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.data.remove(key);
        Ok(())
    }
}

/// Zero-sized no-op store for stateless function evaluation (`Runtime::stateless`, `JsonHost::boot_stateless`).
pub(crate) struct NullStore;

impl Store for NullStore {
    fn load(&mut self, _key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn save(&mut self, _key: &str, _value: &str) -> Result<(), String> {
        Ok(())
    }

    fn keys(&mut self, _prefix: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn remove(&mut self, _key: &str) -> Result<(), String> {
        Ok(())
    }
}
