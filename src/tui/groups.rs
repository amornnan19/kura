//! Groups on the connections screen (`g`): a small menu to make, rename and delete a group
//! through `Core::group_action`, and `D`, which duplicates a connection without its password.

use super::app::{Action, App, Dialog, Fx, GroupOp, Then};
use super::model::ConnItem;
use super::widgets::*;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

/// What the menu is for a group picked in `Choose`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    Rename,
    Delete,
}

pub enum GroupMenu {
    /// The three choices, for `target`: the group under the cursor, if there is one.
    Menu { sel: usize, target: Option<String> },
    /// Which group a rename or a delete is for, when none is under the cursor.
    Choose { pick: Pick, sel: usize, groups: Vec<String> },
    /// A name being typed: a new group, or the new name of `rename`.
    Name { rename: Option<String>, edit: Box<LineEdit>, message: Option<String> },
}

pub const CHOICES: [&str; 3] = ["New group…", "Rename group…", "Delete group…"];

/// The `<name> copy` of a connection, or `<name> copy 2`, `copy 3`… when that name is taken.
pub fn copy_name(name: &str, taken: &[&str]) -> String {
    let first = format!("{name} copy");
    if !taken.contains(&first.as_str()) {
        return first;
    }
    (2..).map(|n| format!("{name} copy {n}")).find(|c| !taken.contains(&c.as_str())).unwrap_or(first)
}

pub struct GroupGeo {
    pub outer: Rect,
    /// The clickable rows of the menu or the list of groups.
    pub rows: Vec<Rect>,
    /// Row of the text line (`Name`), of the group line (`Menu`).
    pub line: Rect,
    pub message: Rect,
    pub hint: Rect,
    pub buttons: Vec<Placed<GBtn>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GBtn {
    Ok,
    Cancel,
}

pub fn group_geo(size: Rect, m: &GroupMenu) -> GroupGeo {
    let w = 44.min(size.width);
    let h = match m {
        GroupMenu::Menu { .. } => 8,
        GroupMenu::Choose { groups, .. } => (groups.len() as u16 + 4).clamp(5, 14),
        GroupMenu::Name { .. } => 7,
    }
    .min(size.height);
    let outer = centered(size, w, h);
    let (x, iw) = (outer.x + 2, outer.width.saturating_sub(4));
    let row = |i: u16| Rect::new(x, outer.y + 1 + i, iw, 1);
    let mut g = GroupGeo { outer, rows: Vec::new(), line: row(0), message: row(2), hint: Rect::new(x, outer.y + outer.height.saturating_sub(2), iw, 1), buttons: Vec::new() };
    match m {
        GroupMenu::Menu { .. } => g.rows = (0..3).map(|i| row(1 + i)).collect(),
        GroupMenu::Choose { groups, .. } => {
            let room = outer.height.saturating_sub(4) as usize;
            g.rows = (0..groups.len().min(room)).map(|i| row(i as u16)).collect();
        }
        GroupMenu::Name { .. } => {
            g.buttons = buttons(x, outer.y + outer.height.saturating_sub(2), outer.x + outer.width, &[("OK", GBtn::Ok), ("Cancel", GBtn::Cancel)]);
        }
    }
    g
}

/// The first row of `Choose` that shows, so the picked group is in the window.
pub fn choose_first(sel: usize, shown: usize) -> usize {
    if shown == 0 {
        0
    } else {
        sel.saturating_sub(shown - 1)
    }
}

impl App {
    /// The group the cursor is in: a header, or the selected connection's group.
    fn group_under_cursor(&self) -> Option<String> {
        self.list.hdr.clone().or_else(|| self.list.selected().map(|c| c.conn.group.clone()).filter(|g| !g.is_empty()))
    }

    pub(super) fn open_group_menu(&mut self) {
        self.groups = Some(GroupMenu::Menu { sel: 0, target: self.group_under_cursor() });
    }

    fn open_name(&mut self, rename: Option<String>) {
        let edit = Box::new(LineEdit::new(rename.as_deref().unwrap_or("")));
        self.groups = Some(GroupMenu::Name { rename, edit, message: None });
    }

