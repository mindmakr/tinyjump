//! Where a server keeps records. The app's own are in an SQLite database, so that everything
//! one turn changed is saved together or not at all. What must stay apart from it (objects'
//! own keys) or is a single record (the webhook queue) is one file per key. Only the server's
//! user can read either.

use crate::sealed::is_sealed_name;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tj_core::Store;

/// Copy-on-write overlay over a backing store: reads fall through to `base`, while every
/// `save`, `remove` and `forget` stays strictly in memory. Used for shadow boot and smoke
/// traces so upgrades can be validated against real stored data without mutating disk.
pub struct OverlayStore {
    base: Box<dyn Store>,
    writes: HashMap<String, Option<String>>,
    forgotten: HashSet<String>,
}

impl OverlayStore {
    pub fn new(base: Box<dyn Store>) -> OverlayStore {
        OverlayStore { base, writes: HashMap::new(), forgotten: HashSet::new() }
    }

    /// The keys listed by `base`, with those written since and without those removed.
    fn over(&self, base: Vec<String>, prefix: &str) -> Vec<String> {
        let mut set: BTreeSet<String> = base.into_iter().collect();
        for (k, v) in &self.writes {
            if v.is_none() {
                set.remove(k);
            } else if k.starts_with(prefix) {
                set.insert(k.clone());
            }
        }
        set.into_iter().collect()
    }
}

impl Store for OverlayStore {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        if let Some(v) = self.writes.get(key) {
            return Ok(v.clone());
        }
        self.base.load(key)
    }

    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.forgotten.remove(key);
        self.writes.insert(key.to_string(), Some(value.to_string()));
        Ok(())
    }

    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.writes.insert(key.to_string(), None);
        Ok(())
    }

    fn forget(&mut self, key: &str) -> Result<(), String> {
        self.forgotten.insert(key.to_string());
        self.writes.insert(key.to_string(), None);
        Ok(())
    }

    fn is_erased(&mut self, key: &str) -> Result<bool, String> {
        if self.forgotten.contains(key) {
            return Ok(true);
        }
        if self.writes.contains_key(key) {
            return Ok(false);
        }
        self.base.is_erased(key)
    }

    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        let base = self.base.keys(prefix)?;
        Ok(self.over(base, prefix))
    }

    fn keys_and_damaged(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        let base = self.base.keys_and_damaged(prefix)?;
        Ok(self.over(base, prefix))
    }
}

/// The records of a data folder, in `records.db`. A commit has reached the disk when it
/// returns, and a crash leaves all of it or none.
pub struct Database {
    db: Connection,
    /// Erased text is still in the write-ahead log, because another process was reading.
    unscrubbed: bool,
    /// Configured `wal_autocheckpoint` override (`Some(0)` disables automatic and `scrub()`
    /// truncation so Litestream owns WAL checkpointing cleanly).
    wal_autocheckpoint: Option<u32>,
}

const DATABASE: &str = "records.db";
/// How long to wait for another process that is writing.
const BUSY: std::time::Duration = std::time::Duration::from_secs(10);
/// Where the record files of versions before the database are kept once imported.
const OLD_FILES: &str = "before-database";
/// Optional SQLite `wal_autocheckpoint` page threshold (`0` disables auto-checkpoint for Litestream).
pub const WAL_AUTOCHECKPOINT_ENV: &str = "TJ_SQLITE_WAL_AUTOCHECKPOINT";

pub fn wal_autocheckpoint_from_env() -> Result<Option<u32>, String> {
    match std::env::var(WAL_AUTOCHECKPOINT_ENV) {
        Ok(raw) if !raw.trim().is_empty() => parse_wal_autocheckpoint(&raw),
        _ => Ok(None),
    }
}

fn parse_wal_autocheckpoint(raw: &str) -> Result<Option<u32>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    raw.trim()
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{WAL_AUTOCHECKPOINT_ENV} must be a non-negative integer, got {raw:?}"))
}

impl Database {
    pub fn open(dir: &Path) -> Result<Database, String> {
        let wal_autocheckpoint = wal_autocheckpoint_from_env()?;
        Self::open_with_checkpoint(dir, wal_autocheckpoint)
    }

