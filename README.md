# Kura (蔵)

A local web database client for SQLite, PostgreSQL and MySQL/MariaDB.

    cargo run --release            # starts on http://127.0.0.1:4649 and opens the browser
    cargo run -- --demo            # also adds a small sample SQLite database
    cargo run -- --port 5000 --no-open
    cargo run -- --screenshot shots/now.png   # headless picture of the welcome page

Connections and history live in `~/Library/Application Support/Kura` (or `--data-dir`).
The server only listens on 127.0.0.1.

Features: connections with groups, tags and Safe Mode (off / ask first / read only);
table data with filters, sorting, inline edits and commit; structure editing; SQL editor;
CSV/JSON export; CSV import; .sql backup and restore; sync between connections;
query history; Catppuccin Frappé and Classic Dark themes; open workspaces in new windows.

## Install

    make install        # builds a release binary into ~/.cargo/bin/kura
    kura                # web UI, from any folder
    kura tui            # terminal UI
    kura update         # pull the latest code into the source folder and reinstall
    kura update --no-pull   # reinstall what is in the source folder now (e.g. local edits)
    kura --version      # version and the git commit it was built from

`kura update` rebuilds from the folder `make install` was run in. It pulls only when that folder
is a clean git checkout with an upstream; with local changes it builds what is there. If you move
the source folder, run `make install` again from the new place. `make uninstall` removes the binary.
The installed `kura` keeps its data in `~/Library/Application Support/Kura` (use `--data-dir` to pick
another folder; `make tui` / `make web` keep using `.kura-dev`).

## Terminal UI

    cargo run -- tui                       # same saved connections as the web UI
    cargo run -- tui --data-dir ./data     # another data folder
    cargo run -- tui --demo                # also adds the sample SQLite database

`kura tui` opens a keyboard and mouse driven interface in the terminal. It does not start
the web server and works on the same saved connections, Safe Mode levels and history as the
web UI; the same rules apply (Safe Mode, read-only connections, primary-key checks on commit).
A web server and a terminal UI can run on one data folder at the same time.

Keys (press `?` for the list in the app):

- Connections: `Up`/`Down` move, `Enter` connect, `/` search, `n` new, `e` edit, `d` delete, `q` quit.
- Workspace: `Tab` moves between the tables pane and the tab, `F7`/`F8` switch tabs, `x` closes a
  tab, `n` opens a SQL tab, `s` (or `F4`) sets Safe Mode, `d` (or `F3`) disconnects.
- Data tab: arrows move, `Enter` edits a cell, `+` adds a row, `-` deletes one, `u` undoes,
  `o` sorts by the column, `f` filters (`column op value`, joined with `&&`), `[` `]` change page,
  `Ctrl+S` commits, `Ctrl+Z` discards. Safe Mode "ask" shows the SQL first; "read only" refuses.
- Long values: `v` opens the whole value of the cell in a box with word wrap and scrolling
  (`Enter`, `e` or a double-click do the same when the value is longer than its column or has
  line breaks). In the box `Ctrl+S` applies the text to the pending edits (it does not commit;
  press `Ctrl+S` again on the table to do that), `Ctrl+N` sets NULL, `Esc` cancels (it asks when
  the text changed). From the one-line cell editor `Ctrl+O` or the `[⤢]` marker moves the text
  into the box (Alt+Enter too, for a new line), and a paste that does not fit the cell or
  has line breaks moves there on its own.