    /// A choice of the menu: `i` is 0 new, 1 rename, 2 delete.
    fn group_choice(&mut self, i: usize, fx: &mut Fx) {
        let Some(GroupMenu::Menu { target, .. }) = &self.groups else { return };
        let target = target.clone();
        match (i, target) {
            (0, _) => self.open_name(None),
            (1, Some(g)) => self.open_name(Some(g)),
            (2, Some(g)) => self.ask_delete_group(g),
            (i, None) => {
                let groups = self.list.group_names();
                if groups.is_empty() {
                    return fx.note("There are no groups yet. Pick New group first");
                }
                self.groups = Some(GroupMenu::Choose { pick: if i == 1 { Pick::Rename } else { Pick::Delete }, sel: 0, groups });
            }
            _ => {}
        }
    }

    fn ask_delete_group(&mut self, name: String) {
        let n = self.list.items.iter().filter(|c| c.conn.group == name).count();
        self.groups = None;
        self.dialog = Some(Dialog::Confirm {
            title: "Delete group".into(),
            lines: vec![format!("Delete the group \"{name}\"? Its {n} connection(s) move to no group; nothing else is deleted.")],
            yes: "Delete".into(),
            then: Then::DeleteGroup(name),
        });
    }

    fn group_picked(&mut self, pick: Pick, name: String) {
        match pick {
            Pick::Rename => self.open_name(Some(name)),
            Pick::Delete => self.ask_delete_group(name),
        }
    }

    /// Enter in the name box: check the name, then send it.
    fn submit_group_name(&mut self, fx: &mut Fx) {
        let Some(GroupMenu::Name { rename, edit, message }) = self.groups.as_mut() else { return };
        let name = edit.text().trim().to_string();
        let existing = self.list.group_names();
        let problem = if name.is_empty() {
            Some("Enter a group name")
        } else if rename.as_deref() == Some(name.as_str()) {
            None
        } else if existing.contains(&name) {
            Some("A group with that name already exists")
        } else {
            None
        };
        if let Some(p) = problem {
            *message = Some(p.to_string());
            return;
        }
        let rename = rename.clone();
        self.groups = None;
        match rename {
            Some(old) if old == name => fx.note("The name is unchanged"),
            Some(old) => fx.actions.push(Action::Group { name: old, op: GroupOp::Rename(name) }),
            None => fx.actions.push(Action::Group { name, op: GroupOp::New }),
        }
    }