    pub(crate) fn open_with_checkpoint(dir: &Path, wal_autocheckpoint: Option<u32>) -> Result<Database, String> {
        let path = dir.join(DATABASE);
        private_dir(dir)
            .and_then(|()| private_file().append(true).create(true).open(&path))
            .map_err(|e| format!("cannot open data dir {}: {e}", dir.display()))?;
        let open = || -> rusqlite::Result<Connection> {
            let db = Connection::open(&path)?;
            // A reload opens the folder again while the server is using it.
            db.busy_timeout(BUSY)?;
            db.execute_batch(
                "pragma journal_mode = wal; pragma synchronous = full; pragma secure_delete = on;
                 pragma temp_store = memory; pragma cache_size = -16384;
                 create table if not exists records (key text primary key, value text not null) without rowid;",
            )?;
            if let Some(pages) = wal_autocheckpoint {
                db.execute_batch(&format!("pragma wal_autocheckpoint = {pages};"))?;
            }
            Ok(db)
        };
        let db = open().map_err(|e| format!("{}: {e}", path.display()))?;
        let mut store = Database { db, unscrubbed: false, wal_autocheckpoint };
        store.import(dir)?;
        Ok(store)
    }

    /// Takes over the record files of an older version, then moves them out of the way.
    fn import(&mut self, dir: &Path) -> Result<(), String> {
        let mut files = FileStore { dir: dir.to_path_buf() };
        let mut records = Vec::new();
        // Other files can be here too, such as the API keys'.
        for key in files.keys("")?.into_iter().filter(|k| k.contains(['/', ':']) || is_sealed_name(k)) {
            if let Some(text) = files.load(&key)? {
                records.push((key, Some(text)));
            }
        }
        if records.is_empty() {
            return Ok(());
        }
        let used: bool = self.db.query_row("select exists (select 1 from records)", [], |row| row.get(0)).map_err(|e| e.to_string())?;
        if !used {
            self.commit(&records)?;
        }
        // What is left after a crash part way is already here; anything else was written later,
        // by an older version.
        for (key, text) in &records {
            if self.load(key)? != *text {
                return Err(format!(
                    "{} holds both {DATABASE} and record files an older tj wrote after it was made; keep one of them: move either {DATABASE} (with {DATABASE}-wal and {DATABASE}-shm, if there) or the .json files elsewhere",
                    dir.display()
                ));
            }
        }
        let old = dir.join(OLD_FILES);
        let fail = |e: io::Error| format!("cannot move old records to {}: {e}", old.display());
        private_dir(&old).map_err(fail)?;
        for (key, _) in &records {
            let from = files.path(key);
            fs::rename(&from, old.join(from.file_name().expect("a record file"))).map_err(fail)?;
        }
        sync_dir(&old).and_then(|()| sync_dir(dir)).map_err(fail)
    }
}

/// The folder of old record files in the data folder `dir`, if it is still there.
pub fn old_files(dir: &Path) -> Option<PathBuf> {
    Some(dir.join(OLD_FILES)).filter(|old| old.is_dir())
}

impl Store for Database {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        let mut find = self.db.prepare_cached("select value from records where key = ?").map_err(|e| e.to_string())?;
        find.query_row([key], |row| row.get(0)).optional().map_err(|e| format!("cannot read {key}: {e}"))
    }

    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.to_string(), Some(value.to_string()))])
    }

    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.commit(&[(key.to_string(), None)])
    }

    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        let mut write = || -> rusqlite::Result<()> {
            let turn = self.db.transaction()?;
            for (key, value) in writes {
                match value {
                    Some(v) => turn.prepare_cached("insert or replace into records values (?, ?)")?.execute(params![key, v])?,
                    None => turn.prepare_cached("delete from records where key = ?")?.execute([key])?,
                };
            }
            turn.commit()
        };
        write().map_err(|e| format!("cannot save: {e}"))?;
        if self.unscrubbed {
            self.scrub();
        }
        Ok(())
    }

    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        let list = || -> rusqlite::Result<Vec<String>> {
            let mut find = self.db.prepare_cached("select key from records where key >= ? order by key")?;
            let mut rows = find.query([prefix])?;
            let mut keys = Vec::new();
            while let Some(row) = rows.next()? {
                let key: String = row.get(0)?;
                if !key.starts_with(prefix) {
                    break;
                }
                keys.push(key);
            }
            Ok(keys)
        };
        list().map_err(|e| format!("cannot list records: {e}"))
    }

    /// Empties the write-ahead log. With a reader in the way, such as a backup, it does not
    /// wait: it tries again after each commit. When `TJ_SQLITE_WAL_AUTOCHECKPOINT=0` (Litestream),
    /// checkpointing is owned externally so `scrub()` leaves the WAL intact.
    fn scrub(&mut self) {
        if self.wal_autocheckpoint == Some(0) {
            self.unscrubbed = false;
            return;
        }
        let empty = || -> rusqlite::Result<bool> {
            self.db.busy_timeout(std::time::Duration::ZERO)?;
            let busy: rusqlite::Result<bool> = self.db.query_row("pragma wal_checkpoint(truncate)", [], |row| row.get(0));
            self.db.busy_timeout(BUSY)?;
            busy.map(|busy| !busy)
        };
        self.unscrubbed = !empty().unwrap_or(false);
    }
}

