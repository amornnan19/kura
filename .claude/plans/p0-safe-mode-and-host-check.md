# Plan: fix the two P0s in Kura (Safe Mode bypass, missing Host/Origin check)

**สรุปไทย:** แก้ 2 ข้อ (1) เพิ่ม middleware ตรวจ Host/Origin กัน DNS rebinding และ cross-site (2) ให้ database บังคับ read-only จริงตอน Safe Mode = Read only แทนการเดาจาก SQL text. ไม่แตะ P1/P2 และไม่แตะ UI. ข้อจำกัดที่ยังเหลือ: Postgres ฟังก์ชันที่มี side effect นอก transaction (`setval`, `pg_terminate_backend`) ยังเรียกได้ใน read-only; Postgres/MySQL ทดสอบกับ server จริงไม่ได้ (มีแค่ SQLite).

## Context

Review of the Kura app (repo root = this folder, branch `fix/p0-safe-mode-and-host-check`) reproduced two P0 problems against the running binary:

1. **Read-only Safe Mode is enforced by parsing SQL text** (`ops::is_write` in `src/ops.rs:93`, fed by `ops::split_sql`), and the whole raw string is then run by `db::run_sql`. The parser disagrees with the databases: `SELECT '\'; INSERT …; --'`, `SELECT 1 AS a$b$; INSERT …`, and `WITH x AS (SELECT 1) DELETE\nFROM t …` all pass as reads and write data while the connection is at level 2.
2. **No Host/Origin check** anywhere in `src/main.rs` (router is built at ~line 659-690). `curl -H 'Host: evil.example.com' http://127.0.0.1:PORT/api/connections` returns all connections with passwords; a DNS-rebinding page can run SQL and turn Safe Mode off with `POST /api/connections/{id}/safe-mode`.

Goal: after this change a browser tab on another origin gets 403 on every route, and a connection at Safe Mode level 2 cannot modify the database through `/query`, whatever the SQL text looks like.

Out of scope (do not touch): plaintext passwords, BLOB corruption in backup/sync, PK checks in commit, `page` overflow, `connections.json` overwrite, phone CSS, any `web/` file. Do not change the API shapes or the UI.

## Decisions already taken

- **Host check allow-list is built from the bound address**, not from config: `127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`; when port is 80 the bare host names are also accepted. Anything else, or a missing Host, gets 403. Rejected alternative: a CORS layer — it does not stop DNS rebinding.
- **Origin rule**: if an `Origin` header is present it must equal `http://<one of the allowed hosts>`; `null` is rejected. If `Sec-Fetch-Site` is present it must be `same-origin` or `none`. Applies to every method and every route, static assets included.
- **Read-only is enforced by the database**, with the old classifier demoted to a friendly early message. Rejected alternatives: fixing `split_sql`/`is_write` (the same bug class returns); a keyword denylist.
- Read-only applies only to `/query` (the one endpoint that runs user SQL under level 2). `commit`, `ddl`, `import`, `restore` already refuse at level 2 through `guard()`; leave them.
- Level 1 ("ask before every change") keeps using `is_write` only to decide whether to show the confirm dialog. Make `is_write` fail closed where cheap (see step 3), but it is no longer a security boundary.
- Exact toggle policy for Safe Mode (the UI lock button calls `set_safe_mode`) stays as is: same-origin only, guarded by the new middleware.

## Changes, in order

### 1. `src/main.rs` — Host/Origin middleware
- Add `async fn host_guard(State(allowed): State<Arc<Vec<String>>>, req: Request, next: Next) -> Response` using `axum::middleware::{from_fn_with_state, Next}`. On rejection return `(StatusCode::FORBIDDEN, Json({"error": "Blocked: this request did not come from Kura's own page"}))`.
- Move `TcpListener::bind` (currently ~line 691) **above** the router construction so the real port (important for `--screenshot`, port 0) is known; build the allow-list from `listener.local_addr()`; apply with `.layer(from_fn_with_state(...))` on the outermost `app` router so it covers `/`, assets and `/api`.
- Keep `bind` on `127.0.0.1` only.

### 2. `src/db.rs` — read-only execution
- Add `pub async fn connect_ro(c: &Connection) -> anyhow::Result<Pool>`:
  - SQLite: same as `connect` plus `SqliteConnectOptions::read_only(true)` (opens with SQLITE_OPEN_READONLY) and `.pragma("query_only", "ON")`.
  - Postgres and MySQL: identical to `connect` (the read-only guarantee comes from `run_sql_readonly` below). Factor the shared option building out of `connect` so there is one copy.
- Add `pub async fn run_sql_readonly(pool: &Pool, sql: &str, split: &[String]) -> anyhow::Result<Vec<StatementResult>>`:
  - SQLite: call the existing `run_sql_cap(pool, sql, QUERY_ROW_CAP)` — the pool itself is read-only at file level, so the full script may run as is.
  - Postgres: acquire one connection; for each statement in `split`, run `BEGIN READ ONLY`, then the statement through the **extended protocol** (`sqlx::query(stmt).fetch_all`, which Postgres refuses if the string holds more than one command), collect rows like `row_to_strings!`/`StatementResult`, then always `ROLLBACK`, also on error.
  - MySQL: acquire one connection; for each statement run `SET SESSION TRANSACTION READ ONLY` (re-applied before **every** statement, because a statement could flip it back), `START TRANSACTION READ ONLY`, the statement via `sqlx::query` (extended protocol, single statement), then `ROLLBACK`.
  - Reuse the row conversion in `row_to_strings!` and the `QUERY_ROW_CAP` cap; the result shape (`Vec<StatementResult>`) must be identical to `run_sql` so `app.js` needs no change.
