//! Drawing. Reads `App` and paints it; all positions come from the geometry functions the
//! input handlers use too, so what is drawn is what a click hits.

use super::app::*;
use super::filedlg::{FileDlg, Item, Tone};
use super::groups::{choose_first, group_geo, GroupMenu, CHOICES};
use super::history::{first_line, hist_buttons, hist_geo, time_label, HistState, HistoryView};
use super::widgets::*;
use super::workspace::*;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Clear;
use ratatui::Frame;

// Catppuccin Frappé, the palette of the web UI.
const BASE: Color = Color::Rgb(0x30, 0x34, 0x46);
const MANTLE: Color = Color::Rgb(0x29, 0x2c, 0x3c);
const TEXT: Color = Color::Rgb(0xc6, 0xd0, 0xf5);
const SUBTEXT: Color = Color::Rgb(0xa5, 0xad, 0xce);
const OVERLAY: Color = Color::Rgb(0x73, 0x79, 0x94);
const SURFACE0: Color = Color::Rgb(0x41, 0x45, 0x59);
const SURFACE1: Color = Color::Rgb(0x51, 0x57, 0x6d);
const BLUE: Color = Color::Rgb(0x8c, 0xaa, 0xee);
const GREEN: Color = Color::Rgb(0xa6, 0xd1, 0x89);
const RED: Color = Color::Rgb(0xe7, 0x82, 0x84);
const YELLOW: Color = Color::Rgb(0xe5, 0xc8, 0x90);
const MAUVE: Color = Color::Rgb(0xca, 0x9e, 0xe6);
const PEACH: Color = Color::Rgb(0xef, 0x9f, 0x76);
const LAVENDER: Color = Color::Rgb(0xba, 0xbb, 0xf1);

fn base() -> Style {
    Style::default().fg(TEXT).bg(BASE)
}

fn dim() -> Style {
    Style::default().fg(SUBTEXT).bg(BASE)
}

fn button() -> Style {
    Style::default().fg(TEXT).bg(SURFACE0)
}

pub fn tag_color(tag: &str) -> Color {
    match tag {
        "local" => GREEN,
        "testing" => MAUVE,
        "development" => BLUE,
        "staging" => PEACH,
        "production" => RED,
        _ => OVERLAY,
    }
}

fn safe_color(level: u8) -> Color {
    match level {
        0 => YELLOW,
        1 => PEACH,
        _ => GREEN,
    }
}

/// Write text, clipped to the screen so a tiny terminal never indexes outside the buffer.
fn put(f: &mut Frame, x: u16, y: u16, s: &str, max: usize, style: Style) {
    let area = f.area();
    if x >= area.right() || y >= area.bottom() {
        return;
    }
    let room = (area.right() - x) as usize;
    f.buffer_mut().set_stringn(x, y, s, max.min(room), style);
}

fn render_ta(f: &mut Frame, e: &ratatui_textarea::TextArea<'static>, r: Rect) {
    let r = r.intersection(f.area());
    if r.width > 0 && r.height > 0 {
        f.render_widget(e, r);
    }
}

fn fill(f: &mut Frame, r: Rect, style: Style) {
    let area = r.intersection(f.area());
    f.buffer_mut().set_style(area, style);
}

fn draw_buttons<T>(f: &mut Frame, placed: &[Placed<T>], style: Style) {
    for p in placed {
        put(f, p.rect.x, p.rect.y, &p.text, p.rect.width as usize, style);
    }
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    fill(f, area, base());
    match app.screen {
        Screen::Connections => draw_connections(f, app),
        Screen::Workspace => {
            if let Some(ws) = &app.ws {
                draw_workspace(f, app, ws);
            }
        }
    }
    if let Some(form) = &app.form {
        draw_form(f, app, form);
    }
    if let Some(m) = &app.groups {
        draw_groups(f, app, m);
    }
    if let Some(h) = &app.history {
        draw_history(f, app, h);
    }
    if let Some(d) = &app.dialog {
        draw_dialog(f, app, d);
    }
    if app.help {
        draw_help(f, app);
    }
}

// ---------------------------------------------------------------- connections

fn draw_connections(f: &mut Frame, app: &App) {
    let size = app.size;
    let g = conn_geo(size);
    let l = &app.list;
    fill(f, Rect::new(0, 0, size.width, 1), Style::default().bg(MANTLE));
    put(f, 1, 0, "蔵 Kura", 20, Style::default().fg(MAUVE).bg(MANTLE).add_modifier(Modifier::BOLD));
    let note = app.busy.as_ref().map(|b| (b.clone(), false)).or_else(|| app.sync_label().map(|l| (l.to_string(), false))).or_else(|| app.status.clone());
    if let Some((msg, err)) = note {
        let w = width(&msg).min(size.width.saturating_sub(14) as usize);
        let text = truncate(&msg, w);
        put(f, size.width.saturating_sub(w as u16 + 1), 0, &text, w, Style::default().fg(if err { RED } else { YELLOW }).bg(MANTLE));
    }
    put(f, 0, g.search.y, "/", 1, Style::default().fg(BLUE).bg(BASE));
    let sr = Rect::new(2, g.search.y, size.width.saturating_sub(2), 1);
    render_ta(f, &l.search.ta, sr);

    let rows = l.rows();
    let order = l.order();
    if order.is_empty() {
        let msg = if !l.loaded {
            "Loading…"
        } else if l.search.is_empty() {
            "No saved connections. Press n to add one."
        } else {
            "No connection matches the search."
        };
        put(f, 2, g.list.y + 1, msg, size.width.saturating_sub(4) as usize, dim());
    }
    for (i, row) in rows.iter().skip(l.scroll).take(g.list.height as usize).enumerate() {
        let y = g.list.y + i as u16;
        match row {
            ListRow::Header(name) => {
                let on = l.hdr.as_deref() == Some(name.as_str());
                let bg = if on { SURFACE1 } else { BASE };
                fill(f, Rect::new(0, y, size.width, 1), Style::default().bg(bg));
                if on {
                    put(f, 0, y, "▸", 1, Style::default().fg(BLUE).bg(bg));
                }
                let n = l.items.iter().filter(|c| c.conn.group == *name).count();
                let folded = l.collapsed.contains(name) && l.search.is_empty();
                let text = match (folded, n) {
                    (true, n) => format!("▸ {name} ({n})"),
                    (false, 0) => format!("▾ {name} (empty)"),
                    (false, _) => format!("▾ {name}"),
                };
                put(f, 1, y, &text, size.width.saturating_sub(2) as usize, Style::default().fg(LAVENDER).bg(bg).add_modifier(Modifier::BOLD));
            }
            ListRow::Conn(p) => {
                let it = &l.items[order[*p]];
                let c = &it.conn;
                let selected = l.hdr.is_none() && *p == l.sel;
                let bg = if selected { SURFACE1 } else { BASE };
                fill(f, Rect::new(0, y, size.width, 1), Style::default().bg(bg));
                let mark = if selected { "▸" } else { " " };
                let dot = if it.connected { "●" } else { " " };
                put(f, 0, y, mark, 1, Style::default().fg(BLUE).bg(bg));
                put(f, 1, y, dot, 1, Style::default().fg(GREEN).bg(bg));
                let tag_w = 13usize;
                let tag_x = size.width.saturating_sub(tag_w as u16 + 1);
                let name_w = if size.width < 70 { 22 } else { 26 }.min(tag_x.saturating_sub(4) as usize);
                put(f, 3, y, &fit(&c.name, name_w), name_w, Style::default().fg(TEXT).bg(bg).add_modifier(Modifier::BOLD));
                let target_x = 3 + name_w as u16 + 1;
                if tag_x > target_x + 4 {
                    let room = (tag_x - target_x - 1) as usize;
                    // A path matters at its end, so a long one is cut from the left.
                    let target = match c.driver.as_str() {
                        "sqlite" => format!("{:<9}{}", "sqlite", truncate_left(&one_line(&c.file), room.saturating_sub(9))),
                        d => format!("{d:<9}{}{}{}", if c.host.is_empty() { "127.0.0.1" } else { &c.host }, c.port.map(|p| format!(":{p}")).unwrap_or_default(), if c.database.is_empty() { String::new() } else { format!("/{}", c.database) }),
                    };
                    put(f, target_x, y, &one_line(&target), room, Style::default().fg(SUBTEXT).bg(bg));
                }
                put(f, tag_x, y, &fit(&c.tag, tag_w), tag_w, Style::default().fg(tag_color(&c.tag)).bg(bg));
            }
        }
    }
    let bar = conn_buttons(g.bar);
    draw_buttons(f, &bar, button());
    // The hint only where the buttons leave room for it.
    let hint = "? help";
    let hint_x = size.width.saturating_sub(hint.len() as u16 + 1);
    if bar.iter().all(|b| b.rect.x + b.rect.width < hint_x) {
        put(f, hint_x, g.bar.y, hint, hint.len(), dim());
    }
}

