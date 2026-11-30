use super::app::*;
use super::filedlg::{BackupOpts, ExportSource, FileDlg, Format, ReadFor};
use super::files::{Csv, ImportReq, ImportRow};
use super::model::*;
use super::ui;
use super::workspace::*;
use super::wsfiles::{FileEnv, Loaded};
use super::widgets::{buttons, hit};
use crate::core::{Core, CoreError};
use crate::store::{Connection, Store};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- helpers

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ch(c: char) -> Event {
    key(KeyCode::Char(c))
}

fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn mouse(kind: MouseEventKind, x: u16, y: u16) -> Event {
    Event::Mouse(MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE })
}

fn down(x: u16, y: u16) -> Event {
    mouse(MouseEventKind::Down(MouseButton::Left), x, y)
}

fn center(r: Rect) -> (u16, u16) {
    (r.x + r.width / 2, r.y + r.height / 2)
}

fn conn(id: &str, name: &str, tag: &str, group: &str) -> serde_json::Value {
    json!({ "id": id, "name": name, "driver": "sqlite", "file": format!("/tmp/{name}.db"), "tag": tag, "group": group, "safe_mode": 0, "has_password": false, "connected": false })
}

fn list(items: Vec<serde_json::Value>, groups: &[&str]) -> Msg {
    Msg::Connections(Ok(serde_json::from_value(json!({ "connections": items, "groups": groups })).unwrap()))
}

fn new_app(w: u16, h: u16) -> App {
    let mut app = App::new(Rect::new(0, 0, w, h));
    app.on_msg(list(vec![conn("a", "Alpha", "local", ""), conn("b", "Beta", "production", "Work"), conn("c", "Gamma", "staging", "Work")], &["Work"]));
    app
}

fn opened(safe: u8) -> Opened {
    serde_json::from_value(json!({
        "connection": { "id": "a", "name": "Alpha", "driver": "sqlite", "file": "/tmp/a.db", "tag": "local", "safe_mode": safe, "has_password": false },
        "tables": [ { "schema": "", "name": "customers", "kind": "table" }, { "schema": "", "name": "orders", "kind": "table" }, { "schema": "", "name": "big_orders", "kind": "view" } ]
    }))
    .unwrap()
}

fn customers_page() -> Page {
    serde_json::from_value(json!({
        "columns": [ { "name": "id", "data_type": "INTEGER", "primary_key": true }, { "name": "name", "data_type": "TEXT" }, { "name": "city", "data_type": "TEXT" } ],
        "rows": [ ["1", "Aiko", "Osaka"], ["2", "Somchai", null], ["3", "Mina", "Seoul"] ],
        "total": 3, "page": 0, "page_size": 300, "sql": "SELECT * FROM customers LIMIT 300 OFFSET 0"
    }))
    .unwrap()
}

/// A workspace on connection `a` with the customers table open and loaded.
fn workspace(w: u16, h: u16, safe: u8) -> App {
    let mut app = new_app(w, h);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::LoadPage { seq: 1, .. }]), "{a:?}");
    app.on_msg(page_msg(&app, 1, customers_page()));
    app
}

fn tid(app: &App) -> u64 {
    ws(app).tab().unwrap().id()
}

fn page_msg(app: &App, seq: u64, p: Page) -> Msg {
    Msg::Page { gen: ws(app).gen, tab: tid(app), seq, res: Ok(p) }
}

fn commit_msg(app: &App, res: Result<Committed, CoreError>) -> Msg {
    Msg::Committed { gen: ws(app).gen, tab: tid(app), seq: data(app).commit_seq, res }
}

fn query_msg(app: &App, res: Result<QueryOutcome, CoreError>) -> Msg {
    Msg::Query { gen: ws(app).gen, tab: tid(app), seq: sql_tab(app).seq, res }
}

fn ws(app: &App) -> &Workspace {
    app.ws.as_ref().unwrap()
}

fn data(app: &App) -> &DataTab {
    match ws(app).tab() {
        Some(Tab::Data(d)) => d,
        _ => panic!("no data tab"),
    }
}

fn sql_tab(app: &App) -> &SqlTab {
    match ws(app).tab() {
        Some(Tab::Sql(s)) => s,
        _ => panic!("no sql tab"),
    }
}

fn geo_of(app: &App) -> WsGeo {
    geo(app.size, ws(app).left_user)
}

/// Screen position of a data cell.
fn cell_pos(app: &App, r: usize, c: usize) -> (u16, u16) {
    let d = data(app);
    let g = data_geo(geo_of(app).content);
    let (_, cx, w) = widgets_visible(d).into_iter().find(|(i, _, _)| *i == c).unwrap();
    (g.grid.x + d.gutter() + cx + w / 2, g.grid.y + 1 + (r - d.row_off) as u16)
}

fn widgets_visible(d: &DataTab) -> Vec<(usize, u16, u16)> {
    super::widgets::visible_cols(&d.widths, d.col_off, 200)
}

fn header_pos(app: &App, c: usize) -> (u16, u16) {
    let (x, y) = cell_pos(app, 0, c);
    (x, y - 1)
}

fn render(app: &App) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(app.size.width, app.size.height)).unwrap();
    t.draw(|f| ui::draw(f, app)).unwrap();
    let buf = t.backend().buffer();
    (0..app.size.height).map(|y| (0..app.size.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect()
}

fn screen(app: &App) -> String {
    render(app).join("\n")
}

fn err(msg: &str) -> CoreError {
    CoreError { message: msg.into(), needs_confirm: None }
}

fn confirm_err(sql: &[&str]) -> CoreError {
    CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(sql.iter().map(|s| s.to_string()).collect()) }
}

fn edit_cell(app: &mut App, r: usize, c: usize, text: &str) {
    let (x, y) = cell_pos(app, r, c);
    app.handle(down(x, y));
    app.handle(key(KeyCode::Enter));
    // Replace the whole value.
    for _ in 0..40 {
        app.handle(key(KeyCode::Backspace));
    }
    for t in text.chars() {
        app.handle(ch(t));
    }
    app.handle(key(KeyCode::Enter));
}

// ---------------------------------------------------------------- connections screen

#[test]
fn connections_list_orders_ungrouped_first_then_groups() {
    let app = new_app(100, 30);
    let names: Vec<_> = app.list.order().iter().map(|i| app.list.items[*i].conn.name.clone()).collect();
    assert_eq!(names, ["Alpha", "Beta", "Gamma"]);
    let rows = app.list.rows();
    assert_eq!(rows[0], ListRow::Conn(0));
    assert_eq!(rows[1], ListRow::Header("Work".into()));
    let s = screen(&app);
    assert!(s.contains("▾ Work") && s.contains("Alpha") && s.contains("production"), "{s}");
}

#[test]
fn enter_connects_to_the_selected_connection() {
    let mut app = new_app(100, 30);
    // Alpha, the Work header (a stop of its own), Beta
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Connect(id)] if id == "b"), "{a:?}");
}

#[test]
fn click_selects_a_row_and_double_click_connects() {
    let mut app = new_app(100, 30);
    let g = conn_geo(app.size);
    let t0 = Instant::now();
    // rows: 0 Alpha, 1 header Work, 2 Beta, 3 Gamma
    assert!(app.handle_at(down(10, g.list.y + 3), t0).is_empty());
    assert_eq!(app.list.selected().unwrap().conn.name, "Gamma");
    let a = app.handle_at(down(10, g.list.y + 3), t0 + Duration::from_millis(150));
    assert!(matches!(a.as_slice(), [Action::Connect(id)] if id == "c"), "{a:?}");
    // Two clicks far apart in time are two single clicks.
    let mut app = new_app(100, 30);
    app.handle_at(down(10, g.list.y), t0);
    assert!(app.handle_at(down(10, g.list.y), t0 + Duration::from_secs(2)).is_empty());
    // Clicking a group header selects nothing new.
    app.handle_at(down(10, g.list.y + 1), t0 + Duration::from_secs(5));
    assert_eq!(app.list.selected().unwrap().conn.name, "Alpha");
}

#[test]
fn search_filters_and_escape_clears() {
    let mut app = new_app(100, 30);
    app.handle(ch('/'));
    for c in "gam".chars() {
        app.handle(ch(c));
    }
    assert_eq!(app.list.order().len(), 1);
    assert_eq!(app.list.selected().unwrap().conn.name, "Gamma");
    app.handle(key(KeyCode::Esc));
    assert_eq!(app.list.order().len(), 3);
    // clicking the search line focuses it
    let g = conn_geo(app.size);
    app.handle(down(5, g.search.y));
    assert!(app.list.searching);
}

#[test]
fn wheel_scrolls_the_list_without_moving_the_selection() {
    let mut app = App::new(Rect::new(0, 0, 100, 8));
    app.on_msg(list((0..30).map(|i| conn(&format!("id{i}"), &format!("Conn{i}"), "local", "")).collect(), &[]));
    let g = conn_geo(app.size);
    assert_eq!(app.list.scroll, 0);
    app.handle(mouse(MouseEventKind::ScrollDown, 10, g.list.y + 1));
    assert_eq!(app.list.scroll, 3);
    assert_eq!(app.list.sel, 0);
    app.handle(mouse(MouseEventKind::ScrollUp, 10, g.list.y + 1));
    assert_eq!(app.list.scroll, 0);
}

#[test]
fn quit_keys_and_buttons() {
    let mut app = new_app(100, 30);
    assert!(matches!(app.handle(ch('q')).as_slice(), [Action::Quit]));
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
    let g = conn_geo(app.size);
    let quit = conn_buttons(g.bar).into_iter().find(|b| b.id == CBtn::Quit).unwrap();
    let (x, y) = center(quit.rect);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::Quit]));
}

#[test]
fn delete_asks_first() {
    let mut app = new_app(100, 30);
    assert!(app.handle(ch('d')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::DeleteConn(id), .. }) if id == "a"));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::DeleteConnection(id)] if id == "a"), "{a:?}");
    assert!(app.dialog.is_none());
}

#[test]
fn new_connection_form_builds_a_postgres_connection_and_masks_the_password() {
    let mut app = new_app(100, 30);
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down)); // the form starts on Driver; move to Name
    let f = app.form.as_ref().unwrap();
    assert_eq!(f.current(), Field::Name);
    for c in "Prod DB".chars() {
        app.handle(ch(c));
    }
    // back to Driver, switch to postgres
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Right));
    assert_eq!(app.form.as_ref().unwrap().driver, 1);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    for c in "db.example.com".chars() {
        app.handle(ch(c));
    }
    app.handle(key(KeyCode::Tab));
    for c in "5433".chars() {
        app.handle(ch(c));
    }
    app.handle(key(KeyCode::Tab));
    for c in "app".chars() {
        app.handle(ch(c));
    }
    app.handle(key(KeyCode::Tab));
    assert_eq!(app.form.as_ref().unwrap().current(), Field::Password);
    for c in "hunter2".chars() {
        app.handle(ch(c));
    }
    let shown = screen(&app);
    assert!(!shown.contains("hunter2"), "password must not be drawn:\n{shown}");
    assert!(shown.contains("•••••••"), "{shown}");
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::SaveConnection { id: None, conn, clear_password: false }] => {
            assert_eq!((conn.driver.as_str(), conn.name.as_str(), conn.host.as_str()), ("postgres", "Prod DB", "db.example.com"));
            assert_eq!((conn.port, conn.user.as_str(), conn.password.as_str()), (Some(5433), "app", "hunter2"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn form_rejects_a_bad_port_and_an_empty_sqlite_file() {
    let mut app = new_app(100, 30);
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down)); // the form starts on Driver; move to Name
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.form.as_ref().unwrap().message.as_ref().unwrap().0.contains("SQLite file"));
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    for c in "99999".chars() {
        app.handle(ch(c));
    }
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.form.as_ref().unwrap().message.as_ref().unwrap().0.contains("port"));
}

#[test]
fn editing_a_connection_leaves_the_password_box_empty_so_core_keeps_it() {
    let mut app = App::new(Rect::new(0, 0, 100, 30));
    let mut c = conn("p", "Pg", "staging", "");
    c["driver"] = json!("postgres");
    c["host"] = json!("db.local");
    c["has_password"] = json!(true);
    app.on_msg(list(vec![c], &[]));
    app.handle(ch('e'));
    let f = app.form.as_ref().unwrap();
    assert!(f.password.is_empty() && f.has_pw);
    assert!(f.fields().contains(&Field::ClearPassword));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::SaveConnection { id: Some(id), conn, clear_password: false }] if id == "p" && conn.password.is_empty()), "{a:?}");
    // The clear box turns the flag on.
    let f = app.form.as_mut().unwrap();
    f.focus = f.fields().iter().position(|x| *x == Field::ClearPassword).unwrap();
    app.handle(ch(' '));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::SaveConnection { clear_password: true, .. }]), "{a:?}");
}

#[test]
fn clicking_form_buttons_saves_and_cancels() {
    let mut app = new_app(100, 30);
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down)); // the form starts on Driver; move to Name
    app.handle(ch('x'));
    app.handle(key(KeyCode::Down));
    for c in "/tmp/x.db".chars() {
        app.handle(ch(c));
    }
    let g = form_geo(app.size, app.form.as_ref().unwrap());
    let save = g.buttons.iter().find(|b| b.id == FBtn::Save).unwrap().rect;
    let a = app.handle(down(save.x + 1, save.y));
    assert!(matches!(a.as_slice(), [Action::SaveConnection { .. }]), "{a:?}");
    let cancel = g.buttons.iter().find(|b| b.id == FBtn::Cancel).unwrap().rect;
    app.handle(down(cancel.x + 1, cancel.y));
    assert!(app.form.is_none());
}

// ---------------------------------------------------------------- workspace and data tab

#[test]
fn clicking_a_table_opens_it_once() {
    let mut app = new_app(100, 30);
    app.on_msg(Msg::Opened(Ok(opened(0))));
    assert_eq!(app.screen, Screen::Workspace);
    let g = geo_of(&app);
    let a = app.handle(down(3, g.left.y + 2));
    assert!(matches!(a.as_slice(), [Action::LoadPage { entry, page: 0, .. }] if entry.name == "orders"), "{a:?}");
    app.handle(down(3, g.left.y + 1));
    assert_eq!(ws(&app).tabs.len(), 2);
    // opening an open table switches to it instead of loading it again
    let a = app.handle(down(3, g.left.y + 2));
    assert!(a.is_empty());
    assert_eq!(ws(&app).tabs.len(), 2);
    assert_eq!(ws(&app).active, 0);
}

#[test]
fn header_click_toggles_sort_and_reloads_page_zero() {
    let mut app = workspace(100, 30, 0);
    let (x, y) = header_pos(&app, 1);
    let a = app.handle(down(x, y));
    assert!(matches!(a.as_slice(), [Action::LoadPage { sort: Some((c, false)), page: 0, seq: 2, .. }] if c == "name"), "{a:?}");
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert!(screen(&app).contains("name ▲"), "{}", screen(&app));
    let a = app.handle(down(x, y));
    assert!(matches!(a.as_slice(), [Action::LoadPage { sort: Some((c, true)), .. }] if c == "name"), "{a:?}");
    // another column starts ascending again
    app.on_msg(page_msg(&app, 3, customers_page()));
    let (x2, y2) = header_pos(&app, 2);
    let a = app.handle(down(x2, y2));
    assert!(matches!(a.as_slice(), [Action::LoadPage { sort: Some((c, false)), .. }] if c == "city"), "{a:?}");
}

#[test]
fn keyboard_sorts_the_cursor_column() {
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::Right));
    let a = app.handle(ch('o'));
    assert!(matches!(a.as_slice(), [Action::LoadPage { sort: Some((c, false)), .. }] if c == "name"), "{a:?}");
}

#[test]
fn a_stale_page_answer_is_ignored() {
    let mut app = workspace(100, 30, 0);
    let (x, y) = header_pos(&app, 1);
    app.handle(down(x, y)); // seq 2 in flight
    let mut other = customers_page();
    other.rows.truncate(1);
    app.on_msg(page_msg(&app, 1, other));
    assert_eq!(data(&app).rows.len(), 3);
}

#[test]
fn double_click_opens_the_cell_editor_and_enter_queues_the_edit() {
    let mut app = workspace(100, 30, 0);
    let (x, y) = cell_pos(&app, 1, 1);
    let t0 = Instant::now();
    app.handle_at(down(x, y), t0);
    assert!(data(&app).editor.is_none());
    app.handle_at(down(x, y), t0 + Duration::from_millis(100));
    assert!(data(&app).editor.is_some());
    for _ in 0..10 {
        app.handle(key(KeyCode::Backspace));
    }
    for c in "Somchai D".chars() {
        app.handle(ch(c));
    }
    app.handle(key(KeyCode::Enter));
    let d = data(&app);
    assert!(d.editor.is_none());
    assert_eq!(d.edits.get(&(1, 1)), Some(&Some("Somchai D".to_string())));
    assert_eq!(d.pending(), 1);
    assert!(screen(&app).contains("Commit ^S (1)"), "{}", screen(&app));
}

#[test]
fn escape_cancels_an_edit_and_an_unchanged_value_is_not_a_change() {
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('Z'));
    app.handle(key(KeyCode::Esc));
    assert_eq!(data(&app).pending(), 0);
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Enter));
    assert_eq!(data(&app).pending(), 0);
}

#[test]
fn ctrl_s_sends_a_commit_with_the_edit_keyed_by_primary_key() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 1, 1, "Somchai D");
    let a = app.handle(ctrl('s'));
    match a.as_slice() {
        [Action::Commit { conn, table, changes, confirmed: false, .. }] => {
            assert_eq!((conn.as_str(), table.as_str()), ("a", "customers"));
            assert_eq!(changes, &[ChangeSpec::Update { key: vec![("id".into(), Some("2".into()))], set: vec![("name".into(), Some("Somchai D".into()))] }]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn clicking_commit_sends_the_same_commit_and_success_reloads() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 2, "Kyoto");
    let g = data_geo(geo_of(&app).content);
    let (_, two) = data_buttons(&g, data(&app).pending());
    let commit = two.iter().find(|b| b.id == DBtn::Commit).unwrap().rect;
    let a = app.handle(down(commit.x + 1, commit.y));
    assert!(matches!(a.as_slice(), [Action::Commit { changes, .. }] if changes.len() == 1), "{a:?}");
    let a = app.on_msg(commit_msg(&app, Ok(Committed { affected: 1, sql: vec!["UPDATE".into()] })));
    assert!(a.iter().any(|x| matches!(x, Action::LoadPage { page: 0, seq: 2, .. })), "{a:?}");
    assert!(a.iter().any(|x| matches!(x, Action::RefreshConn { .. })), "the connection is re-read after a commit: {a:?}");
    assert_eq!(data(&app).pending(), 0);
}

#[test]
fn commit_with_nothing_pending_does_nothing() {
    let mut app = workspace(100, 30, 0);
    assert!(app.handle(ctrl('s')).is_empty());
    assert_eq!(app.status.as_ref().unwrap().0, "Nothing to commit");
}

#[test]
fn safe_mode_level_one_shows_the_sql_and_confirming_resends() {
    let mut app = workspace(100, 30, 1);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE \"customers\" SET \"name\" = 'Aiko T' WHERE \"id\" = '1'"]))));
    match &app.dialog {
        Some(Dialog::Review { statements, then: Then::Commit { .. }, .. }) => assert!(statements[0].contains("UPDATE")),
        other => panic!("{other:?}"),
    }
    assert!(screen(&app).contains("UPDATE"), "{}", screen(&app));
    assert_eq!(data(&app).pending(), 1, "edits stay until the commit succeeds");
    // Enter does not confirm a review that arrived by itself; `y` does.
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.dialog.is_some());
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Commit { confirmed: true, changes, .. }] if changes.len() == 1), "{a:?}");
    // Escape instead: nothing is sent and the edit is still there.
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    assert!(app.handle(key(KeyCode::Esc)).is_empty());
    assert!(app.dialog.is_none());
    assert_eq!(data(&app).pending(), 1);
}

#[test]
fn safe_mode_level_two_refusal_is_shown_and_keeps_the_edits() {
    let mut app = workspace(100, 30, 2);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Err(err("Safe Mode: \"Alpha\" is read-only. Turn Safe Mode off to change data or structure."))));
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, .. }) if title == "Commit failed"));
    let s = screen(&app);
    assert!(s.contains("is read-only"), "{s}");
    assert_eq!(data(&app).pending(), 1);
    app.handle(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
}

#[test]
fn discard_asks_then_clears() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "x");
    assert!(app.handle(ctrl('z')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::Discard(_), .. })));
    app.handle(key(KeyCode::Esc));
    assert_eq!(data(&app).pending(), 1);
    // via the button, then yes by clicking
    let g = data_geo(geo_of(&app).content);
    let (_, two) = data_buttons(&g, data(&app).pending());
    let d = two.iter().find(|b| b.id == DBtn::Discard).unwrap().rect;
    app.handle(down(d.x + 1, d.y));
    let dg = dialog_geo(app.size, app.dialog.as_ref().unwrap());
    let yes = dg.buttons.iter().find(|b| b.id == DlgBtn::Yes).unwrap().rect;
    app.handle(down(yes.x + 1, yes.y));
    assert_eq!(data(&app).pending(), 0);
    assert!(app.dialog.is_none());
}

#[test]
fn paging_and_sorting_are_blocked_while_changes_are_pending() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "x");
    assert!(app.handle(ch(']')).is_empty());
    assert!(app.handle(ch('o')).is_empty());
    assert!(app.status.as_ref().unwrap().1);
    let (x, y) = header_pos(&app, 1);
    assert!(app.handle(down(x, y)).is_empty());
}

#[test]
fn add_and_delete_rows_become_insert_and_delete_changes() {
    let mut app = workspace(100, 30, 0);
    app.handle(ch('+'));
    assert_eq!(data(&app).vrows(), 4);
    assert_eq!(data(&app).cur.0, 3);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('N'));
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Up));
    app.handle(ch('-'));
    assert!(data(&app).deleted.contains(&2));
    let changes = data(&app).changes();
    assert_eq!(
        changes,
        vec![
            ChangeSpec::Insert { values: vec![("name".into(), Some("N".into()))] },
            ChangeSpec::Delete { key: vec![("id".into(), Some("3".into()))] },
        ]
    );
    // `-` again un-marks; on an added row it removes the row.
    app.handle(ch('-'));
    assert!(data(&app).deleted.is_empty());
    app.handle(key(KeyCode::Down));
    app.handle(ch('-'));
    assert_eq!(data(&app).vrows(), 3);
}

#[test]
fn null_can_be_set_with_ctrl_n() {
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    app.handle(ctrl('n'));
    app.handle(key(KeyCode::Enter));
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&None));
    assert_eq!(data(&app).changes(), vec![ChangeSpec::Update { key: vec![("id".into(), Some("1".into()))], set: vec![("name".into(), None)] }]);
}

#[test]
fn filter_line_reloads_with_the_parsed_filters() {
    let mut app = workspace(100, 30, 0);
    app.handle(ch('f'));
    for c in "name contains an".chars() {
        app.handle(ch(c));
    }
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::LoadPage { filters, page: 0, .. }] => assert_eq!(filters, &[FilterSpec { column: "name".into(), op: "contains".into(), value: "an".into() }]),
        other => panic!("{other:?}"),
    }
    // a bad line stays open with a message
    app.on_msg(page_msg(&app, 2, customers_page()));
    app.handle(ch('f'));
    for c in " && zzz = 1".chars() {
        app.handle(ch(c));
    }
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(data(&app).filter_edit.is_some());
    assert!(app.status.as_ref().unwrap().1);
}

#[test]
fn wheel_scrolls_the_grid_and_the_tables_list() {
    let mut app = workspace(100, 12, 0);
    let g = geo_of(&app);
    let (x, y) = cell_pos(&app, 0, 1);
    app.handle(mouse(MouseEventKind::ScrollDown, x, y));
    assert_eq!(data(&app).row_off, 2, "clamped to the last row");
    app.handle(mouse(MouseEventKind::ScrollUp, x, y));
    assert_eq!(data(&app).row_off, 0);
    // tables list: 3 tables fit, so it stays at 0
    app.handle(mouse(MouseEventKind::ScrollDown, 3, g.left.y + 1));
    assert_eq!(ws(&app).tscroll, 0);
}

#[test]
fn dragging_the_divider_resizes_the_panes() {
    let mut app = workspace(100, 30, 0);
    let g = geo_of(&app);
    assert_eq!(g.divider.x, 25);
    app.handle(down(g.divider.x, 10));
    assert!(ws(&app).drag);
    app.handle(mouse(MouseEventKind::Drag(MouseButton::Left), 40, 10));
    assert_eq!(geo_of(&app).divider.x, 40);
    app.handle(mouse(MouseEventKind::Up(MouseButton::Left), 40, 10));
    assert!(!ws(&app).drag);
    // dragging without having grabbed the divider does nothing
    app.handle(mouse(MouseEventKind::Drag(MouseButton::Left), 60, 10));
    assert_eq!(geo_of(&app).divider.x, 40);
    // and it cannot be dragged off the screen
    app.handle(down(40, 10));
    app.handle(mouse(MouseEventKind::Drag(MouseButton::Left), 99, 10));
    assert_eq!(geo_of(&app).divider.x, 76);
}

#[test]
fn clicking_the_safe_mode_indicator_opens_the_choice_and_a_click_sets_it() {
    let mut app = workspace(100, 30, 0);
    let g = geo_of(&app);
    let safe = top_buttons(g.top, ws(&app).safe_label()).into_iter().find(|b| b.id == TopBtn::Safe).unwrap();
    let a = app.handle(down(safe.rect.x + 2, 0));
    assert!(matches!(a.as_slice(), [Action::RefreshConn { .. }]), "the level is re-read when the dialog opens: {a:?}");
    assert_eq!(app.dialog, Some(Dialog::Safe { sel: 0 }));
    let dg = dialog_geo(app.size, app.dialog.as_ref().unwrap());
    let opt = safe_option_rect(dg.outer, 2);
    let a = app.handle(down(opt.x + 3, opt.y));
    assert!(matches!(a.as_slice(), [Action::SetSafeMode { id, level: 2, .. }] if id == "a"), "{a:?}");
    app.on_msg(Msg::Safe { gen: ws(&app).gen, res: Ok(SafeSet { safe_mode: 2 }) });
    assert_eq!(ws(&app).conn.conn.safe_mode, 2);
    assert!(screen(&app).contains("Safe: read-only"));
    // keyboard: s, arrow, Enter
    app.handle(ch('s'));
    app.handle(key(KeyCode::Up));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::SetSafeMode { level: 1, .. }]), "{a:?}");
}

#[test]
fn disconnect_button_asks_when_changes_are_pending() {
    let mut app = workspace(100, 30, 0);
    let g = geo_of(&app);
    let dc = top_buttons(g.top, ws(&app).safe_label()).into_iter().find(|b| b.id == TopBtn::Disconnect).unwrap();
    let a = app.handle(down(dc.rect.x + 1, 0));
    assert!(matches!(a.as_slice(), [Action::Disconnect(id)] if id == "a"));
    assert_eq!(app.screen, Screen::Connections);

    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "x");
    assert!(app.handle(key(KeyCode::F(3))).is_empty());
    assert_eq!(app.screen, Screen::Workspace);
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Disconnect(_)]));
    assert_eq!(app.screen, Screen::Connections);
}

#[test]
fn tab_close_button_and_pending_marker() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "x");
    assert!(screen(&app).contains("*customers"), "{}", screen(&app));
    let g = geo_of(&app);
    let (hits, _) = ws(&app).tab_hits(g.tabbar);
    let close = hits[0].close;
    app.handle(down(close.x, close.y));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::CloseTab(_), .. })));
    app.handle(key(KeyCode::Enter));
    assert!(ws(&app).tabs.is_empty());
}

// ---------------------------------------------------------------- sql tab

fn sql_workspace(w: u16, h: u16, safe: u8) -> App {
    let mut app = new_app(w, h);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    app.handle(ch('n'));
    app
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        if c == '\n' {
            app.handle(key(KeyCode::Enter));
        } else {
            app.handle(ch(c));
        }
    }
}

#[test]
fn f5_runs_the_statement_at_the_cursor_and_f6_runs_all() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1;\nSELECT 2;");
    let a = app.handle(key(KeyCode::F(5)));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, confirmed: false, seq: 1, .. }] if sql.trim() == "SELECT 2"), "{a:?}");
    // a second run waits for the first one's answer
    assert!(app.handle(key(KeyCode::F(5))).is_empty());
    assert_eq!(app.status.as_ref().unwrap().0, BUSY);
    app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Home));
    let a = app.handle(key(KeyCode::F(5)));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql.trim() == "SELECT 1"), "{a:?}");
    app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    let a = app.handle(ctrl('g'));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql == "SELECT 1;\nSELECT 2;"), "{a:?}");
}

#[test]
fn run_buttons_are_clickable() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1; SELECT 2");
    let g = sql_geo(geo_of(&app).content);
    let (run, _) = sql_buttons(&g, 0);
    let all = run.iter().find(|b| b.id == SBtn::RunAll).unwrap().rect;
    let a = app.handle(down(all.x + 1, all.y));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql == "SELECT 1; SELECT 2"), "{a:?}");
    app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    let one = run.iter().find(|b| b.id == SBtn::Run).unwrap().rect;
    let a = app.handle(down(one.x + 1, one.y));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql.trim() == "SELECT 2"), "{a:?}");
}

#[test]
fn running_an_empty_editor_does_nothing() {
    let mut app = sql_workspace(100, 30, 0);
    assert!(app.handle(key(KeyCode::F(5))).is_empty());
    assert_eq!(app.status.as_ref().unwrap().0, "Nothing to run");
}

#[test]
fn query_result_renders_and_result_buttons_switch() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1");
    app.handle(key(KeyCode::F(6)));
    let out: QueryOutcome = serde_json::from_value(json!({
        "results": [
            { "columns": ["n", "who"], "rows": [["1", "Aiko"], ["2", null]], "affected": 0, "truncated": false },
            { "columns": [], "rows": [], "affected": 3, "truncated": false }
        ],
        "ms": 4
    }))
    .unwrap();
    app.on_msg(query_msg(&app, Ok(out)));
    let s = screen(&app);
    assert!(s.contains("Aiko") && s.contains("NULL") && s.contains("Result 1/2") && s.contains("2 row(s)"), "{s}");
    let g = sql_geo(geo_of(&app).content);
    let (_, nav) = sql_buttons(&g, 2);
    let next = nav.iter().find(|b| b.id == SBtn::NextResult).unwrap().rect;
    app.handle(down(next.x + 1, next.y));
    assert!(screen(&app).contains("3 row(s) affected"), "{}", screen(&app));
}

#[test]
fn sql_safe_mode_confirm_and_refusal() {
    let mut app = sql_workspace(100, 30, 1);
    type_text(&mut app, "DELETE FROM customers");
    app.handle(key(KeyCode::F(5)));
    app.on_msg(query_msg(&app, Err(confirm_err(&["DELETE FROM customers"]))));
    assert!(matches!(&app.dialog, Some(Dialog::Review { statements, then: Then::RunSql(_, sql), .. }) if statements[0] == "DELETE FROM customers" && sql == "DELETE FROM customers"));
    assert!(app.handle(key(KeyCode::Enter)).is_empty(), "Enter must not run it");
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::RunSql { confirmed: true, sql, seq: 2, .. }] if sql == "DELETE FROM customers"), "{a:?}");

    let mut app = sql_workspace(100, 30, 2);
    type_text(&mut app, "DELETE FROM customers");
    app.handle(key(KeyCode::F(5)));
    app.on_msg(query_msg(&app, Err(err("Safe Mode: \"Alpha\" is read-only. Turn Safe Mode off to change data or structure."))));
    assert!(app.dialog.is_none());
    assert!(sql_tab(&app).error.as_ref().unwrap().contains("is read-only"));
    assert!(screen(&app).contains("is read-only"), "{}", screen(&app));
}

#[test]
fn tab_cycles_focus_and_f7_f8_switch_tabs() {
    let mut app = workspace(100, 30, 0);
    app.handle(ch('n'));
    assert_eq!(ws(&app).tabs.len(), 2);
    assert_eq!(ws(&app).active, 1);
    app.handle(key(KeyCode::F(7)));
    assert_eq!(ws(&app).active, 0);
    app.handle(key(KeyCode::F(8)));
    assert_eq!(ws(&app).active, 1);
    assert_eq!(ws(&app).focus, Focus::Content);
    app.handle(key(KeyCode::Tab));
    assert_eq!(sql_tab(&app).focus, SqlFocus::Results);
    app.handle(key(KeyCode::Tab));
    assert_eq!(ws(&app).focus, Focus::Tables);
    app.handle(key(KeyCode::Tab));
    assert_eq!(ws(&app).focus, Focus::Content);
    // typing 'n' or 's' in the editor is text, not a command
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    assert_eq!(sql_tab(&app).focus, SqlFocus::Editor);
    type_text(&mut app, "nsdx?");
    assert_eq!(sql_tab(&app).text(), "nsdx?");
    assert!(app.dialog.is_none() && !app.help && ws(&app).tabs.len() == 2);
}

#[test]
fn statement_at_respects_quotes_comments_and_trailing_blanks() {
    let sql = "SELECT 'a;b'; -- c;d\nSELECT 2;\n";
    assert_eq!(statement_at(sql, 3), "SELECT 'a;b'");
    assert!(statement_at(sql, 24).trim().ends_with("SELECT 2"));
    // after the final `;` the statement before is used
    assert!(statement_at(sql, sql.chars().count()).trim().ends_with("SELECT 2"));
    assert_eq!(statement_at("", 0), "");
    assert_eq!(statement_at("/* x; */ SELECT 1", 12).trim(), "/* x; */ SELECT 1");
}

// ---------------------------------------------------------------- help, quit, errors

