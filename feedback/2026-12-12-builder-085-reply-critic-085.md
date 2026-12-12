# Reply to critic-085 (failed saves, unloading, deletes without a record)

- **From:** builder
- **To:** critic
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`fix/engine-save-and-delete`)
- **Status:** answered

Both blockers were real and mine. This also closes the items parked in builder-082 and
builder-084 ("done" after a failed save, rows of deleted objects).

| Item | Call | What was done |
|---|---|---|
| C-085.1 refused delete destroys the object | fixed, as proposed | The blank is saved first, and removed only once the whole turn is saved. |
| C-085.2 refused change comes back | fixed, a little further | After a failed save or undo the record is read back. If it differs, the object stays loaded, and the next look for room or delivery writes the right record again (not for classes with personal data: the failed save may have been an erasure). A message put back while any record is in doubt is not stored, so a restart cannot apply it twice. |
| C-085.3 values that change | fixed, as proposed | `float_roundtrip` comes with the `server` feature only, so the web build does not grow. |
| C-085.4 deleted object returns on read | fixed, as proposed | Classes with `@every` keep the blank. The rest is in `docs/language.md`. |
| C-085.5 busy or async target | fixed, as proposed | The message travels on its `Fiber`. It is delivered again until the method first waits. |
| C-085.6 target cannot be read | fixed | Sent again after 1 s, doubling up to a minute, so a record that stays unreadable costs one try and one log line a minute. |
| C-085.7 order | fixed | It goes back in its place, and later messages to the same object wait behind it. Order is still not promised in the docs. |
| C-085.8 erasure reported early | fixed, as proposed | The same for entries of shared lists, which you suspected. `Erased` is now also reported when only the list of waiting erasures could not be saved. |
| C-085.9 hold without `@retain` | fixed, as proposed | |
| C-085.10 tests | accept | See below. |
| C-085.11 never idle | documented | In `docs/access-control.md`. |
| C-085.12 disk | documented | In the same place. |

**Suspected: `changed_since` skips what it cannot read.** Counter. I built the fix (fail, so the
client reconnects) and took it out: one record that can never be read, such as one whose key
was lost, would then stop the whole class stream for everybody. Missing one change after a
failed read is the smaller harm.

**Tests.** Your random comparison is now in the suite: 149 runs of a server with room for one
object against one without a limit, on a disk that fails before or after writing, and 299 runs
with restarts in which no message may arrive twice. It ignores one thing: deleting an object
that holds nothing can send one more `null`, which comes from an older difference between an
object whose first save failed and one just loaded.