    pub(super) fn group_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        let Some(m) = self.groups.as_mut() else { return };
        match m {
            GroupMenu::Menu { sel, .. } => {
                let sel = *sel;
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('g') => self.groups = None,
                    KeyCode::Up | KeyCode::Char('k') => self.set_menu_sel(sel.saturating_sub(1)),
                    KeyCode::Down | KeyCode::Char('j') => self.set_menu_sel((sel + 1).min(2)),
                    KeyCode::Enter => self.group_choice(sel, fx),
                    KeyCode::Char('n') => self.group_choice(0, fx),
                    KeyCode::Char('r') => self.group_choice(1, fx),
                    KeyCode::Char('d') => self.group_choice(2, fx),
                    _ => {}
                }
            }
            GroupMenu::Choose { pick, sel, groups } => {
                let (pick, s, n) = (*pick, *sel, groups.len());
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.groups = None,
                    KeyCode::Up | KeyCode::Char('k') => *sel = s.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => *sel = (s + 1).min(n.saturating_sub(1)),
                    KeyCode::Enter => {
                        if let Some(g) = groups.get(s).cloned() {
                            self.group_picked(pick, g);
                        }
                    }
                    _ => {}
                }
            }
            GroupMenu::Name { edit, message, .. } => match k.code {
                KeyCode::Esc => self.groups = None,
                KeyCode::Enter => self.submit_group_name(fx),
                _ => {
                    *message = None;
                    edit.key(k);
                }
            },
        }
    }

    fn set_menu_sel(&mut self, to: usize) {
        if let Some(GroupMenu::Menu { sel, .. }) = self.groups.as_mut() {
            *sel = to;
        }
    }

    /// Text pasted into the name box.
    pub(super) fn group_paste(&mut self, text: &str) {
        if let Some(GroupMenu::Name { edit, message, .. }) = self.groups.as_mut() {
            *message = None;
            edit.paste(text);
        }
    }

    pub(super) fn group_mouse(&mut self, m: MouseEvent, fx: &mut Fx) {
        if !matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
            return;
        }
        let Some(menu) = self.groups.as_ref() else { return };
        let g = group_geo(self.size, menu);
        let (x, y) = (m.column, m.row);
        let row = g.rows.iter().position(|r| contains(*r, x, y));
        match menu {
            GroupMenu::Menu { .. } => {
                if let Some(i) = row {
                    self.group_choice(i, fx);
                } else if !contains(g.outer, x, y) {
                    self.groups = None;
                }
            }
            GroupMenu::Choose { pick, sel, groups } => {
                let first = choose_first(*sel, g.rows.len());
                let picked = row.and_then(|i| groups.get(first + i)).cloned();
                let pick = *pick;
                match picked {
                    Some(name) => self.group_picked(pick, name),
                    None if !contains(g.outer, x, y) => self.groups = None,
                    None => {}
                }
            }
            GroupMenu::Name { .. } => match hit(&g.buttons, x, y) {
                Some(GBtn::Ok) => self.submit_group_name(fx),
                Some(GBtn::Cancel) => self.groups = None,
                None => {}
            },
        }
    }

    /// A group action went through: its folding and the cursor follow a rename, a delete or a new group.
    pub(super) fn on_grouped(&mut self, name: &str, op: &GroupOp) {
        let l = &mut self.list;
        match op {
            GroupOp::New => l.hdr = Some(name.to_string()),
            GroupOp::Rename(to) => {
                if l.collapsed.remove(name) {
                    l.collapsed.insert(to.clone());
                }
                if l.hdr.as_deref() == Some(name) {
                    l.hdr = Some(to.clone());
                }
            }
            GroupOp::Delete => {
                l.collapsed.remove(name);
                if l.hdr.as_deref() == Some(name) {
                    l.hdr = None;
                }
            }
        }
    }

    /// `D`: save a copy of the selected connection, without its password, and open its form.
    pub(super) fn duplicate_selected(&mut self, fx: &mut Fx) {
        let Some(item) = self.list.selected() else { return fx.note("No connection selected") };
        let names: Vec<&str> = self.list.items.iter().map(|c| c.conn.name.as_str()).collect();
        let mut conn = item.conn.clone();
        conn.id.clear();
        // The list never carries the password; clearing it keeps that true whatever a caller does.
        conn.password.clear();
        conn.name = copy_name(&item.conn.name, &names);
        fx.actions.push(Action::Duplicate { conn });
    }

    pub(super) fn on_duplicated(&mut self, item: &ConnItem, fx: &mut Fx) {
        fx.actions.push(Action::LoadConnections);
        // An answer that comes late must not put a form over what the user is doing now, nor
        // take the keys of an overlay that hides it.
        let free = self.form.is_none() && self.dialog.is_none() && self.groups.is_none() && self.history.is_none() && self.screen == super::app::Screen::Connections;
        if !free {
            return fx.note(format!("Copied as \"{}\" — press e to edit it", item.conn.name));
        }
        let had_password = item.conn.driver != "sqlite";
        let mut form = super::app::ConnForm::from_item(item);
        let note = if had_password { "Copied without the password — type it to save it" } else { "Copied — change what differs and save" };
        form.message = Some((note.into(), false));
        self.form = Some(form);
        fx.note(note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_takes_the_first_free_name() {
        assert_eq!(copy_name("Prod", &["Prod"]), "Prod copy");
        assert_eq!(copy_name("Prod", &["Prod", "Prod copy"]), "Prod copy 2");
        assert_eq!(copy_name("Prod", &["Prod", "Prod copy", "Prod copy 2", "Prod copy 4"]), "Prod copy 3");
        assert_eq!(copy_name("Prod", &[]), "Prod copy");
        assert_eq!(copy_name("Prod copy", &["Prod copy"]), "Prod copy copy");
    }

    #[test]
    fn the_choose_window_keeps_the_pick_in_sight() {
        assert_eq!(choose_first(0, 5), 0);
        assert_eq!(choose_first(4, 5), 0);
        assert_eq!(choose_first(7, 5), 3);
        assert_eq!(choose_first(3, 0), 0);
    }
}