// ---------------------------------------------------------------- workspace

fn draw_workspace(f: &mut Frame, app: &App, ws: &Workspace) {
    let size = app.size;
    let g = geo(size, ws.left_user);
    let c = &ws.conn.conn;
    // top bar
    fill(f, g.top, Style::default().bg(MANTLE));
    let placed = ws.top_bar(g.top);
    let name_room = placed.first().map_or(size.width, |p| p.rect.x).saturating_sub(1) as usize;
    let mut x = 1u16;
    put(f, x, 0, "● ", 2, Style::default().fg(GREEN).bg(MANTLE));
    x += 2;
    let tag = format!("[{}]", c.tag);
    let name_w = name_room.saturating_sub(width(&tag) + 3);
    let name = truncate(&c.name, name_w);
    put(f, x, 0, &name, name_w, Style::default().fg(TEXT).bg(MANTLE).add_modifier(Modifier::BOLD));
    x += width(&name) as u16 + 1;
    if (x as usize) + width(&tag) <= name_room + 1 {
        put(f, x, 0, &tag, width(&tag), Style::default().fg(tag_color(&c.tag)).bg(MANTLE));
    }
    for p in &placed {
        let style = match p.id {
            TopBtn::Safe => Style::default().fg(BASE).bg(safe_color(c.safe_mode)).add_modifier(Modifier::BOLD),
            _ => button(),
        };
        put(f, p.rect.x, p.rect.y, &p.text, p.rect.width as usize, style);
    }

    // left pane
    let focus_tables = ws.focus == Focus::Tables;
    let head_style = Style::default().fg(if focus_tables { BLUE } else { SUBTEXT }).bg(BASE).add_modifier(Modifier::BOLD);
    let import = import_button(g.left);
    let plus = new_table_button(g.left);
    let first = plus.as_ref().or(import.as_ref());
    let head_room = first.map_or(g.left.width.saturating_sub(1), |b| b.rect.x.saturating_sub(2)) as usize;
    put(f, 1, g.left.y, &format!("Tables ({})", ws.tables.len()), head_room, head_style);
    for b in plus.iter().chain(import.iter()) {
        put(f, b.rect.x, b.rect.y, &b.text, b.rect.width as usize, button());
    }
    for (i, t) in ws.tables.iter().skip(ws.tscroll).take(g.left.height.saturating_sub(1) as usize).enumerate() {
        let y = g.left.y + 1 + i as u16;
        let idx = ws.tscroll + i;
        let sel = idx == ws.tsel;
        let bg = if sel && focus_tables { SURFACE1 } else { BASE };
        fill(f, Rect::new(g.left.x, y, g.left.width, 1), Style::default().bg(bg));
        let icon = if t.kind == "view" { "◇" } else { "▦" };
        let open = ws.tabs.iter().any(|tab| matches!(tab, Tab::Data(d) if d.entry == *t));
        let fg = if open { BLUE } else if sel { TEXT } else { SUBTEXT };
        put(f, 1, y, &format!("{icon} {}", t.label()), g.left.width.saturating_sub(1) as usize, Style::default().fg(fg).bg(bg));
    }
    for y in g.divider.y..g.divider.y + g.divider.height {
        put(f, g.divider.x, y, "│", 1, Style::default().fg(if ws.drag { BLUE } else { SURFACE1 }).bg(BASE));
    }

    // tab bar
    fill(f, g.tabbar, Style::default().bg(MANTLE));
    let (hits, plus) = ws.tab_hits(g.tabbar);
    for h in &hits {
        let active = h.index == ws.active;
        let style = if active { Style::default().fg(BLUE).bg(SURFACE1).add_modifier(Modifier::BOLD) } else { Style::default().fg(SUBTEXT).bg(MANTLE) };
        let title = ws.tabs[h.index].title();
        let pending = ws.tabs[h.index].pending() > 0;
        fill(f, Rect::new(h.title.x, h.title.y, h.title.width + h.close.width, 1), style);
        let shown = truncate(&title, 16);
        put(f, h.title.x + 1, h.title.y, &shown, h.title.width.saturating_sub(1) as usize, style);
        if pending {
            put(f, h.title.x, h.title.y, "*", 1, Style::default().fg(YELLOW).bg(if active { SURFACE1 } else { MANTLE }));
        }
        put(f, h.close.x, h.close.y, "×", 1, style);
    }
    put(f, plus.x, plus.y, "[+ SQL]", plus.width as usize, button());

    // content
    match ws.tab() {
        Some(Tab::Data(d)) if d.view == TabView::Structure => draw_structure(f, g.content, d, ws.focus == Focus::Content),
        Some(Tab::Data(d)) => draw_data(f, g.content, d, ws.focus == Focus::Content),
        Some(Tab::Sql(s)) => draw_sql(f, g.content, s, ws.focus == Focus::Content, &c.driver),
        None => {
            let lines = ["Pick a table on the left and press Enter,", "or press n for a SQL tab.", "", "Press ? for the keys."];
            for (i, l) in lines.iter().enumerate() {
                put(f, g.content.x + 2, g.content.y + 1 + i as u16, l, g.content.width.saturating_sub(3) as usize, dim());
            }
        }
    }

    // status line
    fill(f, g.status, Style::default().bg(MANTLE));
    let (text, style) = match (&app.status, &ws.job) {
        (Some((m, true)), _) => (m.clone(), Style::default().fg(RED).bg(MANTLE)),
        (Some((m, false)), _) => (m.clone(), Style::default().fg(YELLOW).bg(MANTLE)),
        (None, Some(job)) => (job.clone(), Style::default().fg(YELLOW).bg(MANTLE)),
        (None, None) => (hints(ws, size.width), Style::default().fg(SUBTEXT).bg(MANTLE)),
    };
    put(f, 1, g.status.y, &one_line(&text), size.width.saturating_sub(2) as usize, style);
}