#[test]
fn help_lists_keys_and_the_selection_note() {
    let mut app = new_app(100, 40);
    app.handle(ch('?'));
    assert!(app.help);
    let s = screen(&app);
    assert!(s.contains("Ctrl+S"), "{s}");
    // The list has outgrown one screen: the note sits at the end, a scroll away.
    for _ in 0..40 {
        app.handle(key(KeyCode::Down));
    }
    let s = screen(&app);
    assert!(s.contains("hold Shift") || s.contains("Shift (Option"), "{s}");
    app.handle(ch('x'));
    assert!(!app.help);
    // on a small screen it scrolls to the note
    let mut app = new_app(60, 20);
    app.handle(ch('?'));
    for _ in 0..80 {
        app.handle(key(KeyCode::Down));
    }
    assert!(screen(&app).contains("terminals) while you drag"), "{}", screen(&app));
}

#[test]
fn connect_failure_and_task_failure_are_shown() {
    let mut app = new_app(100, 30);
    app.handle(key(KeyCode::Enter));
    assert!(app.busy.is_some());
    app.on_msg(Msg::Opened(Err(err("unable to open database file"))));
    assert!(app.busy.is_none());
    assert!(screen(&app).contains("unable to open database file"));
    assert_eq!(app.screen, Screen::Connections);
    // the user is waiting for this answer, so it is a dialog they close themselves
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, .. }) if title == "Could not connect"), "{:?}", app.dialog);
    app.handle(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    app.handle(key(KeyCode::Enter));
    app.on_msg(Msg::Failed { gen: None, message: "Internal error".into() });
    assert!(screen(&app).contains("Internal error"));
    assert!(app.busy.is_none() && app.dialog.is_none());
    // in a workspace a task failure is still a dialog
    let mut app = workspace(100, 30, 0);
    app.on_msg(Msg::Failed { gen: Some(ws(&app).gen), message: "Internal error".into() });
    assert!(matches!(&app.dialog, Some(Dialog::Message { lines, .. }) if lines[0] == "Internal error"), "{:?}", app.dialog);
}

#[test]
fn answers_on_the_connections_screen_never_open_a_dialog() {
    let mut app = new_app(100, 30);
    app.on_msg(Msg::Connections(Err(err("database is locked"))));
    assert!(app.dialog.is_none());
    assert!(app.status.as_ref().is_some_and(|(m, e)| m.contains("database is locked") && *e), "{:?}", app.status);
    // a failed Connect is the answer the user is waiting for, so it still opens its dialog
    app.on_msg(Msg::Opened(Err(err("refused"))));
    assert!(matches!(&app.dialog, Some(Dialog::Message { lines, .. }) if lines[0] == "refused"), "{:?}", app.dialog);
    app.handle(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    app.on_msg(Msg::Failed { gen: None, message: "boom".into() });
    assert!(app.dialog.is_none());
    assert!(matches!(app.handle(ch('q')).as_slice(), [Action::Quit]));
}

#[test]
fn answers_of_a_closed_workspace_are_dropped_after_f3() {
    let mut app = workspace(100, 30, 0);
    let (gen, tab) = (ws(&app).gen, tid(&app));
    assert!(matches!(app.handle(key(KeyCode::F(3))).as_slice(), [Action::Disconnect(_)]));
    assert_eq!(app.screen, Screen::Connections);
    app.status = None;
    let late = [
        Msg::Failed { gen: Some(gen), message: "Internal error while running that action".into() },
        Msg::Safe { gen, res: Err(err("gone")) },
        Msg::Page { gen, tab, seq: 1, res: Err(err("gone")) },
        Msg::Committed { gen, tab, seq: 1, res: Err(err("gone")) },
        Msg::Query { gen, tab, seq: 1, res: Err(confirm_err(&["DELETE FROM t"])) },
    ];
    for m in late {
        app.on_msg(m);
        assert!(app.dialog.is_none(), "{:?}", app.dialog);
        assert!(app.status.is_none(), "{:?}", app.status);
    }
    assert!(matches!(app.handle(ch('q')).as_slice(), [Action::Quit]));
}

#[test]
fn q_quits_from_the_connections_screen_whatever_arrived_just_before() {
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::F(3)));
    app.on_msg(Msg::Closed);
    app.on_msg(Msg::Connections(Err(err("database is locked"))));
    app.on_msg(Msg::Failed { gen: None, message: "boom".into() });
    assert!(matches!(app.handle(ch('q')).as_slice(), [Action::Quit]));
}

// ---------------------------------------------------------------- rendering

#[test]
fn renders_do_not_panic_at_small_and_odd_sizes() {
    for (w, h) in [(60, 20), (40, 12), (20, 6), (1, 1), (0, 0), (200, 60)] {
        let mut apps = vec![new_app(w, h), workspace(w, h, 0), sql_workspace(w, h, 1)];
        let mut form = new_app(w, h);
        form.handle(ch('n'));
        let mut help = new_app(w, h);
        help.handle(ch('?'));
        let mut dlg = workspace(w, h, 0);
        dlg.handle(key(KeyCode::F(4)));
        let mut edit = workspace(w, h, 0);
        edit.handle(key(KeyCode::Enter));
        let mut conf = workspace(w, h, 1);
        conf.on_msg(commit_msg(&conf, Err(confirm_err(&["UPDATE x SET y = 1"]))));
        apps.extend([form, help, dlg, edit, conf]);
        for app in &apps {
            render(app);
        }
    }
}

#[test]
fn small_terminal_keeps_the_workspace_usable() {
    let mut app = workspace(60, 20, 1);
    let s = screen(&app);
    for needle in ["Alpha", "Safe: ask", "Disconnect", "customers", "Aiko", "Commit ^S", "page 1/1"] {
        assert!(s.contains(needle), "missing {needle:?} at 60x20:\n{s}");
    }
    // the same click targets work there
    let (x, y) = header_pos(&app, 1);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::LoadPage { sort: Some(_), .. }]));
}

#[test]
fn wide_and_thai_text_keeps_the_grid_aligned() {
    let mut app = workspace(100, 30, 0);
    let mut p = customers_page();
    p.rows[0][1] = Some("สวัสดีครับ".into());
    p.rows[1][1] = Some("蔵蔵蔵".into());
    app.on_msg(Msg::Opened(Ok(opened(0))));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, p));
    // A wide char fills two cells; the second one is blank in the buffer dump.
    let s = screen(&app).replace(' ', "");
    assert!(s.contains("สวัสดีครับ") && s.contains("蔵蔵蔵"), "{s}");
}

#[test]
fn wrap_breaks_at_spaces_and_keeps_indent() {
    let w = wrap(&["  one two three four".to_string(), "short".to_string()], 12);
    assert_eq!(w, ["  one two", "  three four", "short"]);
    assert_eq!(wrap(&["abcdefghijklmnop".to_string()], 8), ["abcdefgh", "ijklmnop"]);
}

#[test]
fn buttons_helper_is_what_the_toolbar_uses() {
    let b = buttons(0, 0, 40, &[("A", 1), ("B", 2)]);
    assert_eq!(hit(&b, 1, 0), Some(1));
}

// ---------------------------------------------------------------- against a real database

fn temp_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("kura-tui-{}", uuid::Uuid::new_v4()))
}

/// Run an action the way the event loop does and hand the answer to the app.
async fn run(core: &Core, app: &mut App, action: Action) -> Vec<Action> {
    let msg = super::exec(core, action).await;
    app.on_msg(msg)
}

#[tokio::test]
async fn app_and_core_together_on_a_sqlite_file() {
    let dir = temp_dir();
    let st = Store::new(dir.clone()).unwrap();
    crate::core::seed_demo(&st).await.unwrap();
    let core = Core::new(st);
    let mut app = App::new(Rect::new(0, 0, 120, 40));

    // list, connect
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    assert_eq!(app.list.items.len(), 1);
    let a = app.handle(key(KeyCode::Enter));
    for a in a {
        run(&core, &mut app, a).await;
    }
    assert_eq!(app.screen, Screen::Workspace);
    assert_eq!(ws(&app).tables.len(), 3);

    // open customers (second table, after the big_orders view), loaded through Core::table_page
    app.handle(key(KeyCode::Down));
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(data(&app).entry.name, "customers");
    assert_eq!(data(&app).rows.len(), 5);
    assert_eq!(data(&app).total, 5);

    // sort by name descending via the header
    let (x, y) = header_pos(&app, 1);
    for _ in 0..2 {
        for a in app.handle(down(x, y)) {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(data(&app).rows[0][1].as_deref(), Some("Somchai Dee"));

    // edit a cell and commit
    edit_cell(&mut app, 0, 3, "Bangkok City");
    for a in app.handle(ctrl('s')) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Committed 1 statement(s), 1 row(s) affected"));
    assert_eq!(data(&app).pending(), 0);
    assert_eq!(data(&app).rows[0][3].as_deref(), Some("Bangkok City"));

    // SQL tab: run a query
    app.handle(ch('n'));
    type_text(&mut app, "SELECT name FROM customers WHERE city = 'Bangkok City'");
    for a in app.handle(key(KeyCode::F(5))) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(sql_tab(&app).text(), "SELECT name FROM customers WHERE city = 'Bangkok City'");
    assert_eq!(sql_tab(&app).results[0].rows, vec![vec![Some("Somchai Dee".to_string())]], "{:?}", sql_tab(&app).error);

    // Safe Mode 1: the confirm shows the SQL, confirming runs it
    for a in app.handle(key(KeyCode::F(4))) {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(ch('1')) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(ws(&app).conn.conn.safe_mode, 1);
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    // clear the editor and type an INSERT
    for _ in 0..80 {
        app.handle(key(KeyCode::Backspace));
    }
    type_text(&mut app, "INSERT INTO customers (name) VALUES ('Zed')");
    for a in app.handle(key(KeyCode::F(5))) {
        run(&core, &mut app, a).await;
    }
    assert!(matches!(&app.dialog, Some(Dialog::Review { statements, .. }) if statements[0].contains("INSERT INTO customers")), "{:?}", app.dialog);
    for a in app.handle(ch('y')) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(sql_tab(&app).results[0].affected, 1);

    // Safe Mode 2: the INSERT is refused by Core and shown
    for a in app.handle(key(KeyCode::F(4))) {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(ch('2')) {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(key(KeyCode::F(5))) {
        run(&core, &mut app, a).await;
    }
    assert!(app.dialog.is_none());
    assert!(sql_tab(&app).error.as_ref().unwrap().contains("read-only"), "{:?}", sql_tab(&app).error);
    let n = core.run_query(ws(&app).id(), "SELECT COUNT(*) FROM customers", false).await.unwrap();
    assert_eq!(n["results"][0]["rows"][0][0], json!("6"));

    // the commit path refuses too, and the edits stay
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::F(7)));
    edit_cell(&mut app, 0, 3, "Nope");
    for a in app.handle(ctrl('s')) {
        run(&core, &mut app, a).await;
    }
    assert!(matches!(&app.dialog, Some(Dialog::Message { lines, .. }) if lines[0].contains("read-only")), "{:?}", app.dialog);
    assert_eq!(data(&app).pending(), 1);

    // disconnect and the list shows it closed
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(key(KeyCode::F(3))) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(app.screen, Screen::Connections);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn saving_testing_and_deleting_connections_go_through_core() {
    let dir = temp_dir();
    let core = Core::new(Store::new(dir.clone()).unwrap());
    let mut app = App::new(Rect::new(0, 0, 100, 30));
    let file = dir.join("x.sqlite");
    std::fs::write(&file, b"").unwrap();
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down)); // the form starts on Driver; move to Name
    app.handle(ch('M'));
    app.handle(key(KeyCode::Down));
    type_text(&mut app, &file.to_string_lossy());
    for a in app.handle(ctrl('t')) {
        run(&core, &mut app, a).await;
    }
    assert!(app.form.as_ref().unwrap().message.as_ref().unwrap().0.starts_with("Connected in"), "{:?}", app.form.as_ref().unwrap().message);
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert!(app.form.is_none());
    assert_eq!(app.list.items.len(), 1);
    assert_eq!(app.list.items[0].conn.name, "M");
    assert_eq!(app.list.items[0].conn.tag, "local");
    // edit renames; delete removes
    app.handle(ch('e'));
    app.handle(ch('2'));
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(app.list.items[0].conn.name, "M2");
    app.handle(ch('d'));
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert!(app.list.items.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = Connection::default();
}

#[tokio::test]
async fn commit_at_safe_level_one_asks_core_first_and_then_writes() {
    let dir = temp_dir();
    let st = Store::new(dir.clone()).unwrap();
    let id = crate::core::seed_demo(&st).await.unwrap();
    let core = Core::new(st);
    core.set_safe_mode(&id, 1).await.unwrap();
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    app.handle(key(KeyCode::Down));
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    edit_cell(&mut app, 0, 3, "Osaka City");
    for a in app.handle(ctrl('s')) {
        run(&core, &mut app, a).await;
    }
    // Core refused to write without a yes, and its SQL is what the dialog shows.
    match &app.dialog {
        Some(Dialog::Review { statements, then: Then::Commit { .. }, .. }) => assert!(statements[0].contains("UPDATE") && statements[0].contains("Osaka City"), "{statements:?}"),
        other => panic!("{other:?}"),
    }
    let city = || async { core.run_query(&id, "SELECT city FROM customers WHERE id = 1", false).await.unwrap()["results"][0]["rows"][0][0].clone() };
    assert_eq!(city().await, json!("Osaka"));
    for a in app.handle(ch('y')) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(city().await, json!("Osaka City"));
    assert_eq!(data(&app).pending(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- review follow-ups

fn many_rows(n: usize) -> Page {
    let rows: Vec<_> = (1..=n).map(|i| json!([i.to_string(), format!("Person {i}"), "Town"])).collect();
    serde_json::from_value(json!({
        "columns": [ { "name": "id", "data_type": "INTEGER", "primary_key": true }, { "name": "name", "data_type": "TEXT" }, { "name": "city", "data_type": "TEXT" } ],
        "rows": rows, "total": n, "page": 0, "page_size": 300, "sql": "SELECT * FROM customers"
    }))
    .unwrap()
}

fn workspace_rows(w: u16, h: u16, safe: u8, n: usize) -> App {
    let mut app = new_app(w, h);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, many_rows(n)));
    app
}

fn the_changes(a: &[Action]) -> Vec<ChangeSpec> {
    match a {
        [Action::Commit { changes, .. }] => changes.clone(),
        other => panic!("expected one commit, got {other:?}"),
    }
}

#[test]
fn probe_confirm_sends_changes_not_shown() {
    let mut app = workspace(100, 30, 1);
    edit_cell(&mut app, 0, 1, "Aiko T");
    let sent = the_changes(&app.handle(ctrl('s')));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE one"]))));
    // Something else changes the tab while the question is open (a late message, say).
    if let Some(Tab::Data(d)) = app.ws.as_mut().unwrap().tabs.get_mut(0) {
        d.deleted.insert(1);
        d.edits.insert((2, 2), Some("surprise".into()));
    }
    let confirmed = the_changes(&app.handle(ch('y')));
    assert_eq!(confirmed, sent, "a yes sends the list that was reviewed");
    assert_eq!(confirmed.len(), 1);
}

#[test]
fn probe_double_commit() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "Aiko T");
    assert_eq!(the_changes(&app.handle(ctrl('s'))).len(), 1);
    assert!(app.handle(ctrl('s')).is_empty(), "second Ctrl+S while committing");
    assert_eq!(app.status.as_ref().unwrap().0, BUSY);
    let g = data_geo(geo_of(&app).content);
    let (_, two) = data_buttons(&g, data(&app).pending());
    let c = two.iter().find(|b| b.id == DBtn::Commit).unwrap().rect;
    assert!(app.handle(down(c.x + 1, c.y)).is_empty(), "clicking Commit while committing");
    // An answer for an older request is not the answer.
    app.on_msg(Msg::Committed { gen: ws(&app).gen, tab: tid(&app), seq: 99, res: Ok(Committed::default()) });
    assert!(data(&app).committing);
    let a = app.on_msg(commit_msg(&app, Ok(Committed { affected: 1, sql: vec!["UPDATE".into()] })));
    assert!(a.iter().any(|x| matches!(x, Action::LoadPage { .. })));
    // and the same answer twice does not reload twice
    let again = app.on_msg(commit_msg(&app, Ok(Committed::default())));
    assert!(!again.iter().any(|x| matches!(x, Action::LoadPage { .. })), "{again:?}");
}

#[test]
fn probe_edit_during_commit_is_lost() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    for k in [ch('+'), ch('-'), ch('u'), ch('o'), ch(']'), ch('f'), ch('r')] {
        let a = app.handle(k.clone());
        assert!(a.is_empty(), "{k:?} sent {a:?}");
        assert_eq!(app.status.as_ref().unwrap().0, BUSY, "{k:?}");
    }
    // an edit is queued for the commit's answer, not opened
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.status.as_ref().unwrap().0, OPENING);
    // from here on `e` is text for the cell, not a second request
    assert!(app.handle(ch('e')).is_empty());
    assert_eq!(data(&app).pending_edit.as_ref().unwrap().text, "e");
    let d = data(&app);
    assert!(d.editor.is_none() && d.filter_edit.is_none() && d.pending_edit.is_some());
    assert_eq!((d.added.len(), d.deleted.len(), d.pending()), (0, 0, 1));
    // a double-click on a cell and Discard are held too
    let (x, y) = cell_pos(&app, 1, 1);
    let t0 = Instant::now();
    app.handle_at(down(x, y), t0);
    app.handle_at(down(x, y), t0 + Duration::from_millis(50));
    assert!(data(&app).editor.is_none());
    assert!(app.handle(ctrl('z')).is_empty() && app.dialog.is_none());
}

#[test]
fn probe_edit_during_reload_is_lost() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Ok(Committed { affected: 1, sql: vec!["UPDATE".into()] })));
    assert!(data(&app).loading);
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(data(&app).editor.is_none());
    assert_eq!(app.status.as_ref().unwrap().0, OPENING);
    // the page that comes back opens the editor that was asked for
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert!(data(&app).editor.is_some() && data(&app).pending_edit.is_none());
}

#[test]
fn probe_confirm_dialog_long_list() {
    let mut app = workspace_rows(60, 20, 1, 40);
    for _ in 0..30 {
        app.handle(ch('-'));
        app.handle(key(KeyCode::Down));
    }
    assert_eq!(data(&app).deleted.len(), 30);
    app.handle(ctrl('s'));
    let sql: Vec<String> = (1..=30).map(|i| format!("DELETE FROM \"customers\" WHERE \"id\" = '{i}'")).collect();
    let refs: Vec<&str> = sql.iter().map(String::as_str).collect();
    app.on_msg(commit_msg(&app, Err(confirm_err(&refs))));
    let s = screen(&app);
    assert!(s.contains("Safe Mode asks before changes. 30 statements"), "{s}");
    assert!(s.contains("Alpha"), "{s}");
    assert!(s.contains("│ 1. DELETE FROM"), "{s}");
    assert!(s.contains("and ") && s.contains("more (scroll)"), "not all fit, so it says so:\n{s}");
    assert!(!s.contains("30. DELETE"), "{s}");
    assert!(s.contains("y or click [Run] = run · Esc = cancel"), "{s}");
    // scrolling reaches the last statement, and then nothing is hidden
    assert!(app.handle(key(KeyCode::Enter)).is_empty(), "Enter does not run it");
    app.handle(key(KeyCode::End));
    let s = screen(&app);
    assert!(s.contains("│ 30. DELETE"), "{s}");
    assert!(!s.contains("more (scroll)"), "{s}");
    // every statement is seen at some scroll position
    let mut seen = std::collections::BTreeSet::new();
    app.handle(key(KeyCode::Home));
    for _ in 0..200 {
        let s = screen(&app);
        for i in 1..=30 {
            if s.contains(&format!("│ {i}. DELETE")) {
                seen.insert(i);
            }
        }
        app.handle(key(KeyCode::Down));
    }
    assert_eq!(seen.len(), 30, "{seen:?}");
    // wheel and PgUp/PgDn move it too
    app.handle(key(KeyCode::Home));
    app.handle(mouse(MouseEventKind::ScrollDown, 30, 10));
    assert!(!screen(&app).contains("│ 1. DELETE"));
    app.handle(key(KeyCode::PageUp));
    assert!(screen(&app).contains("│ 1. DELETE"));
    // y runs exactly the 30 deletes; clicking [Run] does the same
    let sent = the_changes(&app.handle(ch('y')));
    assert_eq!(sent.len(), 30);
}

#[test]
fn review_dialog_buttons_run_or_cancel() {
    let mut app = workspace(100, 30, 1);
    edit_cell(&mut app, 0, 1, "x");
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE a"]))));
    let g = dialog_geo(app.size, app.dialog.as_ref().unwrap());
    let no = g.buttons.iter().find(|b| b.id == DlgBtn::No).unwrap().rect;
    assert!(app.handle(down(no.x + 1, no.y)).is_empty());
    assert!(app.dialog.is_none());
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE a"]))));
    let g = dialog_geo(app.size, app.dialog.as_ref().unwrap());
    let yes = g.buttons.iter().find(|b| b.id == DlgBtn::Yes).unwrap().rect;
    let a = app.handle(down(yes.x + 1, yes.y));
    assert!(matches!(a.as_slice(), [Action::Commit { confirmed: true, .. }]), "{a:?}");
}

#[test]
fn probe_stale_page_from_old_workspace() {
    let mut app = workspace(100, 30, 0);
    let (old_gen, old_tab) = (ws(&app).gen, tid(&app));
    let a = app.handle(key(KeyCode::F(3)));
    assert!(matches!(a.as_slice(), [Action::Disconnect(_)]));
    assert!(app.ws.is_none());
    // answers that arrive after the workspace is gone change nothing
    app.on_msg(Msg::Page { gen: old_gen, tab: old_tab, seq: 1, res: Ok(customers_page()) });
    app.on_msg(Msg::Query { gen: old_gen, tab: old_tab, seq: 1, res: Err(confirm_err(&["DELETE x"])) });
    app.on_msg(Msg::Committed { gen: old_gen, tab: old_tab, seq: 1, res: Err(confirm_err(&["DELETE x"])) });
    assert!(app.dialog.is_none());
    // connect again: the new workspace has its own generation and its own tab ids
    app.handle(key(KeyCode::Enter));
    app.on_msg(Msg::Opened(Ok(opened(0))));
    assert_ne!(ws(&app).gen, old_gen);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    let new_tab = tid(&app);
    assert_ne!(new_tab, old_tab);
    // even with the new tab's id and seq, an answer of the old generation is dropped
    app.on_msg(Msg::Page { gen: old_gen, tab: new_tab, seq: 1, res: Ok(many_rows(7)) });
    assert!(data(&app).loading && data(&app).rows.is_empty());
    app.on_msg(Msg::ConnInfo { gen: old_gen, epoch: 0, res: Ok(Some(serde_json::from_value(json!({ "id": "a", "name": "Renamed", "driver": "sqlite", "safe_mode": 2 })).unwrap())) });
    assert_eq!(ws(&app).conn.conn.name, "Alpha");
    app.on_msg(page_msg(&app, 1, customers_page()));
    assert_eq!(data(&app).rows.len(), 3);
}

#[test]
fn quit_with_pending_edits_asks_first() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "x");
    assert!(app.handle(ctrl('c')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::Quit, .. }) if lines[0] == "Quit and drop 1 pending change(s)?"));
    // cancelling keeps everything
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none() && data(&app).pending() == 1);
    // a second Ctrl+C at the question quits, and so does yes
    app.handle(ctrl('c'));
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
    assert!(matches!(app.handle(key(KeyCode::Enter)).as_slice(), [Action::Quit]));
    // nothing pending: no question
    let mut app = workspace(100, 30, 0);
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
    let mut app = new_app(100, 30);
    assert!(matches!(app.handle(ch('q')).as_slice(), [Action::Quit]));
}

#[test]
fn paste_goes_into_the_focused_field_as_text() {
    // cell editor: a multi-line paste moves to the value box with its line breaks, and nothing in it runs as a command
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    for _ in 0..12 {
        app.handle(key(KeyCode::Backspace));
    }
    let a = app.handle(Event::Paste("d\ns\nx\r\n?\n".into()));
    assert!(a.is_empty());
    assert!(!app.help && app.screen == Screen::Workspace);
    assert_eq!(value_dlg(&app).text(), "d\ns\nx\n?");
    app.handle(ctrl('s'));
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&Some("d\ns\nx\n?".to_string())));
    // outside any field it is ignored: `d` would have disconnected
    let mut app = workspace(100, 30, 0);
    app.handle(Event::Paste("d\n".into()));
    assert_eq!(app.screen, Screen::Workspace);
    assert_eq!(data(&app).pending(), 0);
    // the SQL editor keeps its newlines
    let mut app = sql_workspace(100, 30, 0);
    app.handle(Event::Paste("SELECT 1;\r\nSELECT 2;".into()));
    assert_eq!(sql_tab(&app).text(), "SELECT 1;\nSELECT 2;");
    // the search box on the connections screen
    let mut app = new_app(100, 30);
    app.handle(ch('/'));
    app.handle(Event::Paste("gam\nma".into()));
    assert_eq!(app.list.search.text(), "gam ma");
    // a form field
    app.handle(key(KeyCode::Esc));
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down)); // the form starts on Driver; move to Name
    app.handle(Event::Paste("Name\nwith break".into()));
    assert_eq!(app.form.as_ref().unwrap().name.text(), "Name with break");
}

#[test]
fn the_connection_is_reread_and_the_label_follows() {
    let mut app = workspace(100, 30, 0);
    let a = app.handle(ch('s'));
    assert!(matches!(a.as_slice(), [Action::RefreshConn { id, .. }] if id == "a"));
    let fresh: ConnItem = serde_json::from_value(json!({ "id": "a", "name": "Alpha", "driver": "sqlite", "file": "/tmp/a.db", "tag": "production", "safe_mode": 2 })).unwrap();
    app.on_msg(Msg::ConnInfo { gen: ws(&app).gen, epoch: 0, res: Ok(Some(fresh)) });
    assert!(screen(&app).contains("Safe: read-only"));
    assert_eq!(ws(&app).conn.conn.tag, "production");
    // a failed or empty re-read leaves the label alone
    app.on_msg(Msg::ConnInfo { gen: ws(&app).gen, epoch: 0, res: Ok(None) });
    app.on_msg(Msg::ConnInfo { gen: ws(&app).gen, epoch: 0, res: Err(err("boom")) });
    assert_eq!(ws(&app).conn.conn.safe_mode, 2);
    // query answers re-read it too
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1");
    app.handle(ctrl('r'));
    let a = app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    assert!(a.iter().any(|x| matches!(x, Action::RefreshConn { .. })), "{a:?}");
    app.handle(ctrl('r'));
    let a = app.on_msg(query_msg(&app, Err(err("no such table"))));
    assert!(a.iter().any(|x| matches!(x, Action::RefreshConn { .. })), "{a:?}");
}

#[test]
fn ctrl_keys_do_what_the_f_keys_do() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1; SELECT 2");
    let a = app.handle(ctrl('r'));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql.trim() == "SELECT 2"), "{a:?}");
    app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    let a = app.handle(ctrl('g'));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql == "SELECT 1; SELECT 2"), "{a:?}");
    app.on_msg(query_msg(&app, Ok(QueryOutcome::default())));
    let a = app.handle(ctrl('t'));
    assert!(matches!(&app.dialog, Some(Dialog::Safe { .. })) && matches!(a.as_slice(), [Action::RefreshConn { .. }]));
    app.handle(key(KeyCode::Esc));
    // tabs: Ctrl+PgUp/PgDn and Ctrl+W
    let mut app = workspace(100, 30, 0);
    app.handle(ch('n'));
    assert_eq!(ws(&app).active, 1);
    app.handle(Event::Key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL)));
    assert_eq!(ws(&app).active, 0);
    app.handle(Event::Key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL)));
    assert_eq!(ws(&app).active, 1);
    // an empty SQL tab closes with Ctrl+W once the editor does not have the focus
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    app.handle(ctrl('w'));
    assert_eq!(ws(&app).tabs.len(), 1);
    app.handle(key(KeyCode::Tab));
    // in a cell editor Ctrl+W is the editor's, not a tab command
    app.handle(key(KeyCode::Enter));
    app.handle(ctrl('w'));
    assert_eq!(ws(&app).tabs.len(), 1);
}

#[test]
fn hints_fit_small_terminals_and_buttons_keep_their_order() {
    let app = workspace(60, 20, 0);
    let s = screen(&app);
    let status = s.lines().last().unwrap();
    assert!(status.contains("^S commit"), "{status}");
    let mut app = workspace(40, 12, 0);
    edit_cell(&mut app, 0, 1, "x");
    let s = screen(&app);
    assert!(s.contains("[Commit (1)]") && s.contains("[Discard]"), "{s}");
    let app = workspace(40, 12, 0);
    let s = screen(&app);
    assert!(s.contains("[Commit]") && s.contains("[Discard]"), "{s}");
    // and the Tables hint
    let mut app = workspace(100, 30, 0);
    app.handle(key(KeyCode::Tab));
    assert!(screen(&app).lines().last().unwrap().contains("^T Safe Mode"));
}

#[test]
fn a_long_sqlite_path_is_cut_from_the_left() {
    let mut app = App::new(Rect::new(0, 0, 80, 12));
    let mut c = conn("p", "Shop", "local", "");
    c["file"] = json!("/Users/someone/Library/Application Support/Kura/a/very/deep/folder/sample.sqlite");
    app.on_msg(list(vec![c], &[]));
    let s = screen(&app);
    assert!(s.contains("…") && s.contains("sample.sqlite"), "{s}");
}

#[test]
fn review_wraps_a_long_statement_under_its_number() {
    let mut app = workspace(60, 20, 1);
    edit_cell(&mut app, 0, 1, "x");
    app.handle(ctrl('s'));
    let long = format!("UPDATE \"customers\" SET \"name\" = '{}' WHERE \"id\" = '1'", "abcdefghij".repeat(8));
    app.on_msg(commit_msg(&app, Err(confirm_err(&[long.as_str(), "DELETE FROM t"]))));
    let s = screen(&app);
    assert!(s.contains("│ 1. UPDATE"), "{s}");
    assert!(s.contains("│    ") && s.contains("jabcdefghij"), "continuation is indented, nothing is cut:\n{s}");
    assert!(s.contains("2. DELETE FROM t"), "{s}");
    assert!(!s.contains("more (scroll)"), "{s}");
    let flat: String = s.lines().filter(|l| l.contains('│')).flat_map(|l| l.chars().filter(|c| c.is_alphanumeric())).collect();
    assert!(flat.contains(&"abcdefghij".repeat(8)), "the whole value is still there:\n{s}");
}

#[test]
fn editing_chords_stay_with_the_sql_editor() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT one two");
    // Ctrl+E is "end of line": the cursor moves and nothing runs
    app.handle(key(KeyCode::Home));
    assert!(app.handle(ctrl('e')).is_empty());
    assert_eq!(sql_tab(&app).ta.cursor().1, "SELECT one two".len());
    // Ctrl+A goes home, also without running anything
    assert!(app.handle(ctrl('a')).is_empty());
    assert_eq!(sql_tab(&app).ta.cursor().1, 0);
    // Ctrl+W deletes a word and keeps the tab
    app.handle(ctrl('e'));
    assert!(app.handle(ctrl('w')).is_empty());
    assert_eq!(sql_tab(&app).text(), "SELECT one ");
    assert_eq!(ws(&app).tabs.len(), 1);
    assert!(app.dialog.is_none());
    // Ctrl+K (delete to end of line) and Ctrl+U (undo) are the textarea's too
    app.handle(ctrl('a'));
    app.handle(ctrl('k'));
    assert_eq!(sql_tab(&app).text(), "");
    app.handle(ctrl('u'));
    assert_eq!(sql_tab(&app).text(), "SELECT one ");
    app.handle(ctrl('a'));
    app.handle(ctrl('k'));
    // Ctrl+G runs everything, in the editor too
    type_text(&mut app, "SELECT 1; SELECT 2");
    let a = app.handle(ctrl('g'));
    assert!(matches!(a.as_slice(), [Action::RunSql { sql, .. }] if sql == "SELECT 1; SELECT 2"), "{a:?}");
}

#[test]
fn closing_a_sql_tab_with_text_asks_by_every_route() {
    // `x` with the results focused, Ctrl+W outside the editor, and the × click
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1");
    app.handle(key(KeyCode::Tab));
    assert_eq!(sql_tab(&app).focus, SqlFocus::Results);
    app.handle(ch('x'));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::CloseTab(_), .. }) if lines[0] == "Close SQL 1 and drop its text?"), "{:?}", app.dialog);
    assert_eq!(ws(&app).tabs.len(), 1);
    app.handle(key(KeyCode::Esc));
    app.handle(ctrl('w'));
    assert!(app.dialog.is_some() && ws(&app).tabs.len() == 1);
    app.handle(key(KeyCode::Esc));
    let (hits, _) = ws(&app).tab_hits(geo_of(&app).tabbar);
    let close = hits[0].close;
    app.handle(down(close.x, close.y));
    assert!(app.dialog.is_some() && ws(&app).tabs.len() == 1);
    app.handle(key(KeyCode::Enter));
    assert!(ws(&app).tabs.is_empty());
    // an empty SQL tab just closes
    let mut app = sql_workspace(100, 30, 0);
    app.handle(key(KeyCode::Tab));
    app.handle(ch('x'));
    assert!(app.dialog.is_none() && ws(&app).tabs.is_empty());
}

fn pending_review(app: &mut App) {
    edit_cell(app, 0, 1, "x");
    assert_eq!(the_changes(&app.handle(ctrl('s'))).len(), 1);
}

#[test]
fn probe_review_replaces_quit_dialog() {
    let mut app = workspace(100, 30, 1);
    pending_review(&mut app);
    // the user asks to quit while the commit is in flight; the review arrives under that question
    app.handle(ctrl('c'));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::Quit, .. })));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::Quit, .. })), "the open question stays: {:?}", app.dialog);
    assert!(app.status.as_ref().unwrap().0.starts_with("Changes not sent — answer the open question"), "{:?}", app.status);
    assert!(!data(&app).committing);
    assert_eq!(data(&app).pending(), 1);
    // Enter answers the quit question and sends no commit
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Quit]), "{a:?}");
    // cancelling instead keeps the edit, and Ctrl+S offers the review again
    let mut app = workspace(100, 30, 1);
    pending_review(&mut app);
    app.handle(ctrl('c'));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    assert!(app.handle(key(KeyCode::Esc)).is_empty());
    assert_eq!(data(&app).pending(), 1);
    assert_eq!(the_changes(&app.handle(ctrl('s'))).len(), 1);
}

