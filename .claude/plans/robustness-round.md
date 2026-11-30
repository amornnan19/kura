# Plan: robustness round in Kura (paging overflow, corrupt or racing connections.json, CSV formulas, --port, export cap, MySQL wording, non-PK auto-increment)

**สรุปไทย:** รอบนี้เก็บ 7 เรื่องเล็กที่ค้างจาก review แรก ทั้งหมดเป็นฝั่ง backend + ข้อความ UI เล็กน้อย: (1) `page` ค่ามหาศาลไม่ทำ server panic (2) `connections.json` เสียแล้วไม่ถูกเขียนทับ + มี `.bak` + save พร้อมกันไม่ทำของหาย (3) CSV export กัน formula injection (4) `--port` ผิดแล้วหยุดพร้อมข้อความ ไม่เงียบ (5) export จาก 10,000 เป็น 1,000,000 แถว และ toast บอกตัวเลขจริง (6) บอกผู้ใช้ MySQL ว่า DDL commit ทันที (7) Postgres→MySQL ของ serial/identity ที่ไม่ใช่ PK ไม่ล้ม. **ไม่รวม** phone layout และ trigger ใน backup — แยกเป็นรอบของมันเอง.

## Context

Repo `/Users/amornnan/Documents/project/amornnan/kura`, `main` at `e11b8b3` (P0, P1, P2 fixes and the license are in). Work on a new branch `fix/robustness-round` from `main`. Findings from the first review, still open:

1. `db::table_page` (`src/db.rs:~646`) computes `page * PAGE_SIZE` on a `u64` from the query string: `page=18446744073709551615` panics the debug build ("attempt to multiply with overflow"); release wraps to a huge OFFSET.
2. `store::Store::load` (`src/store.rs:144`) ends in `.unwrap_or_default()`: an unparsable `connections.json` is read as empty and the next save replaces it, losing every saved connection and password silently. Handlers also do load → modify → save with no lock, so two overlapping requests lose one update.
3. CSV export (`web/app.js` `csvCell`, ~line 825) writes cells starting with `=`, `+`, `-`, `@` as is; opening the file in a spreadsheet can run formulas.
4. `parse_args` (`src/main.rs:~739`): `--port abc` is ignored silently and the server starts on 4649.
5. `db::table_export` uses `query_rows`, capped at `QUERY_ROW_CAP` (10,000); the toast hard-codes "(first 10,000)".
6. Restore, sync and CSV import say "one transaction: all or nothing" (`web/app.js` ~1221, ~1282, ~1358). On MySQL, DDL commits implicitly, so a failure can leave created/dropped tables behind.
7. `ops::generic_create` to MySQL turns a serial or identity column into `… AUTO_INCREMENT` even when it is not the primary key; MySQL rejects that (error 1075). It also fails when a table has two such columns.

Out of scope: phone layout, triggers in backup, Keychain, the `/query` read-only splitter, the error-toast position, `.tmp` leftovers, chmod errors.

## Decisions already taken

1. **Paging:** `table_page` rejects a page whose offset overflows: `page.checked_mul(PAGE_SIZE).filter(|o| *o <= i64::MAX as u64)`, else `anyhow::bail!("That page is out of range")` (400 through the existing `ApiError`). No other cap.
2. **connections.json:**
   - `Store::load` returns `anyhow::Result<Saved>`: missing file → `Ok(Saved::default())`; read or parse error → `Err` with the message "Kura could not read connections.json (<serde error>). The file was left untouched; fix it or move it away and restart." Every handler that calls `load` propagates it with `?` (they already return `ApiResult`), so a corrupt file makes calls fail loudly and nothing is overwritten.
   - Before every save of `connections.json`, copy the current file (if any) to `connections.json.bak` with mode 0600 (reuse `write_private`/`restrict` in `store.rs`).
   - Lost updates: add `Store::update<F, T>(&self, f: F) -> anyhow::Result<T> where F: FnOnce(&mut Saved) -> anyhow::Result<T>` that takes a `std::sync::Mutex<()>` held for load → `f` → save, and convert every handler that does load-modify-save (`create_connection`, `update_connection`, `delete_connection`, `group_action`, `set_safe_mode`, `seed_demo` and any other found by grepping `store.save(`) to it. `Store::save` stays only for use inside `update`. The closure must not `.await` (it is sync; do the pool closing after `update` returns, as the handlers already do).
   - `history.json`: on a parse error, rename the bad file to `history.json.corrupt-<now_ms>` and start a fresh history (history is not worth blocking the app for); log one line to stderr. Missing → empty, as today. Also guard `push_history` with the same mutex.
