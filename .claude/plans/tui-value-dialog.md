# Plan: a "value" dialog to view and edit long cell values in the TUI

**สรุปไทย:** เพิ่ม dialog แบบกรอบเดียวกับ "Discard changes" ไว้ดู/แก้ค่า cell ยาวๆ เต็มๆ แบบหลายบรรทัด ตัดบรรทัดอัตโนมัติ เลื่อนได้. เปิดด้วย `v` บน cell (หรือคลิกปุ่ม [⤢] ระหว่างแก้แบบบรรทัดเดียว / `Ctrl+O` จากช่องแก้) และเปิดเองอัตโนมัติเมื่อกด Enter บนค่าที่ยาวกว่าคอลัมน์หรือมีขึ้นบรรทัดใหม่. ในแท็บ SQL ใช้ `v` ดูค่าแบบอ่านอย่างเดียว. ไม่แตะ web และ core.

## Context

On a phone-sized or normal terminal a cell shows at most 28 columns and the inline editor is one line that scrolls to the cursor, so a 6 KB text value (the user's `files.data` row in Docker Postgres) can only be seen as its last ~27 characters. The user asked for a box like the existing confirm dialogs (`Dialog::Confirm` look) to read and edit the whole value.

## Decisions

- **New dialog** `Dialog::Value` in `src/tui/app.rs` (drawn in `src/tui/ui.rs` with the same border/title/button style as `Confirm`): title `<table>.<column> · row N` (SQL results: `Result · <column> · row N`), body a `ratatui_textarea::TextArea` with `set_wrap_mode(WrapMode::Word)` (fall back to `Glyph`/char wrap if a word is longer than the width), sized ~80% × 70% of the terminal (min 30×8, clamped to the screen), a footer line `<chars> chars · <lines> lines · read-only` or `· editing`, and buttons:
  - data tab: **[Apply ^S] [NULL ^N] [Cancel Esc]**; SQL result: **[Close Esc]** only.
  - Keys inside: all textarea editing keys (Enter = newline, the editing chords stay with the field), PgUp/PgDn/arrows/wheel scroll, `Ctrl+S` = apply to the pending edits (it does **not** commit; the status line then says "Applied — press Ctrl+S again to commit"), `Ctrl+N` = set NULL and apply, `Esc` = cancel (if the text changed, ask "Discard your changes to this value?" with the existing `Confirm`), clicks on the buttons.
- **Opening it (data tab):**
  - `v` on the selected cell, or a double-click when the value is long (see next rule).
  - `Enter`/`e`/double-click open the dialog instead of the inline editor when the current value is longer than the column's display width or contains a newline; short values keep the inline editor.
  - From the inline editor, `Ctrl+O` (and a small `[⤢]` marker drawn at the editor's right edge, clickable) moves the text typed so far into the dialog.
  - Pasting (bracketed paste) into the inline editor that makes the text longer than the editor width or adds a newline switches to the dialog automatically, with the pasted text in place.
- **Applying** goes through the same path as `finish_edit` (same pending-edit bookkeeping, NULL handling, original-value comparison, busy rules — refused with the Busy message while loading/committing), so Safe Mode and commit behaviour are unchanged.
- **SQL tab:** `v` on a result cell (result grid focused) opens the dialog read-only.
- **Binary columns** (`bytea`, `blob`, `varbinary`…): shown and edited as text exactly like the inline editor does today; the footer adds "binary column — text is stored as its bytes".
- **Not in scope:** column resizing, copy-to-clipboard, a hex editor, web or core changes.
- Help overlay, the data/SQL hint lines and README "Terminal UI" gain `v view/edit value` and `Ctrl+O` (from the cell editor).

## Files

`src/tui/app.rs` (dialog type, key/mouse/paste routing), `src/tui/workspace.rs` (opening rules, apply via the `finish_edit` path), `src/tui/ui.rs` (drawing), `src/tui/widgets.rs` if a helper is needed, `src/tui/tests.rs`, `README.md`.

## Tests

`App::handle` tests: `v` opens the dialog with the full value; Enter on a long value opens the dialog, on a short value the inline editor; Ctrl+O from the inline editor carries the typed text; a long paste switches to the dialog; Ctrl+S applies (pending count +1, no Commit action); Ctrl+N sets NULL; Esc with changes asks, without changes closes; busy tab refuses to open; SQL result `v` is read-only (typing does nothing, no Apply button). Render tests at 120x40, 60x20 and 40x12 with a 6 KB lorem value and a Thai multi-line value: wrapped, no panic, buttons visible.

## Done means

`cargo build`, `cargo clippy --all-targets` no warnings; `cargo test` 3/3; tmux check at 120x40 and 60x20 against the running Docker Postgres from `make dev` (data dir `.kura-dev`, table `files` row id 2): open the value with `v`, scroll, edit a word in the middle, Ctrl+S apply, Ctrl+S commit, verify in Postgres with `make psql` that the value changed only there and its length is right; 3/3. Then `reviewer` (code + a look at the captures), commit `feat(tui): view and edit long values in a dialog`, merge to `main`, push.
