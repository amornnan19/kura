//! The query history overlay: every statement Kura has recorded (`Core::history`), newest
//! first, over the whole screen. Opened with `H` on the connections screen and in the workspace.

use super::app::{Action, App, Dialog, Fx, Screen, Then, ValueDlg};
use super::clip;
use super::files::stamp_utc;
use super::model::ConnItem;
use super::widgets::*;
use crate::core::CoreError;
use crate::store::HistoryEntry;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

pub enum HistState {
    Loading,
    Ready,
    /// Reading the history failed: the overlay says so instead of showing an empty list.
    Failed(String),
}

pub struct HistoryView {
    /// The connection the workspace is on, when the overlay was opened from one.
    pub scope: Option<(String, String)>,
    /// Show every connection, not only `scope`.
    pub all: bool,
    pub state: HistState,
    /// Newest first, as `Core` lists them.
    pub entries: Vec<HistoryEntry>,
    /// Local time minus UTC, in seconds.
    pub offset: i64,
    pub filter: LineEdit,
    pub filtering: bool,
    /// Position in `visible()`.
    pub sel: usize,
    pub scroll: usize,
    /// The answer of the load this overlay waits for.
    pub seq: u64,
    /// (id, name now) of the saved connections, so a renamed one shows its current name.
    pub names: Vec<(String, String)>,
}

pub const FILTER_HINT: &str = "press / to filter by SQL or connection name";

impl HistoryView {
    pub fn new(scope: Option<(String, String)>, seq: u64) -> Self {
        let mut filter = LineEdit::new("");
        filter.ta.set_placeholder_text(FILTER_HINT);
        HistoryView { all: scope.is_none(), scope, state: HistState::Loading, entries: Vec::new(), offset: 0, filter, filtering: false, sel: 0, scroll: 0, seq, names: Vec::new() }
    }

    /// The connection of an entry as shown: its name now, or the stored name marked deleted.
    pub fn shown_name(&self, e: &HistoryEntry) -> String {
        match self.names.iter().find(|(id, _)| *id == e.connection_id) {
            Some((_, name)) => name.clone(),
            None => format!("{} (deleted)", e.connection_name),
        }
    }

    pub fn is_live(&self, e: &HistoryEntry) -> bool {
        self.names.iter().any(|(id, _)| *id == e.connection_id)
    }