/// The key hints for the focus, the longest wording that fits `w` columns.
fn hints(ws: &Workspace, w: u16) -> String {
    let options: &[&str] = if ws.focus == Focus::Tables {
        &[
            "Enter open · y copy name · c new table · n SQL tab · H history · ^T Safe Mode · d disconnect · ^O import · ^B backup · ^L restore · ^Y sync · ? help",
            "Enter open · y copy name · c new table · n SQL · H history · ^T Safe Mode · d disconnect · ? help",
            "Enter open · c new table · n SQL tab · H history · d disconnect · ? help",
            "Enter open · c new · n SQL · H history · ? help",
        ]
    } else {
        match ws.tab() {
            Some(Tab::Data(d)) if d.editor.is_some() => &["Enter apply · Esc cancel · Ctrl+N NULL · ^O big box · ^S commit", "Enter apply · Esc cancel · ^O big box", "Enter apply · Esc cancel"],
            Some(Tab::Data(d)) if d.filter_edit.is_some() => &["column op value [&& …] · Enter apply · Esc cancel", "Enter apply · Esc cancel"],
            Some(Tab::Data(d)) if d.view == TabView::Structure => &[
                "a add column · r rename · e or Enter change · - drop · m table menu · t data · R reload · ? help",
                "a add · r rename · e change · - drop · m table · t data · ? help",
                "a add · t data · ? help",
            ],
            Some(Tab::Data(_)) => &[
                "Enter edit · v value · y copy cell · Y copy row · + add · - del · u undo · o sort · f filter · [ ] page · t structure · ^S commit · ^X export · H history · ? help",
                "Enter edit · v value · y/Y copy · o sort · t structure · ^S commit · ? help",
                "^S commit · ? help",
            ],
            // In the editor `?` is text, so the hint names F1, and Ctrl+W belongs to the editor.
            Some(Tab::Sql(t)) if t.focus == SqlFocus::Editor => &[
                "^R/F5 run · ^G/F6 run all · Tab pane · Esc tables · ^T Safe Mode · F1 help",
                "^R run · ^G all · Tab pane · ^T safe · F1 help",
                "^R run · F1 help",
            ],
            Some(Tab::Sql(_)) => &[
                "v view value · y copy cell · Y copy row · ^R/F5 run · ^G/F6 run all · Tab pane · Esc editor · H history · ^W close · ? help",
                "v value · y/Y copy · ^R run · Tab pane · H history · ? help",
                "^R run · ? help",
            ],
            None => &["n new SQL tab · ? help"],
        }
    };
    let room = w.saturating_sub(2) as usize;
    options.iter().find(|o| width(o) <= room).unwrap_or(&options[options.len() - 1]).to_string()
}

/// The structure view: the columns of the table as a grid, one row picked.
fn draw_structure(f: &mut Frame, content: Rect, d: &DataTab, focused: bool) {
    let g = data_geo(content);
    let (one, two) = structure_buttons(&g);
    fill(f, g.tb1, Style::default().bg(BASE));
    fill(f, g.tb2, Style::default().bg(BASE));
    draw_buttons(f, &one, button());
    draw_buttons(f, &two, button());
    let st = &d.st;
    if let Some(e) = &st.error {
        put(f, g.grid.x + 1, g.grid.y + 1, &one_line(e), g.grid.width.saturating_sub(2) as usize, Style::default().fg(RED).bg(BASE));
    } else if !st.loaded {
        put(f, g.grid.x + 1, g.grid.y + 1, "Loading the columns…", 24, dim());
    } else {
        let headers: Vec<String> = StructState::HEADERS.iter().map(|h| (*h).to_string()).collect();
        let rows = st.rows();
        let widths = st.widths();
        let sel = st.sel;
        draw_grid(
            f,
            g.grid,
            &Grid { headers: &headers, widths: &widths, col_off: 0, row_off: st.off, nrows: rows.len(), gutter: digits(rows.len()) + 1, sort: None, pk: &[] },
            &|r, c| {
                let st = if focused && sel == r { Style::default().fg(BASE).bg(BLUE) } else if sel == r { Style::default().fg(TEXT).bg(SURFACE0) } else { Style::default().fg(TEXT).bg(BASE) };
                (rows[r][c].clone(), st)
            },
        );
    }
    fill(f, g.footer, Style::default().bg(BASE));
    let kind = if d.entry.kind == "view" { "view (read-only here)" } else { "table" };
    let text = if st.loading && st.loaded { "Reloading…".to_string() } else { format!("{} · {kind} · {} column{}", d.entry.label(), st.cols.len(), if st.cols.len() == 1 { "" } else { "s" }) };
    put(f, g.footer.x + 1, g.footer.y, &text, g.footer.width.saturating_sub(1) as usize, dim());
}

