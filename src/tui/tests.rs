use super::app::*;
use super::model::*;
use super::ui;
use super::workspace::*;
use super::widgets::{buttons, hit};
use crate::core::{Core, CoreError};
use crate::store::{Connection, Store};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde_json::json;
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
    assert!(s.contains("hold Shift") || s.contains("Shift (Option"), "{s}");
    assert!(s.contains("Ctrl+S"), "{s}");
    app.handle(ch('x'));
    assert!(!app.help);
    // on a small screen it scrolls to the note
    let mut app = new_app(60, 20);
    app.handle(ch('?'));
    for _ in 0..30 {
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