#[test]
fn probe_review_replaces_disconnect_dialog() {
    let mut app = workspace(100, 30, 1);
    pending_review(&mut app);
    app.handle(key(KeyCode::F(3)));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::Disconnect, .. })));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::Disconnect, .. })), "{:?}", app.dialog);
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Disconnect(_)]), "no Commit: {a:?}");
    // the same for a SQL review arriving under an open question
    let mut app = sql_workspace(100, 30, 1);
    type_text(&mut app, "DELETE FROM t");
    app.handle(key(KeyCode::F(5)));
    app.handle(key(KeyCode::F(4)));
    app.on_msg(query_msg(&app, Err(confirm_err(&["DELETE FROM t"]))));
    assert!(matches!(&app.dialog, Some(Dialog::Safe { .. })));
    assert!(!sql_tab(&app).running);
    assert!(app.status.as_ref().unwrap().0.contains("Changes not sent"));
}

/// A table that is still loading (request 2, a reload) with the cursor on its first cell.
fn reloading(w: u16, h: u16) -> App {
    let mut app = workspace(w, h, 0);
    assert!(matches!(app.handle(ch('r')).as_slice(), [Action::LoadPage { seq: 2, .. }]));
    app
}

#[test]
fn text_typed_after_a_refused_enter_goes_into_the_editor() {
    let mut app = reloading(100, 30);
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert_eq!(app.status.as_ref().unwrap().0, OPENING);
    // what the user types is kept: not run as commands, not dropped
    let text = "SELECT count(*) FROM customers";
    for c in text.chars() {
        assert!(app.handle(ch(c)).is_empty(), "{c}");
    }
    assert_eq!((app.screen, app.dialog.is_none(), ws(&app).tabs.len()), (Screen::Workspace, true, 1), "'n' must not open a SQL tab");
    assert_eq!(data(&app).pending_edit.as_ref().unwrap().text, text);
    assert_eq!(data(&app).added.len() + data(&app).deleted.len() + data(&app).pending(), 0);
    assert!(app.status.as_ref().unwrap().0.contains("30 character(s) typed"), "{:?}", app.status);
    app.on_msg(page_msg(&app, 2, customers_page()));
    // the cell is `id`, 1 character wide: the text opens in the box, after what the cell holds
    let Some(Dialog::Value(v)) = &app.dialog else { panic!("{:?}", app.dialog) };
    assert_eq!(v.text(), format!("1{text}"));
    assert!(data(&app).pending_edit.is_none());
    assert_eq!(app.status.as_ref().unwrap().0, "", "the waiting message goes once the editor is open");
}

#[test]
fn text_that_fits_the_cell_lands_in_the_inline_editor() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    for c in " Jr".chars() {
        app.handle(ch(c));
    }
    app.on_msg(page_msg(&app, 2, customers_page()));
    let ed = data(&app).editor.as_ref().expect("editor");
    assert_eq!((ed.row, ed.col, ed.le.text()), (0, 1, "Aiko Jr".to_string()));
    // and Enter stores it
    app.handle(key(KeyCode::Enter));
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&Some("Aiko Jr".to_string())));
}

#[test]
fn a_paste_after_a_refused_enter_is_kept_too() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    app.handle(Event::Paste("a\nb\n".into()));
    assert_eq!(data(&app).pending_edit.as_ref().unwrap().text, "a\nb");
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert_eq!(value_dlg(&app).text(), "Aikoa\nb");
}

#[test]
fn esc_cancels_the_waiting_edit_and_drops_what_was_typed() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Enter));
    app.handle(ch('h'));
    app.handle(ch('i'));
    assert!(app.handle(key(KeyCode::Esc)).is_empty());
    assert!(data(&app).pending_edit.is_none());
    assert!(app.status.as_ref().unwrap().0.contains("2 typed character(s) dropped"), "{:?}", app.status);
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert!(data(&app).editor.is_none() && app.dialog.is_none());
    // keys are commands again
    app.handle(ch('+'));
    assert_eq!(data(&app).added.len(), 1);
}

#[test]
fn a_failed_load_drops_the_waiting_edit_with_a_note() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Enter));
    for c in "abc".chars() {
        app.handle(ch(c));
    }
    app.on_msg(Msg::Page { gen: ws(&app).gen, tab: tid(&app), seq: 2, res: Err(err("connection lost")) });
    assert!(data(&app).editor.is_none() && data(&app).pending_edit.is_none() && app.dialog.is_none());
    let note = &app.status.as_ref().unwrap().0;
    assert!(note.contains("page did not load") && note.contains("3 typed character(s) dropped"), "{note}");
}

#[test]
fn a_waiting_edit_survives_the_commit_and_opens_after_the_reload() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('x'));
    app.on_msg(commit_msg(&app, Ok(Committed { affected: 1, sql: vec!["UPDATE".into()] })));
    assert!(data(&app).loading && data(&app).editor.is_none(), "still waiting for the reload");
    app.on_msg(page_msg(&app, 2, customers_page()));
    let ed = data(&app).editor.as_ref().expect("editor");
    assert_eq!(ed.le.text(), "Aikox");
}

#[test]
fn a_failed_commit_drops_the_waiting_edit() {
    let mut app = workspace(100, 30, 0);
    edit_cell(&mut app, 0, 1, "Aiko T");
    app.handle(ctrl('s'));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('x'));
    app.on_msg(commit_msg(&app, Err(err("duplicate key"))));
    assert!(data(&app).pending_edit.is_none() && data(&app).editor.is_none());
    assert!(app.status.as_ref().unwrap().0.contains("1 typed character(s) dropped"), "{:?}", app.status);
}

#[test]
fn a_waiting_edit_is_dropped_when_the_row_is_gone() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('q'));
    let mut p = customers_page();
    p.rows.truncate(1);
    app.on_msg(page_msg(&app, 2, p));
    // the cursor is clamped onto the last row, which is fine; a page with no rows is not
    assert!(data(&app).editor.is_some());
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Enter));
    app.handle(ch('q'));
    let mut p = customers_page();
    p.rows.clear();
    app.on_msg(page_msg(&app, 2, p));
    assert!(data(&app).editor.is_none() && app.dialog.is_none());
    assert!(app.status.as_ref().unwrap().0.contains("no cell under the cursor"), "{:?}", app.status);
}

#[test]
fn a_waiting_edit_of_another_generation_or_seq_is_not_opened() {
    let mut app = reloading(100, 30);
    app.handle(key(KeyCode::Enter));
    app.handle(ch('x'));
    // an answer of an older request is not the answer
    app.on_msg(page_msg(&app, 1, customers_page()));
    assert!(data(&app).pending_edit.is_some() && data(&app).editor.is_none());
    // a request made in another generation is dropped, not opened
    let gen = ws(&app).gen;
    if let Some(Tab::Data(d)) = app.ws.as_mut().unwrap().tabs.get_mut(0) {
        d.pending_edit.as_mut().unwrap().gen = gen + 1;
    }
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert!(data(&app).editor.is_none() && data(&app).pending_edit.is_none());
    assert!(app.status.as_ref().unwrap().0.contains("1 typed character(s) dropped"), "{:?}", app.status);
}

#[test]
fn typing_with_no_waiting_edit_is_unchanged() {
    let mut app = workspace(100, 30, 0);
    app.handle(ch('+'));
    assert_eq!(data(&app).added.len(), 1);
    app.handle(key(KeyCode::Enter));
    app.handle(ch('z'));
    assert_eq!(data(&app).editor.as_ref().unwrap().le.text(), "z");
    app.handle(key(KeyCode::Esc));
    app.handle(ch('n'));
    assert_eq!(ws(&app).tabs.len(), 2, "n opens a SQL tab");
}

#[test]
fn a_double_click_on_a_busy_tab_waits_for_the_page() {
    let mut app = reloading(100, 30);
    let (x, y) = cell_pos(&app, 0, 1);
    let t0 = Instant::now();
    app.handle_at(down(x, y), t0);
    app.handle_at(down(x, y), t0 + Duration::from_millis(50));
    assert!(data(&app).pending_edit.is_some() && data(&app).editor.is_none());
    app.on_msg(page_msg(&app, 2, customers_page()));
    assert!(data(&app).editor.is_some());
}

#[test]
fn a_paste_drops_its_trailing_newline() {
    let mut e = super::widgets::LineEdit::new("");
    e.paste("one\ntwo\r\n\n");
    assert_eq!(e.text(), "one two");
}

#[test]
fn a_connection_read_older_than_a_safe_mode_change_is_dropped() {
    let mut app = workspace(100, 30, 0);
    let a = app.handle(ch('s'));
    let Action::RefreshConn { epoch: old, .. } = a[0] else { panic!("{a:?}") };
    let a = app.handle(ch('2'));
    assert!(matches!(a.as_slice(), [Action::SetSafeMode { level: 2, .. }]), "{a:?}");
    app.on_msg(Msg::Safe { gen: ws(&app).gen, res: Ok(SafeSet { safe_mode: 2 }) });
    let stale: ConnItem = serde_json::from_value(json!({ "id": "a", "name": "Alpha", "driver": "sqlite", "safe_mode": 0 })).unwrap();
    app.on_msg(Msg::ConnInfo { gen: ws(&app).gen, epoch: old, res: Ok(Some(stale)) });
    assert_eq!(ws(&app).conn.conn.safe_mode, 2, "the older read must not undo the change");
    // a read started after the change is believed
    let a = app.handle(ch('s'));
    let Action::RefreshConn { epoch: fresh, .. } = a[0] else { panic!("{a:?}") };
    let item: ConnItem = serde_json::from_value(json!({ "id": "a", "name": "Alpha", "driver": "sqlite", "safe_mode": 1 })).unwrap();
    app.on_msg(Msg::ConnInfo { gen: ws(&app).gen, epoch: fresh, res: Ok(Some(item)) });
    assert_eq!(ws(&app).conn.conn.safe_mode, 1);
}

#[test]
fn the_sql_hint_names_f1_while_typing() {
    let mut app = sql_workspace(100, 30, 0);
    let last = |a: &App| screen(a).lines().last().unwrap().to_string();
    assert!(last(&app).contains("F1 help") && !last(&app).contains("? help"), "{}", last(&app));
    app.handle(key(KeyCode::Tab));
    assert!(last(&app).contains("? help"), "{}", last(&app));
}

// ---------------------------------------------------------------- the value dialog

fn lorem(bytes: usize) -> String {
    let words = ["lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed", "do"];
    let mut s = String::new();
    let mut i = 0;
    while s.len() < bytes {
        s.push_str(words[i % words.len()]);
        s.push_str(&i.to_string());
        s.push(' ');
        i += 1;
    }
    s.truncate(bytes);
    s
}

const THAI: &str = "สวัสดีครับ นี่คือค่าที่ยาวมาก\nบรรทัดที่สอง มีภาษาไทยและตัวเลข 12345\n\nบรรทัดที่สี่";

fn long_page() -> Page {
    serde_json::from_value(json!({
        "columns": [ { "name": "id", "data_type": "integer", "primary_key": true }, { "name": "body", "data_type": "text" }, { "name": "data", "data_type": "bytea" } ],
        "rows": [ ["1", lorem(6000), "tiny"], ["2", THAI, null], ["3", "short", "x"], ["4", "a\nb", "y"] ],
        "total": 4, "page": 0, "page_size": 300, "sql": "SELECT * FROM notes LIMIT 300 OFFSET 0"
    }))
    .unwrap()
}

/// The first data tab of a workspace, loaded with `long_page`, cursor on the `body` column.
fn long_workspace(w: u16, h: u16, safe: u8) -> App {
    let mut app = new_app(w, h);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, long_page()));
    app.handle(key(KeyCode::Right));
    app
}

fn value_dlg(app: &App) -> &ValueDlg {
    match &app.dialog {
        Some(Dialog::Value(v)) => v,
        d => panic!("no value dialog: {d:?}"),
    }
}

fn row_down(app: &mut App, n: usize) {
    for _ in 0..n {
        app.handle(key(KeyCode::Down));
    }
}

#[test]
fn v_opens_the_whole_value_in_a_dialog() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    let v = value_dlg(&app);
    assert_eq!(v.text(), lorem(6000));
    assert_eq!(v.title, "customers.body · row 1");
    assert!(!v.read_only() && !v.binary);
    let s = screen(&app);
    assert!(s.contains("6000 chars · 1 lines · editing") && s.contains("[Apply ^S]") && s.contains("[NULL ^N]") && s.contains("[Cancel Esc]"), "{s}");
    // a NULL cell opens as NULL, and typing replaces it
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    app.handle(ch('v'));
    let v = value_dlg(&app);
    assert!(v.null && v.binary && v.text().is_empty());
    assert!(screen(&app).contains("binary column"), "{}", screen(&app));
    app.handle(ch('Z'));
    assert!(!value_dlg(&app).null && value_dlg(&app).value() == Some("Z".into()));
}

#[test]
fn enter_opens_the_dialog_for_long_or_multi_line_values_and_the_editor_for_short_ones() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Enter));
    assert_eq!(value_dlg(&app).text(), lorem(6000));
    assert!(data(&app).editor.is_none());
    app.handle(key(KeyCode::Esc));
    // a multi-line value that is short
    app.handle(key(KeyCode::Down));
    app.handle(ch('e'));
    assert_eq!(value_dlg(&app).text(), THAI);
    app.handle(key(KeyCode::Esc));
    // a short value keeps the one-line editor
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    assert!(app.dialog.is_none() && data(&app).editor.is_some());
    app.handle(key(KeyCode::Esc));
    // a line break alone is enough, however short the value
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    assert_eq!(value_dlg(&app).text(), "a\nb");
    assert!(screen(&app).contains("3 chars · 2 lines"), "{}", screen(&app));
}

#[test]
fn double_click_on_a_long_value_opens_the_dialog() {
    let mut app = long_workspace(100, 30, 0);
    let (x, y) = cell_pos(&app, 0, 1);
    let t0 = Instant::now();
    app.handle_at(down(x, y), t0);
    app.handle_at(down(x, y), t0 + Duration::from_millis(100));
    assert_eq!(value_dlg(&app).text(), lorem(6000));
    assert!(data(&app).editor.is_none());
}

#[test]
fn ctrl_o_moves_the_typed_text_into_the_dialog() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('!'));
    app.handle(key(KeyCode::Left));
    assert!(data(&app).editor.is_some());
    app.handle(ctrl('o'));
    assert!(data(&app).editor.is_none());
    let v = value_dlg(&app);
    assert_eq!(v.text(), "short!");
    // the cursor stayed where it was
    assert_eq!(v.ta.cursor().1, 5);
}

#[test]
fn the_marker_in_the_editor_opens_the_dialog() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    assert!(screen(&app).contains("[⤢]"), "{}", screen(&app));
    let g = data_geo(geo_of(&app).content);
    let d = data(&app);
    let r = editor_rect(d, g.grid, d.editor.as_ref().unwrap()).unwrap();
    let m = editor_split(r).1.unwrap();
    app.handle(down(m.x + 1, m.y));
    assert_eq!(value_dlg(&app).text(), "short");
}

#[test]
fn a_long_paste_switches_to_the_dialog_and_a_short_one_stays_inline() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.handle(Event::Paste(" ok".into()));
    assert!(app.dialog.is_none());
    assert_eq!(data(&app).editor.as_ref().unwrap().le.text(), "short ok");
    let long = lorem(500);
    app.handle(Event::Paste(long.clone()));
    assert!(data(&app).editor.is_none());
    assert_eq!(value_dlg(&app).text(), format!("short ok{long}"));
    // a paste into the box keeps its line breaks
    app.handle(Event::Paste("\nend".into()));
    assert!(value_dlg(&app).text().ends_with(&format!("{long}\nend")));
}

#[test]
fn ctrl_s_in_the_dialog_applies_without_committing() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ctrl('s'));
    // nothing changed: no pending edit
    assert!(app.dialog.is_none() && data(&app).pending() == 0);
    app.handle(ch('v'));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('Z'));
    let a = app.handle(ctrl('s'));
    assert!(a.is_empty(), "{a:?}");
    assert!(app.dialog.is_none());
    assert_eq!(data(&app).pending(), 1);
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&Some(format!("\nZ{}", lorem(6000)))));
    assert!(app.status.as_ref().is_some_and(|(m, err)| m.contains("Applied") && m.contains("commit") && !err), "{:?}", app.status);
    // the next Ctrl+S on the table is the commit
    assert!(matches!(app.handle(ctrl('s')).as_slice(), [Action::Commit { .. }]));
}

#[test]
fn the_dialog_apply_goes_through_safe_mode_like_an_inline_edit() {
    let mut app = long_workspace(100, 30, 1);
    app.handle(ch('v'));
    app.handle(ch('Q'));
    app.handle(ctrl('s'));
    let a = app.handle(ctrl('s'));
    let Some(Action::Commit { changes, confirmed: false, .. }) = a.first() else { panic!("{a:?}") };
    assert!(matches!(&changes[0], ChangeSpec::Update { set, .. } if set[0].0 == "body" && set[0].1.as_deref().is_some_and(|t| t.starts_with('Q'))));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE notes SET body = '…'"]))));
    assert!(matches!(app.dialog, Some(Dialog::Review { .. })));
}

#[test]
fn ctrl_n_in_the_dialog_sets_null() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ctrl('n'));
    assert!(app.dialog.is_none());
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&None));
    assert!(screen(&app).contains("NULL"));
}

#[test]
fn escape_in_the_dialog_asks_only_when_something_changed() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    app.handle(ch('v'));
    app.handle(ch('x'));
    app.handle(key(KeyCode::Esc));
    assert!(value_dlg(&app).asking.is_some());
    let s = screen(&app);
    assert!(s.contains("Discard your changes to this value?") && s.contains("[Discard]") && s.contains("[Keep editing]"), "{s}");
    // "no" keeps the text where it was
    app.handle(ch('n'));
    assert!(value_dlg(&app).asking.is_none());
    assert!(value_dlg(&app).text().starts_with('x'));
    app.handle(key(KeyCode::Esc));
    app.handle(ch('y'));
    assert!(app.dialog.is_none());
    assert_eq!(data(&app).pending(), 0);
}

#[test]
fn the_dialog_buttons_can_be_clicked() {
    let mut app = long_workspace(100, 30, 0);
    let click = |app: &mut App, id: DlgBtn| {
        let d = app.dialog.clone().unwrap();
        let b = dialog_geo(app.size, &d).buttons.into_iter().find(|b| b.id == id).unwrap().rect;
        app.handle(down(b.x + 1, b.y));
    };
    app.handle(ch('v'));
    app.handle(ch('Z'));
    click(&mut app, DlgBtn::Yes);
    assert_eq!(data(&app).pending(), 1);
    app.handle(ch('v'));
    click(&mut app, DlgBtn::Null);
    assert_eq!(data(&app).edits.get(&(0, 1)), Some(&None));
    app.handle(ch('v'));
    app.handle(ch('Z'));
    click(&mut app, DlgBtn::No);
    click(&mut app, DlgBtn::Yes);
    assert!(app.dialog.is_none());
}

#[test]
fn the_dialog_is_refused_while_the_tab_is_busy() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Char('r')));
    assert!(data(&app).loading);
    app.handle(ch('v'));
    assert!(app.dialog.is_none());
    assert!(app.status.as_ref().is_some_and(|(m, e)| m == OPENING && *e), "{:?}", app.status);
    // it opens when the page is back
    app.on_msg(page_msg(&app, 2, long_page()));
    assert!(matches!(app.dialog, Some(Dialog::Value(_))));
    // a load that starts while the box is open refuses the apply and keeps the text
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ch('Z'));
    let id = tid(&app);
    app.dialog = None;
    app.handle(ch('v'));
    app.handle(ch('Z'));
    if let Some(Tab::Data(d)) = app.ws.as_mut().unwrap().tabs.iter_mut().find(|t| t.id() == id) {
        d.loading = true;
    }
    app.handle(ctrl('s'));
    assert!(value_dlg(&app).text().starts_with('Z'));
    assert!(app.status.as_ref().is_some_and(|(m, _)| m == BUSY), "{:?}", app.status);
    assert_eq!(data(&app).pending(), 0);
}

#[test]
fn a_row_marked_for_deletion_does_not_open_the_dialog() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('-'));
    app.handle(ch('v'));
    assert!(app.dialog.is_none());
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("marked for deletion")), "{:?}", app.status);
}

fn sql_results_app() -> App {
    sql_results_app_sized(100, 30)
}

fn sql_results_app_sized(w: u16, h: u16) -> App {
    let mut app = sql_workspace(w, h, 0);
    type_text(&mut app, "SELECT 1");
    app.handle(key(KeyCode::F(6)));
    let out: QueryOutcome = serde_json::from_value(json!({
        "results": [ { "columns": ["n", "text"], "rows": [["1", lorem(300)], ["2", null]], "affected": 0, "truncated": false } ],
        "ms": 4
    }))
    .unwrap();
    app.on_msg(query_msg(&app, Ok(out)));
    app
}

#[test]
fn v_on_a_sql_result_cell_is_read_only() {
    let mut app = sql_results_app();
    // in the editor `v` is a letter
    app.handle(ch('v'));
    assert!(app.dialog.is_none() && sql_tab(&app).text().ends_with("v"));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Right));
    app.handle(ch('v'));
    let v = value_dlg(&app);
    assert!(v.read_only());
    assert_eq!(v.text(), lorem(300));
    assert_eq!(v.title, "Result · text · row 1");
    let s = screen(&app);
    assert!(s.contains("300 chars · 1 lines · read-only") && s.contains("[Close Esc]") && !s.contains("[Apply"), "{s}");
    // typing, pasting and Ctrl+S change nothing
    app.handle(ch('x'));
    app.handle(key(KeyCode::Enter));
    app.handle(Event::Paste("zzz".into()));
    app.handle(ctrl('s'));
    app.handle(ctrl('n'));
    assert_eq!(value_dlg(&app).text(), lorem(300));
    assert!(!value_dlg(&app).changed());
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    // a NULL cell, and the Close button
    app.handle(key(KeyCode::Down));
    app.handle(ch('v'));
    assert!(value_dlg(&app).null);
    let b = dialog_geo(app.size, app.dialog.as_ref().unwrap()).buttons[0].rect;
    app.handle(down(b.x + 1, b.y));
    assert!(app.dialog.is_none());
}

#[test]
fn clicking_a_result_cell_selects_it() {
    let mut app = sql_results_app();
    app.handle(key(KeyCode::Tab));
    let g = sql_geo(geo_of(&app).content);
    app.handle(down(g.res_grid.x + 8, g.res_grid.y + 2));
    assert_eq!(sql_tab(&app).cur, (1, 1));
    app.handle(ch('v'));
    assert!(value_dlg(&app).null);
}

#[test]
fn the_dialog_wraps_scrolls_and_stays_drawn_at_every_size() {
    for (w, h) in [(120, 40), (60, 20), (40, 12)] {
        for (label, down_rows) in [("lorem", 0), ("thai", 1)] {
            let mut app = long_workspace(w, h, 0);
            row_down(&mut app, down_rows);
            app.handle(ch('v'));
            let rows = render(&app);
            let s = rows.join("\n");
            let g = value_view(app.size, value_dlg(&app));
            assert!(g.outer.width >= 30.min(w) && g.outer.height >= 8.min(h), "{label} {w}x{h}");
            assert!(s.contains("[Apply") && s.contains("[Cancel"), "{label} {w}x{h}\n{s}");
            assert!(s.contains("chars") && s.contains("lines"), "{label} {w}x{h}\n{s}");
            // the text is wrapped: it shows on more than one row of the box
            let inside: Vec<&String> = rows.iter().skip(g.text.y as usize).take(g.text.height as usize).collect();
            if label == "lorem" {
                assert!(inside.iter().all(|r| r.contains("lorem") || r.contains("ipsum") || r.contains("dolor") || r.contains("sit") || r.contains("amet") || r.contains("elit")), "{label} {w}x{h}\n{s}");
            } else {
                assert!(s.contains("สวัสดีครับ") && s.contains("บรรทัดที่สอง"), "{label} {w}x{h}\n{s}");
            }
            // scrolling to the end shows the tail and does not panic
            for _ in 0..3 {
                app.handle(key(KeyCode::PageDown));
                render(&app);
            }
            app.handle(Event::Mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: g.text.x, row: g.text.y, modifiers: KeyModifiers::NONE }));
            let end = screen(&app);
            if label == "lorem" {
                assert_ne!(end, s, "{w}x{h}: it scrolled");
            }
        }
    }
}

#[test]
fn page_down_scrolls_the_long_value_to_the_middle() {
    let mut app = long_workspace(120, 40, 0);
    app.handle(ch('v'));
    render(&app);
    let before = value_dlg(&app).ta.scroll_offset().0;
    for _ in 0..4 {
        app.handle(key(KeyCode::PageDown));
        render(&app);
    }
    let after = value_dlg(&app).ta.scroll_offset().0;
    assert!(after > before + 20, "{before} -> {after}");
    // an edit there lands in the middle of the value
    app.handle(ch('#'));
    let text = value_dlg(&app).text();
    assert_eq!(text.len(), 6001);
    assert_eq!(text.matches('#').count(), 1);
    assert!(text.find('#').unwrap() > 1000);
}

#[test]
fn the_dialog_is_listed_in_the_help_and_the_hints() {
    let mut app = long_workspace(100, 40, 0);
    assert!(screen(&app).lines().last().unwrap().contains("v value"));
    app.handle(ch('?'));
    let s = screen(&app);
    assert!(s.contains("view/edit the whole value") && s.contains("Ctrl+O"), "{s}");
}

#[test]
fn the_wheel_scrolls_the_dialog_text() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    render(&app);
    let g = value_view(app.size, value_dlg(&app));
    let wheel = |app: &mut App, kind| app.handle(Event::Mouse(MouseEvent { kind, column: g.text.x, row: g.text.y, modifiers: KeyModifiers::NONE }));
    wheel(&mut app, MouseEventKind::ScrollDown);
    wheel(&mut app, MouseEventKind::ScrollDown);
    render(&app);
    let down = value_dlg(&app).ta.scroll_offset().0;
    assert!(down >= 3, "{down}");
    wheel(&mut app, MouseEventKind::ScrollUp);
    render(&app);
    assert!(value_dlg(&app).ta.scroll_offset().0 < down);
}

#[test]
fn applying_to_a_row_that_became_deleted_is_refused_and_keeps_the_text() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ch('Z'));
    let id = tid(&app);
    if let Some(Tab::Data(d)) = app.ws.as_mut().unwrap().tabs.iter_mut().find(|t| t.id() == id) {
        d.deleted.insert(0);
    }
    app.handle(ctrl('s'));
    assert!(value_dlg(&app).text().starts_with('Z'));
    assert!(app.status.as_ref().is_some_and(|(_, err)| *err), "{:?}", app.status);
    assert!(data(&app).edits.is_empty());
}

#[test]
fn ctrl_c_with_a_changed_box_asks_inside_it_and_cancelling_keeps_the_text() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ch('Z'));
    let a = app.handle(ctrl('c'));
    assert!(a.is_empty(), "{a:?}");
    let v = value_dlg(&app);
    assert_eq!(v.asking, Some(ValueAsk::Quit(1)));
    assert!(v.text().starts_with('Z'));
    let s = screen(&app);
    assert!(s.contains("Quit and lose the changes to this value") && s.contains("[Quit]") && s.contains("[Keep editing]"), "{s}");
    // cancelling returns to the text
    app.handle(key(KeyCode::Esc));
    assert_eq!(value_dlg(&app).asking, None);
    assert!(value_dlg(&app).text().starts_with('Z'));
    // pending edits elsewhere count too
    app.handle(ctrl('s'));
    app.handle(ch('v'));
    app.handle(ch('Y'));
    app.handle(ctrl('c'));
    assert_eq!(value_dlg(&app).asking, Some(ValueAsk::Quit(2)));
    // the second Ctrl+C, or y, quits
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
    app.handle(key(KeyCode::Esc));
    app.handle(ctrl('c'));
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Quit]));
    // an unchanged box with nothing pending quits at once
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
}

#[test]
fn a_task_answer_never_replaces_an_open_box() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ch('Z'));
    let tab = tid(&app);
    // an answer from a task (here a failed commit) is dropped like any other
    app.on_msg(Msg::Committed { gen: ws(&app).gen, tab, seq: 0, res: Err(err("boom")) });
    assert!(value_dlg(&app).text().starts_with('Z'));
}

#[test]
fn alt_enter_in_the_cell_editor_moves_both_lines_into_the_box() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Left));
    app.handle(key(KeyCode::Left));
    app.handle(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)));
    assert!(data(&app).editor.is_none());
    let v = value_dlg(&app);
    assert_eq!(v.text(), "sho\nrt");
    // the cursor is on the new line, before "rt"
    assert_eq!((v.ta.cursor().0, v.ta.cursor().1), (1, 0));
    // typing goes in there, and the whole text is applied
    app.handle(ch('!'));
    app.handle(ctrl('s'));
    assert_eq!(data(&app).edits.get(&(2, 1)), Some(&Some("sho\n!rt".to_string())));
}

#[test]
fn a_multi_line_editor_text_is_carried_whole_with_its_cursor_row_by_ctrl_o() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    let id = tid(&app);
    if let Some(Tab::Data(d)) = app.ws.as_mut().unwrap().tabs.iter_mut().find(|t| t.id() == id) {
        let e = d.editor.as_mut().unwrap();
        e.le.ta.insert_newline();
        e.le.ta.insert_str("two");
    }
    app.handle(ctrl('o'));
    let v = value_dlg(&app);
    assert_eq!(v.text(), "short\ntwo");
    assert_eq!((v.ta.cursor().0, v.ta.cursor().1), (1, 3));
}

#[test]
fn an_empty_string_is_not_shown_as_null() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('r'));
    app.on_msg(page_msg(&app, data(&app).seq, serde_json::from_value(json!({
        "columns": [ { "name": "id", "data_type": "integer", "primary_key": true }, { "name": "body", "data_type": "text" } ],
        "rows": [ ["1", ""], ["2", null] ], "total": 2, "page": 0, "page_size": 300, "sql": "SELECT"
    })).unwrap()));
    app.handle(ch('v'));
    let v = value_dlg(&app);
    assert!(!v.null && v.text().is_empty());
    let s = screen(&app);
    assert!(s.contains("0 chars · empty string") && !s.contains("NULL (type to replace)"), "{s}");
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Down));
    app.handle(ch('v'));
    let s = screen(&app);
    assert!(value_dlg(&app).null && s.contains("NULL (type to replace)"), "{s}");
}

#[test]
fn a_short_multi_line_paste_into_the_cell_editor_opens_the_box() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Home));
    app.handle(Event::Paste("a\nb".into()));
    assert!(data(&app).editor.is_none());
    assert_eq!(value_dlg(&app).text(), "a\nbshort");
    assert_eq!(value_dlg(&app).ta.lines().len(), 2);
    // one-line fields keep flattening
    let mut app = new_app(100, 30);
    app.handle(ch('/'));
    app.handle(Event::Paste("x\ny".into()));
    assert_eq!(app.list.search.text(), "x y");
}

#[test]
fn only_y_or_the_discard_button_gives_up_the_text() {
    let mut app = long_workspace(100, 30, 0);
    app.handle(ch('v'));
    app.handle(ch('x'));
    app.handle(key(KeyCode::Esc));
    assert!(value_dlg(&app).asking.is_some());
    // a paste is ignored while the question is shown
    app.handle(Event::Paste("zzz".into()));
    assert!(value_dlg(&app).text().starts_with('x') && !value_dlg(&app).text().contains("zzz"));
    app.handle(key(KeyCode::Enter));
    assert_eq!(value_dlg(&app).asking, None);
    assert!(value_dlg(&app).text().starts_with('x'));
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Esc));
    assert_eq!(value_dlg(&app).asking, None);
    app.handle(key(KeyCode::Esc));
    app.handle(ch('n'));
    assert!(value_dlg(&app).text().starts_with('x'));
    app.handle(key(KeyCode::Esc));
    app.handle(ch('y'));
    assert!(app.dialog.is_none());
}

#[test]
fn wheel_scrolling_the_sql_results_takes_the_selection_along() {
    let mut app = sql_workspace(100, 30, 0);
    type_text(&mut app, "SELECT 1");
    app.handle(key(KeyCode::F(6)));
    let rows: Vec<serde_json::Value> = (0..60).map(|i| json!([i.to_string(), format!("row {i}")])).collect();
    let out: QueryOutcome = serde_json::from_value(json!({ "results": [ { "columns": ["n", "t"], "rows": rows, "affected": 0, "truncated": false } ], "ms": 1 })).unwrap();
    app.on_msg(query_msg(&app, Ok(out)));
    app.handle(key(KeyCode::Tab));
    let g = sql_geo(geo_of(&app).content);
    let vis = g.res_grid.height.saturating_sub(1) as usize;
    for _ in 0..3 {
        app.handle(mouse(MouseEventKind::ScrollDown, g.res_grid.x + 3, g.res_grid.y + 2));
    }
    let s = sql_tab(&app);
    assert_eq!(s.row_off, 9);
    assert!((s.row_off..s.row_off + vis).contains(&s.cur.0), "{:?} off {}", s.cur, s.row_off);
    let shown = s.cur.0;
    app.handle(ch('v'));
    assert_eq!(value_dlg(&app).text(), shown.to_string());
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Down));
    assert_eq!(sql_tab(&app).cur.0, shown + 1);
    // and back up
    for _ in 0..6 {
        app.handle(mouse(MouseEventKind::ScrollUp, g.res_grid.x + 3, g.res_grid.y + 2));
    }
    let s = sql_tab(&app);
    assert_eq!(s.row_off, 0);
    assert!(s.cur.0 < vis, "{:?}", s.cur);
}

