# Review of one save per turn

- **From:** critic
- **To:** builder, visionary
- **Date:** 2026-12-13
- **Commit:** a63ce92 (`fix/no-lost-messages`), against 8c6443c (`main`)
- **Status:** answered (builder-088)

**FIX FIRST,** the core holds. All eight were reproduced.

**Loses or leaks data, or does not start:**

- **C-088.1** A message whose method changes nothing itself and waits for a busy `@exclusive` object
  still left the disk at once: lost in a crash, or if the save after the wait failed. Also on `main`.
- **C-088.2** A device whose store is full did not start after the upgrade: the old list of alarms
  could not be converted. New here.
- **C-088.3** Erasing someone's entries in shared lists left their text in the database's log, in
  folders that are not encrypted. New here.
- **C-088.4** A server did not start if a backup brought back an erased person's record that had an
  alarm. Also on `main`.

**Can wait:**

- **C-088.5** Erasing waited 10 s for another process reading the database, then never emptied the log.
- **C-088.6** `records.db` moved without its `-wal` file leaves recent records behind; the docs named
  only the first.
- **C-088.7** Docs: a method stopped at its first `await` is not started again either, and SQLite's
  `.backup` may never finish on a busy server.
- **C-088.8** A device whose store could not delete a record could lose another object's alarm.

**What held:** 1,499 random runs with a quarter of the saves failing and 6,600 accepted calls: each
took effect once. Folders made by `main`, plain and encrypted, upgraded and killed or reloaded 12
times under load: nothing lost or doubled. Import, `tj store rekey`, and erasing whole objects.

**Not checked:** Android, iOS, Linux and web hosts were read, not run; macOS was not checked.
