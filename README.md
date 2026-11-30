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

## License

[PolyForm Noncommercial 1.0.0](LICENSE). Free for personal, research, educational and
other noncommercial use. Commercial use is not permitted.