fn draw_data(f: &mut Frame, content: Rect, d: &DataTab, focused: bool) {
    let g = data_geo(content);
    let (one, two) = data_buttons(&g, d.pending());
    fill(f, g.tb1, Style::default().bg(BASE));
    draw_buttons(f, &one, button());
    draw_buttons(f, &two, button());
    for p in &two {
        if p.id == DBtn::Commit && d.pending() > 0 {
            put(f, p.rect.x, p.rect.y, &p.text, p.rect.width as usize, Style::default().fg(BASE).bg(GREEN).add_modifier(Modifier::BOLD));
        }
    }
    let fr = filter_rect(&g);
    if let Some(e) = &d.filter_edit {
        fill(f, fr, Style::default().bg(SURFACE0));
        put(f, fr.x, fr.y, "filter:", 7, Style::default().fg(YELLOW).bg(SURFACE0));
        render_ta(f, &e.ta, Rect::new(fr.x + 8, fr.y, fr.width.saturating_sub(8), 1));
    } else if !d.filter_text.is_empty() {
        // The filter text yields to the buttons on its right.
        let stop = one.iter().filter(|b| b.rect.x >= fr.x).map(|b| b.rect.x).min().unwrap_or(fr.x + fr.width);
        let room = stop.saturating_sub(fr.x + 1) as usize;
        put(f, fr.x.saturating_sub(0), fr.y, &truncate(&format!("⏷ {}", d.filter_text), room), room, Style::default().fg(YELLOW).bg(BASE));
    }
    // grid
    if let Some(e) = &d.error {
        put(f, g.grid.x + 1, g.grid.y + 1, &one_line(e), g.grid.width.saturating_sub(2) as usize, Style::default().fg(RED).bg(BASE));
    } else if d.loading && d.columns.is_empty() {
        put(f, g.grid.x + 1, g.grid.y + 1, "Loading…", 10, dim());
    } else {
        let headers: Vec<String> = d.columns.iter().map(|c| c.name.clone()).collect();
        let sort = d.sort.as_ref().map(|(n, desc)| (n.as_str(), *desc));
        let cur = d.cur;
        let pk: Vec<bool> = d.columns.iter().map(|c| c.primary_key).collect();
        draw_grid(
            f,
            g.grid,
            &Grid { headers: &headers, widths: &d.widths, col_off: d.col_off, row_off: d.row_off, nrows: d.vrows(), gutter: d.gutter(), sort, pk: &pk },
            &|r, c| {
                let v = d.cell(r, c);
                let mut st = Style::default().fg(TEXT).bg(BASE);
                if r >= d.rows.len() {
                    st = st.fg(GREEN);
                }
                if d.is_edited(r, c) {
                    st = st.fg(YELLOW).add_modifier(Modifier::BOLD);
                }
                if d.deleted.contains(&r) {
                    st = st.fg(RED).add_modifier(Modifier::CROSSED_OUT);
                }
                if focused && cur == (r, c) {
                    st = st.bg(BLUE).fg(BASE);
                } else if cur.0 == r {
                    st = st.bg(SURFACE0);
                }
                (v, st)
            },
        );
        if let Some(ed) = &d.editor {
            if let Some(r) = editor_rect(d, g.grid, ed) {
                let (text, marker) = editor_split(r);
                fill(f, r, Style::default().bg(SURFACE1).fg(TEXT));
                if ed.null {
                    put(f, text.x, text.y, "NULL (type to replace)", text.width as usize, Style::default().fg(OVERLAY).bg(SURFACE1).add_modifier(Modifier::ITALIC));
                } else {
                    render_ta(f, &ed.le.ta, text);
                }
                if let Some(m) = marker {
                    put(f, m.x, m.y, "[⤢]", m.width as usize, Style::default().fg(BLUE).bg(SURFACE1));
                }
            }
        }
    }

    // footer
    fill(f, g.footer, Style::default().bg(BASE));
    let text = if d.loading {
        "Loading…".to_string()
    } else if d.columns.is_empty() {
        String::new()
    } else {
        let first = d.page * d.page_size + 1;
        let last = d.page * d.page_size + d.rows.len() as u64;
        let range = if d.rows.is_empty() { "no rows".to_string() } else { format!("rows {first}-{last} of {}", d.total) };
        let col = d.columns.get(d.cur.1).map(|c| format!("{} {} · ", c.name, c.data_type)).unwrap_or_default();
        format!("{col}page {}/{} · {range} · {}", d.page + 1, d.pages(), one_line(&d.sql))
    };
    put(f, g.footer.x + 1, g.footer.y, &text, g.footer.width.saturating_sub(1) as usize, dim());
}

struct Grid<'a> {
    headers: &'a [String],
    widths: &'a [u16],
    col_off: usize,
    row_off: usize,
    nrows: usize,
    gutter: u16,
    sort: Option<(&'a str, bool)>,
    pk: &'a [bool],
}

/// Header row plus as many data rows as fit. `cell` gives the text and style of one cell.
fn draw_grid(f: &mut Frame, area: Rect, g: &Grid, cell: &dyn Fn(usize, usize) -> (Option<String>, Style)) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let cols = visible_cols(g.widths, g.col_off, area.width.saturating_sub(g.gutter));
    let hs = Style::default().fg(BLUE).bg(SURFACE0).add_modifier(Modifier::BOLD);
    fill(f, Rect::new(area.x, area.y, area.width, 1), hs);
    put(f, area.x, area.y, "#", g.gutter as usize, hs);
    for (c, cx, w) in &cols {
        let name = &g.headers[*c];
        let mark = match g.sort {
            Some((n, desc)) if n == name => if desc { " ▼" } else { " ▲" },
            _ => "",
        };
        let key = if g.pk.get(*c).copied().unwrap_or(false) { "⚷ " } else { "" };
        put(f, area.x + g.gutter + cx, area.y, &fit(&format!("{key}{name}{mark}"), *w as usize), *w as usize, hs);
    }
    for i in 0..(area.height - 1) as usize {
        let r = g.row_off + i;
        if r >= g.nrows {
            break;
        }
        let y = area.y + 1 + i as u16;
        put(f, area.x, y, &format!("{:>w$}", r + 1, w = g.gutter as usize - 1), g.gutter as usize, dim());
        for (c, cx, w) in &cols {
            let (v, st) = cell(r, *c);
            let (text, st) = match v {
                Some(s) => (one_line(&s), st),
                None => ("NULL".to_string(), st.add_modifier(Modifier::ITALIC).fg(if st.fg == Some(TEXT) { OVERLAY } else { st.fg.unwrap_or(OVERLAY) })),
            };
            let x = area.x + g.gutter + cx;
            put(f, x, y, &fit(&text, *w as usize), *w as usize, st);
        }
    }
}