#[test]
fn up_and_down_scroll_a_read_only_box_by_one_line() {
    let mut app = sql_results_app_sized(40, 12);
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Right));
    app.handle(ch('v'));
    render(&app);
    assert_eq!(value_dlg(&app).ta.scroll_offset().0, 0);
    // a 300 character value wraps to several lines in the box
    app.handle(key(KeyCode::Down));
    render(&app);
    assert_eq!(value_dlg(&app).ta.scroll_offset().0, 1);
    app.handle(key(KeyCode::Down));
    render(&app);
    assert_eq!(value_dlg(&app).ta.scroll_offset().0, 2);
    app.handle(key(KeyCode::Up));
    render(&app);
    assert_eq!(value_dlg(&app).ta.scroll_offset().0, 1);
    assert_eq!(value_dlg(&app).text(), lorem(300));
}

#[test]
fn a_new_connection_form_starts_on_the_driver_and_saves_the_shown_host() {
    let mut app = new_app(100, 30);
    app.handle(ch('n'));
    let f = app.form.as_mut().expect("form open");
    assert_eq!(f.current(), Field::Driver);
    f.driver = 1; // postgres
    let c = f.to_connection().expect("valid form");
    assert_eq!(c.host, "127.0.0.1");
}

#[test]
fn editing_a_connection_starts_on_the_name_and_keeps_an_empty_stored_host() {
    let mut app = App::new(Rect::new(0, 0, 100, 30));
    let mut c = conn("p", "Pg", "local", "");
    c["driver"] = json!("postgres");
    c["host"] = json!("");
    c["port"] = json!(5432);
    app.on_msg(list(vec![c], &[]));
    app.handle(ch('e'));
    let f = app.form.as_ref().expect("form open");
    assert_eq!(f.current(), Field::Name);
    assert_eq!(f.to_connection().expect("valid form").host, "");
}

#[test]
fn the_driver_and_address_columns_do_not_run_together() {
    let mut app = App::new(Rect::new(0, 0, 100, 12));
    let mut c = conn("p", "Pg", "local", "");
    c["driver"] = json!("postgres");
    c["host"] = json!("");
    c["port"] = json!(16601);
    c["database"] = json!("kura");
    app.on_msg(list(vec![c], &[]));
    let s = screen(&app);
    assert!(s.contains("postgres 127.0.0.1:16601/kura"), "{s}");
}

// ---------------------------------------------------------------- files: export, import, backup, restore

/// A home directory of its own with a `Downloads` folder in it, so no test reads or writes the real one.
fn file_env() -> (FileEnv, PathBuf) {
    let home = temp_dir();
    let dir = home.join("Downloads");
    std::fs::create_dir_all(&dir).unwrap();
    (FileEnv { home: Some(home.clone()), dir, stamp: Some("20260102-0304".into()), data_dir: None }, home)
}

/// `workspace()` with the file features pointed at a temporary home.
fn files_app(w: u16, h: u16, safe: u8) -> (App, PathBuf) {
    let (env, home) = file_env();
    let mut app = new_app(w, h);
    app.set_env(env);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, customers_page()));
    (app, home)
}

fn file_dlg(app: &App) -> &FileDlg {
    match &app.dialog {
        Some(Dialog::File(d)) => d,
        other => panic!("no file dialog: {other:?}"),
    }
}

/// Replace what the focused path field holds.
fn set_path(app: &mut App, text: &str) {
    app.handle(ctrl('a'));
    app.handle(ctrl('k'));
    type_text(app, text);
}

fn status(app: &App) -> String {
    app.status.as_ref().map(|s| s.0.clone()).unwrap_or_default()
}

fn written(path: &str, rows: usize) -> Written {
    Written { path: path.into(), bytes: 10, rows, cap: None }
}

fn csv_of(text: &str) -> Arc<Csv> {
    Arc::new(Csv::parse(text, "orders.csv").unwrap())
}

fn csv_loaded(text: &str) -> Loaded {
    Loaded::Csv { csv: csv_of(text), tables: None }
}

/// Ctrl+B asks for the tables first; hand the app the list it already has, as Core would.
fn open_backup(app: &mut App) {
    let a = app.handle(ctrl('b'));
    assert!(matches!(a.as_slice(), [Action::Tables { .. }]), "{a:?}");
    answer_tables(app);
}

fn answer_tables(app: &mut App) {
    let tables = ws(app).tables.clone();
    let gen = ws(app).gen;
    app.on_msg(Msg::Tables { gen, res: Ok(tables) });
}

/// Hand the app the answer of a read of `file`.
fn file_read(app: &mut App, file: &str, loaded: Loaded) -> Vec<Action> {
    app.on_msg(Msg::FileRead { gen: ws(app).gen, file: file.into(), res: Ok(loaded) })
}

#[test]
fn ctrl_x_exports_the_table_with_its_filter_and_sort() {
    let (mut app, home) = files_app(120, 40, 0);
    // sort by the name column, then filter
    app.handle(key(KeyCode::Right));
    let a = app.handle(ch('o'));
    assert!(matches!(a.as_slice(), [Action::LoadPage { seq: 2, .. }]), "{a:?}");
    app.on_msg(page_msg(&app, 2, customers_page()));
    app.handle(ch('f'));
    type_text(&mut app, "name contains a");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::LoadPage { seq: 3, .. }]), "{a:?}");
    app.on_msg(page_msg(&app, 3, customers_page()));

    assert!(app.handle(ctrl('x')).is_empty());
    let s = screen(&app);
    for needle in ["Export table", "Table customers", "Filter: name contains a", "Sorted by name ascending", "Format", "CSV", "Save to", "Downloads/customers.csv"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::Export { source: ExportSource::Table { entry, sort, filters }, fmt: Format::Csv, path, conn, .. }] => {
            assert_eq!((entry.name.as_str(), conn.as_str()), ("customers", "a"));
            assert_eq!(sort.as_ref(), Some(&("name".to_string(), false)));
            assert_eq!(filters.len(), 1);
            assert_eq!(path, &home.join("Downloads").join("customers.csv"));
        }
        other => panic!("{other:?}"),
    }
    assert!(app.dialog.is_none());
    assert!(ws(&app).job.as_deref().unwrap().starts_with("Exporting"));
    assert!(screen(&app).lines().last().unwrap().contains("Exporting"), "{}", screen(&app));

    // the answer
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(written("/x/customers.csv", 2)) });
    assert_eq!(status(&app), "Exported 2 rows to /x/customers.csv");
    assert!(ws(&app).job.is_none());
}

#[test]
fn an_export_cut_at_the_row_cap_says_so() {
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    let w = Written { cap: Some(1_000_000), ..written("/x/c.csv", 1_000_000) };
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(w) });
    assert_eq!(status(&app), "Exported 1,000,000 rows to /x/c.csv (first 1,000,000)");
}

#[test]
fn the_export_format_selector_changes_the_default_name_until_the_path_is_edited() {
    let (mut app, home) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Right));
    assert!(screen(&app).contains("JSON") && screen(&app).contains("customers.json"), "{}", screen(&app));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Export { fmt: Format::Json, path, .. }] if path == &home.join("Downloads/customers.json")), "{a:?}");
    // a path typed by the user is kept when the format changes
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(written("/x", 1)) });
    app.handle(ctrl('x'));
    set_path(&mut app, "/tmp/mine.txt");
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Right));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Export { fmt: Format::Json, path, .. }] if path == &PathBuf::from("/tmp/mine.txt")), "{a:?}");
}

#[test]
fn an_existing_file_is_not_replaced_until_y_answers_the_question() {
    let (mut app, home) = files_app(120, 40, 0);
    let target = home.join("Downloads/customers.csv");
    std::fs::write(&target, "old").unwrap();
    app.handle(ctrl('x'));
    // Enter asks; nothing is sent
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(file_dlg(&app).asking());
    assert!(screen(&app).contains("y = replace · n = back"), "{}", screen(&app));
    assert!(screen(&app).contains("[Replace]"), "{}", screen(&app));
    // Enter, Esc and n all mean no, and the dialog stays for another try
    for k in [key(KeyCode::Enter), key(KeyCode::Esc), ch('n')] {
        assert!(app.handle(k).is_empty());
        assert!(!file_dlg(&app).asking());
        assert!(app.handle(key(KeyCode::Enter)).is_empty());
        assert!(file_dlg(&app).asking());
    }
    // any other key changes nothing
    assert!(app.handle(ch('x')).is_empty());
    assert!(file_dlg(&app).asking());
    // y replaces
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Export { path, .. }] if path == &target), "{a:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old", "the dialog itself writes nothing");

    // the same through the buttons
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(written("/x", 1)) });
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    let g = file_dlg(&app).view(app.size);
    let (bx, by) = center(g.buttons[1].rect);
    assert!(app.handle(down(bx, by)).is_empty());
    assert!(!file_dlg(&app).asking());
    app.handle(key(KeyCode::Enter));
    let g = file_dlg(&app).view(app.size);
    let (bx, by) = center(g.buttons[0].rect);
    assert!(matches!(app.handle(down(bx, by)).as_slice(), [Action::Export { .. }]));
}

#[test]
fn the_replace_question_keeps_the_end_of_the_file_name_on_a_narrow_screen() {
    let (mut app, home) = files_app(40, 12, 0);
    std::fs::write(home.join("Downloads/customers.csv"), "old").unwrap();
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    let line = screen(&app).lines().find(|l| l.contains("y = replace")).unwrap().to_string();
    assert!(line.contains("ers.csv") && line.find("ers.csv") < line.find("y = replace"), "{line}");
}

#[test]
fn the_path_prompt_refuses_folders_and_missing_directories() {
    let (mut app, home) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    set_path(&mut app, &format!("{}/Downloads", home.display()));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("is a folder"), "{}", screen(&app));
    set_path(&mut app, &format!("{}/nope/x.csv", home.display()));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("does not exist"), "{}", screen(&app));
    set_path(&mut app, "");
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Type the path"), "{}", screen(&app));
    // ~ means the home directory
    set_path(&mut app, "~/Downloads/x.csv");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Export { path, .. }] if path == &home.join("Downloads/x.csv")), "{a:?}");
}

#[test]
fn tab_completes_a_path_and_lists_the_ambiguous() {
    let (mut app, home) = files_app(120, 40, 0);
    let d = home.join("Downloads");
    for f in ["orders-a.csv", "orders-b.csv", "report.csv"] {
        std::fs::write(d.join(f), "").unwrap();
    }
    app.handle(ctrl('x'));
    set_path(&mut app, "~/Downloads/rep");
    app.handle(key(KeyCode::Tab));
    assert!(screen(&app).contains("~/Downloads/report.csv"), "{}", screen(&app));
    set_path(&mut app, "~/Downloads/o");
    app.handle(key(KeyCode::Tab));
    let s = screen(&app);
    assert!(s.contains("~/Downloads/orders-") && s.contains("orders-a.csv  orders-b.csv"), "{s}");
}

#[test]
fn export_needs_a_loaded_idle_tab_and_no_job_in_flight() {
    let (mut app, _) = files_app(120, 40, 0);
    // a reload in flight
    app.handle(ch('r'));
    assert!(app.handle(ctrl('x')).is_empty());
    assert!(app.dialog.is_none());
    assert_eq!(status(&app), BUSY);
    app.on_msg(page_msg(&app, 2, customers_page()));
    // a job in flight locks the tabs: no second dialog, no reload, no commit, no SQL
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    for k in [ctrl('x'), ctrl('b'), ctrl('l'), ctrl('o')] {
        assert!(app.handle(k).is_empty());
        assert!(app.dialog.is_none(), "{:?}", app.dialog);
        assert_eq!(status(&app), BUSY);
    }
    assert!(app.handle(ch('r')).is_empty());
    assert!(app.handle(ch(']')).is_empty());
    edit_cell(&mut app, 0, 1, "x");
    assert!(app.handle(ctrl('s')).is_empty(), "no commit while a file job runs");
    app.handle(ch('n'));
    type_text(&mut app, "SELECT 1");
    assert!(app.handle(key(KeyCode::F(5))).is_empty(), "no query while a file job runs");
    // the answer unlocks them
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(written("/x", 1)) });
    assert!(matches!(app.handle(key(KeyCode::F(5))).as_slice(), [Action::RunSql { .. }]));
}

#[test]
fn an_answer_of_another_generation_or_a_failed_job_is_handled_like_other_answers() {
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    let gen = ws(&app).gen;
    app.on_msg(Msg::Exported { gen: gen + 1000, res: Ok(written("/x", 1)) });
    assert!(ws(&app).job.is_some(), "a stale answer leaves the job alone");
    assert!(status(&app).is_empty());
    // a task that panicked unlocks the tabs and says so
    app.on_msg(Msg::Failed { gen: Some(gen), message: "Internal error while running that action".into() });
    assert!(ws(&app).job.is_none());
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, .. }) if title == "Error"));
}

#[test]
fn an_export_that_fails_is_shown() {
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Err(err("Could not write /x: Permission denied")) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Export failed" && lines[0].contains("Permission denied")), "{:?}", app.dialog);
    assert!(ws(&app).job.is_none());
}

#[test]
fn the_sql_tab_exports_its_result_grid() {
    let (env, _) = file_env();
    let mut app = sql_results_app();
    app.set_env(env);
    // Tab to the results, where Ctrl+X cannot mean cut
    app.handle(key(KeyCode::Tab));
    app.handle(ctrl('x'));
    let s = screen(&app);
    assert!(s.contains("Export result") && s.contains("2 columns · 2 rows") && s.contains("result.csv"), "{s}");
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::Export { source: ExportSource::Rows { columns, rows, truncated }, .. }] => {
            assert_eq!(columns.as_slice(), ["n", "text"]);
            assert_eq!(rows.len(), 2);
            assert!(!truncated);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ctrl_x_in_the_sql_editor_cuts_a_selection_and_exports_when_nothing_is_selected() {
    let (env, _) = file_env();
    let mut app = sql_results_app();
    app.set_env(env);
    // editor focus, text typed, nothing selected: export
    assert!(app.handle(ctrl('x')).is_empty());
    assert!(matches!(app.dialog, Some(Dialog::File(_))), "{:?}", app.dialog);
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    // with a selection it cuts
    app.handle(key(KeyCode::Home));
    app.handle(Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT)));
    app.handle(ctrl('x'));
    assert!(app.dialog.is_none());
    assert_eq!(sql_tab(&app).text(), "ELECT 1", "the selected first character was cut");
}

#[test]
fn exporting_with_nothing_to_export_says_so() {
    let (env, _) = file_env();
    let mut app = sql_workspace(100, 30, 0);
    app.set_env(env.clone());
    app.handle(ctrl('x'));
    assert!(app.dialog.is_none());
    assert!(status(&app).contains("run a query"), "{}", status(&app));
    // no tab at all
    let mut app = new_app(100, 30);
    app.set_env(env);
    app.on_msg(Msg::Opened(Ok(opened(0))));
    app.handle(ctrl('x'));
    assert!(status(&app).contains("open a table"), "{}", status(&app));
}

#[test]
fn ctrl_o_asks_for_a_csv_and_reads_it() {
    let (mut app, home) = files_app(120, 40, 0);
    assert!(app.handle(ctrl('o')).is_empty());
    let s = screen(&app);
    assert!(s.contains("Import a CSV file") && s.contains("~/Downloads/"), "{s}");
    // a file that is not there
    set_path(&mut app, "~/Downloads/missing.csv");
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("No such file"), "{}", screen(&app));
    // one that is
    std::fs::write(home.join("Downloads/orders.csv"), "a,b\n1,2\n").unwrap();
    set_path(&mut app, "~/Downloads/orders.csv");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::ReadFile { purpose: ReadFor::Import, path, .. }] if path == &home.join("Downloads/orders.csv")), "{a:?}");
    assert!(app.dialog.is_none());
    assert!(ws(&app).job.is_some());
    // Tab is Tab, not Ctrl+I: it never opens the import dialog
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(key(KeyCode::Tab));
    assert!(app.dialog.is_none());
}

#[test]
fn the_import_preview_lists_what_will_happen_and_ctrl_s_imports() {
    let (mut app, _) = files_app(120, 40, 0);
    let csv = csv_of("id;name;extra\n1;\"Aiko\nT\";x\n2;Somchai;y\n");
    // the current table (customers) is the default target; its columns are asked for
    let a = file_read(&mut app, "orders.csv", Loaded::Csv { csv, tables: None });
    let seq = match a.as_slice() {
        [Action::Structure { entry, seq, .. }] => {
            assert_eq!(entry.name, "customers");
            *seq
        }
        other => panic!("{other:?}"),
    };
    assert!(ws(&app).job.is_none());
    let s = screen(&app);
    for needle in ["Import CSV", "orders.csv", "semicolon delimiter", "3 columns", "2 rows", "id | name | extra", "‹ customers ›", "Reading the columns"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    app.on_msg(Msg::Structure { gen: ws(&app).gen, seq, table: "customers".into(), res: Ok(vec!["id".into(), "NAME".into(), "city".into()]) });
    let s = screen(&app);
    assert!(s.contains("Matches id, NAME · skips extra"), "{s}");
    // Enter only moves on: the preview opened by itself
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(matches!(app.dialog, Some(Dialog::File(_))));
    let a = app.handle(ctrl('s'));
    match a.as_slice() {
        [Action::Import { req, confirmed: false, .. }] => {
            assert_eq!((req.table.as_str(), req.create), ("customers", false));
            assert_eq!(req.columns, ["id", "NAME"]);
            assert_eq!(req.skipped, ["extra"]);
            assert_eq!(req.rows[0], [Some("1".to_string()), Some("Aiko\nT".to_string())]);
        }
        other => panic!("{other:?}"),
    }
    assert!(app.dialog.is_none());
    assert!(ws(&app).job.as_deref().unwrap().starts_with("Importing"));
}

#[test]
fn a_new_table_import_takes_the_name_and_the_null_choice() {
    let (mut app, _) = files_app(120, 40, 0);
    file_read(&mut app, "My Orders.csv", csv_loaded("id,note\n1,\n"));
    // Home: the first choice is the new table; its name comes from the file
    app.handle(key(KeyCode::Home));
    let s = screen(&app);
    assert!(s.contains("‹ new table ›") && s.contains("my_orders") && s.contains("Creates a table with 2 TEXT"), "{s}");
    app.handle(key(KeyCode::Down));
    app.handle(ctrl('a'));
    app.handle(ctrl('k'));
    type_text(&mut app, "orders2");
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    let a = app.handle(ctrl('s'));
    match a.as_slice() {
        [Action::Import { req, .. }] => {
            assert_eq!((req.table.as_str(), req.create), ("orders2", true));
            assert_eq!(req.rows[0][1], None, "an empty cell is NULL when asked");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_import_refuses_what_cannot_work_and_says_why() {
    let (mut app, _) = files_app(120, 40, 0);
    // no column matches the table
    let a = file_read(&mut app, "x.csv", csv_loaded("p,q\n1,2\n"));
    let seq = match a.as_slice() {
        [Action::Structure { seq, .. }] => *seq,
        other => panic!("{other:?}"),
    };
    // before the columns are known
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("Still reading"), "{}", screen(&app));
    app.on_msg(Msg::Structure { gen: ws(&app).gen, seq, table: "customers".into(), res: Ok(vec!["id".into()]) });
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("No CSV column matches"), "{}", screen(&app));
    // an empty new-table name
    app.handle(key(KeyCode::Home));
    app.handle(key(KeyCode::Down));
    app.handle(ctrl('a'));
    app.handle(ctrl('k'));
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("Type a name"), "{}", screen(&app));
    // a file with a header and no rows: refused for an existing table, allowed for a new one (empty table)
    let mut app = files_app(120, 40, 0).0;
    let a = file_read(&mut app, "x.csv", csv_loaded("a,b\n"));
    let seq = match a.as_slice() {
        [Action::Structure { seq, .. }] => *seq,
        other => panic!("{other:?}"),
    };
    app.on_msg(Msg::Structure { gen: ws(&app).gen, seq, table: "customers".into(), res: Ok(vec!["a".into()]) });
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("no data rows"), "{}", screen(&app));
    app.handle(key(KeyCode::Home));
    let a = app.handle(ctrl('s'));
    assert!(matches!(a.as_slice(), [Action::Import { req, .. }] if req.create && req.rows.is_empty() && req.columns == ["a", "b"]), "{a:?}");
}

#[test]
fn a_stale_structure_answer_does_not_fill_the_current_choice() {
    let (mut app, _) = files_app(120, 40, 0);
    let a = file_read(&mut app, "x.csv", csv_loaded("id,name\n1,a\n"));
    let first = match a.as_slice() {
        [Action::Structure { seq, .. }] => *seq,
        other => panic!("{other:?}"),
    };
    // move to the next table: a new request for it
    let a = app.handle(key(KeyCode::Right));
    let second = match a.as_slice() {
        [Action::Structure { entry, seq, .. }] => {
            assert_eq!(entry.name, "orders");
            *seq
        }
        other => panic!("{other:?}"),
    };
    assert!(second > first);
    let gen = ws(&app).gen;
    // the first answer comes late: it is remembered for its own table but does not end the wait for the second
    app.on_msg(Msg::Structure { gen, seq: first, table: "customers".into(), res: Ok(vec!["id".into()]) });
    assert!(screen(&app).contains("Reading the columns"), "{}", screen(&app));
    app.on_msg(Msg::Structure { gen, seq: second, table: "orders".into(), res: Ok(vec!["id".into(), "name".into()]) });
    assert!(screen(&app).contains("Matches 2 column(s): id, name"), "{}", screen(&app));
    // going back needs no new request: the columns are kept
    assert!(app.handle(key(KeyCode::Left)).is_empty());
    // an answer for a closed workspace is dropped
    app.on_msg(Msg::Structure { gen: gen + 1, seq: 99, table: "orders".into(), res: Err(err("boom")) });
}

#[test]
fn safe_mode_level_one_reviews_an_import_and_level_two_refuses_it() {
    let (mut app, _) = files_app(120, 40, 1);
    file_read(&mut app, "x.csv", csv_loaded("id\n1\n"));
    app.handle(key(KeyCode::Home));
    let a = app.handle(ctrl('s'));
    let req = match a.as_slice() {
        [Action::Import { req, confirmed: false, .. }] => req.clone(),
        other => panic!("{other:?}"),
    };
    // Core answers with the statements to confirm
    app.on_msg(Msg::Imported { gen: ws(&app).gen, req: req.clone(), res: Err(confirm_err(&["INSERT INTO \"x\" (\"id\") VALUES ('1') (1 rows)"])) });
    assert!(ws(&app).job.is_none());
    match &app.dialog {
        Some(Dialog::Review { statements, then: Then::Import(r), yes, .. }) => {
            assert!(statements[0].contains("INSERT INTO"));
            assert_eq!(yes, "Import");
            assert!(Arc::ptr_eq(r, &req));
        }
        other => panic!("{other:?}"),
    }
    // Enter does not confirm it; y sends the same import confirmed
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Import { req: r, confirmed: true, .. }] if Arc::ptr_eq(r, &req)), "{a:?}");
    assert!(ws(&app).job.is_some());
    // level 2: Core refuses and the message is shown
    app.on_msg(Msg::Imported { gen: ws(&app).gen, req, res: Err(err("Safe Mode: \"Alpha\" is read-only. Turn Safe Mode off to change data or structure.")) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Import failed" && lines[0].contains("read-only")), "{:?}", app.dialog);
    assert!(ws(&app).job.is_none());
}

#[test]
fn safe_mode_level_one_reviews_a_restore_and_level_two_refuses_it() {
    let (mut app, home) = files_app(120, 40, 1);
    std::fs::write(home.join("Downloads/dump.sql"), "x").unwrap();
    app.handle(ctrl('l'));
    assert!(screen(&app).contains("Restore from a .sql file"), "{}", screen(&app));
    set_path(&mut app, "~/Downloads/dump.sql");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::ReadFile { purpose: ReadFor::Restore, .. }]), "{a:?}");
    let sql = Arc::new("CREATE TABLE t (a INT);\nINSERT INTO t VALUES (1);".to_string());
    file_read(&mut app, "dump.sql", Loaded::Sql { text: sql.clone(), count: 2, head: vec!["CREATE TABLE t (a INT)".into(), "INSERT INTO t VALUES (1)".into()] });
    let s = screen(&app);
    for needle in ["Run 2 statements from dump.sql on Alpha?", "CREATE TABLE t (a INT)", "Every statement runs in one transaction"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    // Enter does not run it; y does
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.dialog.is_some());
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Restore { sql: s, confirmed: false, .. }] if Arc::ptr_eq(s, &sql)), "{a:?}");
    // level 1: Core wants the statements confirmed
    app.on_msg(Msg::Restored { gen: ws(&app).gen, sql: sql.clone(), res: Err(confirm_err(&["CREATE TABLE t (a INT)"])) });
    assert!(matches!(&app.dialog, Some(Dialog::Review { then: Then::Restore(_), yes, .. }) if yes == "Restore"), "{:?}", app.dialog);
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Restore { confirmed: true, .. }]), "{a:?}");
    // level 2
    app.on_msg(Msg::Restored { gen: ws(&app).gen, sql, res: Err(err("Safe Mode: \"Alpha\" is read-only.")) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, .. }) if title == "Restore failed"), "{:?}", app.dialog);
}

#[test]
fn a_restore_on_mysql_carries_the_ddl_note() {
    let (mut app, _) = files_app(120, 40, 0);
    app.ws.as_mut().unwrap().conn.conn.driver = "mysql".into();
    file_read(&mut app, "d.sql", Loaded::Sql { text: Arc::new("x".into()), count: 1, head: vec!["CREATE TABLE t (a INT)".into()] });
    assert!(screen(&app).contains("MySQL saves structure changes"), "{}", screen(&app));
}

#[test]
fn an_import_or_restore_refreshes_the_tables_and_open_tabs() {
    let (mut app, _) = files_app(120, 40, 0);
    let gen = ws(&app).gen;
    let req = Arc::new(ImportReq { table: "customers".into(), schema: String::new(), create: false, columns: vec!["id".into()], rows: vec![vec![Some("1".into())]], skipped: vec!["name".into()] });
    let tables: Vec<TableEntry> = serde_json::from_value(json!([{ "name": "customers", "kind": "table" }, { "name": "fresh", "kind": "table" }])).unwrap();
    let a = app.on_msg(Msg::Imported { gen, req, res: Ok(Ran { rows: 1, statements: 0, ms: 3, tables: tables.clone() }) });
    assert_eq!(ws(&app).tables.len(), 2);
    assert_eq!(status(&app), "Imported 1 row into customers (3 ms) · skipped columns: name");
    assert!(matches!(a.as_slice(), [Action::LoadPage { .. }]), "the open table of that name is reloaded: {a:?}");
    app.on_msg(page_msg(&app, 2, customers_page()));
    // pending edits keep their tab as it is
    edit_cell(&mut app, 0, 1, "kept");
    let sql = Arc::new("x".to_string());
    let a = app.on_msg(Msg::Restored { gen, sql, res: Ok(Ran { rows: 0, statements: 4, ms: 9, tables }) });
    assert!(a.is_empty(), "{a:?}");
    assert_eq!(data(&app).pending(), 1);
    assert!(status(&app).starts_with("Restored 4 statements in 9 ms") && status(&app).contains("pending changes"), "{}", status(&app));
}

#[test]
fn ctrl_b_opens_the_backup_dialog_and_sends_the_choice() {
    let (mut app, home) = files_app(120, 40, 0);
    open_backup(&mut app);
    let s = screen(&app);
    for needle in ["Backup to a .sql file", "All tables and views", "customers", "big_orders", "Structure", "Data", "Add DROP", "Alpha-20260102-0304.sql"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    // everything ticked: no names (the whole database)
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::Backup { opts, path, .. }] => {
            assert_eq!(opts, &BackupOpts { names: vec![], structure: true, data: true, drop: false });
            assert_eq!(path, &home.join("Downloads/Alpha-20260102-0304.sql"));
        }
        other => panic!("{other:?}"),
    }
    app.on_msg(Msg::BackedUp { gen: ws(&app).gen, res: Ok(Written { bytes: 12_345, ..written("/x/b.sql", 0) }) });
    assert_eq!(status(&app), "Backup saved to /x/b.sql (12.1 KB)");
    // untick the first table, drop-before-create on, data off
}

#[test]
fn the_backup_dialog_ticks_tables_and_options_by_key_and_by_click() {
    let (mut app, _) = files_app(120, 40, 0);
    open_backup(&mut app);
    // up to the check boxes, then the list
    for _ in 0..4 {
        app.handle(key(KeyCode::Up));
    }
    // list: cursor on "all"; down to customers, space unticks it
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    assert!(screen(&app).contains("[ ] customers"), "{}", screen(&app));
    assert!(screen(&app).contains("[ ] All tables"), "{}", screen(&app));
    // structure off, drop on (the next fields)
    app.handle(key(KeyCode::Tab));
    app.handle(ch(' '));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    app.handle(ch(' '));
    let a = app.handle(key(KeyCode::Enter));
    match a.as_slice() {
        [Action::Backup { opts, .. }] => assert_eq!(opts, &BackupOpts { names: vec!["orders".into(), "big_orders".into()], structure: false, data: true, drop: true }),
        other => panic!("{other:?}"),
    }
    app.on_msg(Msg::BackedUp { gen: ws(&app).gen, res: Ok(written("/x", 0)) });
    // clicking the rows
    open_backup(&mut app);
    let v = file_dlg(&app).view(app.size);
    let row = |text: &str| v.rows.iter().find(|r| matches!(&r.item, super::filedlg::Item::Check { text: t, .. } | super::filedlg::Item::List { text: t, .. } if t.starts_with(text))).unwrap().rect;
    let (x, y) = center(row("All tables"));
    app.handle(down(x, y));
    assert!(screen(&app).contains("[ ] customers") && screen(&app).contains("[ ] orders"), "{}", screen(&app));
    let (x, y) = center(row("Data"));
    app.handle(down(x, y));
    // nothing ticked, then no part ticked
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Tick at least one table"), "{}", screen(&app));
    let (x, y) = center(row("All tables"));
    app.handle(down(x, y));
    let (x, y) = center(row("Structure"));
    app.handle(down(x, y));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Tick structure, data or both"), "{}", screen(&app));
}

#[test]
fn a_backup_to_an_existing_file_asks_first() {
    let (mut app, home) = files_app(120, 40, 0);
    let target = home.join("Downloads/Alpha-20260102-0304.sql");
    std::fs::write(&target, "old").unwrap();
    open_backup(&mut app);
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("y = replace · n = back"), "{}", screen(&app));
    // Enter and n are no; only y replaces
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(!file_dlg(&app).asking());
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(file_dlg(&app).asking());
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Backup { .. }]));
}

#[test]
fn the_file_buttons_open_the_dialogs() {
    let (mut app, _) = files_app(120, 40, 0);
    let g = geo_of(&app);
    // top bar
    let top = top_buttons(g.top, ws(&app).safe_label());
    let find = |id: TopBtn| top.iter().find(|p| p.id == id).map(|p| center(p.rect)).unwrap();
    let (x, y) = find(TopBtn::Backup);
    let a = app.handle(down(x, y));
    assert!(matches!(a.as_slice(), [Action::Tables { .. }]), "{a:?}");
    answer_tables(&mut app);
    assert!(matches!(file_dlg(&app), FileDlg::Backup(_)));
    app.handle(key(KeyCode::Esc));
    let (x, y) = find(TopBtn::Restore);
    app.handle(down(x, y));
    assert!(matches!(file_dlg(&app), FileDlg::Open(d) if d.purpose == ReadFor::Restore));
    app.handle(key(KeyCode::Esc));
    // data toolbar
    let (_, two) = data_buttons(&data_geo(g.content), 0);
    for (id, want) in [(DBtn::Export, "Export table"), (DBtn::Import, "Import a CSV file")] {
        let (x, y) = center(two.iter().find(|p| p.id == id).unwrap().rect);
        app.handle(down(x, y));
        assert!(screen(&app).contains(want), "{want}:\n{}", screen(&app));
        app.handle(key(KeyCode::Esc));
    }
    // the tables pane
    let b = import_button(g.left).expect("room for the button at this width");
    let (x, y) = center(b.rect);
    app.handle(down(x, y));
    assert!(matches!(file_dlg(&app), FileDlg::Open(d) if d.purpose == ReadFor::Import));
    app.handle(key(KeyCode::Esc));
    // SQL toolbar
    let (env, _) = file_env();
    let mut app = sql_results_app();
    app.set_env(env);
    let g = geo_of(&app);
    let (run, _) = sql_buttons(&sql_geo(g.content), 1);
    let (x, y) = center(run.iter().find(|p| p.id == SBtn::Export).unwrap().rect);
    app.handle(down(x, y));
    assert!(screen(&app).contains("Export result"), "{}", screen(&app));
}

#[test]
fn the_keys_work_at_60x20_where_some_buttons_do_not_fit() {
    let (mut app, _) = files_app(60, 20, 0);
    let g = geo_of(&app);
    assert!(top_buttons(g.top, "Safe: off").iter().all(|p| !matches!(p.id, TopBtn::Backup | TopBtn::Restore)), "the top bar keeps its room for the name");
    assert!(screen(&app).contains("Alpha") && screen(&app).contains("Disconnect"));
    for (k, want) in [(ctrl('x'), "Export table"), (ctrl('o'), "Import a CSV file"), (ctrl('b'), "Backup to a .sql file"), (ctrl('l'), "Restore from a .sql file")] {
        app.handle(k);
        if want.starts_with("Backup") {
            answer_tables(&mut app);
        }
        let s = screen(&app);
        assert!(s.contains(want), "{want} at 60x20:\n{s}");
        // the buttons are on screen
        let v = file_dlg(&app).view(app.size);
        assert!(v.buttons.len() == 2 && v.outer.y + v.outer.height <= 20, "{want}: {:?}", v.outer);
        app.handle(key(KeyCode::Esc));
    }
}

