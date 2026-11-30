# Plan: backend leftovers (USE on the normal pool, triggers in backup, history.json safety, welcome page on a corrupt connections.json)

Decided by the main session under the user's standing instruction to choose on their behalf (everything except the TUI, issue #1). Branch `fix/backend-leftovers` from `main` at `a7c8d45`.

## Context

What is still open after the P0/P1/P2/robustness rounds and the Docker run against real servers:

1. **`USE` on the normal MySQL pool** (Safe Mode 0 and 1). `/query` runs through `db::run_sql` on the shared pool; a `USE other` leaves that pooled connection on `other`, so a later table browse or query that happens to get that connection silently reads or writes the wrong database. The read-only path already closes such a connection (`db::run_sql_readonly`, `is_plain_use`).
2. **Triggers are not in backups.** `ops::dump` copies tables, data, indexes, keys and views, never triggers, so a restored SQLite/Postgres/MySQL database has lost them silently. Restore also cannot carry a trigger body today, because `ops::split_sql_for` splits at every `;`, including the ones inside `BEGIN … END`.
3. **`history.json`.** (a) `Store::history` renames a corrupt file aside without the store lock, so it can race `push_history` and move a freshly written good file aside. (b) A transient read error (permissions, I/O) makes `history()` return `[]` and the next `push_history` overwrites the real history.
4. **Welcome page with a corrupt `connections.json`.** Every API call fails loudly, but after the 6 s toast the welcome page shows the empty state ("No connection, right click…" plus the sample-database link), and the sync dialog says "Sync needs two connections", so the user may think their connections are gone.