/// One JSON file per key, written atomically and durably: a temporary file is synced to disk,
/// renamed over the old one, and the folder is synced, so a crash leaves the old record or
/// the new one, never a torn or lost write.
pub struct FileStore {
    dir: PathBuf,
}

impl FileStore {
    pub fn open(dir: &Path) -> io::Result<FileStore> {
        private_dir(dir)?;
        Ok(FileStore { dir: dir.to_path_buf() })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", encode(key)))
    }
}

/// Claims the data folder for this process, until the result is dropped or the process ends,
/// however it ends. Each server keeps objects in memory, so two on one folder would overwrite
/// each other's changes. The lock is SQLite's, on a file of its own, as a reload opens the
/// records again.
pub fn claim(dir: &Path) -> Result<Connection, String> {
    let path = dir.join("server.lock");
    private_dir(dir)
        .and_then(|()| private_file().append(true).create(true).open(&path))
        .map_err(|e| format!("cannot open data dir {}: {e}", dir.display()))?;
    let lock = || -> rusqlite::Result<Connection> {
        let db = Connection::open(&path)?;
        // A server that is just stopping gets a moment to finish.
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        db.execute_batch("begin exclusive")?;
        Ok(db)
    };
    lock().map_err(|e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy) => format!("another server is using {}; stop it first, as two would overwrite each other's changes (or give this one its own folder with --data)", dir.display()),
        _ => format!("{}: {e}", path.display()),
    })
}