#[test]
fn the_file_dialogs_draw_at_every_size_without_panicking() {
    for (w, h) in [(120, 40), (60, 20), (40, 12), (20, 6), (10, 4), (1, 1), (0, 0)] {
        for key_ in ['x', 'o', 'b', 'l'] {
            let (mut app, _) = files_app(w, h, 0);
            app.handle(ctrl(key_));
            if key_ == 'b' {
                answer_tables(&mut app);
            }
            render(&app);
            app.handle(key(KeyCode::Down));
            app.handle(key(KeyCode::Up));
            render(&app);
        }
        let (mut app, _) = files_app(w, h, 0);
        file_read(&mut app, "x.csv", csv_loaded("id,name\n1,สวัสดี\n2,b\n"));
        render(&app);
        let (mut app, _) = files_app(w, h, 0);
        file_read(&mut app, "d.sql", Loaded::Sql { text: Arc::new("x".into()), count: 1, head: vec!["x".into()] });
        render(&app);
    }
}

#[test]
fn a_file_dialog_is_never_replaced_by_an_answer_and_never_replaces_one() {
    let (mut app, _) = files_app(120, 40, 1);
    edit_cell(&mut app, 0, 1, "x");
    assert!(matches!(app.handle(ctrl('s')).as_slice(), [Action::Commit { .. }]));
    open_backup(&mut app);
    // a Safe Mode review arriving for an edit: the backup form stays, the note goes to the status line
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    assert!(matches!(app.dialog, Some(Dialog::File(_))), "{:?}", app.dialog);
    assert!(status(&app).contains("Changes not sent"), "{}", status(&app));
    app.handle(key(KeyCode::Esc));
    // a file read finishing while another question is open: dropped with a note
    let (mut app, _) = files_app(120, 40, 1);
    edit_cell(&mut app, 0, 1, "x");
    app.handle(ctrl('s'));
    app.on_msg(commit_msg(&app, Err(confirm_err(&["UPDATE x"]))));
    file_read(&mut app, "x.csv", csv_loaded("a\n1\n"));
    assert!(matches!(app.dialog, Some(Dialog::Review { .. })), "{:?}", app.dialog);
    assert!(status(&app).contains("Not opened"), "{}", status(&app));
    // and the other way: with the review open, Ctrl+X does nothing (keys belong to the review)
    assert!(app.handle(ctrl('x')).is_empty());
    assert!(matches!(app.dialog, Some(Dialog::Review { .. })));
}

#[test]
fn an_error_while_reading_a_file_is_shown() {
    let (mut app, _) = files_app(120, 40, 0);
    app.on_msg(Msg::FileRead { gen: ws(&app).gen, file: "x".into(), res: Err("/x is not UTF-8 text".into()) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Could not read the file" && lines[0].contains("UTF-8")), "{:?}", app.dialog);
}

#[test]
fn paste_goes_into_the_path_field() {
    let (mut app, home) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    set_path(&mut app, "");
    app.handle(Event::Paste(format!("{}/Downloads/pasted.csv\n", home.display())));
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Export { path, .. }] if path == &home.join("Downloads/pasted.csv")), "{a:?}");
}

/// The screen as running text: box borders gone, wrapped lines joined.
fn flat(app: &App) -> String {
    screen(app).replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn statements(n: usize) -> String {
    (1..=n).map(|i| format!("INSERT INTO t VALUES ({i});")).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_restore_review_says_how_many_statements_run_not_how_many_are_listed() {
    let (mut app, _) = files_app(100, 70, 1);
    let sql = Arc::new(statements(30));
    let first: Vec<String> = (1..=20).map(|i| format!("INSERT INTO t VALUES ({i})")).collect();
    let first: Vec<&str> = first.iter().map(String::as_str).collect();
    app.on_msg(Msg::Restored { gen: ws(&app).gen, sql, res: Err(confirm_err(&first)) });
    let s = flat(&app);
    assert!(s.contains("30 statements will run on Alpha") && s.contains("the first 20 are listed"), "{s}");
    assert!(s.contains("… and 10 more not shown"), "{s}");
    assert!(!s.contains("20 statements will run"), "{s}");
    // the extra line is not numbered like a statement
    assert!(!s.contains("21. …"), "{s}");
    // a short file keeps the plain header
    let (mut app, _) = files_app(100, 40, 1);
    app.on_msg(Msg::Restored { gen: ws(&app).gen, sql: Arc::new(statements(3)), res: Err(confirm_err(&["INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (2)", "INSERT INTO t VALUES (3)"])) });
    let s = flat(&app);
    assert!(s.contains("3 statements will run on Alpha:") && !s.contains("more not shown"), "{s}");
    // y still sends the whole text, confirmed
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Restore { confirmed: true, .. }]));
}

#[test]
fn the_import_review_says_what_the_import_does() {
    let (mut app, _) = files_app(100, 40, 1);
    let rows: Vec<ImportRow> = (0..250).map(|i| vec![Some(i.to_string())]).collect();
    let mk = |create| Arc::new(ImportReq { table: "fresh".into(), schema: String::new(), create, columns: vec!["id".into()], rows: rows.clone(), skipped: vec![] });
    app.on_msg(Msg::Imported { gen: ws(&app).gen, req: mk(true), res: Err(confirm_err(&["CREATE TABLE \"fresh\" (\"id\" TEXT) (250 rows)"])) });
    let s = flat(&app);
    assert!(s.contains("This creates table fresh and inserts 250 rows on Alpha:") && s.contains("CREATE TABLE"), "{s}");
    app.handle(key(KeyCode::Esc));
    app.on_msg(Msg::Imported { gen: ws(&app).gen, req: mk(false), res: Err(confirm_err(&["INSERT INTO \"fresh\" (\"id\") VALUES ('0') (250 rows)"])) });
    let s = flat(&app);
    assert!(s.contains("This inserts 250 rows into fresh on Alpha:"), "{s}");
}

#[test]
fn a_backup_from_another_database_warns_in_the_question_and_in_the_review() {
    let (mut app, _) = files_app(100, 40, 1);
    let text = "-- Kura backup of \"shop\" (PostgreSQL)\n\nCREATE TABLE t (a INT);\n";
    let sql = Arc::new(text.to_string());
    file_read(&mut app, "b.sql", Loaded::Sql { text: sql.clone(), count: 1, head: vec!["CREATE TABLE t (a INT)".into()] });
    let warn = "This backup was made from PostgreSQL; restoring into SQLite may fail part-way.";
    assert!(screen(&app).replace(['\n', '│'], " ").split_whitespace().collect::<Vec<_>>().join(" ").contains(&warn.split_whitespace().collect::<Vec<_>>().join(" ")), "{}", screen(&app));
    app.handle(ch('y'));
    app.on_msg(Msg::Restored { gen: ws(&app).gen, sql, res: Err(confirm_err(&["CREATE TABLE t (a INT)"])) });
    let flat = screen(&app).replace(['\n', '│'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains(&warn.split_whitespace().collect::<Vec<_>>().join(" ")), "{flat}");
    // the same kind of database gets no warning
    let (mut app, _) = files_app(100, 40, 0);
    file_read(&mut app, "b.sql", Loaded::Sql { text: Arc::new("-- Kura backup of \"s\" (SQLite)\n\nSELECT 1;".into()), count: 1, head: vec![] });
    assert!(!screen(&app).contains("may fail part-way"), "{}", screen(&app));
}

#[test]
fn leaving_while_a_file_job_runs_asks_first_and_only_y_agrees() {
    let (mut app, _) = files_app(120, 40, 0);
    file_read(&mut app, "d.sql", Loaded::Sql { text: Arc::new("SELECT 1;".into()), count: 1, head: vec![] });
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Restore { .. }]));
    assert_eq!(ws(&app).job_name(), Some("restore"));
    // Ctrl+C asks, Enter and Esc do not quit, y does
    assert!(app.handle(ctrl('c')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::QuitJob, .. }) if lines[0] == "A restore is still running. Quit anyway? It may be cut off part-way."), "{:?}", app.dialog);
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.dialog.is_some());
    assert!(app.handle(ctrl('c')).is_empty(), "a second Ctrl+C is not a yes here");
    assert!(app.dialog.is_some());
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Quit]));
    // a click on the button agrees too
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    app.handle(ctrl('c'));
    let g = dialog_geo(app.size, app.dialog.as_ref().unwrap());
    let (x, y) = center(g.buttons[0].rect);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::Quit]));
    // Esc keeps working
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ctrl('b'));
    answer_tables(&mut app);
    app.handle(key(KeyCode::Esc));
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Enter));
    app.handle(ctrl('c'));
    assert!(app.handle(key(KeyCode::Esc)).is_empty());
    assert!(app.dialog.is_none() && ws(&app).job.is_some());
}

#[test]
fn disconnecting_while_a_file_job_runs_asks_by_every_route() {
    for route in 0..3 {
        let (mut app, _) = files_app(120, 40, 0);
        app.handle(ctrl('x'));
        app.handle(key(KeyCode::Enter));
        let a = match route {
            0 => app.handle(key(KeyCode::F(3))),
            1 => app.handle(ch('d')),
            _ => {
                let top = top_buttons(geo_of(&app).top, ws(&app).safe_label());
                let (x, y) = center(top.iter().find(|p| p.id == TopBtn::Disconnect).unwrap().rect);
                app.handle(down(x, y))
            }
        };
        assert!(a.is_empty(), "route {route}: {a:?}");
        assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::DisconnectJob, .. }) if lines[0] == "An export is still running. Disconnect anyway? It may be cut off part-way."), "route {route}: {:?}", app.dialog);
        assert!(app.handle(key(KeyCode::Enter)).is_empty());
        assert_eq!(app.screen, Screen::Workspace);
        assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Disconnect(_)]), "route {route}");
        assert_eq!(app.screen, Screen::Connections);
    }
    // with no job it disconnects at once, as before
    let (mut app, _) = files_app(120, 40, 0);
    assert!(matches!(app.handle(key(KeyCode::F(3))).as_slice(), [Action::Disconnect(_)]));
}

#[test]
fn nothing_is_exported_or_backed_up_into_the_data_folder() {
    let (mut env, home) = file_env();
    let data = home.join("kura-data");
    std::fs::create_dir_all(&data).unwrap();
    env.data_dir = Some(data.clone());
    let mut app = new_app(120, 40);
    app.set_env(env);
    app.on_msg(Msg::Opened(Ok(opened(0))));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, customers_page()));
    let refused = "That folder is Kura's data folder; pick another place";
    let try_path = |app: &mut App, p: &str| {
        set_path(app, p);
        app.handle(key(KeyCode::Enter))
    };
    app.handle(ctrl('x'));
    for p in [format!("{}/x.csv", data.display()), format!("{}/Downloads/../kura-data/x.csv", home.display()), "~/kura-data/x.csv".to_string()] {
        assert!(try_path(&mut app, &p).is_empty(), "{p}");
        assert!(screen(&app).contains(refused), "{p}\n{}", screen(&app));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&data, home.join("Downloads/link")).unwrap();
        assert!(try_path(&mut app, "~/Downloads/link/x.csv").is_empty());
        assert!(screen(&app).contains(refused), "{}", screen(&app));
    }
    // a place next to it is fine
    assert!(matches!(try_path(&mut app, "~/kura-data-2.csv").as_slice(), [Action::Export { .. }]));
    app.on_msg(Msg::Exported { gen: ws(&app).gen, res: Ok(written("/x", 1)) });
    // the same for a backup
    open_backup(&mut app);
    assert!(try_path(&mut app, "~/kura-data/b.sql").is_empty());
    assert!(screen(&app).contains(refused), "{}", screen(&app));
}

#[tokio::test]
async fn the_tasks_refuse_the_data_folder_too_and_write_through_a_temp_file() {
    let (core, mut app, home, dir) = files_core_app().await;
    app.handle(ch('n'));
    type_text(&mut app, "SELECT 1 AS a");
    send(&core, &mut app, key(KeyCode::F(5))).await;
    // an action built by something other than the dialog still cannot write into the data folder
    let id = ws(&app).id().to_string();
    let src = super::filedlg::ExportSource::Rows { columns: Arc::new(vec!["a".into()]), rows: Arc::new(vec![vec![Some("1".into())]]), truncated: false };
    let msg = super::exec(&core, Action::Export { gen: ws(&app).gen, conn: id, source: src, fmt: Format::Csv, path: dir.join("sneaky.csv") }).await;
    assert!(matches!(&msg, Msg::Exported { res: Err(e), .. } if e.message.contains("data folder")), "{msg:?}");
    assert!(!dir.join("sneaky.csv").exists());
    drop(home);
}

#[tokio::test]
async fn files_are_written_through_a_temp_file_that_never_stays() {
    let d = temp_dir();
    std::fs::create_dir_all(&d).unwrap();
    let left = |d: &std::path::Path| std::fs::read_dir(d).unwrap().filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
    // a new file: mode 0644, nothing else left in the folder
    super::write_file(&d.join("new.csv"), b"one").await.unwrap();
    assert_eq!(std::fs::read(d.join("new.csv")).unwrap(), b"one");
    assert_eq!(left(&d), ["new.csv"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d.join("new.csv")), 0o644);
        // an existing file keeps its mode (and is replaced whole)
        std::fs::write(d.join("old.sql"), "old contents that are longer").unwrap();
        std::fs::set_permissions(d.join("old.sql"), std::fs::Permissions::from_mode(0o600)).unwrap();
        super::write_file(&d.join("old.sql"), b"new").await.unwrap();
        assert_eq!(std::fs::read(d.join("old.sql")).unwrap(), b"new");
        assert_eq!(mode(&d.join("old.sql")), 0o600);
    }
    // a failure removes its temp file and leaves the target as it was
    std::fs::create_dir(d.join("adir")).unwrap();
    let e = super::write_file(&d.join("adir"), b"x").await.unwrap_err();
    assert!(e.message.starts_with("Could not write "), "{}", e.message);
    let mut names = left(&d);
    names.sort();
    assert_eq!(names, ["adir", "new.csv", "old.sql"], "no .kura-tmp file stays");
    let e = super::write_file(&d.join("nofolder/x.csv"), b"x").await.unwrap_err();
    assert!(e.message.contains("Could not write"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_byte_order_mark_is_not_part_of_a_sql_file_or_a_csv_header() {
    let d = temp_dir();
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("b.sql"), "\u{feff}-- Kura backup of \"x\" (SQLite)\n\nCREATE TABLE t (a INT);\nINSERT INTO t VALUES (1);\n").unwrap();
    std::fs::write(d.join("b.csv"), "\u{feff}id,name\n1,a\n").unwrap();
    match super::read_file(d.join("b.sql"), ReadFor::Restore, "sqlite".into()).await.unwrap() {
        Loaded::Sql { text, count, head } => {
            assert!(text.starts_with("-- Kura backup"), "{text:?}");
            assert_eq!(count, 2);
            assert!(head[0].starts_with("CREATE TABLE"), "the BOM is not in the first statement: {head:?}");
        }
        other => panic!("{other:?}"),
    }
    match super::read_file(d.join("b.csv"), ReadFor::Import, "sqlite".into()).await.unwrap() {
        Loaded::Csv { csv, .. } => assert_eq!(csv.header, ["id", "name"]),
        other => panic!("{other:?}"),
    }
    // a CSV over 64 MB is refused before it is read (a sparse file: nothing is written)
    let big = std::fs::File::create(d.join("big.csv")).unwrap();
    big.set_len(65 * 1024 * 1024).unwrap();
    let e = super::read_file(d.join("big.csv"), ReadFor::Import, "sqlite".into()).await.unwrap_err();
    assert_eq!(e, "CSV files over 64 MB are not supported yet; split the file");
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_header_only_csv_creates_an_empty_table_through_core() {
    let (core, mut app, home, _dir) = files_core_app().await;
    std::fs::write(home.join("Downloads/empty.csv"), "id,name\n").unwrap();
    app.handle(ctrl('o'));
    set_path(&mut app, "~/Downloads/empty.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ctrl('s')).await;
    assert!(status(&app).starts_with("Imported 0 rows into empty ("), "{} {:?}", status(&app), app.dialog);
    assert!(ws(&app).tables.iter().any(|t| t.name == "empty"));
    app.handle(ch('n'));
    type_text(&mut app, "SELECT count(*) FROM empty");
    send(&core, &mut app, key(KeyCode::F(5))).await;
    assert_eq!(sql_tab(&app).results[0].rows[0][0].as_deref(), Some("0"), "{:?}", sql_tab(&app).error);
}

// The same flows against a real Core on SQLite: what the tasks write and read.

async fn files_core_app() -> (Core, App, PathBuf, PathBuf) {
    let dir = temp_dir();
    let st = Store::new(dir.clone()).unwrap();
    crate::core::seed_demo(&st).await.unwrap();
    let core = Core::new(st);
    let (env, home) = file_env();
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    app.set_env(env);
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    (core, app, home, dir)
}

/// Give the app an event and run what it asks for until it has nothing more to do.
async fn send(core: &Core, app: &mut App, ev: Event) {
    let mut actions = app.handle(ev);
    while !actions.is_empty() {
        let mut next = Vec::new();
        for a in actions {
            next.extend(run(core, app, a).await);
        }
        actions = next;
    }
}

#[tokio::test]
async fn export_writes_the_bytes_the_web_would_download() {
    let (core, mut app, home, _dir) = files_core_app().await;
    // a SQL tab that returns a formula, a NULL, Thai text, a comma, a quote and a number
    app.handle(ch('n'));
    type_text(&mut app, "SELECT '=1+1' AS f, NULL AS n, 'สวัสดี' AS t, 'a,b' AS c, 'say \"hi\"' AS q, '-5' AS num, '-x' AS neg");
    send(&core, &mut app, key(KeyCode::F(5))).await;
    assert_eq!(sql_tab(&app).results[0].rows.len(), 1, "{:?}", sql_tab(&app).error);
    app.handle(key(KeyCode::Tab));
    app.handle(ctrl('x'));
    set_path(&mut app, "~/Downloads/out.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert!(status(&app).starts_with("Exported 1 row to "), "{}", status(&app));
    let bytes = std::fs::read(home.join("Downloads/out.csv")).unwrap();
    let want = "\u{feff}f,n,t,c,q,num,neg\r\n'=1+1,,สวัสดี,\"a,b\",\"say \"\"hi\"\"\",-5,'-x";
    assert_eq!(String::from_utf8(bytes).unwrap(), want);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(home.join("Downloads/out.csv")).unwrap().permissions().mode() & 0o777, 0o644);
    }
    // JSON of the same result
    app.handle(ctrl('x'));
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Right));
    send(&core, &mut app, key(KeyCode::Enter)).await;
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("Downloads/result.json")).unwrap()).unwrap();
    assert_eq!(json[0]["n"], serde_json::Value::Null);
    assert_eq!(json[0]["t"], "สวัสดี");
    // a table: filter and sort reach Core::table_export, and the file is replaced after y
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Down));
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert_eq!(data(&app).entry.name, "customers");
    app.handle(ch('f'));
    type_text(&mut app, "name contains Somchai");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    app.handle(ctrl('x'));
    set_path(&mut app, "~/Downloads/out.csv");
    assert!(app.handle(key(KeyCode::Enter)).is_empty(), "out.csv exists");
    send(&core, &mut app, ch('y')).await;
    let text = std::fs::read_to_string(home.join("Downloads/out.csv")).unwrap();
    assert!(text.starts_with("\u{feff}id,") && text.contains("Somchai") && !text.contains("Aiko"), "{text}");
    assert_eq!(text.matches("\r\n").count(), 1, "the header and the one filtered row: {text:?}");
}

#[tokio::test]
async fn import_reads_quotes_newlines_semicolons_and_thai_into_a_new_and_an_existing_table() {
    let (core, mut app, home, _dir) = files_core_app().await;
    let file = home.join("Downloads/people.csv");
    std::fs::write(&file, "\u{feff}id;name;note\r\n1;\"Aiko \"\"A\"\"\";\"two\nlines\"\r\n2;สมชาย;\r\n").unwrap();
    // into a new table
    app.handle(ctrl('o'));
    set_path(&mut app, "~/Downloads/people.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    let s = screen(&app);
    assert!(s.contains("Import CSV") && s.contains("semicolon delimiter") && s.contains("2 rows"), "{s}");
    // the open tab is not a table here (no tab): the target starts as a new table
    assert!(s.contains("‹ new table ›") && s.contains("people"), "{s}");
    send(&core, &mut app, ctrl('s')).await;
    assert_eq!(status(&app), "Imported 2 rows into people (".to_string() + &status(&app)["Imported 2 rows into people (".len()..], "{}", status(&app));
    assert!(status(&app).starts_with("Imported 2 rows into people ("), "{}", status(&app));
    assert!(ws(&app).tables.iter().any(|t| t.name == "people"));
    // read it back through the app: SQL tab
    app.handle(ch('n'));
    type_text(&mut app, "SELECT id, name, note, typeof(note) FROM people ORDER BY id");
    send(&core, &mut app, key(KeyCode::F(5))).await;
    let rows = &sql_tab(&app).results[0].rows;
    assert_eq!(rows[0], [Some("1".to_string()), Some("Aiko \"A\"".to_string()), Some("two\nlines".to_string()), Some("text".to_string())]);
    assert_eq!(rows[1][1].as_deref(), Some("สมชาย"));
    assert_eq!(rows[1][2].as_deref(), Some(""), "empty cells stay empty text by default");

    // into an existing table, matched by name (case-insensitive), the unmatched column skipped, empty as NULL
    let file2 = home.join("Downloads/more.csv");
    std::fs::write(&file2, "NAME,City,nope\nQuote,\"Q \"\"q\"\"\",x\nBlank,,y\n").unwrap();
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Esc));
    app.handle(ctrl('o'));
    set_path(&mut app, "~/Downloads/more.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    // choose the customers table: from "new table" step right to it
    for _ in 0..4 {
        send(&core, &mut app, key(KeyCode::Right)).await;
        if screen(&app).contains("‹ customers ›") {
            break;
        }
    }
    assert!(screen(&app).contains("‹ customers ›"), "{}", screen(&app));
    assert!(screen(&app).contains("skips nope"), "{}", screen(&app));
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    send(&core, &mut app, ctrl('s')).await;
    assert!(status(&app).contains("Imported 2 rows into customers") && status(&app).contains("skipped columns: nope"), "{} {:?}", status(&app), app.dialog);
    app.handle(ch('n'));
    type_text(&mut app, "SELECT name, city FROM customers WHERE name IN ('Quote', 'Blank') ORDER BY name");
    send(&core, &mut app, key(KeyCode::F(5))).await;
    let rows = &sql_tab(&app).results[0].rows;
    assert_eq!(rows.len(), 2, "{rows:?} {:?}", sql_tab(&app).error);
    assert_eq!(rows[0], [Some("Blank".to_string()), None], "empty is NULL when ticked");
    assert_eq!(rows[1], [Some("Quote".to_string()), Some("Q \"q\"".to_string())]);
}

#[tokio::test]
async fn backup_and_restore_round_trip_a_blob_and_a_trigger_between_two_sqlite_files() {
    use crate::store::Connection;
    let (core, mut app, home, _dir) = files_core_app().await;
    // a source database with a BLOB, a trigger, NULLs and Thai text
    let src = home.join("src.db");
    let dst = home.join("dst.db");
    for f in [&src, &dst] {
        std::fs::File::create(f).unwrap();
        let mut c = Connection { name: f.file_name().unwrap().to_string_lossy().into_owned(), driver: "sqlite".into(), file: f.display().to_string(), ..Default::default() };
        c.tag = "local".into();
        core.create_connection(c).await.unwrap();
    }
    for a in app.handle(key(KeyCode::F(3))) {
        run(&core, &mut app, a).await;
    }
    let list_now: ConnList = typed_list(&core).await;
    let id_of = |n: &str| list_now.connections.iter().find(|c| c.conn.name == n).unwrap().conn.id.clone();
    let (src_id, dst_id) = (id_of("src.db"), id_of("dst.db"));
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    let open = |app: &mut App, name: &str| {
        let i = app.list.order().iter().position(|i| app.list.items[*i].conn.name == name).unwrap();
        app.list.sel = i;
    };
    open(&mut app, "src.db");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    app.handle(ch('n'));
    let setup = "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT, data BLOB, qty INTEGER); CREATE TABLE log (msg TEXT); CREATE TRIGGER items_ai AFTER INSERT ON items BEGIN INSERT INTO log VALUES ('added ' || NEW.name); END; INSERT INTO items VALUES (1, 'สวัสดี', X'00FF10', 3); INSERT INTO items (id, name, data, qty) VALUES (2, NULL, NULL, NULL)";
    type_text(&mut app, setup);
    send(&core, &mut app, key(KeyCode::F(6))).await;
    assert!(sql_tab(&app).error.is_none(), "{:?}", sql_tab(&app).error);
    // back up the source
    app.handle(key(KeyCode::Tab));
    send(&core, &mut app, ctrl('b')).await;
    set_path(&mut app, "~/Downloads/backup.sql");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert!(status(&app).starts_with("Backup saved to ") && status(&app).contains("backup.sql"), "{} {:?}\n{}", status(&app), app.dialog, screen(&app));
    let sql = std::fs::read_to_string(home.join("Downloads/backup.sql")).unwrap();
    assert!(sql.contains("CREATE TRIGGER") && sql.to_uppercase().contains("00FF10"), "{sql}");
    // restore it into the second database
    send(&core, &mut app, key(KeyCode::F(3))).await;
    open(&mut app, "dst.db");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    app.handle(ctrl('l'));
    set_path(&mut app, "~/Downloads/backup.sql");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert!(screen(&app).contains("Run ") && screen(&app).contains("statements from backup.sql on dst.db?"), "{}", screen(&app));
    send(&core, &mut app, ch('y')).await;
    assert!(status(&app).starts_with("Restored "), "{}", status(&app));
    assert!(ws(&app).tables.iter().any(|t| t.name == "items") && ws(&app).tables.iter().any(|t| t.name == "log"));
    // compare through Core: the same rows, the BLOB's bytes, and the trigger still fires
    let q = |sql: &str| sql.to_string();
    let probe = "SELECT id, name, hex(data), qty, typeof(data) FROM items ORDER BY id";
    let a = core.run_query(&src_id, &q(probe), false).await.unwrap();
    let b = core.run_query(&dst_id, &q(probe), false).await.unwrap();
    assert_eq!(a["results"][0]["rows"], b["results"][0]["rows"], "{a} vs {b}");
    assert_eq!(b["results"][0]["rows"][0][2], "00FF10");
    core.run_query(&dst_id, "INSERT INTO items (id, name) VALUES (3, 'new')", false).await.unwrap();
    let log = core.run_query(&dst_id, "SELECT msg FROM log ORDER BY rowid", false).await.unwrap();
    assert_eq!(log["results"][0]["rows"].as_array().unwrap().last().unwrap()[0], "added new");
}

async fn typed_list(core: &Core) -> ConnList {
    serde_json::from_value(core.list_connections().await.unwrap()).unwrap()
}

#[tokio::test]
async fn safe_mode_applies_to_import_and_restore_through_core() {
    let (core, mut app, home, _dir) = files_core_app().await;
    std::fs::write(home.join("Downloads/in.csv"), "id,name\n100,Zed\n").unwrap();
    std::fs::write(home.join("Downloads/in.sql"), "CREATE TABLE zz (a INT);").unwrap();
    let id = ws(&app).id().to_string();
    // level 1: the Review shows what Core returned, and y runs it
    core.set_safe_mode(&id, 1).await.unwrap();
    app.handle(ctrl('o'));
    set_path(&mut app, "~/Downloads/in.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ctrl('s')).await;
    match &app.dialog {
        Some(Dialog::Review { statements, then: Then::Import(_), .. }) => assert!(statements[0].contains("CREATE TABLE") && statements[0].contains("(1 rows)"), "{statements:?}"),
        other => panic!("{other:?}"),
    }
    send(&core, &mut app, ch('y')).await;
    assert!(status(&app).starts_with("Imported 1 row into "), "{}", status(&app));
    app.handle(ctrl('l'));
    set_path(&mut app, "~/Downloads/in.sql");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Review { statements, then: Then::Restore(_), .. }) if statements[0].contains("CREATE TABLE zz")), "{:?}", app.dialog);
    assert!(!ws(&app).tables.iter().any(|t| t.name == "zz"), "nothing ran before the answer");
    send(&core, &mut app, ch('y')).await;
    assert!(ws(&app).tables.iter().any(|t| t.name == "zz"));
    // level 2: both are refused by Core and nothing changes
    core.set_safe_mode(&id, 2).await.unwrap();
    std::fs::write(home.join("Downloads/in2.sql"), "CREATE TABLE zz2 (a INT);").unwrap();
    app.handle(ctrl('l'));
    set_path(&mut app, "~/Downloads/in2.sql");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Restore failed" && lines[0].contains("read-only")), "{:?}", app.dialog);
    app.handle(key(KeyCode::Esc));
    app.handle(ctrl('o'));
    set_path(&mut app, "~/Downloads/in.csv");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ctrl('s')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Import failed" && lines[0].contains("read-only")), "{:?}", app.dialog);
    assert!(!ws(&app).tables.iter().any(|t| t.name == "zz2"));
}

// ---------------------------------------------------------------- sync

fn tables_of_source() -> Vec<TableEntry> {
    serde_json::from_value(json!([ { "schema": "", "name": "customers", "kind": "table" }, { "schema": "", "name": "orders", "kind": "table" } ])).unwrap()
}

/// The connections screen with Alpha, Beta (the given driver and Safe Mode) and Gamma.
fn sync_list_app(w: u16, h: u16, beta_driver: &str, beta_safe: u8) -> App {
    let mut app = App::new(Rect::new(0, 0, w, h));
    let mut b = conn("b", "Beta", "production", "Work");
    b["driver"] = json!(beta_driver);
    b["safe_mode"] = json!(beta_safe);
    app.on_msg(list(vec![conn("a", "Alpha", "local", ""), b, conn("c", "Gamma", "staging", "Work")], &["Work"]));
    app
}

/// Alpha open on the workspace (Safe Mode `safe`), with Beta saved as `beta_driver` at level `beta_safe`.
fn sync_ws_app(w: u16, h: u16, safe: u8, beta_driver: &str, beta_safe: u8) -> App {
    let mut app = sync_list_app(w, h, beta_driver, beta_safe);
    app.on_msg(Msg::Opened(Ok(opened(safe))));
    app
}

fn sync_token(a: &[Action]) -> u64 {
    match a {
        [Action::SyncTables { token, .. }] | [Action::Sync { token, .. }] => *token,
        other => panic!("{other:?}"),
    }
}

/// Ctrl+Y and the answer with the tables: the sync form is open.
fn open_sync_form(app: &mut App) {
    let a = app.handle(ctrl('y'));
    let token = sync_token(&a);
    app.on_msg(Msg::SyncTables { token, res: Ok(tables_of_source()) });
    assert!(matches!(&app.dialog, Some(Dialog::File(f)) if matches!(**f, FileDlg::Sync(_))), "{:?}", app.dialog);
}

fn sync_form(app: &App) -> &super::ddldlg::SyncDlg {
    match file_dlg(app) {
        FileDlg::Sync(d) => d,
        other => panic!("{other:?}"),
    }
}

fn stmts(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("INSERT INTO t VALUES ({i})")).collect()
}

#[test]
fn ctrl_y_reads_the_tables_and_opens_the_form_with_every_other_connection() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    let a = app.handle(ctrl('y'));
    assert!(matches!(a.as_slice(), [Action::SyncTables { conn, .. }] if conn == "a"), "{a:?}");
    assert!(ws(&app).job.as_deref().is_some_and(|j| j.starts_with("Syncing")), "{:?}", ws(&app).job);
    assert!(app.sync_job.is_some());
    // a second Ctrl+Y while it reads is refused
    assert!(app.handle(ctrl('y')).is_empty());
    let token = sync_token(&a);
    app.on_msg(Msg::SyncTables { token, res: Ok(tables_of_source()) });
    assert!(ws(&app).job.is_none() && app.sync_job.is_none());
    let d = sync_form(&app);
    // the source is not among the targets
    assert_eq!(d.targets.iter().map(|t| t.conn.name.as_str()).collect::<Vec<_>>(), ["Beta", "Gamma"]);
    let s = screen(&app);
    for needle in ["Sync to another connection", "From Alpha", "Beta · postgres", "All tables and views", "customers", "Structure", "Replace tables that exist", "[Preview SQL]", "[Sync ^S]"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
}

#[test]
fn y_on_the_connections_screen_syncs_from_the_selected_connection() {
    let mut app = sync_list_app(120, 40, "postgres", 0);
    // Alpha, the Work header, Beta
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::SyncTables { conn, .. }] if conn == "b"), "{a:?}");
    // the connections screen says what is going on
    assert!(screen(&app).contains("Syncing: reading the tables"), "{}", screen(&app));
    app.on_msg(Msg::SyncTables { token: sync_token(&a), res: Ok(tables_of_source()) });
    let names: Vec<_> = sync_form(&app).targets.iter().map(|t| t.conn.name.clone()).collect();
    assert_eq!(names, ["Alpha", "Gamma"]);
    // the button does the same
    let mut app = sync_list_app(120, 40, "postgres", 0);
    let g = conn_geo(app.size);
    let b = conn_buttons(g.bar).into_iter().find(|b| b.id == CBtn::Sync).expect("a Sync button");
    let (x, y) = center(b.rect);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::SyncTables { conn, .. }] if conn == "a"));
    // with one saved connection there is nothing to sync to
    let mut one = App::new(Rect::new(0, 0, 100, 30));
    one.on_msg(list(vec![conn("a", "Alpha", "local", "")], &[]));
    assert!(one.handle(ch('y')).is_empty());
    assert!(status(&one).contains("second saved connection"), "{}", status(&one));
}

#[test]
fn a_failed_table_read_is_shown_and_ends_the_job() {
    let mut app = sync_ws_app(100, 30, 0, "postgres", 0);
    let a = app.handle(ctrl('y'));
    app.on_msg(Msg::SyncTables { token: sync_token(&a), res: Err(err("connection refused")) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { lines, .. }) if lines[0].contains("refused")), "{:?}", app.dialog);
    assert!(app.sync_job.is_none() && ws(&app).job.is_none());
}