fn draw_sql(f: &mut Frame, content: Rect, s: &SqlTab, focused: bool, driver: &str) {
    let g = sql_geo(content);
    let (run, nav) = sql_buttons(&g, s.results.len());
    fill(f, g.toolbar, Style::default().bg(BASE));
    let (go, other): (Vec<_>, Vec<_>) = run.into_iter().partition(|p| p.id != SBtn::Export);
    draw_buttons(f, &go, Style::default().fg(BASE).bg(GREEN).add_modifier(Modifier::BOLD));
    draw_buttons(f, &other, button());
    let right = if s.running { "running…".to_string() } else { driver.to_string() };
    let rw = width(&right) as u16;
    put(f, (g.toolbar.x + g.toolbar.width).saturating_sub(rw + 1), g.toolbar.y, &right, rw as usize, Style::default().fg(if s.running { YELLOW } else { OVERLAY }).bg(BASE));
    fill(f, g.editor, Style::default().bg(MANTLE));
    render_ta(f, &s.ta, g.editor);
    if focused && s.focus == SqlFocus::Editor {
        // the cursor is drawn by the textarea itself
    }
    // result header
    fill(f, g.res_head, Style::default().bg(SURFACE0));
    let head_style = Style::default().fg(if focused && s.focus == SqlFocus::Results { BLUE } else { SUBTEXT }).bg(SURFACE0);
    let info = if s.running {
        "Running…".to_string()
    } else if let Some(e) = &s.error {
        let _ = e;
        "Error".to_string()
    } else if !s.ran {
        "Results".to_string()
    } else if let Some(r) = s.results.get(s.active) {
        let rows = if r.columns.is_empty() { format!("{} row(s) affected", r.affected) } else { format!("{} row(s){}", r.rows.len(), if r.truncated { ", first 10,000 shown" } else { "" }) };
        format!("Result {}/{} · {rows} · {} ms", s.active + 1, s.results.len(), s.ms)
    } else {
        format!("Done · {} ms", s.ms)
    };
    let x0 = if nav.is_empty() { g.res_head.x + 1 } else { g.res_head.x + 8 };
    put(f, x0, g.res_head.y, &info, (g.res_head.x + g.res_head.width).saturating_sub(x0) as usize, head_style);
    draw_buttons(f, &nav, button());
    if let Some(e) = &s.error {
        let lines = wrap(std::slice::from_ref(e), g.res_grid.width.saturating_sub(2) as usize);
        for (i, l) in lines.iter().take(g.res_grid.height as usize).enumerate() {
            put(f, g.res_grid.x + 1, g.res_grid.y + i as u16, l, g.res_grid.width as usize, Style::default().fg(RED).bg(BASE));
        }
    } else if let Some(r) = s.results.get(s.active) {
        if r.columns.is_empty() {
            put(f, g.res_grid.x + 1, g.res_grid.y, &format!("{} row(s) affected", r.affected), g.res_grid.width as usize, Style::default().fg(GREEN).bg(BASE));
        } else {
            let gutter = digits(r.rows.len()) + 1;
            draw_grid(
                f,
                g.res_grid,
                &Grid { headers: &r.columns, widths: &s.widths[s.active], col_off: s.col_off, row_off: s.row_off, nrows: r.rows.len(), gutter, sort: None, pk: &[] },
                &|row, c| {
                    let st = if focused && s.focus == SqlFocus::Results && s.cur == (row, c) { base().bg(BLUE).fg(BASE) } else { base() };
                    (r.rows[row].get(c).cloned().flatten(), st)
                },
            );
        }
    } else if !s.ran {
        put(f, g.res_grid.x + 1, g.res_grid.y, "F5 runs the statement at the cursor (or the selection), F6 runs everything.", g.res_grid.width.saturating_sub(1) as usize, dim());
    }
}

// ---------------------------------------------------------------- overlays

fn boxed(f: &mut Frame, r: Rect, title: &str, border: Color) {
    f.render_widget(Clear, r.intersection(f.area()));
    fill(f, r, Style::default().bg(MANTLE).fg(TEXT));
    let st = Style::default().fg(border).bg(MANTLE);
    let w = r.width as usize;
    if w < 2 || r.height < 2 {
        return;
    }
    put(f, r.x, r.y, &format!("┌{}┐", "─".repeat(w - 2)), w, st);
    for y in r.y + 1..r.y + r.height - 1 {
        put(f, r.x, y, "│", 1, st);
        put(f, r.x + r.width - 1, y, "│", 1, st);
    }
    put(f, r.x, r.y + r.height - 1, &format!("└{}┘", "─".repeat(w - 2)), w, st);
    put(f, r.x + 2, r.y, &format!(" {title} "), w.saturating_sub(4), st.add_modifier(Modifier::BOLD));
}

fn draw_review(f: &mut Frame, app: &App, d: &Dialog) {
    let Dialog::Review { conn, statements, yes, scroll, head, .. } = d else { return };
    let v = review_view(app.size, conn, statements, yes, *scroll, head.as_deref());
    let title = match d {
        Dialog::Review { then: Then::Ddl { .. } | Then::DdlAsk(_), .. } => "Change the structure",
        Dialog::Review { then: Then::Sync(_), .. } => "Sync",
        _ => "Safe Mode: confirm",
    };
    boxed(f, v.outer, title, YELLOW);
    let inner = v.outer.width.saturating_sub(4) as usize;
    let x = v.outer.x + 2;
    for (i, l) in v.head.iter().enumerate() {
        put(f, x, v.outer.y + 1 + i as u16, l, inner, Style::default().fg(YELLOW).bg(MANTLE).add_modifier(Modifier::BOLD));
    }
    for (i, l) in v.rows.iter().enumerate() {
        put(f, x, v.body_y + i as u16, l, inner, Style::default().fg(TEXT).bg(MANTLE));
    }
    if let Some(n) = v.more {
        put(f, x, v.body_y + v.rows.len() as u16, &format!("… and {n} more (scroll)"), inner, Style::default().fg(YELLOW).bg(MANTLE));
    }
    put(f, x, v.hint_y, &format!("y or click [{yes}] = run · Esc = cancel"), inner, Style::default().fg(SUBTEXT).bg(MANTLE));
    draw_buttons(f, &v.buttons, button());
}

fn draw_value(f: &mut Frame, app: &App, v: &ValueDlg) {
    let g = value_view(app.size, v);
    boxed(f, g.outer, &v.title, if v.read_only() { BLUE } else { YELLOW });
    fill(f, g.text, Style::default().bg(MANTLE).fg(TEXT));
    render_ta(f, &v.ta, g.text);
    let note = if let Some(ask) = v.asking {
        match ask {
            ValueAsk::Discard => "Discard your changes to this value?".to_string(),
            ValueAsk::Quit(n) => format!("Quit and lose the changes to this value ({n} pending change(s) in all)?"),
            ValueAsk::QuitJob(n) => format!("A job is still running; quitting may cut it off part-way ({n} pending change(s) are lost too). Quit anyway?"),
        }
    } else {
        let (chars, lines) = v.counts();
        let mut s = if v.null {
            "NULL".to_string()
        } else if chars == 0 {
            "0 chars · empty string".to_string()
        } else {
            format!("{chars} chars · {lines} lines")
        };
        s.push_str(if v.read_only() { " · read-only" } else { " · editing" });
        if v.binary {
            s.push_str(" · binary column — text is stored as its bytes");
        }
        s
    };
    let style = if v.asking.is_some() { Style::default().fg(YELLOW).bg(MANTLE).add_modifier(Modifier::BOLD) } else { Style::default().fg(SUBTEXT).bg(MANTLE) };
    put(f, g.footer.x, g.footer.y, &truncate(&note, g.footer.width as usize), g.footer.width as usize, style);
    draw_buttons(f, &g.buttons, button());
}