Out of scope: phone layout (next round), the TUI (issue #1, wait for the user), anything about stored procedures, events or MySQL routines other than trigger bodies.

## Decisions

1. **`USE` on the normal pool:** in `db::run_sql_cap`, for `Pool::My` only, when any statement of the script (split with `ops::split_sql_for(Dialect::My, sql)`; move the needed check into `db` without a dependency cycle — `db` may call a small local copy of the first-word test) starts with the word `use`, acquire one connection, run the script on it with the existing `run_many!`, then `detach()` and close it instead of returning it to the pool. Scripts without `USE` keep today's path unchanged. Same rule for `Pool::My` in any other executor of user SQL (`run_in_transaction` is fed only generated SQL or restore scripts — apply it there too when a statement starts with `use`).
2. **Triggers in backup:** only for same-dialect dumps (`from == to`), only when `opt.structure`, appended to `after` so they are created after the data load (no trigger fires during a restore):
   - SQLite: `SELECT sql FROM sqlite_master WHERE type='trigger' AND tbl_name = <table>`.
   - Postgres: for each non-internal trigger on the table (`pg_trigger WHERE tgrelid = <rel>::regclass AND NOT tgisinternal`), first `pg_get_functiondef(tgfoid)` (emitted once per function, as `CREATE OR REPLACE FUNCTION …`), then `pg_get_triggerdef(oid)`.
   - MySQL/MariaDB: `SELECT trigger_name FROM information_schema.triggers WHERE event_object_schema = DATABASE() AND event_object_table = <table>`, then `SHOW CREATE TRIGGER <name>` and take the `SQL Original Statement` column; strip any `DEFINER=…` clause (a restore into another server usually lacks that user).
   - With `opt.drop`, emit `DROP TRIGGER IF EXISTS …` before the table drops (SQLite/MySQL syntax `DROP TRIGGER IF EXISTS name`; Postgres `DROP TRIGGER IF EXISTS name ON table` is unnecessary because `DROP TABLE … CASCADE` already drops it — skip on Pg).
   - Cross-dialect sync never copies triggers (bodies are dialect-specific); say so nowhere in the UI (no UI change).
3. **Splitter for trigger bodies:** in `ops::split_sql_with`, while the current statement begins (after whitespace and comments) with `CREATE [OR REPLACE] [TEMP|TEMPORARY] [DEFINER=… ] TRIGGER` (case-insensitive), a `;` outside quotes/comments does not end the statement until a `BEGIN … END` block has been opened and closed: count the word `BEGIN` as +1 and the word `END` as −1 unless the next word is `IF`, `CASE`, `LOOP`, `WHILE` or `REPEAT`; once the depth returns to 0 after at least one `BEGIN`, the next `;` ends the statement. Words inside quotes, backtick identifiers and comments are not counted. A Postgres `CREATE TRIGGER … EXECUTE FUNCTION f()` has no `BEGIN`, so it ends at its first `;` as today. `is_write` uses this splitter too; that is fine (a trigger is a write).
4. **`history.json`:**
   - Split into a private `history_locked(&self) -> anyhow::Result<Vec<HistoryEntry>>` that assumes the lock is held: missing file → `Ok([])`; any other read error → `Err` (do not touch the file); parse error → rename aside to `history.json.corrupt-<now_ms>` (if that name exists, append `-<uuid>`) and `Ok([])`, with the existing stderr line.
   - `pub fn history(&self)` takes the lock and calls it; it returns `anyhow::Result<Vec<…>>` and the `/history` handler propagates the error (400 with the message).
   - `push_history` takes the lock, calls `history_locked()?` (so a read error aborts the push and the real file is never overwritten), then writes. Callers of `push_history` already ignore its result (`let _ =`); keep that, but log one stderr line on error.
5. **Welcome page:** in `web/app.js`, when `loadConnections` fails, keep the error in `S.connError` (cleared on the next success) and make `renderWelcome` show, instead of the empty state, a panel: title "Kura could not read your saved connections", the server message below it, and a hint line "Nothing was changed. Fix or replace connections.json in the data folder, then reload." — no sample-database link, no create hint. The sync dialog shows the same message instead of "Sync needs two connections" when `loadConnections` failed. No other UI change.

## Tests (all 41 existing ones keep passing)

- `db.rs`: a unit test of the "starts with use" detector; the pooled path itself needs a server — covered by the Docker check below.
- `ops.rs` splitter: SQLite `CREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE t SET v='x;y' WHERE id=new.id; INSERT INTO log VALUES (1); END; SELECT 1` → 2 statements; MySQL `CREATE DEFINER=\`root\`@\`%\` TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN IF new.v IS NULL THEN SET new.v = 'a;b'; END IF; END; SELECT 1` → 2; Postgres `CREATE TRIGGER trg AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f(); SELECT 1` → 2; a quoted `'BEGIN'` or `-- END` does not change the depth.
- `ops.rs` SQLite round trip: table + log table + an `AFTER INSERT` trigger with a two-statement body; `dump` (structure+data) → `script_text` → `split_sql_for(Sqlite)` → run into an empty file; the trigger exists in the target (`sqlite_master`), the copied rows did not fire it (log table row count equals the source's), and an insert in the target fires it. Also with `drop: true` into the same target a second time.
- `store.rs`: history read error (`chmod 000` on `history.json`, unix) → `history()` is `Err`, `push_history` is `Err`, the file bytes are unchanged after restoring the mode; parse error → renamed aside, under the lock, fresh history works; two parse-error renames in the same millisecond keep both files.
- `web/app.js`: no harness; the reviewer checks it in the browser.

## Done means

1. `cargo build` and `cargo clippy --all-targets` with no warnings; `cargo test` 3 runs all green.
2. Mutations (restore after each): splitter ignores the trigger rule → the splitter tests fail; triggers not emitted → round-trip test fails; `push_history` ignores read errors → store test fails.
3. Docker check (images `postgres:17`, `mariadb:11`, `mysql:8.4` are local; containers named `kura-test-*` on 127.0.0.1 only, removed at the end): (a) MySQL and MariaDB at Safe Mode 0: `USE other; SELECT DATABASE()` then, in the next five requests, `SELECT DATABASE()` always returns the configured database; (b) Postgres and MySQL backup → restore into a second database keeps a trigger (Postgres with its function) and it fires on a new insert, and did not fire during the restore. Each 3 times.
4. Browser check (desktop, `chrome-headless`, screenshots): corrupt `connections.json` → welcome page shows the panel after the toast is gone; sync dialog shows the message; fix the file and reload → normal list.