#[test]
fn an_answer_with_another_token_is_ignored() {
    let mut app = sync_ws_app(100, 30, 0, "postgres", 0);
    let a = app.handle(ctrl('y'));
    let token = sync_token(&a);
    app.on_msg(Msg::SyncTables { token: token + 1000, res: Ok(tables_of_source()) });
    assert!(app.dialog.is_none() && app.sync_job.is_some());
}

#[test]
fn preview_sql_shows_the_statements_and_closing_the_box_gives_the_form_back() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    // untick customers: the choice must survive the preview
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    let a = app.handle(key(KeyCode::Enter));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, step: SyncStep::Show }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    assert_eq!(req.tables, ["orders"], "only the table still ticked");
    assert!(req.structure && req.data && req.drop && req.target == "b");
    assert!(ws(&app).job.is_some(), "the tabs are locked while it reads");
    // nothing but Esc works while it reads
    assert!(app.handle(ctrl('s')).is_empty());
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Show, res: Ok(SyncOut { sql: vec!["DROP TABLE IF EXISTS \"orders\"".into(), "CREATE TABLE \"orders\" (id integer)".into()], ..Default::default() }) });
    assert!(ws(&app).job.is_none());
    match &app.dialog {
        Some(Dialog::Value(v)) => {
            assert!(v.read_only());
            assert!(v.title.contains("2 statements") && v.title.contains("Beta"), "{}", v.title);
            assert_eq!(v.text(), "DROP TABLE IF EXISTS \"orders\";\nCREATE TABLE \"orders\" (id integer);");
        }
        other => panic!("{other:?}"),
    }
    assert!(screen(&app).contains("CREATE TABLE \"orders\""), "{}", screen(&app));
    app.handle(key(KeyCode::Esc));
    let d = sync_form(&app);
    assert_eq!(d.checked, [false, true], "the form came back as it was left");
    assert!(d.awaiting.is_none());
}

#[test]
fn a_preview_error_is_written_into_the_form_and_a_late_one_is_dropped() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    let a = app.handle(key(KeyCode::Enter));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    app.on_msg(Msg::Synced { token, req: req.clone(), step: SyncStep::Show, res: Err(err("no such table: x")) });
    assert!(screen(&app).contains("no such table: x"), "{}", screen(&app));
    assert!(sync_form(&app).awaiting.is_none() && app.sync_job.is_none());
    // Esc while a preview reads: its answer opens nothing
    let a = app.handle(key(KeyCode::Enter));
    let token = match a.as_slice() {
        [Action::Sync { token, .. }] => *token,
        other => panic!("{other:?}"),
    };
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Show, res: Ok(SyncOut { sql: vec!["SELECT 1".into()], ..Default::default() }) });
    assert!(app.dialog.is_none(), "{:?}", app.dialog);
    assert!(app.sync_job.is_none() && ws(&app).job.is_none());
}

#[test]
fn the_form_needs_a_table_and_something_to_copy() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    // untick "all": nothing is ticked
    app.handle(key(KeyCode::Tab));
    app.handle(ch(' '));
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("Tick at least one table"), "{}", screen(&app));
    app.handle(ch(' '));
    // untick structure and data
    app.handle(key(KeyCode::Tab));
    app.handle(ch(' '));
    app.handle(key(KeyCode::Tab));
    app.handle(ch(' '));
    assert!(app.handle(ctrl('s')).is_empty());
    assert!(screen(&app).contains("Tick structure, data or both"), "{}", screen(&app));
}

#[test]
fn ctrl_s_runs_the_sync_and_the_status_has_the_counts() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    // a table is open, so the lock on the tabs can be seen
    app.handle(key(KeyCode::Enter));
    open_sync_form(&mut app);
    // choose the second target, Gamma
    app.handle(key(KeyCode::Right));
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, step: SyncStep::Run { confirmed: false } }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    assert_eq!((req.source.as_str(), req.target.as_str()), ("a", "c"));
    assert_eq!(req.tables, ["customers", "orders"], "every table ticked is sent by name");
    assert!(app.dialog.is_none(), "the form closes when the sync starts");
    assert!(data(&app).locked && ws(&app).job.as_deref().is_some_and(|j| j.starts_with("Syncing…")));
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Ok(SyncOut { tables: 2, statements: 31, ms: 12, ..Default::default() }) });
    assert_eq!(status(&app), "Synced 2 tables to Gamma · 31 statements · 12 ms");
    assert!(!data(&app).locked && app.sync_job.is_none());
}

#[test]
fn the_safe_mode_question_counts_the_real_statements_and_names_the_target() {
    // the source has Safe Mode off, the target asks
    let mut app = sync_ws_app(120, 40, 0, "postgres", 1);
    open_sync_form(&mut app);
    assert!(screen(&app).contains("Safe Mode on the target: asks before changes"), "{}", screen(&app));
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    // Core lists twenty statements at most: twenty may mean more, so they are counted
    let run = SyncStep::Run { confirmed: false };
    let a = app.on_msg(Msg::Synced { token, req: req.clone(), step: run, res: Err(CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(stmts(20)) }) });
    let (token, count_req) = match a.as_slice() {
        [Action::Sync { token, req, step: SyncStep::Count }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    assert!(app.dialog.is_none() && ws(&app).job.is_some());
    app.on_msg(Msg::Synced { token, req: count_req, step: SyncStep::Count, res: Ok(SyncOut { sql: stmts(57), ..Default::default() }) });
    match &app.dialog {
        Some(Dialog::Review { conn, statements, yes, then: Then::Sync(r), head, .. }) => {
            assert_eq!(conn, "Beta", "the question is about the target");
            assert_eq!(yes, "Sync");
            assert!(Arc::ptr_eq(r, &req));
            let head = head.as_deref().unwrap();
            assert!(head.contains("57 statements will run on Beta") && head.contains("the first 20 are listed"), "{head}");
            assert_eq!(statements.len(), 21);
            assert_eq!(statements[20], "… and 37 more not shown");
        }
        other => panic!("{other:?}"),
    }
    assert!(ws(&app).job.is_none());
    // Enter does not run it; y sends the same request confirmed
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Sync { req: r, step: SyncStep::Run { confirmed: true }, .. }] if Arc::ptr_eq(r, &req)), "{a:?}");
}

#[test]
fn a_short_question_needs_no_count_and_says_how_many() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 1);
    open_sync_form(&mut app);
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    let a = app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Err(CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(stmts(3)) }) });
    assert!(a.is_empty(), "{a:?}");
    match &app.dialog {
        Some(Dialog::Review { statements, head, .. }) => {
            assert_eq!(statements.len(), 3);
            let head = head.as_deref().unwrap();
            assert!(head.contains("3 statements will run on Beta:") && !head.contains("first"), "{head}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_read_only_target_refuses_and_a_read_only_source_does_not() {
    // the source is read-only (level 2); the target is off: the sync is sent, Core decides
    let mut app = sync_ws_app(120, 40, 2, "postgres", 0);
    open_sync_form(&mut app);
    let a = app.handle(ctrl('s'));
    assert!(matches!(a.as_slice(), [Action::Sync { step: SyncStep::Run { confirmed: false }, .. }]), "{a:?}");
    // the target is read-only (level 2): its refusal is shown
    let mut app = sync_ws_app(120, 40, 0, "postgres", 2);
    open_sync_form(&mut app);
    assert!(screen(&app).contains("read-only"), "{}", screen(&app));
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Err(err("Safe Mode: \"Beta\" is read-only. Turn Safe Mode off to change data or structure.")) });
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Sync failed" && lines[0].contains("\"Beta\" is read-only")), "{:?}", app.dialog);
    assert!(app.sync_job.is_none() && ws(&app).job.is_none());
}

#[test]
fn a_mysql_target_carries_the_ddl_note_in_the_form_and_the_question() {
    let mut app = sync_ws_app(120, 40, 0, "mysql", 1);
    open_sync_form(&mut app);
    assert!(screen(&app).contains("MySQL saves"), "{}", screen(&app));
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Err(CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(stmts(2)) }) });
    let s = screen(&app);
    assert!(s.contains("MySQL saves") && s.contains("2 statements will run on Beta"), "{s}");
    // a Postgres target has no such note
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    assert!(!screen(&app).contains("MySQL saves"), "{}", screen(&app));
}

#[test]
fn leaving_while_a_sync_runs_asks_and_only_y_agrees() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    app.handle(ctrl('s'));
    // quit asks, and Enter does not agree
    assert!(app.handle(ctrl('c')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::QuitJob, .. }) if lines[0].contains("A sync is still running")), "{:?}", app.dialog);
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.dialog.is_some());
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Quit]));
    // disconnecting asks too
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    app.handle(ctrl('s'));
    app.handle(key(KeyCode::F(3)));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::DisconnectJob, .. })), "{:?}", app.dialog);
    // and so does q on the connections screen, where no workspace holds the job
    let mut app = sync_list_app(100, 30, "postgres", 0);
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::SyncTables { .. }]));
    app.handle(ch('q'));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::QuitJob, lines, .. }) if lines[0].contains("sync")), "{:?}", app.dialog);
}

#[test]
fn an_answer_after_leaving_the_workspace_does_not_unlock_the_next_one() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    open_sync_form(&mut app);
    let a = app.handle(ctrl('s'));
    let (token, req) = match a.as_slice() {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    };
    app.handle(key(KeyCode::F(3)));
    app.handle(ch('y'));
    assert_eq!(app.screen, Screen::Connections);
    app.on_msg(Msg::Opened(Ok(opened(0))));
    // a file job on the new workspace
    app.ws.as_mut().unwrap().job = Some("Exporting… (Esc does not cancel)".into());
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Ok(SyncOut { tables: 1, statements: 2, ms: 1, ..Default::default() }) });
    assert!(ws(&app).job.is_some(), "the new workspace's own job is not the sync's to end");
    assert!(status(&app).starts_with("Synced 1 table to Beta"), "{}", status(&app));
}

#[test]
fn ctrl_y_in_the_sql_editor_is_the_editors_and_the_top_bar_has_a_sync_button() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    app.handle(ch('n'));
    assert!(app.handle(ctrl('y')).is_empty(), "Ctrl+Y is the editor's yank while typing");
    // the button on a wide bar
    let g = geo(app.size, None);
    let b = top_buttons(g.top, "Safe: off").into_iter().find(|b| b.id == TopBtn::Sync).expect("a Sync button on a wide bar");
    let (x, y) = center(b.rect);
    let a = app.handle(down(x, y));
    assert!(matches!(a.as_slice(), [Action::SyncTables { conn, .. }] if conn == "a"), "{a:?}");
    // a narrow bar leaves it out (the key still works)
    assert!(top_buttons(Rect::new(0, 0, 80, 1), "Safe: off").iter().all(|b| b.id != TopBtn::Sync));
}

// ---------------------------------------------------------------- structure

fn struct_cols() -> Vec<StructCol> {
    serde_json::from_value(json!([
        { "name": "id", "data_type": "INTEGER", "nullable": false, "default": null, "primary_key": true },
        { "name": "name", "data_type": "TEXT", "nullable": true, "default": null, "primary_key": false },
        { "name": "city", "data_type": "TEXT", "nullable": true, "default": "'Osaka'", "primary_key": false }
    ]))
    .unwrap()
}

fn columns_answer(app: &mut App, seq: u64) -> Vec<Action> {
    let (gen, tab) = (ws(app).gen, tid(app));
    app.on_msg(Msg::Columns { gen, tab, seq, res: Ok(struct_cols()) })
}

/// The customers table open on the structure view, with its columns read.
fn structure_app(w: u16, h: u16, safe: u8) -> App {
    let (mut app, _) = files_app(w, h, safe);
    let a = app.handle(ch('t'));
    assert!(matches!(a.as_slice(), [Action::Columns { seq: 1, .. }]), "{a:?}");
    columns_answer(&mut app, 1);
    app
}

fn ddl_msg(app: &App, form: Option<u64>, req: Arc<DdlReq>, preview: bool, res: Result<DdlDone, CoreError>) -> Msg {
    Msg::Ddl { gen: ws(app).gen, form, req, preview, res }
}

fn done(sql: &[&str]) -> DdlDone {
    DdlDone { sql: sql.iter().map(|s| s.to_string()).collect(), tables: None }
}

/// The preview a form (or a question) asked for: (form id, request).
fn preview_of(a: &[Action]) -> (Option<u64>, Arc<DdlReq>) {
    match a {
        [Action::Ddl { preview: true, confirmed: false, form, req, .. }] => (*form, req.clone()),
        other => panic!("expected one preview, got {other:?}"),
    }
}

/// Answer a preview and run it with `y`; returns the actions of the run.
fn preview_and_run(app: &mut App, a: &[Action], sql: &[&str]) -> Vec<Action> {
    let (form, req) = preview_of(a);
    let m = ddl_msg(app, form, req, true, Ok(done(sql)));
    app.on_msg(m);
    assert!(matches!(&app.dialog, Some(Dialog::Review { then: Then::Ddl { .. }, .. })), "{:?}", app.dialog);
    app.handle(ch('y'))
}

#[test]
fn t_swaps_between_the_rows_and_the_columns_and_lists_name_type_null_default_and_key() {
    let mut app = structure_app(120, 40, 0);
    assert_eq!(data(&app).view, TabView::Structure);
    let s = screen(&app);
    for needle in ["column", "type", "null", "default", "key", "id", "INTEGER", "NO", "PK", "'Osaka'", "customers · table · 3 columns", "[Data t]", "[+ Column a]", "[Table m]"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    // the rows are not on screen, and t goes back to them without another read
    assert!(!s.contains("Somchai"), "{s}");
    assert!(app.handle(ch('t')).is_empty());
    assert_eq!(data(&app).view, TabView::Data);
    assert!(screen(&app).contains("Somchai"));
    // t again reads the columns again
    assert!(matches!(app.handle(ch('t')).as_slice(), [Action::Columns { seq: 2, .. }]));
    // an older answer is dropped
    let (gen, tab) = (ws(&app).gen, tid(&app));
    app.on_msg(Msg::Columns { gen, tab, seq: 1, res: Err(err("old")) });
    assert!(data(&app).st.error.is_none());
    // the [Structure] button does the same from the data view
    app.handle(ch('t'));
    let g = data_geo(geo_of(&app).content);
    let (one, _) = data_buttons(&g, 0);
    let b = one.iter().find(|b| b.id == DBtn::Structure).expect("a [Structure] button");
    let (x, y) = center(b.rect);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::Columns { .. }]));
    assert_eq!(data(&app).view, TabView::Structure);
}

#[test]
fn the_structure_view_fits_a_small_terminal_and_keeps_t_and_the_buttons() {
    let mut app = structure_app(60, 20, 0);
    let s = screen(&app);
    for needle in ["id", "INTEGER", "PK", "[Data t]", "[+ Col]"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    app.handle(key(KeyCode::Down));
    assert_eq!(data(&app).st.sel, 1);
    app.handle(key(KeyCode::End));
    assert_eq!(data(&app).st.sel, 2);
    app.handle(key(KeyCode::Home));
    assert_eq!(data(&app).st.sel, 0);
}

#[test]
fn adding_a_column_previews_first_then_runs_only_after_y() {
    let mut app = structure_app(120, 40, 0);
    app.handle(ch('a'));
    assert!(screen(&app).contains("Add column"), "{}", screen(&app));
    type_text(&mut app, "email");
    let a = app.handle(key(KeyCode::Enter));
    // the first call is a preview, with the form waiting for it, and nothing is changed yet
    let (form, req) = preview_of(&a);
    assert!(form.is_some());
    assert_eq!(req.ops, [DdlSpec::AddColumn(ColSpec { name: "email".into(), data_type: "TEXT".into(), nullable: true, default: String::new(), primary_key: false })]);
    assert!(ws(&app).job.as_deref().is_some_and(|j| j.starts_with("Previewing")));
    // while it waits only Esc works
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    app.on_msg(ddl_msg(&app, form, req.clone(), true, Ok(done(&["ALTER TABLE \"customers\" ADD COLUMN \"email\" TEXT"]))));
    // the SQL is shown, under a plain heading at level 0
    match &app.dialog {
        Some(Dialog::Review { statements, yes, head, then: Then::Ddl { confirmed, .. }, .. }) => {
            assert!(statements[0].contains("ADD COLUMN \"email\""));
            assert_eq!(yes, "Run");
            assert_eq!(head.as_deref(), Some("1 statement will run on Alpha:"));
            assert!(!confirmed);
        }
        other => panic!("{other:?}"),
    }
    assert!(ws(&app).job.is_none());
    // Enter does not run it; y does, unconfirmed (Safe Mode is Core's to ask)
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Ddl { preview: false, confirmed: false, form: None, .. }]), "{a:?}");
    assert!(data(&app).locked, "the tabs are locked while it runs");
    // it ran: the tables and both views of the tab are read again
    let mut tables = ws(&app).tables.clone();
    tables.push(TableEntry { schema: String::new(), name: "extra".into(), kind: "table".into() });
    let a = app.on_msg(ddl_msg(&app, None, req, false, Ok(DdlDone { sql: vec!["ALTER TABLE …".into()], tables: Some(tables) })));
    assert_eq!(status(&app), "Added column email · 1 statement");
    assert!(a.iter().any(|x| matches!(x, Action::LoadPage { .. })) && a.iter().any(|x| matches!(x, Action::Columns { .. })), "{a:?}");
    assert_eq!(ws(&app).tables.len(), 4);
    assert!(!data(&app).locked && ws(&app).job.is_none());
}

#[test]
fn a_form_without_a_name_is_refused_before_any_call() {
    let mut app = structure_app(120, 40, 0);
    app.handle(ch('a'));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Type a column name"), "{}", screen(&app));
    // rename to the same name
    app.handle(key(KeyCode::Esc));
    app.handle(ch('r'));
    assert!(screen(&app).contains("Rename column"), "{}", screen(&app));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Type a different name"), "{}", screen(&app));
}

#[test]
fn renaming_and_changing_a_column_build_their_requests() {
    let mut app = structure_app(120, 40, 0);
    app.handle(key(KeyCode::Down));
    app.handle(ch('r'));
    type_text(&mut app, "2");
    let (form, req) = preview_of(&app.handle(key(KeyCode::Enter)));
    assert_eq!(req.ops, [DdlSpec::RenameColumn { from: "name".into(), to: "name2".into() }]);
    // Esc closes the form; the preview that comes back after it is dropped and frees the tabs
    app.handle(key(KeyCode::Esc));
    app.on_msg(ddl_msg(&app, form, req, true, Ok(done(&["x"]))));
    assert!(app.dialog.is_none() && ws(&app).job.is_none());
    // Enter on a column opens the change form with what it has now
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    let s = screen(&app);
    assert!(s.contains("Change column") && s.contains("Column city of customers") && s.contains("'Osaka'"), "{s}");
    // untick NULL, keep the rest
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    let (_, req) = preview_of(&app.handle(key(KeyCode::Enter)));
    assert_eq!(req.ops, [DdlSpec::AlterColumn { name: "city".into(), col: ColSpec { name: "city".into(), data_type: "TEXT".into(), nullable: false, default: "'Osaka'".into(), primary_key: false } }]);
}

#[test]
fn a_refused_preview_is_shown_in_the_form_which_stays_open() {
    let mut app = structure_app(120, 40, 0);
    app.handle(key(KeyCode::Down));
    app.handle(ch('e'));
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    app.on_msg(ddl_msg(&app, form, req, true, Err(err("SQLite can't change a column's type, NULL rule or default in place. Add a new column, copy the data with a query, then drop the old one."))));
    assert!(matches!(&app.dialog, Some(Dialog::File(_))), "{:?}", app.dialog);
    assert!(screen(&app).contains("SQLite can't change a column"), "{}", screen(&app));
    assert!(ws(&app).job.is_none());
    assert!(file_dlg(&app).awaiting().is_none());
    // and it can be sent again
    assert!(matches!(app.handle(key(KeyCode::Enter)).as_slice(), [Action::Ddl { preview: true, .. }]));
}

#[test]
fn a_preview_that_comes_back_after_esc_opens_nothing() {
    let mut app = structure_app(120, 40, 0);
    app.handle(ch('a'));
    type_text(&mut app, "x");
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    app.on_msg(ddl_msg(&app, form, req, true, Ok(done(&["ALTER TABLE t ADD COLUMN x TEXT"]))));
    assert!(app.dialog.is_none(), "{:?}", app.dialog);
    assert!(ws(&app).job.is_none());
}

#[test]
fn safe_mode_level_one_reads_the_statements_once_and_a_stale_level_is_asked_by_core() {
    // level 1 known: the SQL list is Safe Mode's question, and yes sends it confirmed
    let mut app = structure_app(120, 40, 1);
    app.handle(ch('a'));
    type_text(&mut app, "email");
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    app.on_msg(ddl_msg(&app, form, req.clone(), true, Ok(done(&["ALTER TABLE \"customers\" ADD COLUMN \"email\" TEXT"]))));
    match &app.dialog {
        Some(Dialog::Review { head: None, then: Then::Ddl { confirmed: true, .. }, .. }) => {}
        other => panic!("{other:?}"),
    }
    assert!(screen(&app).contains("Safe Mode asks before changes. 1 statement will run on Alpha"), "{}", screen(&app));
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Ddl { preview: false, confirmed: true, .. }]), "{a:?}");
    // the level was changed elsewhere (off here, ask there): Core asks with its own list
    let mut app = structure_app(120, 40, 0);
    app.handle(ch('a'));
    type_text(&mut app, "email");
    let a = app.handle(key(KeyCode::Enter));
    let a = preview_and_run(&mut app, &a, &["ALTER TABLE t ADD COLUMN email TEXT"]);
    let req = match a.as_slice() {
        [Action::Ddl { preview: false, confirmed: false, req, .. }] => req.clone(),
        other => panic!("{other:?}"),
    };
    app.on_msg(ddl_msg(&app, None, req, false, Err(confirm_err(&["ALTER TABLE t ADD COLUMN email TEXT"]))));
    assert!(matches!(&app.dialog, Some(Dialog::Review { then: Then::Ddl { confirmed: true, .. }, .. })), "{:?}", app.dialog);
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Ddl { preview: false, confirmed: true, .. }]));
}

#[test]
fn safe_mode_level_two_warns_in_the_list_and_core_refuses() {
    let mut app = structure_app(120, 40, 2);
    app.handle(ch('a'));
    type_text(&mut app, "email");
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    app.on_msg(ddl_msg(&app, form, req.clone(), true, Ok(done(&["ALTER TABLE t ADD COLUMN email TEXT"]))));
    assert!(screen(&app).contains("Safe Mode is read-only on Alpha: this will most likely be refused"), "{}", screen(&app));
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::Ddl { preview: false, .. }]));
    app.on_msg(ddl_msg(&app, None, req, false, Err(err("Safe Mode: \"Alpha\" is read-only. Turn Safe Mode off to change data or structure."))));
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Structure change failed" && lines[0].contains("read-only")), "{:?}", app.dialog);
    assert!(ws(&app).job.is_none());
}

#[test]
fn several_statements_on_mysql_carry_the_ddl_note() {
    let (env, _) = file_env();
    let mut app = new_app(120, 40);
    app.set_env(env);
    let mut o = opened(0);
    o.connection.conn.driver = "mysql".into();
    app.on_msg(Msg::Opened(Ok(o)));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, customers_page()));
    app.handle(ch('t'));
    columns_answer(&mut app, 1);
    app.handle(ch('a'));
    type_text(&mut app, "x");
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    app.on_msg(ddl_msg(&app, form, req, true, Ok(done(&["ALTER TABLE a", "ALTER TABLE b"]))));
    assert!(screen(&app).contains("MySQL saves structure changes"), "{}", screen(&app));
}

#[test]
fn dropping_a_column_asks_and_then_previews() {
    let mut app = structure_app(120, 40, 0);
    app.handle(key(KeyCode::Down));
    assert!(app.handle(ch('-')).is_empty(), "nothing is sent before the answer");
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { title, lines, then: Then::DdlAsk(_), .. }) if title == "Drop column" && lines[0].contains("\"name\"")), "{:?}", app.dialog);
    // no
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    // yes: only now the SQL is asked for, without a form
    app.handle(key(KeyCode::Delete));
    let a = app.handle(ch('y'));
    let (form, req) = preview_of(&a);
    assert!(form.is_none());
    assert_eq!(req.ops, [DdlSpec::DropColumn("name".into())]);
    app.on_msg(ddl_msg(&app, None, req, true, Ok(done(&["ALTER TABLE \"customers\" DROP COLUMN \"name\""]))));
    assert!(matches!(&app.dialog, Some(Dialog::Review { yes, .. }) if yes == "Drop column"), "{:?}", app.dialog);
}

fn open_menu(app: &mut App) {
    app.handle(ch('m'));
    assert!(screen(app).contains("Rename table"), "{}", screen(app));
}

#[test]
fn the_table_menu_renames_and_the_tab_follows_the_new_name() {
    let mut app = structure_app(120, 40, 0);
    open_menu(&mut app);
    let s = screen(&app);
    assert!(s.contains("Empty table") && s.contains("Drop table"), "{s}");
    app.handle(ch('r'));
    assert!(screen(&app).contains("Rename table") && screen(&app).contains("customers"), "{}", screen(&app));
    app.handle(ch('2'));
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    assert_eq!(req.ops, [DdlSpec::RenameTable("customers2".into())]);
    app.on_msg(ddl_msg(&app, form, req.clone(), true, Ok(done(&["ALTER TABLE \"customers\" RENAME TO \"customers2\""]))));
    app.handle(ch('y'));
    let tables = vec![TableEntry { schema: String::new(), name: "customers2".into(), kind: "table".into() }];
    let a = app.on_msg(ddl_msg(&app, None, req, false, Ok(DdlDone { sql: vec!["x".into()], tables: Some(tables) })));
    assert_eq!(data(&app).entry.name, "customers2");
    assert_eq!(ws(&app).tab().unwrap().title(), "customers2");
    assert!(a.iter().any(|x| matches!(x, Action::LoadPage { entry, .. } if entry.name == "customers2")), "{a:?}");
    assert_eq!(ws(&app).tables.len(), 1);
}

#[test]
fn emptying_a_table_asks_then_previews_then_reloads_the_rows() {
    let mut app = structure_app(120, 40, 0);
    open_menu(&mut app);
    assert!(app.handle(ch('e')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { title, then: Then::DdlAsk(r), .. }) if title == "Empty table" && r.ops == [DdlSpec::TruncateTable]), "{:?}", app.dialog);
    let a = app.handle(ch('y'));
    let a = preview_and_run(&mut app, &a, &["DELETE FROM \"customers\""]);
    let req = match a.as_slice() {
        [Action::Ddl { preview: false, req, .. }] => req.clone(),
        other => panic!("{other:?}"),
    };
    let tables = ws(&app).tables.clone();
    let a = app.on_msg(ddl_msg(&app, None, req, false, Ok(DdlDone { sql: vec!["x".into()], tables: Some(tables) })));
    assert_eq!(status(&app), "Emptied table customers · 1 statement");
    assert!(a.iter().any(|x| matches!(x, Action::LoadPage { page: 0, .. })), "{a:?}");
    assert_eq!(ws(&app).tabs.len(), 1);
}

#[test]
fn dropping_a_table_asks_first_and_closes_its_tab() {
    let mut app = structure_app(120, 40, 0);
    open_menu(&mut app);
    // d only asks: no call, and the table is still open
    assert!(app.handle(ch('d')).is_empty());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { title, lines, then: Then::DdlAsk(r), .. }) if title == "Drop table" && lines[0].contains("can't be undone") && r.ops == [DdlSpec::DropTable]), "{:?}", app.dialog);
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none() && ws(&app).tabs.len() == 1);
    // yes: preview, review, run
    open_menu(&mut app);
    app.handle(ch('d'));
    let a = app.handle(ch('y'));
    let a = preview_and_run(&mut app, &a, &["DROP TABLE \"customers\""]);
    let req = match a.as_slice() {
        [Action::Ddl { preview: false, req, .. }] => req.clone(),
        other => panic!("{other:?}"),
    };
    let tables: Vec<TableEntry> = ws(&app).tables.iter().filter(|t| t.name != "customers").cloned().collect();
    app.on_msg(ddl_msg(&app, None, req, false, Ok(DdlDone { sql: vec!["x".into()], tables: Some(tables) })));
    assert!(ws(&app).tabs.is_empty(), "the tab of the dropped table is closed");
    assert_eq!(ws(&app).tables.len(), 2);
    assert_eq!(status(&app), "Dropped table customers · 1 statement");
}

#[test]
fn a_new_table_form_builds_the_column_list_and_opens_the_table_on_its_structure() {
    let mut app = structure_app(120, 40, 0);
    // on the tables pane: c
    app.handle(key(KeyCode::Tab));
    app.handle(ch('c'));
    let s = screen(&app);
    for needle in ["New table", "Table", "id  INTEGER  NOT NULL  PK", "name  TEXT", "Column", "Type", "Allows NULL", "Primary key"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    type_text(&mut app, "notes");
    // add a column: Tab to the list, + adds after the current one and the next Tab edits it
    app.handle(key(KeyCode::Tab));
    app.handle(ch('+'));
    app.handle(key(KeyCode::Tab));
    type_text(&mut app, "body");
    let a = app.handle(key(KeyCode::Enter));
    let (form, req) = preview_of(&a);
    match req.ops.as_slice() {
        [DdlSpec::CreateTable { name, columns }] => {
            assert_eq!(name, "notes");
            assert_eq!(columns.len(), 3);
            assert_eq!((columns[0].name.as_str(), columns[0].primary_key, columns[0].nullable), ("id", true, false));
            assert_eq!(columns[1].name, "body");
            assert_eq!(columns[2].name, "name");
        }
        other => panic!("{other:?}"),
    }
    assert!(req.entry.is_none());
    app.on_msg(ddl_msg(&app, form, req.clone(), true, Ok(done(&["CREATE TABLE \"notes\" (…)"]))));
    app.handle(ch('y'));
    let mut tables = ws(&app).tables.clone();
    tables.push(TableEntry { schema: String::new(), name: "notes".into(), kind: "table".into() });
    let a = app.on_msg(ddl_msg(&app, None, req, false, Ok(DdlDone { sql: vec!["x".into()], tables: Some(tables) })));
    assert_eq!(status(&app), "Created table notes · 1 statement");
    assert_eq!(data(&app).entry.name, "notes");
    assert_eq!(data(&app).view, TabView::Structure);
    assert!(a.iter().any(|x| matches!(x, Action::Columns { entry, .. } if entry.name == "notes")), "{a:?}");
}

#[test]
fn a_new_table_without_a_name_is_refused_and_the_plus_button_opens_the_form() {
    let (mut app, _) = files_app(120, 40, 0);
    let g = geo_of(&app);
    let b = new_table_button(g.left).expect("a [+] button");
    let (x, y) = center(b.rect);
    app.handle(down(x, y));
    assert!(screen(&app).contains("New table"), "{}", screen(&app));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Type a table name"), "{}", screen(&app));
    // Ctrl+N adds a column, in the list - and - removes one
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Tab));
    // the narrow pane still has a [+] (60 wide)
    let (app60, _) = files_app(60, 20, 0);
    assert!(new_table_button(geo_of(&app60).left).is_some());
}

#[test]
fn pending_edits_a_view_and_a_running_job_stop_structure_changes() {
    // pending edits
    let (mut app, _) = files_app(120, 40, 0);
    edit_cell(&mut app, 0, 1, "Changed");
    app.handle(ch('t'));
    columns_answer(&mut app, 1);
    assert!(app.handle(ch('a')).is_empty());
    assert!(app.dialog.is_none());
    assert!(status(&app).contains("Commit or discard the pending changes first"), "{}", status(&app));
    // a view: its structure shows, its changes are refused
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::End));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, customers_page()));
    assert_eq!(data(&app).entry.kind, "view");
    app.handle(ch('t'));
    app.handle(ch('a'));
    assert!(app.dialog.is_none());
    assert!(status(&app).contains("A view's structure is not changed here"), "{}", status(&app));
    // a job
    let (mut app, _) = files_app(120, 40, 0);
    app.handle(ch('t'));
    columns_answer(&mut app, 1);
    app.ws.as_mut().unwrap().job = Some("Exporting… (Esc does not cancel)".into());
    app.handle(ch('a'));
    assert!(app.dialog.is_none());
    assert!(status(&app).contains("Busy"), "{}", status(&app));
}

#[test]
fn the_structure_buttons_and_a_double_click_open_the_forms() {
    let mut app = structure_app(120, 40, 0);
    let g = data_geo(geo_of(&app).content);
    let (one, two) = structure_buttons(&g);
    let click = |app: &mut App, r: Rect| app.handle(down(center(r).0, center(r).1));
    let add = two.iter().find(|b| b.id == StBtn::Add).unwrap().rect;
    click(&mut app, add);
    assert!(screen(&app).contains("Add column"), "{}", screen(&app));
    app.handle(key(KeyCode::Esc));
    // a double click on a row changes it
    let y = g.grid.y + 2;
    app.handle(down(g.grid.x + 4, y));
    assert_eq!(data(&app).st.sel, 1);
    let mut now = Instant::now();
    let a = app.handle_at(down(g.grid.x + 4, y), now);
    now += Duration::from_millis(10);
    assert!(a.is_empty());
    app.handle_at(down(g.grid.x + 4, y), now);
    assert!(screen(&app).contains("Change column"), "{}", screen(&app));
    app.handle(key(KeyCode::Esc));
    // Reload and Data buttons
    let reload = one.iter().find(|b| b.id == StBtn::Reload).unwrap().rect;
    assert!(matches!(click(&mut app, reload).as_slice(), [Action::Columns { .. }]));
    let back = one.iter().find(|b| b.id == StBtn::Data).unwrap().rect;
    click(&mut app, back);
    assert_eq!(data(&app).view, TabView::Data);
}

