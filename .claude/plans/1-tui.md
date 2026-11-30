# Plan: clickable terminal UI for Kura (`kura tui`) — issue amornnan19/kura#1

**สรุปไทย:** ทำ TUI ตามที่ตกลง: binary เดียวกัน เรียกด้วย `kura tui` และเรียก core ตรง ไม่ผ่าน HTTP. แบ่ง 2 ขั้น: (1) refactor ย้าย logic ที่อยู่ใน handler ของ `main.rs` (Safe Mode, read-only, เช็ก key ตอน commit, การจัดการ password/pool) ไปไว้ใน `src/core.rs` ให้ web กับ TUI ใช้ชุดเดียวกัน — พฤติกรรม web ต้องไม่เปลี่ยน (2) สร้าง TUI ด้วย Ratatui + crossterm คลิกได้ด้วยเมาส์ ครอบคลุม v1 ตาม issue. แต่ละขั้นมี reviewer ก่อน commit/merge/push.

## Context

Issue #1 asks for a terminal front end that works like the web UI, with mouse and keyboard. Decisions taken with the user: one binary with a subcommand (`kura tui`), and the TUI calls the core directly (no running server). Today the rules that make Kura safe live inside axum handlers in `src/main.rs` (`guard`, `run_query`'s read-only path with `pool_ro_for`, `commit` with `check_keys`/`run_in_transaction_checked`, `set_safe_mode` + `close_ro`, `merge_password`, history logging, session pools in `AppState`). A TUI that re-implemented them would drift, so they move first.

## Phase 1 — extract `src/core.rs` (behaviour unchanged)

Branch `refactor/core` from `main` (`4f32b10`).

- New `src/core.rs` with `pub struct Core { store: store::Store, sessions: RwLock<HashMap<String, db::Pool>>, sessions_ro: RwLock<…> }` (moved from `AppState`) and a `pub struct CoreError { pub message: String, pub needs_confirm: Option<Vec<String>> }` (`impl From<anyhow::Error>` and the existing `Display`-based conversion).
- Move, with the same logic and messages: `guard`, `find_conn`, `pool_for`, `pool_ro_for`, `close_ro`, `close_pool`, `merge_password`, `same_target`, `clean`, `public_connection`, `log`, `pick_tables`, `seed_demo`. Add one `pub async fn` per operation the handlers perform, named after them: `list_connections`, `create_connection`, `update_connection`, `delete_connection`, `group_action`, `test_connection`, `open_session`, `close_session`, `tables`, `table_page`, `table_structure`, `table_export`, `run_query(id, sql, confirmed)`, `commit(id, schema, table, changes, preview, confirmed)`, `ddl`, `import`, `restore`, `backup`, `sync`, `set_safe_mode`, `history`, `clear_history`, `demo`. They take and return plain Rust types / `serde_json::Value` exactly as the handlers build today.
- `src/main.rs` keeps only HTTP: `ApiError` (built from `CoreError`, `needs_confirm` becomes the existing 409-style JSON body unchanged), the request/response structs, thin handlers that call `Core`, the Host/Origin guard, static assets, arg parsing and `main`. The JSON the browser sees must be byte-for-byte the same.
- Move the existing unit tests with the code they test (`merge_password_rules`, `public_connection_hides_password`, …) into `core.rs`; host-guard and arg tests stay in `main.rs`.
- Rejected: a separate library crate / workspace (more ceremony than this needs; a module in the same binary crate is enough for both front ends).

Done for phase 1: `cargo build` + `cargo clippy --all-targets` no warnings; `cargo test` all 51 tests pass (moved, none deleted); a Docker regression run of the earlier checks against the new binary — Safe Mode 2 refusals including `SELECT sneaky()`, commit key checks, Pg/MySQL backup→restore with triggers, `USE` pool check — 3/3; the phone/desktop browser walk still passes; `reviewer` code review of the diff (focus: nothing changed in behaviour, no lock held across `.await`, error bodies identical). Then commit `refactor: move Kura's rules into a shared core`, merge, push.

## Phase 2 — the TUI

Branch `feat/tui` from the merged phase 1.

