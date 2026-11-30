# Kura (蔵)

A terminal database client for SQLite, PostgreSQL and MySQL/MariaDB.

## Install

    make install        # builds a release binary into ~/.cargo/bin/kura
    kura                # the terminal UI, from any folder
    kura --demo         # also adds a small sample SQLite database
    kura update         # pull the latest code into the source folder and reinstall
    kura update --no-pull   # reinstall what is in the source folder now (e.g. local edits)
    kura --version      # version and the git commit it was built from

`kura update` rebuilds from the folder `make install` was run in. It pulls only when that folder
is a clean git checkout with an upstream; with local changes it builds what is there. If you move
the source folder, run `make install` again from the new place. `make uninstall` removes the binary.
Connections and history live in `~/Library/Application Support/Kura`; use `--data-dir DIR` to pick
another folder (`make tui` uses `.kura-dev`).

The web UI was removed in 0.2.0 (so were `--port`, `--no-open` and `--screenshot`); `kura tui` still works as
another name for `kura`.

## Terminal UI

`kura` opens a keyboard and mouse driven interface: connections with groups, tags and Safe Mode
(off / ask first / read only), table data with filters, sorting, inline edits and commit, structure
editing, a SQL editor, CSV/JSON export, CSV import, `.sql` backup and restore and sync between
connections. Safe Mode, read-only connections and primary-key checks on commit
always apply. Two terminal UIs can run on one data folder at the same time.

Keys (press `?` for the list in the app):

- Connections: `Up`/`Down` move, `Enter` connect, `/` search, `n` new, `e` edit, `d` delete, `q` quit.
  `D` duplicates the connection (see Groups), `g` opens the group menu, `H` the query history.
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
- Groups: `g` (or `[Groups]`) opens a menu for the group under the cursor: new group, rename, delete
  (its connections move to no group; nothing is deleted, and it asks first). A group with no
  connection still shows its header. Group headers are stops of `Up`/`Down`/`PgUp`/`PgDn`/`Home`/`End`;
  on one, `Enter` or `Left`/`Right` (or a click on it) folds and opens the group for the session
  (`Left` on a connection goes up to its header). A
  connection moves between groups through the Group field of its form. `D` saves a copy named
  `<name> copy` (`copy 2`, ...) with every setting but the password, which Kura never shows, and opens
  its form: type the password there to save it.
- History: `H` (or `[History]`) lists every statement Kura recorded, newest first, with its time, a
  check or a cross for success, and the connection (marked deleted when it is gone). In a workspace it
  starts on that connection and `a` switches to all of them (a connection shows its current name;
  one that is gone shows the stored name marked deleted). `H` waits while a connect is under way. `/` filters by SQL or connection name,
  `v` shows the whole SQL, `Enter` opens it in a new SQL tab (not run; from the connections screen it
  connects first), `c` copies it, and `X` deletes all of the history after a question that only `y`
  (or a click on the button) answers. `Esc` closes. `H` is a letter inside a text field.
- Copy: in a data grid and in SQL results `y` copies the cell (NULL is empty) and `Y` the row as
  tab-separated text (tabs and line breaks become `\t`, `\n`); in the tables pane `y` copies the
  table name (with its schema on Postgres unless it is `public`); the value box has a `[Copy]`
  button, and `c` copies in the history. Kura runs `pbcopy`, or `wl-copy` or `xclip` where found, and
  otherwise asks the terminal through OSC 52 (in tmux set `set-clipboard on`); Kura cannot tell
  whether a terminal accepted that, so it says "Sent to the terminal", not "Copied", and refuses more
  than 750 KB on that path. On Linux `wl-copy` is tried first, then `xclip`. More than 1 MB is not
  copied at all. `y` and `Y` are letters inside a text field. `KURA_CLIPBOARD=osc52` forces OSC 52 and
  `KURA_CLIPBOARD=cmd:/path/to/program` hands the text to that program on stdin instead, for tests.
- `Ctrl+C` quits from anywhere (it asks first when edits are pending); the terminal is restored on exit, on errors, on panics and on SIGTERM/SIGHUP. Pasting text (bracketed paste) goes into the focused field only.

Mouse: click to select or open, double-click a cell to edit it, click a column header to
sort, click the buttons (`Commit`, `Run`, `Disconnect`, `History`, the Safe Mode label), scroll with the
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
    make check       # clippy + tests
    make db-down     # remove the test containers

The test databases listen on 127.0.0.1 only (Postgres 15432, MySQL 13306, password `kura-dev`).
`kura add-connection` (hidden from `--help` apart from one line) saves a connection from the command
line; `make dev` uses it and passes the password through an environment variable.