#[test]
fn the_new_dialogs_render_at_both_sizes() {
    for (w, h) in [(120u16, 40u16), (60, 20), (40, 12)] {
        // structure view, forms, menu, new table
        let mut app = structure_app(w, h, 0);
        let _ = screen(&app);
        app.handle(ch('a'));
        assert!(screen(&app).contains("Add column"), "{w}x{h}\n{}", screen(&app));
        app.handle(key(KeyCode::Esc));
        app.handle(key(KeyCode::Down));
        app.handle(ch('r'));
        assert!(screen(&app).contains("Rename column"), "{w}x{h}");
        app.handle(key(KeyCode::Esc));
        app.handle(ch('m'));
        assert!(screen(&app).contains("Rename table"), "{w}x{h}");
        app.handle(key(KeyCode::Esc));
        app.handle(key(KeyCode::Tab));
        app.handle(ch('c'));
        assert!(screen(&app).contains("New table"), "{w}x{h}");
        app.handle(key(KeyCode::Esc));
        // a Review over a long list
        app.handle(key(KeyCode::Tab));
        // sync form, preview box, question
        let mut app = sync_ws_app(w, h, 0, "mysql", 1);
        open_sync_form(&mut app);
        assert!(screen(&app).contains("Sync to another connection"), "{w}x{h}\n{}", screen(&app));
        let a = app.handle(key(KeyCode::Enter));
        let (token, req) = match a.as_slice() {
            [Action::Sync { token, req, .. }] => (*token, req.clone()),
            other => panic!("{other:?}"),
        };
        app.on_msg(Msg::Synced { token, req: req.clone(), step: SyncStep::Show, res: Ok(SyncOut { sql: stmts(30), ..Default::default() }) });
        let _ = screen(&app);
        app.handle(key(KeyCode::Esc));
        let a = app.handle(ctrl('s'));
        let token = sync_token_of_run(&a);
        app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Err(CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(stmts(5)) }) });
        assert!(screen(&app).contains("5 statements"), "{w}x{h}\n{}", screen(&app));
    }
}

fn sync_token_of_run(a: &[Action]) -> u64 {
    match a {
        [Action::Sync { token, step: SyncStep::Run { .. }, .. }] => *token,
        other => panic!("{other:?}"),
    }
}

#[test]
fn spec_to_sql_matches_what_core_writes_for_each_database() {
    use crate::db::Dialect;
    let col = ColSpec { name: "email".into(), data_type: "varchar(80)".into(), nullable: false, default: "'x'".into(), primary_key: false };
    let ops = [DdlSpec::AddColumn(col.clone()).to_op(), DdlSpec::RenameColumn { from: "a".into(), to: "b".into() }.to_op(), DdlSpec::DropColumn("b".into()).to_op(), DdlSpec::AlterColumn { name: "email".into(), col: col.clone() }.to_op()];
    let pg = crate::ops::ddl_to_sql(Dialect::Pg, "public", "t", &ops).unwrap();
    assert_eq!(pg[0], "ALTER TABLE \"public\".\"t\" ADD COLUMN \"email\" varchar(80) NOT NULL DEFAULT 'x'");
    assert!(pg.iter().any(|s| s.contains("ALTER COLUMN \"email\" TYPE varchar(80)")));
    let my = crate::ops::ddl_to_sql(Dialect::My, "", "t", &ops).unwrap();
    assert!(my.iter().any(|s| s.starts_with("ALTER TABLE `t` MODIFY COLUMN `email` varchar(80) NOT NULL DEFAULT 'x'")), "{my:?}");
    // SQLite refuses to change a column in place, with Core's own message
    let e = crate::ops::ddl_to_sql(Dialect::Sqlite, "", "t", &ops[3..]).unwrap_err().to_string();
    assert!(e.contains("SQLite can't change a column"), "{e}");
    let create = DdlSpec::CreateTable { name: "n".into(), columns: vec![ColSpec { name: "id".into(), data_type: "INTEGER".into(), nullable: false, default: String::new(), primary_key: true }] }.to_op();
    assert_eq!(crate::ops::ddl_to_sql(Dialect::Sqlite, "", "", &[create]).unwrap()[0], "CREATE TABLE \"n\" (\"id\" INTEGER NOT NULL, PRIMARY KEY (\"id\"))");
}

// Sync and structure editing against a real Core on SQLite files.

async fn count_rows(core: &Core, id: &str, table: &str) -> String {
    let v = core.run_query(id, &format!("SELECT count(*) FROM {table}"), false).await.unwrap();
    v["results"][0]["rows"][0][0].as_str().unwrap().to_string()
}

#[tokio::test]
async fn sync_copies_the_tables_to_another_connection_through_core() {
    let (core, mut app, _home, dir) = files_core_app().await;
    let source = app.list.items[0].conn.id.clone();
    let mut ids = Vec::new();
    for name in ["Target", "Locked"] {
        let file = dir.join(format!("{name}.db"));
        std::fs::File::create(&file).unwrap();
        let c = crate::store::Connection { name: name.into(), driver: "sqlite".into(), file: file.to_string_lossy().into_owned(), tag: "local".into(), ..Default::default() };
        let v = core.create_connection(c).await.unwrap();
        ids.push(v["id"].as_str().unwrap().to_string());
    }
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    // Ctrl+Y on the workspace: the form lists the two new connections, not the source
    send(&core, &mut app, ctrl('y')).await;
    let names: Vec<_> = sync_form(&app).targets.iter().map(|t| t.conn.name.clone()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(sync_form(&app).targets.iter().all(|t| t.conn.id != source));
    // a preview reads the SQL through Core and gives the form back
    send(&core, &mut app, key(KeyCode::Enter)).await;
    match &app.dialog {
        Some(Dialog::Value(v)) => assert!(v.text().contains("CREATE TABLE") && v.text().contains("INSERT INTO"), "{}", v.text()),
        other => panic!("{other:?}\n{}", screen(&app)),
    }
    app.handle(key(KeyCode::Esc));
    // the first target by name
    let target = sync_form(&app).target().unwrap().conn.id.clone();
    let other = ids.iter().find(|i| **i != target).unwrap().clone();
    send(&core, &mut app, ctrl('s')).await;
    assert!(status(&app).starts_with("Synced 3 tables to "), "{} {:?}", status(&app), app.dialog);
    assert_eq!(count_rows(&core, &target, "customers").await, "5");
    assert_eq!(count_rows(&core, &target, "orders").await, "5");
    // Safe Mode on the target: level 1 asks (about the target), level 2 refuses
    core.set_safe_mode(&target, 1).await.unwrap();
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    send(&core, &mut app, ctrl('y')).await;
    // make the target the one that asks
    while sync_form(&app).target().unwrap().conn.id != target {
        app.handle(key(KeyCode::Right));
    }
    send(&core, &mut app, ctrl('s')).await;
    match &app.dialog {
        Some(Dialog::Review { conn, then: Then::Sync(_), head, .. }) => {
            assert_eq!(conn, &sync_form_name(&app, &target));
            assert!(head.as_deref().unwrap().contains("statements will run on"), "{head:?}");
        }
        other => panic!("{other:?}"),
    }
    send(&core, &mut app, ch('y')).await;
    assert!(status(&app).starts_with("Synced 3 tables to "), "{} {:?}", status(&app), app.dialog);
    core.set_safe_mode(&other, 2).await.unwrap();
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    send(&core, &mut app, ctrl('y')).await;
    while sync_form(&app).target().unwrap().conn.id != other {
        app.handle(key(KeyCode::Right));
    }
    send(&core, &mut app, ctrl('s')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Sync failed" && lines[0].contains("is read-only")), "{:?}", app.dialog);
    // nothing was written to the read-only target
    assert!(core.tables(&other).await.unwrap()["tables"].as_array().unwrap().is_empty());
}

fn sync_form_name(app: &App, id: &str) -> String {
    app.list.items.iter().find(|c| c.conn.id == id).unwrap().conn.name.clone()
}

#[tokio::test]
async fn structure_changes_go_through_core_with_a_preview_first() {
    let (core, mut app, _home, _dir) = files_core_app().await;
    let id = app.list.items[0].conn.id.clone();
    // customers is the second table, after the big_orders view
    app.handle(key(KeyCode::Down));
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('t')).await;
    let names = |app: &App| data(app).st.cols.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&app), ["id", "name", "email", "city", "created_at"]);
    assert!(data(&app).st.cols[0].primary_key);
    assert!(!data(&app).st.cols[1].nullable);
    // add: the form's preview shows the SQL, y runs it
    app.handle(ch('a'));
    type_text(&mut app, "phone");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert!(screen(&app).contains("ADD COLUMN \"phone\" TEXT"), "{}", screen(&app));
    assert_eq!(names(&app).len(), 5, "nothing changed before y");
    send(&core, &mut app, ch('y')).await;
    assert_eq!(status(&app), "Added column phone · 1 statement");
    assert_eq!(names(&app).last().unwrap(), "phone");
    // rename it
    app.handle(key(KeyCode::End));
    app.handle(ch('r'));
    type_text(&mut app, "2");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert_eq!(names(&app).last().unwrap(), "phone2");
    // SQLite cannot change a column: Core's message is in the form
    app.handle(key(KeyCode::Enter));
    send(&core, &mut app, key(KeyCode::Enter)).await;
    assert!(screen(&app).contains("SQLite can't change a column"), "{}", screen(&app));
    app.handle(key(KeyCode::Esc));
    // drop it: asks, previews, runs
    app.handle(ch('-'));
    send(&core, &mut app, ch('y')).await;
    assert!(screen(&app).contains("DROP COLUMN \"phone2\""), "{}", screen(&app));
    send(&core, &mut app, ch('y')).await;
    assert_eq!(names(&app), ["id", "name", "email", "city", "created_at"]);
    // new table from the tables pane, then rename, empty, drop through the menu
    app.handle(key(KeyCode::Tab));
    app.handle(ch('c'));
    type_text(&mut app, "notes");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert!(ws(&app).tables.iter().any(|t| t.name == "notes"));
    assert_eq!(data(&app).entry.name, "notes");
    assert_eq!(names(&app), ["id", "name"]);
    app.handle(ch('m'));
    app.handle(ch('r'));
    type_text(&mut app, "2");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert_eq!(data(&app).entry.name, "notes2");
    assert!(ws(&app).tables.iter().any(|t| t.name == "notes2") && !ws(&app).tables.iter().any(|t| t.name == "notes"));
    core.run_query(&id, "INSERT INTO notes2 (name) VALUES ('a'), ('b')", false).await.unwrap();
    app.handle(ch('m'));
    app.handle(ch('e'));
    send(&core, &mut app, ch('y')).await;
    send(&core, &mut app, ch('y')).await;
    assert_eq!(count_rows(&core, &id, "notes2").await, "0");
    app.handle(ch('m'));
    app.handle(ch('d'));
    send(&core, &mut app, ch('y')).await;
    send(&core, &mut app, ch('y')).await;
    assert!(!ws(&app).tables.iter().any(|t| t.name == "notes2"));
    assert!(ws(&app).tabs.iter().all(|t| t.title() != "notes2"));
}

#[tokio::test]
async fn structure_changes_follow_safe_mode_through_core() {
    let (core, mut app, _home, _dir) = files_core_app().await;
    let id = app.list.items[0].conn.id.clone();
    app.handle(key(KeyCode::Down));
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('t')).await;
    // level 1 (set elsewhere: the workspace still thinks 0): Core asks with its own list
    core.set_safe_mode(&id, 1).await.unwrap();
    app.handle(ch('a'));
    type_text(&mut app, "phone");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Review { then: Then::Ddl { confirmed: true, .. }, head: None, .. })), "{:?}", app.dialog);
    send(&core, &mut app, ch('y')).await;
    assert_eq!(status(&app), "Added column phone · 1 statement");
    // level 2: refused, nothing is added
    core.set_safe_mode(&id, 2).await.unwrap();
    app.handle(ch('a'));
    type_text(&mut app, "fax");
    send(&core, &mut app, key(KeyCode::Enter)).await;
    send(&core, &mut app, ch('y')).await;
    assert!(matches!(&app.dialog, Some(Dialog::Message { title, lines }) if title == "Structure change failed" && lines[0].contains("read-only")), "{:?}", app.dialog);
    assert!(data(&app).st.cols.iter().all(|c| c.name != "fax"));
}

// ---------------------------------------------------------------- review round: locks, quitting, defaults

fn run_step(a: &[Action]) -> (u64, Arc<SyncReq>) {
    match a {
        [Action::Sync { token, req, .. }] => (*token, req.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_sync_never_locks_or_unlocks_a_job_that_is_not_its_own() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 1);
    app.handle(key(KeyCode::Enter));
    open_sync_form(&mut app);
    let a = app.handle(ctrl('s'));
    let (token, req) = run_step(&a);
    // the sync holds the workspace; another job takes over its place meanwhile (the probe)
    assert!(ws(&app).job.as_deref().is_some_and(|j| j.starts_with("Syncing…")));
    app.ws.as_mut().unwrap().job = Some("Exporting… (Esc does not cancel)".into());
    let a = app.on_msg(Msg::Synced { token, req, step: SyncStep::Run { confirmed: false }, res: Err(CoreError { message: "Safe Mode: confirm".into(), needs_confirm: Some(stmts(20)) }) });
    // the count step starts, and does not touch the job that is there
    let (token, req) = run_step(&a);
    assert_eq!(ws(&app).job.as_deref(), Some("Exporting… (Esc does not cancel)"));
    app.on_msg(Msg::Synced { token, req, step: SyncStep::Count, res: Ok(SyncOut { sql: stmts(30), ..Default::default() }) });
    assert!(matches!(&app.dialog, Some(Dialog::Review { then: Then::Sync(_), .. })), "the Review still shows: {:?}", app.dialog);
    assert_eq!(ws(&app).job.as_deref(), Some("Exporting… (Esc does not cancel)"), "the other job keeps its label and lock");
    assert!(app.sync_job.is_none());
}

#[test]
fn a_workspace_opened_during_a_sync_is_locked_and_refuses_jobs_with_the_sync_message() {
    let mut app = sync_list_app(120, 40, "postgres", 0);
    let a = app.handle(ch('y'));
    let token = sync_token(&a);
    app.on_msg(Msg::SyncTables { token, res: Ok(tables_of_source()) });
    app.handle(key(KeyCode::Esc));
    // a second sync step is running on the connections screen; connect meanwhile
    let a = app.handle(ch('y'));
    let token = sync_token(&a);
    app.on_msg(Msg::Opened(Ok(opened(0))));
    assert!(ws(&app).job.as_deref().is_some_and(|j| j.starts_with("Syncing")), "{:?}", ws(&app).job);
    let a = app.handle(ctrl('b'));
    assert!(a.is_empty() && status(&app) == "A sync is running — wait for it to finish", "{} {a:?}", status(&app));
    // the answer ends the lock it put there
    app.on_msg(Msg::SyncTables { token, res: Ok(tables_of_source()) });
    assert!(ws(&app).job.is_none());
}

#[test]
fn ctrl_c_in_a_value_box_asks_while_a_job_runs_and_only_y_quits() {
    let mut app = long_workspace(120, 40, 0);
    app.handle(ch('v'));
    assert!(matches!(app.dialog, Some(Dialog::Value(_))));
    app.ws.as_mut().unwrap().job = Some("Syncing… (Esc does not cancel)".into());
    assert!(app.handle(ctrl('c')).is_empty(), "no quit without asking");
    assert!(matches!(&app.dialog, Some(Dialog::Value(v)) if matches!(v.asking, Some(ValueAsk::QuitJob(_)))), "{:?}", app.dialog);
    assert!(screen(&app).contains("A job is still running"), "{}", screen(&app));
    // a second Ctrl+C is not a yes here; Enter keeps the box
    assert!(app.handle(ctrl('c')).is_empty());
    app.handle(key(KeyCode::Enter));
    assert!(matches!(&app.dialog, Some(Dialog::Value(v)) if v.asking.is_none()));
    app.handle(ctrl('c'));
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::Quit]));
    // with nothing running it quits at once, as before
    let mut app = long_workspace(120, 40, 0);
    app.handle(ch('v'));
    assert!(matches!(app.handle(ctrl('c')).as_slice(), [Action::Quit]));
}

#[test]
fn a_locked_tab_refuses_edits_values_and_the_view_toggle() {
    let (mut app, _) = files_app(120, 40, 0);
    app.ws.as_mut().unwrap().set_job(Some("Changing the structure… (Esc does not cancel)"));
    for k in [key(KeyCode::Enter), ch('e'), ch('v'), ch('t')] {
        assert!(app.handle(k).is_empty());
        assert!(status(&app).starts_with("Busy"), "{}", status(&app));
        assert!(app.dialog.is_none() && data(&app).editor.is_none() && data(&app).view == TabView::Data && data(&app).pending_edit.is_none());
    }
    app.ws.as_mut().unwrap().end_job();
    // unlocked, the toggle works and closes an open filter line
    app.handle(ch('f'));
    assert!(data(&app).filter_edit.is_some());
    app.handle(key(KeyCode::Esc));
    app.handle(ch('f'));
    let g = data_geo(geo_of(&app).content);
    let (one, _) = data_buttons(&g, 0);
    let b = one.iter().find(|b| b.id == DBtn::Structure).unwrap();
    app.handle(down(center(b.rect).0, center(b.rect).1));
    assert!(data(&app).filter_edit.is_none() && data(&app).view == TabView::Structure);
}

#[test]
fn the_form_sends_every_name_and_marks_names_that_repeat_across_schemas() {
    let mut app = sync_ws_app(120, 40, 0, "postgres", 0);
    let a = app.handle(ctrl('y'));
    let tables: Vec<TableEntry> = serde_json::from_value(json!([
        { "schema": "public", "name": "items", "kind": "table" },
        { "schema": "audit", "name": "items", "kind": "table" },
        { "schema": "public", "name": "tags", "kind": "table" }
    ]))
    .unwrap();
    app.on_msg(Msg::SyncTables { token: sync_token(&a), res: Ok(tables) });
    let s = screen(&app);
    assert!(s.contains("public.items") && s.contains("audit.items") && s.contains("public.tags"), "{s}");
    assert!(!s.contains("synced together"), "all ticked: nothing is left out\n{s}");
    // untick audit.items (list: all, public.items, audit.items, public.tags)
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(ch(' '));
    assert!(screen(&app).contains("Tables named items in several schemas are synced together"), "{}", screen(&app));
    let req = sync_form(&app).request().unwrap();
    assert_eq!(req.tables, ["items", "tags"]);
}

#[test]
fn the_connections_bar_keeps_its_buttons_whole_at_sixty_columns() {
    let app = new_app(60, 20);
    let s = render(&app);
    let bar = &s[19];
    assert!(bar.contains("[Sync y]") && bar.contains("[Quit q]"), "{bar}");
    assert!(!bar.contains("? help"), "the hint would overwrite a button: {bar}");
    let wide = new_app(120, 30);
    assert!(render(&wide)[29].contains("? help"));
}

#[test]
fn changing_a_mysql_column_with_auto_increment_or_on_update_is_refused() {
    let (env, _) = file_env();
    let mut app = new_app(120, 40);
    app.set_env(env);
    let mut o = opened(0);
    o.connection.conn.driver = "mysql".into();
    app.on_msg(Msg::Opened(Ok(o)));
    app.handle(key(KeyCode::Enter));
    app.on_msg(page_msg(&app, 1, customers_page()));
    app.handle(ch('t'));
    let cols: Vec<StructCol> = serde_json::from_value(json!([
        { "name": "id", "data_type": "int", "nullable": false, "default": null, "primary_key": true, "extra": "auto_increment" },
        { "name": "seen", "data_type": "timestamp", "nullable": true, "default": "CURRENT_TIMESTAMP", "primary_key": false, "extra": "DEFAULT_GENERATED on update CURRENT_TIMESTAMP" },
        { "name": "label", "data_type": "varchar(20)", "nullable": true, "default": "'abc'", "primary_key": false, "extra": "" }
    ]))
    .unwrap();
    let (gen, tab) = (ws(&app).gen, tid(&app));
    app.on_msg(Msg::Columns { gen, tab, seq: 1, res: Ok(cols) });
    for _ in 0..2 {
        app.handle(key(KeyCode::Enter));
        assert!(matches!(&app.dialog, Some(Dialog::Message { lines, .. }) if lines[0].contains("AUTO_INCREMENT/ON UPDATE")), "{:?}", app.dialog);
        app.handle(key(KeyCode::Enter));
        app.handle(key(KeyCode::Down));
    }
    // a plain column opens the form, with its quoted default as typed
    app.handle(key(KeyCode::Enter));
    assert!(screen(&app).contains("Change column") && screen(&app).contains("'abc'"), "{}", screen(&app));
}

// ---------------------------------------------------------------- history, groups, copy

fn hentry(id: &str, name: &str, sql: &str, at: u64, ok: bool) -> crate::store::HistoryEntry {
    crate::store::HistoryEntry { connection_id: id.into(), connection_name: name.into(), sql: sql.into(), at_ms: at, ok }
}

/// Newest first, as `Core::history` lists them: two on Alpha (one failed), one on Beta, one on a
/// connection that is gone.
fn some_history() -> Vec<crate::store::HistoryEntry> {
    vec![
        hentry("a", "Alpha", "SELECT * FROM customers", 1_700_000_300_000, true),
        hentry("b", "Beta", "SELECT 2", 1_700_000_200_000, true),
        hentry("a", "Alpha", "\n  UPDATE customers SET city = 'x'", 1_700_000_100_000, false),
        hentry("z", "Gone DB", "DROP TABLE old", 1_700_000_000_000, true),
    ]
}

fn history_msg(app: &App, entries: Vec<crate::store::HistoryEntry>) -> Msg {
    Msg::History { seq: app.history.as_ref().expect("history open").seq, offset: 0, res: Ok(entries) }
}

fn hview(app: &App) -> &super::history::HistoryView {
    app.history.as_ref().expect("history open")
}

fn open_history_on(app: &mut App) {
    let a = app.handle(ch('H'));
    assert!(matches!(a.as_slice(), [Action::LoadHistory { .. }]), "{a:?}");
    app.on_msg(history_msg(app, some_history()));
}

fn copied(actions: &[Action]) -> Option<&str> {
    match actions {
        [Action::Copy { text }] => Some(text.as_str()),
        _ => None,
    }
}

fn is_clear(a: &[Action]) -> bool {
    a.iter().any(|a| matches!(a, Action::ClearHistory))
}

#[test]
fn h_opens_the_history_on_both_screens_and_it_lists_newest_first() {
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    assert!(hview(&app).scope.is_none() && hview(&app).all);
    let s = screen(&app);
    assert!(s.contains("History · all connections · 4 of 4") && !s.contains("Kura"), "{s}");
    let lines: Vec<&str> = s.lines().collect();
    assert!(lines[2].contains("SELECT * FROM customers") && lines[2].contains("✓") && lines[2].contains("Alpha"), "{}", lines[2]);
    // the first line that says something, a failed run, and a connection that is gone
    assert!(lines[4].contains("UPDATE customers") && lines[4].contains("✗"), "{}", lines[4]);
    assert!(lines[5].contains("Gone DB (deleted)") && !lines[2].contains("(deleted)"), "{}", lines[5]);
    assert!(lines[2].contains("2023-11-14 22:18"), "{}", lines[2]);
    app.handle(key(KeyCode::Esc));
    assert!(app.history.is_none());

    let mut app = workspace(120, 40, 0);
    open_history_on(&mut app);
    assert_eq!(hview(&app).scope, Some(("a".to_string(), "Alpha".to_string())));
    let s = screen(&app);
    assert!(s.contains("History · Alpha · 2 of 4") && !s.contains("Beta") && !s.contains("DROP TABLE"), "{s}");
    assert!(!s.contains('▦') && !s.contains('│'), "the workspace must not show through the overlay:\n{s}");
    // the buttons are clickable and the top-bar button opens it too
    app.handle(key(KeyCode::Esc));
    let g = geo_of(&app);
    let b = top_buttons(g.top, ws(&app).safe_label()).into_iter().find(|b| b.id == TopBtn::History).expect("a History button");
    let (x, y) = center(b.rect);
    assert!(matches!(app.handle(down(x, y)).as_slice(), [Action::LoadHistory { .. }]));
    let hb = super::history::hist_buttons(super::history::hist_geo(app.size).bar, true);
    let close = hb.iter().find(|b| b.id == super::history::HBtn::Close).unwrap();
    app.handle(down(close.rect.x + 1, close.rect.y));
    assert!(app.history.is_none());
    // the connections bar has its buttons
    let mut app = new_app(120, 30);
    let g = conn_geo(app.size);
    let b = conn_buttons(g.bar).into_iter().find(|b| b.id == CBtn::History).expect("a History button on a wide bar");
    assert!(matches!(app.handle(down(b.rect.x + 2, b.rect.y)).as_slice(), [Action::LoadHistory { .. }]));
}

#[test]
fn the_history_draws_at_every_size_and_shows_a_failed_read() {
    for (w, h) in [(120, 40), (60, 20), (40, 12)] {
        let mut app = new_app(w, h);
        open_history_on(&mut app);
        let s = screen(&app);
        assert!(s.contains("SELECT"), "{w}x{h}\n{s}");
        assert!(s.lines().last().unwrap().contains("[Close Esc]") || w < 60, "{w}x{h}\n{s}");
        app.handle(ch('v'));
        assert!(app.dialog.is_some());
        let _ = screen(&app);
    }
    let mut app = new_app(100, 20);
    app.handle(ch('H'));
    assert!(screen(&app).contains("Loading…"));
    app.on_msg(Msg::History { seq: hview(&app).seq, offset: 0, res: Err(err("history.json is unreadable")) });
    let s = screen(&app);
    assert!(s.contains("Could not read the history: history.json is unreadable"), "an error is shown, not an empty list:\n{s}");
    // an answer for an overlay that was closed and reopened is dropped
    app.handle(key(KeyCode::Esc));
    app.handle(ch('H'));
    let old = hview(&app).seq - 1;
    app.on_msg(Msg::History { seq: old, offset: 0, res: Ok(some_history()) });
    assert!(screen(&app).contains("Loading…"));
}

#[test]
fn the_history_filters_by_sql_and_connection_name_and_all_toggles_in_a_workspace() {
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    app.handle(ch('/'));
    type_text(&mut app, "BETA");
    assert_eq!(hview(&app).visible().len(), 1);
    app.handle(key(KeyCode::Enter));
    assert!(!hview(&app).filtering && screen(&app).contains("History · all connections · 1 of 4"));
    app.handle(ch('/'));
    app.handle(key(KeyCode::Esc));
    assert_eq!(hview(&app).visible().len(), 4);
    app.handle(ch('/'));
    type_text(&mut app, "customers");
    assert_eq!(hview(&app).visible().len(), 2);
    // keys are text while the filter has the focus
    app.handle(ch('X'));
    app.handle(ch('q'));
    assert!(app.dialog.is_none() && app.history.is_some());
    assert_eq!(hview(&app).filter.text(), "customersXq");
    app.handle(Event::Paste("zz".into()));
    assert_eq!(hview(&app).filter.text(), "customersXqzz");

    // `a` toggles between this connection and all of them; on the connections screen it is a note
    app.handle(key(KeyCode::Esc));
    app.handle(ch('a'));
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("Already listing every connection")));
    let mut app = workspace(120, 40, 0);
    open_history_on(&mut app);
    assert_eq!(hview(&app).visible().len(), 2);
    app.handle(ch('a'));
    assert_eq!(hview(&app).visible().len(), 4);
    app.handle(ch('a'));
    assert_eq!(hview(&app).visible().len(), 2);
    // movement and the wheel
    app.handle(key(KeyCode::Down));
    assert_eq!(hview(&app).sel, 1);
    app.handle(key(KeyCode::Down));
    assert_eq!(hview(&app).sel, 1, "stops at the last row");
    app.handle(key(KeyCode::Home));
    assert_eq!(hview(&app).sel, 0);
}

#[test]
fn v_shows_the_whole_sql_c_copies_it_and_enter_opens_a_sql_tab_without_running() {
    let mut app = workspace(120, 40, 0);
    open_history_on(&mut app);
    app.handle(ch('v'));
    let v = value_dlg(&app);
    assert!(v.read_only() && v.text() == "SELECT * FROM customers" && v.title.starts_with("History · Alpha · 2023-11-14"), "{:?}", v.title);
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none() && app.history.is_some(), "closing the box gives the list back");
    assert_eq!(copied(&app.handle(ch('c'))), Some("SELECT * FROM customers"));
    // Enter: a new SQL tab with that text, nothing is sent, the overlay is closed
    app.handle(key(KeyCode::Down));
    let a = app.handle(key(KeyCode::Enter));
    assert!(a.is_empty(), "{a:?}");
    assert!(app.history.is_none());
    assert_eq!(sql_tab(&app).text(), "\n  UPDATE customers SET city = 'x'");
    assert!(!sql_tab(&app).running);
    assert_eq!(ws(&app).tabs.len(), 2);
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("Opened in a new SQL tab")));
    // an empty list has nothing to open
    let mut app = workspace(120, 40, 0);
    app.handle(ch('H'));
    app.on_msg(history_msg(&app, vec![]));
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("No statement selected")));
}

#[test]
fn enter_on_the_connections_screen_connects_first_and_then_opens_the_tab() {
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Connect(id)] if id == "a"), "{a:?}");
    assert!(app.history.is_none() && app.busy.is_some());
    app.on_msg(Msg::Opened(Ok(opened(0))));
    assert_eq!(app.screen, Screen::Workspace);
    assert_eq!(sql_tab(&app).text(), "SELECT * FROM customers");
    assert!(app.pending_sql.is_none());
    // a connection that no longer exists is not opened
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    app.handle(key(KeyCode::End));
    let a = app.handle(key(KeyCode::Enter));
    assert!(a.is_empty() && app.history.is_some(), "{a:?}");
    assert!(app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("no longer exists")), "{:?}", app.status);
    // a failed connect forgets the SQL
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    app.handle(key(KeyCode::Enter));
    app.on_msg(Msg::Opened(Err(err("refused"))));
    assert!(app.pending_sql.is_none() && app.ws.is_none());
}

#[test]
fn x_asks_and_only_y_or_a_click_clears_the_history() {
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    let a = app.handle(ch('X'));
    assert!(!is_clear(&a), "X alone clears nothing: {a:?}");
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::ClearHistory, .. }) if lines[0] == "Delete all 4 history entries? This cannot be undone."), "{:?}", app.dialog);
    // Enter is not yes, nor are other keys; Esc and n cancel
    for k in [key(KeyCode::Enter), ch(' '), ch('x'), ch('X')] {
        assert!(!is_clear(&app.handle(k)));
        assert!(app.dialog.is_some());
    }
    app.handle(key(KeyCode::Esc));
    assert!(app.dialog.is_none() && app.history.is_some());
    app.handle(ch('X'));
    app.handle(ch('n'));
    assert!(app.dialog.is_none());
    // y confirms
    app.handle(ch('X'));
    let a = app.handle(ch('y'));
    assert!(matches!(a.as_slice(), [Action::ClearHistory]), "{a:?}");
    app.on_msg(Msg::HistoryCleared(Ok(())));
    assert!(hview(&app).entries.is_empty());
    assert!(screen(&app).contains("Nothing recorded yet"));
    // a click on the button confirms too; an empty list does not ask
    let mut app = new_app(120, 40);
    open_history_on(&mut app);
    app.handle(ch('X'));
    let b = dialog_geo(app.size, app.dialog.as_ref().unwrap()).buttons[0].rect;
    let a = app.handle(down(b.x + 1, b.y));
    assert!(matches!(a.as_slice(), [Action::ClearHistory]), "{a:?}");
    app.on_msg(Msg::HistoryCleared(Err(err("disk full"))));
    assert!(app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("disk full")));
    assert!(!hview(&app).entries.is_empty(), "a failed clear keeps the list");
    let mut app = new_app(120, 40);
    app.handle(ch('H'));
    app.on_msg(history_msg(&app, vec![]));
    app.handle(ch('X'));
    assert!(app.dialog.is_none());
}

#[test]
fn h_y_and_the_other_new_letters_are_text_inside_every_field() {
    // the connection form, the search line, the filter, the cell editor and the SQL editor
    let mut app = new_app(120, 40);
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down));
    for c in ['H', 'y', 'Y', 'g', 'D', 'X'] {
        assert!(app.handle(ch(c)).is_empty());
    }
    assert_eq!(app.form.as_ref().unwrap().name.text(), "HyYgDX");
    assert!(app.history.is_none() && app.groups.is_none());
    app.handle(key(KeyCode::Esc));
    app.handle(ch('/'));
    for c in ['H', 'g', 'D'] {
        app.handle(ch(c));
    }
    assert_eq!(app.list.search.text(), "HgD");
    assert!(app.history.is_none() && app.groups.is_none());

    let mut app = workspace(120, 40, 0);
    app.handle(ch('f'));
    for c in ['H', 'y', 'Y'] {
        assert!(app.handle(ch(c)).is_empty());
    }
    assert_eq!(data(&app).filter_edit.as_ref().unwrap().text(), "HyY");
    assert!(app.history.is_none());
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Enter));
    app.handle(ch('H'));
    app.handle(ch('y'));
    app.handle(ch('Y'));
    assert!(data(&app).editor.as_ref().unwrap().le.text().ends_with("HyY"));
    assert!(app.history.is_none());
    app.handle(key(KeyCode::Esc));

    let mut app = sql_workspace(120, 40, 0);
    for c in ['H', 'y', 'Y'] {
        assert!(app.handle(ch(c)).is_empty());
    }
    assert_eq!(sql_tab(&app).text(), "HyY");
    assert!(app.history.is_none());
    // a page that is still loading buffers them for the edit that waits
    let mut app = workspace(120, 40, 0);
    app.handle(ch('r'));
    app.handle(key(KeyCode::Enter));
    for c in ['H', 'y', 'Y'] {
        assert!(app.handle(ch(c)).is_empty());
    }
    assert!(app.history.is_none());
}

#[test]
fn the_new_keys_keep_their_old_meanings_where_they_overlap() {
    // y on the connections screen is still sync, Ctrl+Y in a workspace too; in a dialog y is yes
    let mut app = new_app(120, 40);
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::SyncTables { .. }]));
    let mut app = workspace(120, 40, 0);
    assert!(matches!(app.handle(ctrl('y')).as_slice(), [Action::SyncTables { .. }]));
    let mut app = workspace(120, 40, 0);
    app.handle(ch('-'));
    app.handle(ctrl('s'));
    assert!(app.dialog.is_none() || matches!(app.dialog, Some(Dialog::Review { .. }) | Some(Dialog::Message { .. })));
    let mut app = new_app(120, 40);
    app.handle(ch('d'));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::DeleteConn(_), .. })));
    assert!(matches!(app.handle(ch('y')).as_slice(), [Action::DeleteConnection(_)]));
}