    /// Indexes into `entries` of what is listed: this connection (unless `all`) and the filter.
    pub fn visible(&self) -> Vec<usize> {
        let q = self.filter.text().trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.all || self.scope.as_ref().is_none_or(|(id, _)| *id == e.connection_id))
            .filter(|(_, e)| q.is_empty() || e.sql.to_lowercase().contains(&q) || self.shown_name(e).to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn selected(&self) -> Option<&HistoryEntry> {
        self.visible().get(self.sel).map(|i| &self.entries[*i])
    }

    fn ensure_visible(&mut self, height: usize) {
        let n = self.visible().len();
        self.sel = self.sel.min(n.saturating_sub(1));
        if height == 0 {
            return;
        }
        if self.sel < self.scroll {
            self.scroll = self.sel;
        } else if self.sel >= self.scroll + height {
            self.scroll = self.sel + 1 - height;
        }
    }

    fn reset_view(&mut self) {
        self.sel = 0;
        self.scroll = 0;
    }
}

pub struct HistGeo {
    pub title: Rect,
    pub filter: Rect,
    pub list: Rect,
    pub bar: Rect,
}

pub fn hist_geo(size: Rect) -> HistGeo {
    let h = size.height;
    HistGeo {
        title: Rect::new(0, 0, size.width, 1.min(h)),
        filter: Rect::new(0, 1.min(h), size.width, 1.min(h.saturating_sub(1))),
        list: Rect::new(0, 2.min(h), size.width, h.saturating_sub(3)),
        bar: Rect::new(0, h.saturating_sub(1), size.width, 1.min(h)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HBtn {
    Open,
    View,
    Copy,
    All,
    Clear,
    Close,
}

pub fn hist_buttons(bar: Rect, scoped: bool) -> Vec<Placed<HBtn>> {
    let mut items = vec![("Open ⏎", HBtn::Open), ("View v", HBtn::View), ("Copy c", HBtn::Copy)];
    if scoped {
        items.push(("All a", HBtn::All));
    }
    items.extend([("Clear X", HBtn::Clear), ("Close Esc", HBtn::Close)]);
    buttons(bar.x + 1, bar.y, bar.x + bar.width, &items)
}

/// `YYYY-MM-DD HH:MM` of a time in milliseconds since the epoch, shifted by `offset` seconds.
pub fn time_label(at_ms: u64, offset: i64) -> String {
    let secs = ((at_ms / 1000) as i64 + offset).max(0) as u64;
    let s = stamp_utc(secs);
    format!("{}-{}-{} {}:{}", &s[0..4], &s[4..6], &s[6..8], &s[9..11], &s[11..13])
}

/// Seconds east of UTC from the `%z` of `date` (`+0700`, `-0330`); 0 when it is not that shape.
pub fn parse_offset(z: &str) -> i64 {
    let z = z.trim();
    let (sign, digits) = match z.as_bytes().first() {
        Some(b'+') => (1, &z[1..]),
        Some(b'-') => (-1, &z[1..]),
        _ => return 0,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    let (h, m): (i64, i64) = (digits[..2].parse().unwrap_or(0), digits[2..].parse().unwrap_or(0));
    sign * (h * 3600 + m * 60)
}

/// The local offset now (from `date`, as the file names do), or UTC where that cannot run.
pub fn local_offset() -> i64 {
    std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or(0, |s| parse_offset(&s))
}

/// The first line of a statement that says something, for the list.
pub fn first_line(sql: &str) -> String {
    sql.lines().map(str::trim).find(|l| !l.is_empty()).map(one_line).unwrap_or_default()
}

/// What a click or key on the overlay asks for, once the view is out of the way.
enum Act {
    Close,
    Open,
    View,
    Copy,
    All,
    Clear,
}

impl App {
    /// Open the overlay and ask for the history. In a workspace it starts on that connection.
    pub(super) fn open_history(&mut self) -> Action {
        let seq = super::workspace::next_id();
        let scope = match (self.screen, self.ws.as_ref()) {
            (Screen::Workspace, Some(ws)) => Some((ws.conn.conn.id.clone(), ws.conn.conn.name.clone())),
            _ => None,
        };
        let mut view = HistoryView::new(scope, seq);
        view.names = self.connection_names();
        self.history = Some(view);
        Action::LoadHistory { seq }
    }

    fn connection_names(&self) -> Vec<(String, String)> {
        self.list.items.iter().map(|c| (c.conn.id.clone(), c.conn.name.clone())).collect()
    }

    pub(super) fn on_history(&mut self, seq: u64, offset: i64, res: Result<Vec<HistoryEntry>, CoreError>) {
        let names = self.connection_names();
        let Some(h) = self.history.as_mut().filter(|h| h.seq == seq) else { return };
        match res {
            Ok(entries) => {
                h.entries = entries;
                h.names = names;
                h.offset = offset;
                h.state = HistState::Ready;
            }
            Err(e) => h.state = HistState::Failed(e.message),
        }
    }

    pub(super) fn on_history_cleared(&mut self, res: Result<(), CoreError>, fx: &mut Fx) {
        match res {
            Ok(()) => {
                if let Some(h) = self.history.as_mut() {
                    h.entries.clear();
                    h.reset_view();
                }
                fx.note("History cleared");
            }
            Err(e) => fx.warn(format!("Could not clear the history: {}", e.message)),
        }
    }

    pub(super) fn history_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        let list_h = hist_geo(self.size).list.height as usize;
        let Some(h) = self.history.as_mut() else { return };
        if h.filtering {
            match k.code {
                KeyCode::Esc => {
                    h.filtering = false;
                    h.filter = LineEdit::new("");
                    h.filter.ta.set_placeholder_text(FILTER_HINT);
                    h.reset_view();
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Tab => h.filtering = false,
                _ => {
                    h.filter.key(k);
                    h.reset_view();
                }
            }
            return;
        }
        let n = h.visible().len();
        let step = |sel: usize, d: isize| (sel as isize + d).clamp(0, n.saturating_sub(1) as isize) as usize;
        let act = match k.code {
            KeyCode::Esc | KeyCode::Char('q') => Some(Act::Close),
            KeyCode::Up | KeyCode::Char('k') => {
                h.sel = step(h.sel, -1);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                h.sel = step(h.sel, 1);
                None
            }
            KeyCode::PageUp => {
                h.sel = step(h.sel, -(list_h.max(1) as isize));
                None
            }
            KeyCode::PageDown => {
                h.sel = step(h.sel, list_h.max(1) as isize);
                None
            }
            KeyCode::Home => {
                h.sel = 0;
                None
            }
            KeyCode::End => {
                h.sel = n.saturating_sub(1);
                None
            }
            KeyCode::Char('/') => {
                h.filtering = true;
                None
            }
            KeyCode::Char('a') => Some(Act::All),
            KeyCode::Char('v') => Some(Act::View),
            KeyCode::Char('c') => Some(Act::Copy),
            KeyCode::Char('X') => Some(Act::Clear),
            KeyCode::Enter => Some(Act::Open),
            _ => None,
        };
        h.ensure_visible(list_h);
        if let Some(a) = act {
            self.history_act(a, fx);
        }
    }

    fn history_act(&mut self, act: Act, fx: &mut Fx) {
        let Some(h) = self.history.as_ref() else { return };
        let sel = h.selected().cloned();
        let (offset, total, scoped) = (h.offset, h.entries.len(), h.scope.is_some());
        match act {
            Act::Close => self.history = None,
            Act::All => {
                if !scoped {
                    return fx.note("Already listing every connection");
                }
                if let Some(h) = self.history.as_mut() {
                    h.all = !h.all;
                    h.reset_view();
                    fx.note(if h.all { "Every connection" } else { "This connection only" });
                }
            }
            Act::View => match sel {
                Some(e) => {
                    let title = format!("History · {} · {}", self.entry_conn(&e), time_label(e.at_ms, offset));
                    fx.dialog = Some(Dialog::Value(Box::new(ValueDlg::new(title, None, &e.sql, false, None, false))));
                }
                None => fx.note("No statement selected"),
            },
            Act::Copy => match sel {
                Some(e) => clip::request(e.sql, fx),
                None => fx.note("No statement selected"),
            },
            Act::Clear => {
                if total == 0 {
                    return fx.note("The history is already empty");
                }
                fx.dialog = Some(Dialog::Confirm {
                    title: "Clear history".into(),
                    lines: vec![format!("Delete all {total} history entries? This cannot be undone.")],
                    yes: "Delete all".into(),
                    then: Then::ClearHistory,
                });
            }
            Act::Open => match sel {
                Some(e) => self.open_in_sql_tab(e, fx),
                None => fx.note("No statement selected"),
            },
        }
    }

    /// The connection name of an entry as the overlay shows it.
    fn entry_conn(&self, e: &HistoryEntry) -> String {
        self.history.as_ref().map(|h| h.shown_name(e)).unwrap_or_default()
    }

    /// Enter on an entry: a new SQL tab with its text, not run. From the connections screen the
    /// entry's connection is opened first, and the tab is made when it is open.
    fn open_in_sql_tab(&mut self, e: HistoryEntry, fx: &mut Fx) {
        if self.screen == Screen::Workspace {
            if let Some(ws) = self.ws.as_mut() {
                ws.new_sql_with(&e.sql);
                self.history = None;
                fx.note("Opened in a new SQL tab. Press F5 to run it");
            }
            return;
        }
        let Some(c) = self.list.items.iter().find(|c| c.conn.id == e.connection_id).map(|c: &ConnItem| c.conn.clone()) else {
            return fx.warn(format!("\"{}\" no longer exists, so its statement cannot be opened there", e.connection_name));
        };
        if self.busy.is_some() {
            return fx.warn("Busy — wait for the last action to finish");
        }
        self.history = None;
        self.pending_sql = Some(e.sql);
        self.begin_connect(&c.id, &c.name, fx);
    }

    pub(super) fn history_mouse(&mut self, m: MouseEvent, double: bool, fx: &mut Fx) {
        let g = hist_geo(self.size);
        let (x, y) = (m.column, m.row);
        let list_h = g.list.height as usize;
        let Some(h) = self.history.as_mut() else { return };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if contains(g.bar, x, y) {
                    let act = hit(&hist_buttons(g.bar, h.scope.is_some()), x, y).map(|b| match b {
                        HBtn::Open => Act::Open,
                        HBtn::View => Act::View,
                        HBtn::Copy => Act::Copy,
                        HBtn::All => Act::All,
                        HBtn::Clear => Act::Clear,
                        HBtn::Close => Act::Close,
                    });
                    if let Some(a) = act {
                        self.history_act(a, fx);
                    }
                } else if contains(g.filter, x, y) {
                    h.filtering = true;
                } else if contains(g.list, x, y) {
                    h.filtering = false;
                    let i = h.scroll + (y - g.list.y) as usize;
                    if i < h.visible().len() {
                        h.sel = i;
                        if double {
                            self.history_act(Act::Open, fx);
                        }
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if contains(g.list, x, y) => {
                let d: isize = if m.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                let max = h.visible().len().saturating_sub(list_h);
                h.scroll = (h.scroll as isize + d).clamp(0, max as isize) as usize;
                // The selection follows so a key press does not jump the view back.
                h.sel = h.sel.clamp(h.scroll, (h.scroll + list_h.max(1) - 1).max(h.scroll));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_shifted_to_local_and_written_as_a_date_and_a_minute() {
        // 2023-11-14 22:13:20 UTC.
        assert_eq!(time_label(1_700_000_000_000, 0), "2023-11-14 22:13");
        assert_eq!(time_label(1_700_000_000_000, 7 * 3600), "2023-11-15 05:13");
        assert_eq!(time_label(1_700_000_000_000, -(5 * 3600 + 30 * 60)), "2023-11-14 16:43");
        assert_eq!(time_label(0, -86_400), "1970-01-01 00:00");
    }

    #[test]
    fn the_offset_of_date_is_read_in_seconds() {
        assert_eq!(parse_offset("+0700\n"), 25_200);
        assert_eq!(parse_offset("-0330"), -12_600);
        assert_eq!(parse_offset("+0000"), 0);
        assert_eq!(parse_offset("UTC"), 0);
        assert_eq!(parse_offset("+07"), 0);
        assert_eq!(parse_offset(""), 0);
    }

    #[test]
    fn the_list_shows_the_first_line_that_says_something() {
        assert_eq!(first_line("\n  \n  SELECT 1\nFROM t"), "SELECT 1");
        assert_eq!(first_line(""), "");
    }
}