- **Crates:** `ratatui` (latest), `crossterm` (latest, feature `event-stream`), `tui-textarea` (or its maintained successor compatible with the chosen ratatui) for the SQL editor and cell editor. Nothing else.
- **Entry:** `kura tui [--data-dir DIR]` parsed by `parse_args_from` (add the subcommand; same data dir default as the web mode). It never starts the HTTP server. Restore the terminal (leave alternate screen, disable raw mode and mouse capture) on exit, on `Ctrl+C`, on error and on panic (panic hook).
- **Layout (v1 scope from the issue):**
  - *Connections screen:* list with groups and tag colours, a search field (`/` or click), Enter/click to connect, `n` new connection form (driver, name, host/port/user/password/database or SQLite file, tag, Safe Mode), `e` edit, `d` delete with confirm. Password field masked; editing follows the core's keep-password rule.
  - *Workspace:* top bar (connection name, tag, Safe Mode indicator — click or `s` to change level, Disconnect), left pane tables/views (click or Enter opens), right pane tabs (click to switch, `x` close).
  - *Data tab:* grid with paging (`[`/`]` or click ‹ ›), sort by clicking a header (toggle asc/desc), a filter line (`f`, same filter ops as the web), cell edit (Enter or double-click opens an inline editor; Esc cancels), pending edits highlighted, `+`/`-` add/delete row, Commit (`Ctrl+S` or click) and Discard (with confirm); Safe Mode level 1 shows the SQL and asks; level 2 shows the refusal.
  - *SQL tab:* editor + result grid; `F5` / click [Run] runs the statement at the cursor, `F6` / [Run all] runs all (terminals cannot reliably send Ctrl+Enter); same Safe Mode confirm/refusal; results capped as in the web.
  - Mouse: click, double-click, wheel scroll in lists and grids, drag the divider between left and right panes. Keyboard works everywhere without the mouse (Tab moves focus, arrows, Enter, Esc, `q` quits from the connections screen, `?` help overlay listing keys and the note "hold Shift (Option in some macOS terminals) to select text with the mouse").
  - Out of v1: structure editing, import/export, backup/restore, sync, themes (one palette: the Catppuccin Frappé colours already used by the web UI).
- **Architecture:** `src/tui/mod.rs` (terminal setup/teardown, event loop with `crossterm::event::EventStream` + `tokio::select!`), `src/tui/app.rs` (state machine: screens, focus, pending edits; pure `fn handle(&mut self, ev: Event) -> Vec<Action>` so it is testable), `src/tui/ui.rs` (rendering), `src/tui/widgets/*` as needed. Core calls run as tokio tasks; results come back as messages, so the UI never blocks. Text width via `unicode-width` (bundled with ratatui) so Thai and wide characters do not break the grid.
- **Tests:** unit tests of `App::handle` (click on a list row selects/opens, header click toggles sort, double-click opens the editor, Ctrl+S with pending edits emits a commit action, level-1 commit opens a confirm, level-2 refusal is shown); render tests with ratatui `TestBackend` for the connections screen, workspace with a data tab, SQL tab with a result, confirm dialog, narrow terminal (60x20) without panic; an integration test against a temp SQLite file through `Core` (connect, page, edit+commit, query).
- **Manual/e2e:** drive the real binary in `tmux` (`send-keys`, `capture-pane -p`) at 120x40 and 60x20: connect to the demo database, open a table, sort, edit a cell, commit, run a SQL query, switch Safe Mode to read-only and see a refused INSERT; save each captured pane as a text file (screenshots of a terminal = pane captures). Mouse clicks via tmux are not reliable, so mouse paths are covered by the `App::handle` tests with synthetic `MouseEvent`s. Then `reviewer` (code + a usability read of the captures) before commit `feat(tui): add a clickable terminal UI`, merge, push, and close issue #1 with a comment linking the commit.

## Done means (overall)

Both phases merged to `main` and pushed; issue #1 closed with a comment; web behaviour unchanged (phase-1 regression run); `cargo build`, `cargo clippy --all-targets`, `cargo test` clean; known limits written in the README's new "Terminal UI" section (mouse selection modifier, terminals without mouse support, v1 scope).