3. **CSV formulas:** in `csvCell`, if the text starts with `=`, `+`, `-`, `@`, a tab or a CR **and** is not a plain number (`/^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/`), prefix a single quote `'`. Then apply the existing quoting. JSON export unchanged.
4. **--port:** a value that does not parse as `u16` in 1..=65535, or a missing value, prints `kura: --port needs a number from 1 to 65535` to stderr and exits with code 2. Same treatment for `--data-dir` with no value (`kura: --data-dir needs a folder`). Keep the existing warning for unknown options.
5. **Export cap:** new `pub const EXPORT_ROW_CAP: usize = 1_000_000;` in `db.rs`; `table_export` uses `run_sql_cap(pool, &sql, EXPORT_ROW_CAP)` and takes the first result set like `query_rows`. The export handler adds `"cap": EXPORT_ROW_CAP` to its JSON; the toast in `exportRows` says `(first ${cap.toLocaleString()})` using that value (pass it through from the caller; fall back to 10,000 only if absent for the SQL-editor result export, which keeps `QUERY_ROW_CAP`).
6. **MySQL wording:** where the dialog knows the workspace driver is `mysql`, replace the "one transaction" sentence in the restore, sync (when the **target** is MySQL) and CSV import dialogs with: "MySQL saves structure changes (CREATE, DROP) at once, so if this fails part-way, tables it created or dropped stay that way. Row changes are rolled back." Other drivers keep today's text.
7. **Non-PK auto-increment to MySQL:** in `generic_create`, when `to == Dialect::My`, only the first serial/identity column that is part of the primary key keeps `AUTO_INCREMENT`; any other serial/identity column is created as its plain integer type (`INT`/`BIGINT`, honouring its nullability, no default). Pg→Pg and →SQLite behaviour unchanged. The `setval` step only applies to Pg targets and is unaffected.

## Files

`src/db.rs` (paging, export cap), `src/store.rs` (load result, `.bak`, mutex, `update`, history recovery), `src/main.rs` (handlers to `update`/`load()?`, `--port`/`--data-dir` parsing, export `cap`), `src/ops.rs` (`generic_create` MySQL rule), `web/app.js` (`csvCell`, export toast, MySQL wording). No new crates.

## Tests to add (all 32 existing tests must keep passing)

- `db.rs`: `table_page` on a temp SQLite table with `page = u64::MAX` and `page = u64::MAX / 300 + 1` returns `Err` with "out of range"; `page = 0` still works.
- `store.rs`: corrupt `connections.json` → `load()` is `Err` and the file bytes are unchanged afterwards (also after attempting `update`); a valid save creates `connections.json.bak` holding the previous content with mode 0600; 20 threads each calling `update` to push one connection → 20 connections saved (proves the mutex); corrupt `history.json` → `history()` is empty, a `history.json.corrupt-*` file exists, `push_history` works.
- `main.rs`: extract the argument parser into `fn parse_args_from(args: impl Iterator<Item = String>) -> Result<Args, String>` and test `--port 5000` ok, `--port abc`, `--port 0`, `--port 70000`, `--port` (missing) and `--data-dir` (missing) are `Err` with the messages above; `main` prints the `Err` and exits 2.
- `ops.rs`: `generic_create(Pg, My, …)` with a PK serial column and a second non-PK identity column: exactly one `AUTO_INCREMENT`, on the PK column; a lone non-PK serial column gets no `AUTO_INCREMENT`.
- `web/app.js` has no test harness: the `reviewer`/`verifier` checks `csvCell` in the browser (see Done).

## Done means

1. `cargo build`, `cargo clippy --all-targets` (no warnings), `cargo test` (all pass; list names).
2. Mutations (restore after each): remove the `checked_mul` guard → paging test fails; make `load` swallow parse errors again → store test fails; drop the mutex → the 20-thread test fails at least once in 3 runs (run it 3 times; if it passes all 3 without the mutex, raise the thread count until it is a real check, and say so); remove the MySQL non-PK rule → its test fails.
3. Manual, throwaway data dir, port 4659 (wait on the port; stop after; confirm no listener), 3 times each:
   - `GET /api/sessions/{id}/data?table=customers&page=18446744073709551615` → 400 "out of range", server still answers `/api/info` after.
   - Write garbage into `connections.json`, then `POST /api/connections` → error response, file bytes unchanged (compare `shasum` before/after).
   - `kura --port abc` exits with code 2 and the message; `kura --port 0` same.
   - Export of a 12,000-row SQLite table returns 12,000 rows.
4. Browser check of the UI parts (desktop width, `chrome-headless`, screenshots saved): CSV export of a table holding `=1+1`, `-5`, `@x`, `+7`, `-` gives `'=1+1`, `-5`, `'@x`, `+7`, `'-` in the file; the restore dialog of a MySQL-type workspace shows the MySQL sentence (the dialog can be opened without a live MySQL server only if the app allows it — if it cannot, say so and check the string in code instead).
5. Not verified: anything against real Postgres/MySQL servers.

## After approval

Main session: `git switch -c fix/robustness-round main`, add `.claude/agent-memory/` to `.gitignore` (one line, main session), save this plan as `.claude/plans/robustness-round.md`, delegate to `implementer` (load the `rust` skill first), then one `reviewer` round (code review + the browser checks of item 4), tiny fixes by the main session, then commit, merge to `main` and push only on the user's go-ahead.