/// The file dialogs: rows of text, selectors, check boxes, a list and a path field, then the buttons.
fn draw_file(f: &mut Frame, app: &App, d: &FileDlg) {
    let v = d.view(app.size);
    boxed(f, v.outer, &v.title, BLUE);
    let focus = d.focus();
    for row in &v.rows {
        let r = row.rect;
        let on = row.field == Some(focus);
        let bg = if on { SURFACE0 } else { MANTLE };
        let room = r.width as usize;
        let label_style = Style::default().fg(if on { BLUE } else { SUBTEXT }).bg(bg);
        let plain = Style::default().fg(TEXT).bg(bg);
        match &row.item {
            Item::Text(t, tone) => {
                let st = match tone {
                    Tone::Plain => Style::default().fg(TEXT).bg(MANTLE),
                    Tone::Dim => Style::default().fg(SUBTEXT).bg(MANTLE),
                    Tone::Head => Style::default().fg(LAVENDER).bg(MANTLE).add_modifier(Modifier::BOLD),
                    Tone::Err => Style::default().fg(RED).bg(MANTLE),
                    Tone::Warn => Style::default().fg(YELLOW).bg(MANTLE).add_modifier(Modifier::BOLD),
                };
                put(f, r.x, r.y, &truncate(t, room), room, st);
            }
            Item::Selector { label, text } => {
                fill(f, r, Style::default().bg(bg));
                put(f, r.x, r.y, label, v.label_w as usize, label_style);
                put(f, r.x + v.label_w, r.y, &truncate(text, room.saturating_sub(v.label_w as usize)), room, plain);
            }
            Item::Check { text, on: checked } => {
                fill(f, r, Style::default().bg(bg));
                put(f, r.x, r.y, &truncate(&format!("[{}] {text}", if *checked { "x" } else { " " }), room), room, plain);
            }
            Item::List { text, on: checked, cur } => {
                fill(f, r, Style::default().bg(if *cur { SURFACE1 } else { MANTLE }));
                let st = Style::default().fg(TEXT).bg(if *cur { SURFACE1 } else { MANTLE });
                put(f, r.x, r.y, &truncate(&format!("{}[{}] {text}", if *cur { "▸" } else { " " }, if *checked { "x" } else { " " }), room), room, st);
            }
            Item::Row { text, cur } => {
                let bg = if *cur { SURFACE1 } else { MANTLE };
                fill(f, r, Style::default().bg(bg));
                put(f, r.x, r.y, &truncate(&format!("{} {text}", if *cur { "▸" } else { " " }), room), room, Style::default().fg(TEXT).bg(bg));
            }
            Item::Edit { label } => {
                fill(f, r, Style::default().bg(bg));
                put(f, r.x, r.y, label, v.label_w as usize, label_style);
                if let Some(e) = d.editor(row.field) {
                    let fr = Rect::new(r.x + v.label_w, r.y, r.width.saturating_sub(v.label_w), 1);
                    fill(f, fr, Style::default().bg(SURFACE1));
                    render_ta(f, &e.ta, fr);
                }
            }
        }
    }
    draw_buttons(f, &v.buttons, button());
}

/// The history overlay: the whole screen, a title, the filter line, one row per statement.
fn draw_history(f: &mut Frame, app: &App, h: &HistoryView) {
    let size = app.size;
    let g = hist_geo(size);
    // Clear first: `fill` only restyles, and the screen behind must not show through.
    f.render_widget(Clear, Rect::new(0, 0, size.width, size.height).intersection(f.area()));
    fill(f, Rect::new(0, 0, size.width, size.height), base());
    fill(f, g.title, Style::default().bg(MANTLE));
    let vis = h.visible();
    let scoped = !h.all && h.scope.is_some();
    let what = match (&h.scope, scoped) {
        (Some((_, name)), true) => name.clone(),
        _ => "all connections".to_string(),
    };
    let count = if matches!(h.state, HistState::Ready) { format!(" · {} of {}", vis.len(), h.entries.len()) } else { String::new() };
    put(f, 1, 0, &truncate(&format!("History · {what}{count}"), size.width.saturating_sub(2) as usize), size.width.saturating_sub(2) as usize, Style::default().fg(MAUVE).bg(MANTLE).add_modifier(Modifier::BOLD));
    if let Some((msg, err)) = &app.status {
        let w = width(msg).min(size.width.saturating_sub(24) as usize);
        let text = truncate(msg, w);
        put(f, size.width.saturating_sub(w as u16 + 1), 0, &text, w, Style::default().fg(if *err { RED } else { YELLOW }).bg(MANTLE));
    }
    put(f, 0, g.filter.y, "/", 1, Style::default().fg(BLUE).bg(BASE));
    render_ta(f, &h.filter.ta, Rect::new(2, g.filter.y, size.width.saturating_sub(2), 1));
    match &h.state {
        HistState::Loading => put(f, 2, g.list.y + 1, "Loading…", 10, dim()),
        HistState::Failed(e) => {
            put(f, 2, g.list.y + 1, &one_line(&format!("Could not read the history: {e}")), size.width.saturating_sub(4) as usize, Style::default().fg(RED).bg(BASE));
        }
        HistState::Ready if vis.is_empty() => {
            let msg = if !h.filter.is_empty() {
                "No statement matches the filter."
            } else if scoped {
                "Nothing recorded for this connection yet. Press a to see every connection."
            } else {
                "Nothing recorded yet. Statements you run appear here."
            };
            put(f, 2, g.list.y + 1, msg, size.width.saturating_sub(4) as usize, dim());
        }
        HistState::Ready => {
            let name_w = if scoped { 0 } else if size.width >= 100 { 24 } else if size.width >= 70 { 16 } else { 10 };
            for (i, ei) in vis.iter().skip(h.scroll).take(g.list.height as usize).enumerate() {
                let e = &h.entries[*ei];
                let y = g.list.y + i as u16;
                let selected = h.scroll + i == h.sel;
                let bg = if selected { SURFACE1 } else { BASE };
                fill(f, Rect::new(0, y, size.width, 1), Style::default().bg(bg));
                put(f, 0, y, if selected { "▸" } else { " " }, 1, Style::default().fg(BLUE).bg(bg));
                put(f, 1, y, &time_label(e.at_ms, h.offset), 16, Style::default().fg(SUBTEXT).bg(bg));
                put(f, 18, y, if e.ok { "✓" } else { "✗" }, 1, Style::default().fg(if e.ok { GREEN } else { RED }).bg(bg));
                let mut x = 20u16;
                if name_w > 0 {
                    let gone = !h.is_live(e);
                    put(f, x, y, &fit(&h.shown_name(e), name_w), name_w, Style::default().fg(if gone { OVERLAY } else { LAVENDER }).bg(bg));
                    x += name_w as u16 + 1;
                }
                let room = size.width.saturating_sub(x + 1) as usize;
                put(f, x, y, &fit(&first_line(&e.sql), room), room, Style::default().fg(TEXT).bg(bg));
            }
        }
    }
    fill(f, g.bar, Style::default().bg(BASE));
    draw_buttons(f, &hist_buttons(g.bar, h.scope.is_some()), button());
}