- Wrong splits are safe by construction: a piece that is really two statements is refused by the server (extended protocol), and every piece runs read-only.

### 3. `src/ops.rs`
- `is_write`: fail closed. Treat as a write: any `with` statement whose text contains `insert`, `update`, `delete`, `merge` as whole words (split on non-alphanumerics, not `"insert "` substrings); `explain` followed by `analyze` (any position); `select … into`; `pragma` with `=` **or** `(`; `values`/`table` stay reads. Keep the signature `fn is_write(sql: &str) -> bool`.
- Do not change `split_sql` behaviour except where a test below forces it.

### 4. `src/main.rs` — wiring
- `AppState` gets `sessions_ro: RwLock<HashMap<String, db::Pool>>`.
- New `pool_ro_for(s, id)`: returns the cached ro pool or builds one with `db::connect_ro`.
- `run_query`: if `c.safe_mode >= ops::SAFE_READ_ONLY`, skip the `is_write` early check only for building the message (keep calling `guard` first so a clear "read-only" message still appears for obvious writes), then execute `db::run_sql_readonly(&pool_ro, &b.sql, &ops::split_sql(&b.sql))`; otherwise the current path.
- `set_safe_mode`, `update_connection`, `delete_connection`, `close_session`: also remove and close the entry in `sessions_ro` (use the existing `close_pool`).

### 5. `Cargo.toml`
- `[dev-dependencies] tower = { version = "0.5", features = ["util"] }` (for `ServiceExt::oneshot` in the middleware tests). No other new dependency.

## Tests to add (`cargo test` must pass; none exist today)

All in `#[cfg(test)]` modules next to the code. SQLite only; Postgres and MySQL are not available here.
- `main.rs`: with the middleware on a tiny router: `Host: 127.0.0.1:P` → 200; `Host: evil.example.com` → 403; missing Host → 403; `Origin: http://evil.example` with a valid Host → 403; `Origin: http://127.0.0.1:P` → 200; `Sec-Fetch-Site: cross-site` → 403; `localhost:P` and `[::1]:P` → 200.
- `db.rs`: create a temp SQLite file with a table and one row; `connect_ro` it; `run_sql_readonly` must fail and leave the row count unchanged for each of: `INSERT …`, `SELECT '\'; INSERT INTO t VALUES (2); --'`, `SELECT 1 AS a$b$; INSERT INTO t VALUES (3)`, `WITH x AS (SELECT 1) DELETE\nFROM t`, `PRAGMA user_version(5)`, `DROP TABLE t`; and a plain `SELECT` must still return the row.
- `ops.rs`: `is_write` true for the four payloads above plus `EXPLAIN ANALYZE DELETE FROM t` and `SELECT * INTO u FROM t`; false for `SELECT 1`, `SELECT 'insert '`, `WITH x AS (SELECT 1) SELECT * FROM x`.

## Done means

Run in the repo root and show real output:
1. `cargo build` — no errors, no warnings.
2. `cargo test` — all pass, including the new ones.
3. Manual, against a throwaway data dir (`--data-dir <fresh tmp> --demo --no-open --port 4651`; never the default data dir; prove the port serves before testing), **each check 3 times**:
   - `curl -H 'Host: evil.example.com' http://127.0.0.1:4651/api/connections` → 403.
   - `curl -X POST -H 'Origin: http://evil.example' http://127.0.0.1:4651/api/demo` → 403 and nothing created.
   - Same requests with the real Host and no Origin → 200.
   - Create the demo SQLite connection, set it to level 2 via `/api/connections/{id}/safe-mode`, then POST the three bypass payloads to `/api/sessions/{id}/query`: each is refused and a `SELECT count(*)` before and after is equal; a plain `SELECT` still works; then set level 0 and an `INSERT` works again (the ro pool was dropped and normal pool still fine).
4. `cargo run -- --screenshot <tmp>/x.png` still produces a PNG (middleware must not break the headless screenshot mode, port 0).
5. UI smoke through the browser at the real address: connect, browse a table, run `SELECT`, toggle the Safe Mode lock — the page works. Save PNGs and report absolute paths.
6. State plainly what was not verified: Postgres and MySQL read-only paths (no server available), and the known limit that Postgres functions with side effects outside the transaction (`setval`, `pg_terminate_backend`) are not blocked by a READ ONLY transaction.

## After approval

Save this plan as `.claude/plans/p0-safe-mode-and-host-check.md` in the repo, delegate to `implementer` pointing at that file, then one `reviewer` round on the diff (the repo has no commits yet — create a baseline commit of the untouched app on `main` first only if the user asks; otherwise the reviewer reads the files directly), then `verifier` for the commands above. Commit only when the user asks; subject style `fix(security): …`.