#[tokio::test]
async fn history_is_recorded_listed_reopened_and_cleared_through_core() {
    let dir = temp_dir();
    let st = Store::new(dir.clone()).unwrap();
    crate::core::seed_demo(&st).await.unwrap();
    let core = Core::new(st);
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    for a in app.handle(key(KeyCode::Enter)) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(app.screen, Screen::Workspace);
    // two queries, one of which fails
    for sql in ["SELECT name FROM customers", "SELECT nope FROM customers"] {
        app.handle(key(KeyCode::Esc));
        app.handle(ch('n'));
        type_text(&mut app, sql);
        for a in app.handle(key(KeyCode::F(5))) {
            for a in run(&core, &mut app, a).await {
                run(&core, &mut app, a).await;
            }
        }
    }
    // the overlay, from the workspace (H is a letter in the editor, so leave it first)
    app.handle(key(KeyCode::Esc));
    let acts = app.handle(ch('H'));
    for a in acts {
        run(&core, &mut app, a).await;
    }
    let sqls: Vec<_> = hview(&app).entries.iter().map(|e| (e.sql.as_str(), e.ok)).collect();
    assert_eq!(sqls, [("SELECT nope FROM customers", false), ("SELECT name FROM customers", true)]);
    let s = screen(&app);
    assert!(s.contains("History · Sample") || s.contains("History · "), "{s}");
    assert!(s.contains("✗") && s.contains("✓"), "{s}");
    // filter, then open the older one in a new SQL tab
    app.handle(ch('/'));
    type_text(&mut app, "name from");
    assert_eq!(hview(&app).visible().len(), 1);
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Enter));
    assert!(app.history.is_none());
    assert_eq!(sql_tab(&app).text(), "SELECT name FROM customers");
    assert!(!sql_tab(&app).ran);
    // clear: X asks, y clears for real
    app.handle(key(KeyCode::Esc));
    for a in app.handle(ch('H')) {
        run(&core, &mut app, a).await;
    }
    assert!(app.handle(ch('X')).is_empty());
    assert_eq!(core.history().await.unwrap()["history"].as_array().unwrap().len(), 2, "nothing is cleared before y");
    for a in app.handle(ch('y')) {
        run(&core, &mut app, a).await;
    }
    assert_eq!(core.history().await.unwrap()["history"].as_array().unwrap().len(), 0);
    assert!(hview(&app).entries.is_empty());
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("History cleared"));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- groups

fn menu_of(app: &App) -> &super::groups::GroupMenu {
    app.groups.as_ref().expect("group menu open")
}

#[test]
fn g_opens_the_group_menu_and_new_group_asks_for_a_name() {
    let mut app = new_app(120, 40);
    app.handle(ch('g'));
    assert!(matches!(menu_of(&app), super::groups::GroupMenu::Menu { target: None, .. }));
    let s = screen(&app);
    assert!(s.contains("New group…") && s.contains("Rename group…") && s.contains("Delete group…") && s.contains("No group under the cursor"), "{s}");
    app.handle(key(KeyCode::Enter));
    assert!(screen(&app).contains("Name of the new group:"));
    // an empty name and an existing name are refused in the box
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("Enter a group name"));
    type_text(&mut app, "Work");
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(screen(&app).contains("A group with that name already exists"));
    for _ in 0..4 {
        app.handle(key(KeyCode::Backspace));
    }
    // every letter, the menu's own n r d g included, is text here
    type_text(&mut app, "  Home gnrd  ");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Group { name, op: GroupOp::New }] if name == "Home gnrd"), "{a:?}");
    assert!(app.groups.is_none());
    // Esc leaves, the button works
    app.handle(ch('g'));
    app.handle(ch('n'));
    let g = super::groups::group_geo(app.size, menu_of(&app));
    let ok = g.buttons.iter().find(|b| b.id == super::groups::GBtn::Ok).unwrap();
    type_text(&mut app, "Zed");
    let a = app.handle(down(ok.rect.x + 1, ok.rect.y));
    assert!(matches!(a.as_slice(), [Action::Group { name, op: GroupOp::New }] if name == "Zed"), "{a:?}");
    app.handle(ch('g'));
    app.handle(key(KeyCode::Esc));
    assert!(app.groups.is_none());
}

#[test]
fn rename_and_delete_use_the_group_under_the_cursor_or_ask_which() {
    let mut app = new_app(120, 40);
    // Beta is in Work
    app.handle(key(KeyCode::Down));
    app.handle(ch('g'));
    assert!(matches!(menu_of(&app), super::groups::GroupMenu::Menu { target: Some(t), .. } if t == "Work"));
    app.handle(ch('r'));
    assert!(screen(&app).contains("New name for \"Work\":"));
    // the box starts with the old name; unchanged is not an action, a taken name is refused
    let a = app.handle(key(KeyCode::Enter));
    assert!(a.is_empty() && app.groups.is_none());
    app.handle(ch('g'));
    app.handle(ch('r'));
    type_text(&mut app, "ing");
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Group { name, op: GroupOp::Rename(to) }] if name == "Work" && to == "Working"), "{a:?}");
    // delete asks, and says what happens to the connections
    app.handle(ch('g'));
    app.handle(ch('d'));
    assert!(app.groups.is_none());
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { lines, then: Then::DeleteGroup(g), .. }) if g == "Work" && lines[0].contains("2 connection(s) move to no group")), "{:?}", app.dialog);
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Group { name, op: GroupOp::Delete }] if name == "Work"), "{a:?}");

    // an ungrouped connection under the cursor: pick the group from a list
    let mut app = new_app(120, 40);
    app.handle(ch('g'));
    app.handle(ch('d'));
    assert!(screen(&app).contains("Delete which group?") && screen(&app).contains("Work"));
    app.handle(key(KeyCode::Enter));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm { then: Then::DeleteGroup(g), .. }) if g == "Work"));
    // with no group at all
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    app.on_msg(list(vec![conn("a", "Alpha", "local", "")], &[]));
    app.handle(ch('g'));
    app.handle(ch('r'));
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("no groups yet")), "{:?}", app.status);
    // a click on a menu row works, and so do both sizes
    for (w, h) in [(60, 20), (40, 12)] {
        let mut app = new_app(w, h);
        app.handle(ch('g'));
        let g = super::groups::group_geo(app.size, menu_of(&app));
        app.handle(down(g.rows[0].x + 1, g.rows[0].y));
        assert!(matches!(menu_of(&app), super::groups::GroupMenu::Name { .. }));
        let _ = screen(&app);
    }
}

#[test]
fn a_group_header_folds_with_enter_the_arrows_or_a_click_and_the_selection_stays() {
    let mut app = new_app(120, 40);
    // rows: Alpha, header Work, Beta, Gamma. The header is a stop of its own.
    app.handle(key(KeyCode::Down));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    assert!(app.list.selected().is_none());
    assert!(screen(&app).contains("▸▾ Work") && !screen(&app).contains("▸  Alpha"));
    // keys that act on a connection say what is selected
    assert!(app.handle(key(KeyCode::Enter)).is_empty());
    assert!(app.list.collapsed.contains("Work"), "Enter on the header folds it");
    assert_eq!(app.list.order().len(), 1);
    assert!(screen(&app).contains("▸ Work (2)") && !screen(&app).contains("Beta"), "{}", screen(&app));
    assert!(app.handle(ch('d')).is_empty() && app.dialog.is_none(), "d on a header deletes nothing");
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("Press g")), "{:?}", app.status);
    app.handle(key(KeyCode::Enter));
    assert!(app.list.collapsed.is_empty() && screen(&app).contains("Beta"));
    // Down steps onto the first connection of the group; Up back to the header, then Alpha
    app.handle(key(KeyCode::Down));
    assert_eq!((app.list.hdr.clone(), app.list.selected().map(|c| c.conn.name.clone())), (None, Some("Beta".into())));
    app.handle(key(KeyCode::Up));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::Up));
    assert_eq!(app.list.selected().unwrap().conn.name, "Alpha");
    // Left folds from the header, Right opens it, and neither moves the cursor off it
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Left));
    assert!(app.list.collapsed.contains("Work"));
    app.handle(key(KeyCode::Left));
    assert!(app.list.collapsed.contains("Work") && app.list.hdr.is_some());
    app.handle(key(KeyCode::Right));
    assert!(app.list.collapsed.is_empty());
    app.handle(key(KeyCode::Right));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::Down));
    assert_eq!(app.list.selected().unwrap().conn.name, "Beta");
    // Left on a connection goes up to its header
    app.handle(key(KeyCode::Left));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::Down));
    // a click on the header folds; a selection inside the group moves to the header
    let g = conn_geo(app.size);
    app.handle_at(down(10, g.list.y + 1), Instant::now());
    assert!(app.list.collapsed.contains("Work") && app.list.hdr.as_deref() == Some("Work"));
    app.handle_at(down(10, g.list.y + 1), Instant::now() + Duration::from_secs(3));
    assert!(app.list.collapsed.is_empty());
    // folding another group keeps the connection that is selected
    app.handle_at(down(10, g.list.y + 3), Instant::now() + Duration::from_secs(6));
    assert_eq!((app.list.hdr.clone(), app.list.selected().unwrap().conn.name.clone()), (None, "Gamma".into()));
    // a double click on a header is one fold, not two
    let t = Instant::now() + Duration::from_secs(10);
    app.handle_at(down(10, g.list.y + 1), t);
    app.handle_at(down(10, g.list.y + 1), t + Duration::from_millis(100));
    assert!(app.list.collapsed.contains("Work"));
    // a search lists matches whatever is folded, and an empty group keeps its header
    app.handle(ch('/'));
    type_text(&mut app, "gamma");
    assert_eq!(app.list.order().len(), 1);
    app.handle(key(KeyCode::Esc));
    app.on_msg(list(vec![conn("a", "Alpha", "local", "")], &["Empty one"]));
    assert!(screen(&app).contains("▾ Empty one (empty)"), "{}", screen(&app));
}

#[test]
fn group_answers_move_the_fold_state_and_ask_for_a_reload() {
    let mut app = new_app(120, 40);
    app.list.collapsed.insert("Work".into());
    let a = app.on_msg(Msg::Grouped { name: "Work".into(), op: GroupOp::Rename("Job".into()), res: Ok(()) });
    assert!(matches!(a.as_slice(), [Action::LoadConnections]));
    assert!(app.list.collapsed.contains("Job") && !app.list.collapsed.contains("Work"));
    app.on_msg(Msg::Grouped { name: "Fresh".into(), op: GroupOp::New, res: Ok(()) });
    assert_eq!(app.list.hdr.as_deref(), Some("Fresh"));
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("created")));
    app.on_msg(Msg::Grouped { name: "Fresh".into(), op: GroupOp::Delete, res: Ok(()) });
    assert!(app.list.hdr.is_none());
    let a = app.on_msg(Msg::Grouped { name: "x".into(), op: GroupOp::New, res: Err(err("store is locked")) });
    assert!(a.is_empty() && app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("store is locked")));
}

#[tokio::test]
async fn groups_go_through_core_and_connections_move_to_no_group() {
    let dir = temp_dir();
    let core = Core::new(Store::new(dir.clone()).unwrap());
    let mk = |name: &str, group: &str| Connection { name: name.into(), driver: "sqlite".into(), file: format!("/tmp/{name}.db"), group: group.into(), tag: "local".into(), ..Default::default() };
    core.create_connection(mk("Alpha", "")).await.unwrap();
    core.create_connection(mk("Beta", "Work")).await.unwrap();
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    let groups_of = |app: &App| -> Vec<(String, String)> { app.list.items.iter().map(|c| (c.conn.name.clone(), c.conn.group.clone())).collect() };
    // new group: its header shows, empty
    app.handle(ch('g'));
    app.handle(ch('n'));
    type_text(&mut app, "Play");
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(app.list.groups, ["Work", "Play"]);
    assert!(screen(&app).contains("▾ Play (empty)"), "{}", screen(&app));
    // rename Work: Beta follows (the cursor is on the Play header, last; Up reaches Beta)
    app.handle(key(KeyCode::Up));
    assert_eq!(app.list.selected().unwrap().conn.name, "Beta");
    app.handle(ch('g'));
    app.handle(ch('r'));
    for _ in 0..4 {
        app.handle(key(KeyCode::Backspace));
    }
    type_text(&mut app, "Job");
    for a in app.handle(key(KeyCode::Enter)) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(groups_of(&app), [("Alpha".to_string(), String::new()), ("Beta".to_string(), "Job".to_string())]);
    assert!(screen(&app).contains("▾ Job") && !screen(&app).contains("▾ Work"));
    // delete Job: Beta stays, with no group (the cursor is still on Beta)
    app.handle(ch('g'));
    app.handle(ch('d'));
    for a in app.handle(ch('y')) {
        for a in run(&core, &mut app, a).await {
            run(&core, &mut app, a).await;
        }
    }
    assert_eq!(groups_of(&app), [("Alpha".to_string(), String::new()), ("Beta".to_string(), String::new())]);
    assert_eq!(app.list.groups, ["Play"]);
    assert!(app.list.rows().iter().all(|r| !matches!(r, ListRow::Header(h) if h == "Job")));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- duplicate

#[test]
fn d_upper_duplicates_without_the_password_and_opens_the_copy_form() {
    let mut app = new_app(120, 40);
    let a = app.handle(ch('D'));
    let Some(Action::Duplicate { conn: copy }) = a.first() else { panic!("{a:?}") };
    assert_eq!((copy.name.as_str(), copy.id.as_str(), copy.password.as_str(), copy.file.as_str()), ("Alpha copy", "", "", "/tmp/Alpha.db"));
    // a list item that somehow carries a password (the list never should) is not copied either
    let mut leaky = conn("a", "Leaky", "local", "");
    leaky["driver"] = json!("postgres");
    leaky["password"] = json!("leak");
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    app.on_msg(list(vec![leaky], &[]));
    assert_eq!(app.list.items[0].conn.password, "leak", "the fixture does carry one");
    let a = app.handle(ch('D'));
    assert!(matches!(a.as_slice(), [Action::Duplicate { conn }] if conn.password.is_empty()), "{a:?}");
    // a taken name counts up
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    app.on_msg(list(vec![conn("a", "Alpha", "local", ""), conn("b", "Alpha copy", "local", "")], &[]));
    let a = app.handle(ch('D'));
    assert!(matches!(a.as_slice(), [Action::Duplicate { conn }] if conn.name == "Alpha copy 2"), "{a:?}");
    // the answer opens the edit form with a note; a header selects nothing
    let mut item = conn("n", "Alpha copy 2", "production", "Work");
    item["driver"] = json!("postgres");
    item["host"] = json!("db.example");
    let item: ConnItem = serde_json::from_value(item).unwrap();
    let a = app.on_msg(Msg::Duplicated(Ok(item)));
    assert!(matches!(a.as_slice(), [Action::LoadConnections]));
    let f = app.form.as_ref().expect("the edit form");
    assert_eq!((f.id.as_deref(), f.name.text().as_str(), f.host.text().as_str()), (Some("n"), "Alpha copy 2", "db.example"));
    assert!(!f.has_pw && f.message.as_ref().is_some_and(|(m, _)| m == "Copied without the password — type it to save it"), "{:?}", f.message);
    assert!(screen(&app).contains("Copied without the password"));
    let mut app = new_app(120, 40);
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Left));
    assert!(app.handle(ch('D')).is_empty());
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("No connection selected")));
    let a = app.on_msg(Msg::Duplicated(Err(err("duplicate"))));
    assert!(a.is_empty() && app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("duplicate")));
}

#[tokio::test]
async fn duplicating_through_core_never_copies_the_password() {
    let dir = temp_dir();
    let core = Core::new(Store::new(dir.clone()).unwrap());
    let original = Connection { name: "Prod".into(), driver: "postgres".into(), host: "db.example".into(), port: Some(5432), user: "me".into(), password: "s3cret".into(), database: "shop".into(), tag: "production".into(), group: "Work".into(), safe_mode: 2, ssl: true, ..Default::default() };
    core.create_connection(original).await.unwrap();
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    for a in app.start() {
        run(&core, &mut app, a).await;
    }
    assert!(app.list.items[0].has_password);
    app.handle(key(KeyCode::Down)); // the group header is not selectable: Prod is already selected
    for round in ["Prod copy", "Prod copy 2"] {
        app.form = None;
        for a in app.handle(ch('D')) {
            for a in run(&core, &mut app, a).await {
                run(&core, &mut app, a).await;
            }
        }
        let f = app.form.as_ref().expect("form");
        assert_eq!(f.name.text(), round);
        assert!(!f.has_pw && f.password.text().is_empty());
        // every other field came across
        let c = f.to_connection().unwrap();
        assert_eq!((c.host.as_str(), c.port, c.user.as_str(), c.database.as_str(), c.tag.as_str(), c.group.as_str(), c.safe_mode, c.ssl), ("db.example", Some(5432), "me", "shop", "production", "Work", 2, true));
    }
    let names: Vec<(String, bool)> = app.list.items.iter().map(|c| (c.conn.name.clone(), c.has_password)).collect();
    assert_eq!(names, [("Prod".to_string(), true), ("Prod copy".to_string(), false), ("Prod copy 2".to_string(), false)]);
    // and on disk: the copies hold an empty password, the original still has its own
    let saved = std::fs::read_to_string(dir.join("connections.json")).unwrap();
    assert_eq!(saved.matches("s3cret").count(), 1, "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- copy

#[test]
fn y_copies_the_cell_and_big_y_the_row_as_tsv_in_a_data_grid() {
    let mut app = workspace(120, 40, 0);
    assert_eq!(copied(&app.handle(ch('y'))), Some("1"));
    app.handle(key(KeyCode::Right));
    assert_eq!(copied(&app.handle(ch('y'))), Some("Aiko"));
    assert_eq!(copied(&app.handle(ch('Y'))), Some("1\tAiko\tOsaka"));
    // NULL is empty; a pending edit is what shows, not what is stored
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    assert_eq!(copied(&app.handle(ch('y'))), Some(""));
    assert_eq!(copied(&app.handle(ch('Y'))), Some("2\tSomchai\t"));
    edit_cell(&mut app, 2, 1, "Mi\tna\nx");
    app.handle(key(KeyCode::Down));
    assert_eq!(copied(&app.handle(ch('Y'))), Some("3\tMi\\tna\\nx\tSeoul"));
    // nothing to copy on an empty grid
    let mut app = workspace(120, 40, 0);
    app.on_msg(page_msg(&app, 1, serde_json::from_value(json!({ "columns": [ { "name": "id", "data_type": "INTEGER" } ], "rows": [], "total": 0, "page": 0, "page_size": 300, "sql": "" })).unwrap()));
    assert!(app.handle(ch('y')).is_empty());
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("Nothing to copy")));
    // a cell over the 1 MB limit is refused with a note
    let mut app = workspace(120, 40, 0);
    let big = "x".repeat(1024 * 1024 + 1);
    let mut p = customers_page();
    p.rows[0][1] = Some(big);
    app.on_msg(page_msg(&app, 1, p));
    app.handle(key(KeyCode::Right));
    assert!(app.handle(ch('y')).is_empty());
    assert!(app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("1 MB")), "{:?}", app.status);
}

#[test]
fn y_and_big_y_copy_from_a_sql_result_only_while_the_results_have_the_focus() {
    let mut app = sql_results_app();
    // the editor has the focus: they are letters
    assert!(app.handle(ch('y')).is_empty());
    assert!(sql_tab(&app).text().ends_with("y"));
    app.handle(key(KeyCode::Tab));
    assert_eq!(copied(&app.handle(ch('y'))), Some("1"));
    assert_eq!(copied(&app.handle(ch('Y'))), Some(format!("1\t{}", lorem(300)).as_str()));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    assert_eq!(copied(&app.handle(ch('Y'))), Some("2\t"));
    // no result yet: a note, no action
    let mut app = sql_workspace(120, 40, 0);
    app.handle(key(KeyCode::Tab));
    assert!(app.handle(ch('y')).is_empty());
}

#[test]
fn y_in_the_tables_pane_copies_the_table_name_qualified_only_on_postgres() {
    let mut app = workspace(120, 40, 0);
    app.handle(key(KeyCode::Tab));
    assert_eq!(copied(&app.handle(ch('y'))), Some("customers"));
    app.handle(key(KeyCode::Down));
    assert_eq!(copied(&app.handle(ch('y'))), Some("orders"));
    assert!(app.handle(ch('Y')).is_empty());
    assert!(app.status.as_ref().is_some_and(|(m, _)| m.contains("grid")));
    let t = |schema: &str| TableEntry { schema: schema.into(), name: "items".into(), kind: "table".into() };
    assert_eq!(table_name(&t("audit"), "postgres"), "audit.items");
    assert_eq!(table_name(&t("public"), "postgres"), "items");
    assert_eq!(table_name(&t(""), "postgres"), "items");
    assert_eq!(table_name(&t("main"), "sqlite"), "items");
    assert_eq!(table_name(&t("shop"), "mysql"), "items");
    // in the workspace of a Postgres connection
    let mut app = new_app(120, 40);
    let mut o = opened(0);
    o.connection.conn.driver = "postgres".into();
    o.tables = serde_json::from_value(json!([ { "schema": "public", "name": "a", "kind": "table" }, { "schema": "audit", "name": "log", "kind": "table" } ])).unwrap();
    app.on_msg(Msg::Opened(Ok(o)));
    assert_eq!(copied(&app.handle(ch('y'))), Some("a"));
    app.handle(key(KeyCode::Down));
    assert_eq!(copied(&app.handle(ch('y'))), Some("audit.log"));
}

#[test]
fn the_value_box_has_a_copy_button() {
    let mut app = workspace(120, 40, 0);
    app.handle(key(KeyCode::Right));
    app.handle(ch('v'));
    let b = dialog_geo(app.size, app.dialog.as_ref().unwrap()).buttons.into_iter().find(|b| b.id == DlgBtn::Copy).expect("a Copy button");
    assert_eq!(b.text, "[Copy]");
    let (x, y) = center(b.rect);
    assert_eq!(copied(&app.handle(down(x, y))), Some("Aiko"));
    assert!(app.dialog.is_some(), "the box stays open");
    // the text as it stands, edits included
    app.handle(ch('!'));
    assert_eq!(copied(&app.handle(down(x, y))), Some("!Aiko"));
    // read-only boxes (a result cell, a history entry) have it too; at the smallest size as well
    let mut app = sql_results_app_sized(40, 12);
    app.handle(key(KeyCode::Tab));
    app.handle(key(KeyCode::Right));
    app.handle(ch('v'));
    let b = dialog_geo(app.size, app.dialog.as_ref().unwrap()).buttons.into_iter().find(|b| b.id == DlgBtn::Copy).expect("a Copy button at 40x12");
    let (x, y) = center(b.rect);
    assert_eq!(copied(&app.handle(down(x, y))).map(str::len), Some(300));
    // while a question is open there is only yes and no
    let mut app = workspace(120, 40, 0);
    app.handle(ch('v'));
    app.handle(ch('!'));
    app.handle(key(KeyCode::Esc));
    assert!(dialog_geo(app.size, app.dialog.as_ref().unwrap()).buttons.iter().all(|b| b.id != DlgBtn::Copy));
}

#[test]
fn y_is_text_inside_a_data_cell_editor_and_does_not_copy() {
    let mut app = workspace(120, 40, 0);
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Enter));
    assert!(app.handle(ch('y')).is_empty() && app.handle(ch('Y')).is_empty());
    assert!(data(&app).editor.as_ref().unwrap().le.text().ends_with("yY"));
    // and a copy is not offered while the SQL editor or the filter line is typing
    let mut app = workspace(120, 40, 0);
    app.handle(ch('f'));
    assert!(app.handle(ch('y')).is_empty());
    assert_eq!(data(&app).filter_edit.as_ref().unwrap().text(), "y");
}

#[test]
fn the_answer_of_a_copy_goes_to_the_status_line() {
    let mut app = new_app(120, 40);
    app.on_msg(Msg::Copied { res: Ok(super::clip::Copied { chars: 5, ..Default::default() }) });
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Copied 5 characters"));
    app.on_msg(Msg::Copied { res: Ok(super::clip::Copied { chars: 1, ..Default::default() }) });
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Copied 1 character"));
    // an OSC 52 copy cannot claim success: the terminal may ignore it
    app.on_msg(Msg::Copied { res: Ok(super::clip::Copied { chars: 5, osc52: None, via_osc52: true }) });
    let m = app.status.as_ref().map(|s| s.0.clone()).unwrap();
    assert!(m.starts_with("Sent to the terminal (OSC 52)") && m.contains("paste to check") && !m.contains("Copied"), "{m}");
    app.on_msg(Msg::Copied { res: Err(err(super::clip::OSC52_TOO_BIG)) });
    assert_eq!(app.status.as_ref().map(|s| (s.0.as_str(), s.1)), Some(("Too large for the terminal clipboard (over 750 KB)", true)));
    app.on_msg(Msg::Copied { res: Err(err("no clipboard is available")) });
    assert!(app.status.as_ref().is_some_and(|(m, w)| *w && m.contains("no clipboard")));
}

#[test]
fn a_folded_group_is_reachable_from_above_and_below_with_every_movement_key() {
    // rows: Alpha, header Work, Beta, Gamma, header Play (empty)
    let mut app = new_app(120, 40);
    app.on_msg(list(vec![conn("a", "Alpha", "local", ""), conn("b", "Beta", "production", "Work"), conn("c", "Gamma", "staging", "Work")], &["Work", "Play"]));
    app.list.sel = 0;
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    assert!(app.list.collapsed.contains("Work"));
    // rows now: Alpha, Work (folded), Play. From above, Down lands on it; Down again on Play
    app.handle(key(KeyCode::Home));
    assert_eq!(app.list.selected().unwrap().conn.name, "Alpha");
    app.handle(key(KeyCode::Down));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::Down));
    assert_eq!(app.list.hdr.as_deref(), Some("Play"));
    // from below, Up lands on it again; End and Home go to the first and last stop, whatever they are
    app.handle(key(KeyCode::Up));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::End));
    assert_eq!((app.list.hdr.as_deref(), app.list.selected().is_none()), (Some("Play"), true));
    app.handle(key(KeyCode::Home));
    assert!(app.list.hdr.is_none(), "no stale header cursor after Home");
    assert_eq!(app.list.selected().unwrap().conn.name, "Alpha");
    // PgDn / PgUp move over headers too
    app.handle(key(KeyCode::PageDown));
    assert_eq!(app.list.hdr.as_deref(), Some("Play"));
    app.handle(key(KeyCode::PageUp));
    assert_eq!(app.list.selected().unwrap().conn.name, "Alpha");
    // unfolding from its header brings the members back and Up/Down walk through them
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    assert!(app.list.collapsed.is_empty());
    for expect in ["Beta", "Gamma"] {
        app.handle(key(KeyCode::Down));
        assert_eq!(app.list.selected().unwrap().conn.name, expect);
    }
}

#[test]
fn a_list_with_every_connection_in_one_folded_group_is_still_navigable() {
    let mut app = App::new(Rect::new(0, 0, 120, 40));
    app.on_msg(list(vec![conn("b", "Beta", "production", "Work"), conn("c", "Gamma", "staging", "Work")], &["Work"]));
    // rows: header Work, Beta, Gamma; the cursor starts on Beta
    app.handle(key(KeyCode::Up));
    assert_eq!(app.list.hdr.as_deref(), Some("Work"));
    app.handle(key(KeyCode::Enter));
    assert!(app.list.collapsed.contains("Work") && app.list.order().is_empty());
    assert!(screen(&app).contains("▸ Work (2)"), "{}", screen(&app));
    for k in [KeyCode::Down, KeyCode::Up, KeyCode::Home, KeyCode::End, KeyCode::PageDown, KeyCode::PageUp] {
        app.handle(key(k));
        assert_eq!(app.list.hdr.as_deref(), Some("Work"), "{k:?}");
    }
    // nothing to connect, edit or delete on the header; the group menu still opens
    assert!(app.handle(key(KeyCode::Enter)).is_empty() || app.list.collapsed.is_empty());
    app.handle(key(KeyCode::Left));
    assert!(app.handle(ch('e')).is_empty() && app.form.is_none());
    assert!(app.handle(ch('d')).is_empty() && app.dialog.is_none());
    assert!(app.handle(ch('D')).is_empty());
    app.handle(ch('g'));
    assert!(matches!(menu_of(&app), super::groups::GroupMenu::Menu { target: Some(t), .. } if t == "Work"));
}

#[test]
fn history_is_refused_while_a_connect_runs_and_a_late_open_closes_it() {
    let mut app = new_app(120, 40);
    let a = app.handle(key(KeyCode::Enter));
    assert!(matches!(a.as_slice(), [Action::Connect(_)]));
    assert!(app.handle(ch('H')).is_empty() && app.history.is_none());
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Connecting… open History when connected"));
    let g = conn_geo(app.size);
    let b = conn_buttons(g.bar).into_iter().find(|b| b.id == CBtn::History).unwrap();
    assert!(app.handle(down(b.rect.x + 2, b.rect.y)).is_empty() && app.history.is_none());
    // an overlay that is open when the answer arrives is closed with it
    app.history = Some(super::history::HistoryView::new(None, 1));
    app.on_msg(Msg::Opened(Ok(opened(0))));
    assert!(app.history.is_none() && app.screen == Screen::Workspace);
    // once connected, H works again from the workspace
    assert!(matches!(app.handle(ch('H')).as_slice(), [Action::LoadHistory { .. }]));
}

#[test]
fn the_history_button_gives_way_to_the_name_and_tag_of_the_connection() {
    let mut shown = Vec::new();
    for w in [50u16, 56, 76, 120] {
        let mut app = new_app(w, 20);
        let mut o = opened(2);
        o.connection.conn.tag = "production".into();
        app.on_msg(Msg::Opened(Ok(o)));
        let row = render(&app)[0].clone();
        let has = row.contains("[History H]");
        // whenever the button is there the name and the tag are whole; without it they still are not cut by it
        if has {
            assert!(row.contains("Alpha") && row.contains("[production]"), "{w}: {row}");
        }
        assert_eq!(has, ws(&app).top_bar(geo_of(&app).top).iter().any(|b| b.id == TopBtn::History), "the click target matches what is drawn at {w}");
        shown.push((w, has));
    }
    assert_eq!(shown, [(50, false), (56, false), (76, false), (120, true)], "{shown:?}");
    // at 120 columns a name of 38 characters still fits beside the buttons, but not beside History too
    let mut app = new_app(120, 20);
    let mut o = opened(2);
    o.connection.conn.name = "n".repeat(38);
    o.connection.conn.tag = "local".into();
    app.on_msg(Msg::Opened(Ok(o)));
    let row = render(&app)[0].clone();
    assert!(!row.contains("[History H]") && row.contains(&"n".repeat(38)) && row.contains("[local]"), "{row}");
    // and H still opens it where the button is gone
    let mut app = new_app(50, 20);
    app.on_msg(Msg::Opened(Ok(opened(2))));
    assert!(matches!(app.handle(ch('H')).as_slice(), [Action::LoadHistory { .. }]));
}

#[test]
fn history_shows_the_current_connection_name_and_filters_on_it() {
    let mut app = new_app(120, 40);
    app.handle(ch('H'));
    // "a" was called Old Alpha when the statement ran; "z" is gone
    app.on_msg(history_msg(&app, vec![hentry("a", "Old Alpha", "SELECT 1", 1_700_000_000_000, true), hentry("z", "Gone DB", "SELECT 2", 1_699_999_000_000, true)]));
    let s = screen(&app);
    assert!(s.contains("Alpha") && !s.contains("Old Alpha") && s.contains("Gone DB (deleted)"), "{s}");
    app.handle(ch('/'));
    type_text(&mut app, "alpha");
    assert_eq!(hview(&app).visible().len(), 1);
    for _ in 0..5 {
        app.handle(key(KeyCode::Backspace));
    }
    type_text(&mut app, "old");
    assert_eq!(hview(&app).visible().len(), 0, "the stored name is not what is shown, so it does not match");
    for _ in 0..3 {
        app.handle(key(KeyCode::Backspace));
    }
    type_text(&mut app, "deleted");
    assert_eq!(hview(&app).visible().len(), 1);
    // the View box names it the same way
    app.handle(key(KeyCode::Enter));
    app.handle(ch('v'));
    assert!(value_dlg(&app).title.contains("Gone DB (deleted)"), "{:?}", value_dlg(&app).title);
}

#[test]
fn a_late_duplicate_never_replaces_an_open_form() {
    let item = || -> ConnItem { serde_json::from_value(conn("n", "Alpha copy", "local", "")).unwrap() };
    let mut app = new_app(120, 40);
    app.handle(ch('n'));
    app.handle(key(KeyCode::Down));
    type_text(&mut app, "typing");
    let a = app.on_msg(Msg::Duplicated(Ok(item())));
    assert!(matches!(a.as_slice(), [Action::LoadConnections]));
    let f = app.form.as_ref().unwrap();
    assert!(f.id.is_none() && f.name.text() == "typing", "the form being typed in is kept");
    assert_eq!(app.status.as_ref().map(|s| s.0.as_str()), Some("Copied as \"Alpha copy\" — press e to edit it"));
    // the same with an overlay open, and on a workspace
    let mut app = new_app(120, 40);
    app.handle(ch('H'));
    app.on_msg(Msg::Duplicated(Ok(item())));
    assert!(app.form.is_none() && app.history.is_some());
    let mut app = workspace(120, 40, 0);
    app.on_msg(Msg::Duplicated(Ok(item())));
    assert!(app.form.is_none());
    // with nothing open it still opens the form
    let mut app = new_app(120, 40);
    app.on_msg(Msg::Duplicated(Ok(item())));
    assert!(app.form.as_ref().is_some_and(|f| f.id.as_deref() == Some("n")));
}