fn draw_groups(f: &mut Frame, app: &App, m: &GroupMenu) {
    let g = group_geo(app.size, m);
    let hint_style = Style::default().fg(SUBTEXT).bg(MANTLE);
    let text = Style::default().fg(TEXT).bg(MANTLE);
    let w = g.line.width as usize;
    match m {
        GroupMenu::Menu { sel, target } => {
            boxed(f, g.outer, "Groups", BLUE);
            let line = match target {
                Some(t) => format!("Group: {t}"),
                None => "No group under the cursor".to_string(),
            };
            put(f, g.line.x, g.line.y, &truncate(&line, w), w, Style::default().fg(LAVENDER).bg(MANTLE).add_modifier(Modifier::BOLD));
            for (i, (label, r)) in CHOICES.iter().zip(&g.rows).enumerate() {
                let on = i == *sel;
                let bg = if on { SURFACE1 } else { MANTLE };
                fill(f, *r, Style::default().bg(bg));
                put(f, r.x, r.y, &format!("{} {label}", if on { "▸" } else { " " }), r.width as usize, Style::default().fg(TEXT).bg(bg));
            }
            put(f, g.hint.x, g.hint.y, &truncate("Enter choose · n r d · Esc close", w), w, hint_style);
        }
        GroupMenu::Choose { pick, sel, groups } => {
            boxed(f, g.outer, if matches!(pick, super::groups::Pick::Rename) { "Rename which group?" } else { "Delete which group?" }, BLUE);
            let first = choose_first(*sel, g.rows.len());
            for (r, name) in g.rows.iter().zip(groups.iter().skip(first)) {
                let on = groups.get(*sel) == Some(name);
                let bg = if on { SURFACE1 } else { MANTLE };
                fill(f, *r, Style::default().bg(bg));
                put(f, r.x, r.y, &truncate(&format!("{} {name}", if on { "▸" } else { " " }), r.width as usize), r.width as usize, Style::default().fg(TEXT).bg(bg));
            }
            put(f, g.hint.x, g.hint.y, &truncate("Enter pick · Esc close", w), w, hint_style);
        }
        GroupMenu::Name { rename, edit, message } => {
            boxed(f, g.outer, if rename.is_some() { "Rename group" } else { "New group" }, BLUE);
            let prompt = match rename {
                Some(old) => format!("New name for \"{old}\":"),
                None => "Name of the new group:".to_string(),
            };
            put(f, g.line.x, g.line.y, &truncate(&prompt, w), w, text);
            let field = Rect::new(g.line.x, g.line.y + 1, g.line.width, 1);
            fill(f, field, Style::default().bg(SURFACE1));
            render_ta(f, &edit.ta, field);
            if let Some(msg) = message {
                put(f, g.message.x, g.message.y, &truncate(msg, w), w, Style::default().fg(RED).bg(MANTLE));
            }
            draw_buttons(f, &g.buttons, button());
        }
    }
}

fn draw_dialog(f: &mut Frame, app: &App, d: &Dialog) {
    match d {
        Dialog::Review { .. } => return draw_review(f, app, d),
        Dialog::Value(v) => return draw_value(f, app, v),
        Dialog::File(d) => return draw_file(f, app, d),
        _ => {}
    }
    let g = dialog_geo(app.size, d);
    match d {
        Dialog::Message { title, .. } => boxed(f, g.outer, title, RED),
        Dialog::Confirm { title, .. } => boxed(f, g.outer, title, YELLOW),
        Dialog::Review { .. } | Dialog::Value(_) | Dialog::File(_) => {}
        Dialog::Safe { .. } => boxed(f, g.outer, "Safe Mode", BLUE),
    }
    let inner = g.outer.width.saturating_sub(4) as usize;
    for (i, l) in g.text.iter().enumerate() {
        put(f, g.outer.x + 2, g.outer.y + 1 + i as u16, l, inner, Style::default().fg(TEXT).bg(MANTLE));
    }
    if let Dialog::Safe { sel } = d {
        let labels = ["0  Off: run anything", "1  Ask: confirm every change", "2  Read-only: refuse changes"];
        let current = app.ws.as_ref().map_or(0, |w| w.conn.conn.safe_mode);
        for (level, label) in labels.iter().enumerate() {
            let r = safe_option_rect(g.outer, level as u8);
            let on = *sel as usize == level;
            let bg = if on { SURFACE1 } else { MANTLE };
            fill(f, r, Style::default().bg(bg));
            let now = if level as u8 == current { " (current)" } else { "" };
            put(f, r.x + 1, r.y, &format!("{}{label}{now}", if on { "▸ " } else { "  " }), r.width.saturating_sub(1) as usize, Style::default().fg(safe_color(level as u8)).bg(bg));
        }
    }
    draw_buttons(f, &g.buttons, button());
}