- SQL tab: `F5` (or `Ctrl+R`) runs the statement at the cursor (or the selection), `F6` (or `Ctrl+G`) runs everything. Mac function keys are often media keys, so `Ctrl+T` (Safe Mode), `Ctrl+W` (close tab) and `Ctrl+PgUp`/`Ctrl+PgDn` (tabs) do the same as `F4`, `x`, `F7`/`F8`. While a text field (the SQL editor, a cell, the filter line) has the focus, `Ctrl+A/E/W/K/U` edit the text and `?` is a character (use `F1` for help); closing a SQL tab that has text asks first.
- SQL results: after `Tab` into the results the arrows select a cell (a click does too) and `v` shows its whole value, read-only.
- Safe Mode "ask" lists the statements first; `y` or clicking Run runs them (Enter does not), `Esc` cancels, arrows and the wheel scroll the list.
- Files: `Ctrl+X` (or `[Export]`) writes the open table with its filter and sort, or the SQL result, as
  CSV or JSON (CSV has a byte order mark, CRLF lines, and a leading `'` on text a spreadsheet would
  run as a formula). `Ctrl+O` (or `[Import]`) reads a CSV (comma, semicolon, tab or pipe) into a table
  or a new one after a preview; `Ctrl+B` (`[Backup]`) saves a `.sql` file and `Ctrl+L` (`[Restore]`)
  runs one. Ctrl+I is Tab in a terminal, so import is `Ctrl+O`. In the SQL editor `Ctrl+X` cuts a
  selection (it exports when nothing is selected) and `Ctrl+B` moves the cursor, so use the buttons or
  leave the editor first. Path fields take `~` and `Tab` completion and ask before replacing a file
  (`y`); files go to `~/Downloads` (or the current folder) unless you change the path. Safe Mode
  applies to import and restore: "ask" shows the statements, "read only" refuses.
- Sync: `Ctrl+Y` (or `[Sync]` in the top bar, or `y` on the connections screen) copies tables from the
  connection you are on to another saved connection: pick the target (every saved connection but the
  source), the tables, and structure / data / "replace tables that exist". `Enter` shows the SQL in a
  scrollable box (`Esc` returns to the form); `Ctrl+S` or `[Sync]` runs it as one job (the tabs lock
  and leaving asks first; while it runs no other job starts on the workspace). Safe Mode is the target's:
  "ask" lists the statements, and the count in its heading comes from a preview made just before the
  run (when Core lists fewer than 20 the list is the count); "read only" refuses. A table name that
  exists in several Postgres schemas is synced together (the form warns); a MySQL target says its structure changes are saved at once.
- Structure: `t` on a data tab (or `[Structure]`) lists the table's columns (name, type, null,
  default, key); `t` goes back. `a` adds a column, `r` renames, `Enter` or `e` changes type, NULL rule
  and default (SQLite refuses, with Core's message), `-` drops (asks), `R` reloads, and `m` opens the
  table menu: rename, empty (asks), drop (asks, closes the tab). `c` or `+` on the tables pane (or the
  `[+]` button) opens a new-table form with a column list (`+`/`-` in the list add and remove columns).
  Every change shows its SQL first and runs only after `y`; Safe Mode still applies (level 1 asks,
  level 2 refuses). A MySQL column with AUTO_INCREMENT or ON UPDATE is not changed here (use a SQL query, so the attribute is kept). Views are listed but not changed here, and changes wait for pending cell edits.
- `Ctrl+C` quits from anywhere (it asks first when edits are pending); the terminal is restored on exit, on errors, on panics and on SIGTERM/SIGHUP. Pasting text (bracketed paste) goes into the focused field only.

Mouse: click to select or open, double-click a cell to edit it, click a column header to
sort, click the buttons (`Commit`, `Run`, `Disconnect`, the Safe Mode label), scroll with the
wheel and drag the divider between the panes. To select text with the mouse, hold `Shift`
(`Option` in some macOS terminals) while you drag, because the app owns the mouse. Terminals
without mouse support still work with the keyboard alone.

v1 limits: one
colour theme; paging, sorting and filtering ask you to commit or discard pending edits first;
cells are edited as text (a binary column's text is stored as its bytes).

## License

[PolyForm Noncommercial 1.0.0](LICENSE). Free for personal, research, educational and
other noncommercial use. Commercial use is not permitted.

## Development

    make help        # every task
    make dev         # start Postgres + MySQL in Docker, seed them, save both connections
    make tui         # terminal UI on the dev data folder (.kura-dev)
    make web         # web UI on http://127.0.0.1:4649 with the same data
    make check       # clippy + tests
    make db-down     # remove the test containers

The test databases listen on 127.0.0.1 only (Postgres 15432, MySQL 13306, password `kura-dev`).