pub fn private_dir(dir: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Options for a file only the server's user can read.
pub fn private_file() -> OpenOptions {
    #[allow(unused_mut)] // only Unix sets a mode
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// A new or removed directory entry must reach the disk too. Windows cannot sync a folder;
/// its renames and deletes complete in one step.
pub fn sync_dir(_dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(_dir)?.sync_all()?;
    Ok(())
}

/// Percent-encodes everything but `[A-Za-z0-9._-]`, so keys can never escape the directory.
fn encode(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        // Upper-case letters are encoded too: keys differing only in case must stay apart on
        // case-insensitive filesystems (Windows, macOS), or the `owner` rule could be bypassed.
        if b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

impl Store for FileStore {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        let path = self.path(key);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        let path = self.path(key);
        let tmp = path.with_extension("json.tmp");
        let write = || -> io::Result<()> {
            let mut f = private_file().write(true).create(true).truncate(true).open(&tmp)?;
            f.write_all(value.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, &path)?;
            sync_dir(&self.dir)
        };
        write().map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Deletes a record, durably.
    fn remove(&mut self, key: &str) -> Result<(), String> {
        let path = self.path(key);
        match fs::remove_file(&path) {
            // Never saved: already gone, as on the device stores.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r.and_then(|()| sync_dir(&self.dir)).map_err(|e| format!("{}: {e}", path.display())),
        }
    }

    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        let entries = fs::read_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let mut keys: Vec<String> = entries
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter_map(|n| decode(n.strip_suffix(".json")?))
            .filter(|k| k.starts_with(prefix))
            .collect();
        keys.sort();
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tj-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn some(key: &str, value: &str) -> (String, Option<String>) {
        (key.into(), Some(value.into()))
    }

    #[test]
    fn a_data_folder_is_for_one_server_at_a_time() {
        let dir = folder("claim");
        let held = claim(&dir).unwrap();
        let refused = claim(&dir).unwrap_err();
        assert!(refused.contains("another server is using") && refused.contains("--data"), "{refused}");
        // A reload opens the records again meanwhile.
        Database::open(&dir).unwrap().save("Box/a", "1").unwrap();
        drop(held);
        drop(claim(&dir).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_commit_is_saved_whole_or_not_at_all() {
        let dir = folder("commit");
        let mut s = Database::open(&dir).unwrap();
        s.commit(&[some("Box/a", "1"), some("Box/A", "2"), some("Box/b", "3"), some("Boxes/a", "4")]).unwrap();
        s.commit(&[("Box/b".into(), None), some("Box/a", "5")]).unwrap();
        assert_eq!(s.keys("Box/").unwrap(), ["Box/A", "Box/a"]);

        // The second record is refused: the first is not kept either.
        s.db.execute_batch("create temp trigger full before insert on records when new.key = 'Box/z' begin select raise(abort, 'full'); end").unwrap();
        assert!(s.commit(&[some("Box/a", "9"), ("Box/A".into(), None), some("Box/z", "9")]).unwrap_err().contains("full"));
        drop(s);
        let mut s = Database::open(&dir).unwrap();
        assert_eq!((s.load("Box/a").unwrap().as_deref(), s.load("Box/A").unwrap().as_deref(), s.load("Box/z").unwrap()), (Some("5"), Some("2"), None));
        // A reload reads the folder while the server goes on using it.
        let mut second = Database::open(&dir).unwrap();
        s.save("Box/a", "6").unwrap();
        assert_eq!(second.load("Box/a").unwrap().as_deref(), Some("6"));
        drop((s, second));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn erased_text_leaves_the_files() {
        let dir = folder("erased");
        let mut s = Database::open(&dir).unwrap();
        s.save("Account/ana", "ana@example.com").unwrap();
        let on_disk = || {
            let files = fs::read_dir(&dir).unwrap().map(|e| fs::read(e.unwrap().path()).unwrap_or_default());
            files.into_iter().any(|bytes| bytes.windows(15).any(|w| w == b"ana@example.com"))
        };
        assert!(on_disk());
        // A backup is reading: erasing does not wait for it, and the log is emptied once it ends.
        let backup = Database::open(&dir).unwrap();
        backup.db.execute_batch("begin; select * from records;").unwrap();
        let start = std::time::Instant::now();
        s.save("Account/ana", "").unwrap();
        s.scrub();
        assert!(start.elapsed() < std::time::Duration::from_secs(5) && on_disk());
        backup.db.execute_batch("commit").unwrap();
        s.save("tj:seq", "1").unwrap();
        assert!(!on_disk());
        drop((s, backup));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn erasing_an_entry_of_a_shared_list_clears_the_log() {
        let src = r#"type Booker = { customer: string, note: string, at: number }
const lawfulBasis = { booking: "contract" }
@server @read("staff") object Day {
  @pii("contact", "booking") @by("customer", "at") bookers: Booker[] = []
  @allow("signedIn") book(note: string) { this.bookers.push({ customer: caller.id, note, at: Date.now() }) }
}"#;
        let dir = folder("erased-entry");
        let options = tj_core::Options { server: true, render: false, ..tj_core::Options::new(0.0, 7) };
        let mut rt = tj_core::Runtime::boot(tj_core::compile(src).unwrap(), Box::new(Database::open(&dir).unwrap()), options).unwrap().0;
        let caller = Some(tj_core::runtime::protocol::Caller::Remote { id: "user:ana".into(), roles: vec![] });
        rt.handle(1.0, tj_core::Input::Call { object: "Day/mon".into(), method: "book".into(), args: vec!["a private note".into()], reply: Some(1), call: None, caller });
        let on_disk = || fs::read_dir(&dir).unwrap().any(|e| fs::read(e.unwrap().path()).unwrap_or_default().windows(14).any(|w| w == b"a private note"));
        assert!(on_disk());
        assert_eq!(rt.erase_subject("user:ana", None).unwrap_or_else(|e| panic!("{e:?}")).erased, ["Day/mon#bookers"]);
        assert!(!on_disk());
        drop(rt);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_files_of_an_older_version_are_imported_once_and_kept() {
        let dir = folder("import");
        let mut files = FileStore::open(&dir).unwrap();
        files.save("Cart/Ana", "1").unwrap();
        files.save("tj:seq", "7").unwrap();
        fs::write(dir.join("keys.json"), "{}").unwrap();
        let cart = files.path("Cart/Ana");
        let mut s = Database::open(&dir).unwrap();
        assert_eq!((s.load("Cart/Ana").unwrap().as_deref(), s.load("tj:seq").unwrap().as_deref()), (Some("1"), Some("7")));
        let old = old_files(&dir).unwrap();
        assert_eq!(files.keys("").unwrap(), ["keys"], "which is not a record");
        assert!(old.join(cart.file_name().unwrap()).exists());

        // A crash before every file was moved: the rest are moved on the next start.
        fs::rename(old.join(cart.file_name().unwrap()), &cart).unwrap();
        drop(Database::open(&dir).unwrap());
        assert!(!cart.exists());

        // An older version ran on the folder since: neither is thrown away.
        s.save("Cart/Ana", "2").unwrap();
        files.save("Cart/Ana", "3").unwrap();
        assert!(Database::open(&dir).err().unwrap().contains("keep one of them"));
        assert!(cart.exists());
        drop(s);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn round_trips_and_lists_keys() {
        let dir = std::env::temp_dir().join(format!("tj-store-test-{}", std::process::id()));
        let mut s = FileStore::open(&dir).unwrap();
        s.save("Counter/main", "{\"a\":1}").unwrap();
        s.save("Counter/../x", "2").unwrap();
        s.save("Other/z", "3").unwrap();
        assert_eq!(s.load("Counter/main").unwrap().as_deref(), Some("{\"a\":1}"));
        assert_eq!(s.load("Counter/none"), Ok(None));
        assert_eq!(s.keys("Counter/").unwrap(), ["Counter/../x", "Counter/main"]);
        assert!(dir.join("%43ounter%2F..%2Fx.json").exists(), "keys never become paths");
        // Keys that differ only in case stay apart, even where the filesystem ignores case.
        s.save("Cart/Alice", "\"A\"").unwrap();
        s.save("Cart/alice", "\"a\"").unwrap();
        assert_eq!((s.load("Cart/Alice").unwrap(), s.load("Cart/alice").unwrap()), (Some("\"A\"".into()), Some("\"a\"".into())));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn overlay_store_reads_base_and_never_mutates_disk() {
        let dir = std::env::temp_dir().join(format!("tj-overlay-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut base = FileStore::open(&dir).unwrap();
        base.save("Slot/s1", r#"{"title":"Cut"}"#).unwrap();
        base.save("Slot/s2", r#"{"title":"Trim"}"#).unwrap();

        let mut overlay = OverlayStore::new(Box::new(FileStore::open(&dir).unwrap()));
        assert_eq!(overlay.load("Slot/s1").unwrap().as_deref(), Some(r#"{"title":"Cut"}"#));
        overlay.save("Slot/s1", r#"{"title":"Edited"}"#).unwrap();
        overlay.save("Slot/s3", r#"{"title":"New"}"#).unwrap();
        overlay.remove("Slot/s2").unwrap();
        assert_eq!(overlay.load("Slot/s1").unwrap().as_deref(), Some(r#"{"title":"Edited"}"#));
        assert_eq!(overlay.load("Slot/s2").unwrap(), None);
        assert_eq!(overlay.keys("Slot/").unwrap(), ["Slot/s1", "Slot/s3"]);

        // Disk is completely untouched!
        let mut verify = FileStore::open(&dir).unwrap();
        assert_eq!(verify.load("Slot/s1").unwrap().as_deref(), Some(r#"{"title":"Cut"}"#));
        assert_eq!(verify.load("Slot/s2").unwrap().as_deref(), Some(r#"{"title":"Trim"}"#));
        assert_eq!(verify.keys("Slot/").unwrap(), ["Slot/s1", "Slot/s2"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_autocheckpoint_preserves_durability_and_skips_scrub_for_litestream() {
        let dir = folder("wal-ckpt");
        let mut s = Database::open_with_checkpoint(&dir, Some(0)).unwrap();
        let sync_mode: i64 = s.db.query_row("pragma synchronous", [], |r| r.get(0)).unwrap();
        let secure_del: i64 = s.db.query_row("pragma secure_delete", [], |r| r.get(0)).unwrap();
        let wal_auto: i64 = s.db.query_row("pragma wal_autocheckpoint", [], |r| r.get(0)).unwrap();
        assert_eq!(sync_mode, 2, "synchronous must remain FULL");
        assert_eq!(secure_del, 1, "secure_delete must remain ON");
        assert_eq!(wal_auto, 0, "wal_autocheckpoint must honor Litestream override");

        // scrub() must be a no-op when Litestream owns checkpointing (even with a reader open).
        let backup = Database::open_with_checkpoint(&dir, Some(0)).unwrap();
        backup.db.execute_batch("begin; select * from records;").unwrap();
        s.save("Account/ana", "secret").unwrap();
        s.save("Account/ana", "").unwrap();
        s.scrub();
        assert!(!s.unscrubbed, "scrub() must not set unscrubbed or fight Litestream when wal_autocheckpoint=0");
        backup.db.execute_batch("commit").unwrap();
        drop((s, backup));
        let _ = fs::remove_dir_all(&dir);

        // Invalid TJ_SQLITE_WAL_AUTOCHECKPOINT values fail closed.
        assert!(parse_wal_autocheckpoint("abc").is_err());
        assert!(parse_wal_autocheckpoint("-1").is_err());
        assert_eq!(parse_wal_autocheckpoint("").unwrap(), None);
        assert_eq!(parse_wal_autocheckpoint("0").unwrap(), Some(0));
    }
}