fn draw_form(f: &mut Frame, app: &App, form: &ConnForm) {
    let g = form_geo(app.size, form);
    boxed(f, g.outer, if form.id.is_some() { "Edit connection" } else { "New connection" }, BLUE);
    let cur = form.current();
    for (field, row) in form.fields().into_iter().zip(&g.rows) {
        let on = field == cur;
        let bg = if on { SURFACE0 } else { MANTLE };
        fill(f, *row, Style::default().bg(bg));
        put(f, row.x + 1, row.y, field.label(), 13, Style::default().fg(if on { BLUE } else { SUBTEXT }).bg(bg));
        let vw = (row.x + row.width).saturating_sub(g.value_x);
        let selector = match field {
            Field::Driver => Some(format!("‹ {} ›", ["sqlite", "postgres", "mysql"][form.driver])),
            Field::Tag => Some(format!("‹ {} ›", TAGS[form.tag])),
            Field::Safe => Some(format!("‹ {} ›", ["off", "ask before changes", "read-only"][form.safe as usize])),
            Field::Ssl => Some(if form.ssl { "[x] require TLS".into() } else { "[ ] require TLS".into() }),
            Field::ClearPassword => Some(if form.clear_pw { "[x] remove the saved password".into() } else { "[ ] keep (leave Password empty)".into() }),
            _ => None,
        };
        if let Some(text) = selector {
            put(f, g.value_x, row.y, &text, vw as usize, Style::default().fg(TEXT).bg(bg));
        } else if let Some(e) = form.edit_ref(field) {
            let r = Rect::new(g.value_x, row.y, vw, 1);
            if e.is_empty() && !on {
                let hint = match field {
                    Field::Password if form.has_pw => "(unchanged)",
                    Field::Port => ["", "5432", "3306"][form.driver],
                    Field::Host => "127.0.0.1",
                    Field::Name => "(from host or file)",
                    Field::File => "/path/to/file.sqlite",
                    _ => "",
                };
                put(f, g.value_x, row.y, hint, vw as usize, Style::default().fg(OVERLAY).bg(bg));
            } else {
                render_ta(f, &e.ta, r);
            }
        }
    }
    if let Some((m, err)) = &form.message {
        put(f, g.message.x + 1, g.message.y, &one_line(m), g.message.width.saturating_sub(2) as usize, Style::default().fg(if *err { RED } else { GREEN }).bg(MANTLE));
    }
    draw_buttons(f, &g.buttons, button());
    let hint = "↑↓ field · ←→ change · Enter save";
    let hx = (g.outer.x + g.outer.width).saturating_sub(width(hint) as u16 + 2);
    if hx > g.buttons.last().map_or(0, |b| b.rect.x + b.rect.width) {
        put(f, hx, g.message.y + 1, hint, width(hint), Style::default().fg(OVERLAY).bg(MANTLE));
    }
}

pub const HELP: &[&str] = &[
    "Connections",
    "  ↑ ↓ move   Enter connect   / search   n new   e edit   d delete   q quit",
    "  D  duplicate the connection (no password; its form opens)    H  query history",
    "  g  groups: new, rename, delete (its connections move to no group)",
    "  ← goes up to the group header; Enter or ← → on it folds or opens the group (a click does too)",
    "Workspace",
    "  Tab  next pane    F7 F8  previous/next tab    x  close tab    n  new SQL tab",
    "  s, F4 or Ctrl+T  Safe Mode    d or F3  disconnect    ?  this help (F1 in a text field)",
    "  Ctrl+W  close tab (outside text fields; asks if a SQL tab has text)    Ctrl+PgUp/PgDn  previous/next tab (same as F7/F8)",
    "Data tab",
    "  arrows move    Enter or e  edit cell (Ctrl+N NULL, Alt+Enter newline)",
    "  v  view/edit the whole value in a box (Enter does it for long or multi-line values)",
    "  In the cell editor Ctrl+O (or click [⤢]) moves the text into that box; a long paste does too",
    "  In the box: Ctrl+S apply (Ctrl+S again on the table commits)  Ctrl+N NULL  Esc cancel",
    "  y  copy the cell    Y  copy the row (tab-separated)    +  add row    -  delete row    u  undo    o  sort",
    "  f  filter (column op value && …)    [ ]  page    r  reload",
    "  Ctrl+S  commit    Ctrl+Z  discard (asks first)    t  structure    m  table menu (rename, empty, drop)",
    "Structure (t on a data tab; t again goes back)",
    "  ↑ ↓ pick a column    a  add    r  rename    Enter or e  change type, NULL, default    -  drop (asks)    R  reload",
    "  m  table menu: rename, empty (asks), drop (asks, closes the tab). Every change shows its SQL first;",
    "  Safe Mode still applies (level 1 asks, level 2 refuses). SQLite cannot change a column in place.",
    "  Tables pane: c or +  new table (a column list)    y  copy the table name",
    "Sync",
    "  Ctrl+Y or [Sync] (y on the connections screen)  copy tables to another saved connection:",
    "  pick the target and tables, Enter previews the SQL, Ctrl+S syncs. Safe Mode applies to the target.",
    "Files",
    "  ^X export CSV/JSON    ^O import CSV (^I is Tab)    ^B backup .sql    ^L restore .sql    ~ and Tab work in paths",
    "  In the SQL editor ^X cuts a selection, else exports; ^B moves the cursor (use the Backup button)",
    "SQL tab",
    "  F5 or Ctrl+R  run statement at cursor or selection    F6 or Ctrl+G  run all",
    "  In the results (Tab): arrows select a cell    v  view the whole value (read-only)    y  copy cell    Y  copy row",
    "  In the editor and other text fields Ctrl+A/E/W/K/U edit the text",
    "  Safe Mode review: y or click Run runs it, Esc cancels, arrows scroll",
    "  Tab  editor / results / tables    Esc  leave the editor",
    "History (H on the connections screen and in a workspace; H is text in a field)",
    "  / filter    ↑ ↓ PgUp PgDn move    a  this connection / all (workspace)    v  the whole SQL    c  copy the SQL",
    "  Enter  open in a new SQL tab (not run; from the connections screen it connects first)",
    "  X  clear all history (asks; only y confirms)    Esc  close",
    "Copy",
    "  y and Y use pbcopy, wl-copy or xclip, else the terminal's OSC 52 (tmux needs set-clipboard on).",
    "  The Value box has a [Copy] button. Nothing over 1 MB is copied.",
    "Mouse",
    "  click selects or opens    double-click edits a cell    click a header to sort",
    "  wheel scrolls    drag the divider between the panes",
    "  Click Safe: … in the top bar to change Safe Mode",
    "To select text with the mouse, hold Shift (Option in some macOS",
    "terminals) while you drag.",
    "Ctrl+C quits from anywhere.",
];

fn draw_help(f: &mut Frame, app: &App) {
    let w = app.size.width.saturating_sub(2).min(84);
    let lines = wrap(&HELP.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(), w.saturating_sub(4) as usize);
    let h = (lines.len() as u16 + 3).min(app.size.height);
    let r = centered(app.size, w, h);
    let room = r.height.saturating_sub(2) as usize;
    let scroll = app.help_scroll.min(lines.len().saturating_sub(room));
    let title = if lines.len() > room { "Keys · ↑↓ scroll · other key closes" } else { "Keys · any key closes" };
    boxed(f, r, title, BLUE);
    for (i, l) in lines.iter().skip(scroll).take(room).enumerate() {
        let head = !l.starts_with(' ');
        let st = if head { Style::default().fg(LAVENDER).bg(MANTLE).add_modifier(Modifier::BOLD) } else { Style::default().fg(TEXT).bg(MANTLE) };
        put(f, r.x + 2, r.y + 1 + i as u16, l, r.width.saturating_sub(4) as usize, st);
    }
}
