//! Small pieces shared by the screens: text fitting by display width, button rows,
//! grid column maths and a single-line editor built on `ratatui-textarea`.

use crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui_textarea::{Input, Key, TextArea};

/// Display width of one char (0 for combining marks such as Thai vowels, 2 for wide CJK).
pub fn cw(c: char) -> usize {
    let mut buf = [0u8; 4];
    Span::raw(&*c.encode_utf8(&mut buf)).width()
}

pub fn width(s: &str) -> usize {
    Span::raw(s).width()
}

/// Replace what would break a one-line cell: newlines and other control characters.
pub fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\r' => '⏎',
            '\t' => ' ',
            c if c.is_control() => '·',
            c => c,
        })
        .collect()
}

/// `s` cut to at most `w` display columns, ending in `…` when something was dropped.
pub fn truncate(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let n = cw(c);
        if used + n + 1 > w {
            break;
        }
        out.push(c);
        used += n;
    }
    out.push('…');
    out
}

/// `truncate`, then padded with spaces to exactly `w` columns.
pub fn fit(s: &str, w: usize) -> String {
    let mut out = truncate(s, w);
    let pad = w.saturating_sub(width(&out));
    out.extend(std::iter::repeat_n(' ', pad));
    out
}

/// `s` cut from the left to at most `w` display columns, starting with `…` when something was
/// dropped (for paths, whose end matters most).
pub fn truncate_left(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut tail: Vec<char> = Vec::new();
    let mut used = 1;
    for c in s.chars().rev() {
        let n = cw(c);
        if used + n > w {
            break;
        }
        tail.push(c);
        used += n;
    }
    tail.push('…');
    tail.iter().rev().collect()
}

/// A clickable label placed on a row.
#[derive(Clone, Debug)]
pub struct Placed<T> {
    pub rect: Rect,
    pub text: String,
    pub id: T,
}

/// Lay out `[label]` buttons left to right from `x`, one space apart, on row `y`. Buttons that
/// do not fit before `right` are left out.
pub fn buttons<T: Copy>(x: u16, y: u16, right: u16, items: &[(&str, T)]) -> Vec<Placed<T>> {
    let mut out = Vec::new();
    let mut x = x;
    for (label, id) in items {
        let text = format!("[{label}]");
        let w = width(&text) as u16;
        if x + w > right {
            break;
        }
        out.push(Placed { rect: Rect::new(x, y, w, 1), text, id: *id });
        x += w + 1;
    }
    out
}

/// Same, but the whole group ends at `right`.
pub fn buttons_right<T: Copy>(left: u16, y: u16, right: u16, items: &[(&str, T)]) -> Vec<Placed<T>> {
    let total: u16 = items.iter().map(|(l, _)| width(l) as u16 + 2 + 1).sum::<u16>().saturating_sub(1);
    let x = right.saturating_sub(total).max(left);
    buttons(x, y, right, items)
}

pub fn hit<T: Copy>(placed: &[Placed<T>], x: u16, y: u16) -> Option<T> {
    placed.iter().find(|p| contains(p.rect, x, y)).map(|p| p.id)
}

pub fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Column widths for a grid: as wide as the header or the widest of the first rows, within 4..=28.
pub fn column_widths(header: &[String], rows: &[Vec<Option<String>>]) -> Vec<u16> {
    header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let widest = rows
                .iter()
                .take(200)
                .map(|r| r.get(i).and_then(|v| v.as_deref()).map_or(4, |v| width(&one_line(v))))
                .max()
                .unwrap_or(0);
            (width(h).max(widest) as u16).clamp(4, 28)
        })
        .collect()
}

/// Columns that fit in `avail` cells starting at `col_off`: (column, x offset, width).
/// Columns are separated by one cell; the last one may be cut short.
pub fn visible_cols(widths: &[u16], col_off: usize, avail: u16) -> Vec<(usize, u16, u16)> {
    let mut out = Vec::new();
    let mut x = 0u16;
    for (i, w) in widths.iter().enumerate().skip(col_off) {
        if x >= avail {
            break;
        }
        out.push((i, x, (*w).min(avail - x)));
        x += w + 1;
    }
    out
}

pub fn digits(n: usize) -> u16 {
    n.max(1).to_string().len() as u16
}

/// A one-line text field (search box, form field, filter line, cell editor).
pub struct LineEdit {
    pub ta: TextArea<'static>,
}

impl LineEdit {
    pub fn new(text: &str) -> Self {
        let mut ta = TextArea::new(vec![text.to_string()]);
        ta.set_cursor_line_style(Style::default());
        ta.move_cursor(ratatui_textarea::CursorMove::End);
        LineEdit { ta }
    }

    pub fn masked(mut self) -> Self {
        self.ta.set_mask_char('•');
        self
    }

    pub fn text(&self) -> String {
        self.ta.lines().first().cloned().unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.text().is_empty()
    }

    /// Feed a key; Enter, Tab and vertical moves are the caller's, so they are not taken.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let input = Input::from(k);
        if matches!(input.key, Key::Enter | Key::Tab | Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Esc | Key::Null) {
            return false;
        }
        self.ta.input(input)
    }

    /// Insert pasted text on this one line: line breaks become spaces, other control characters go.
    pub fn paste(&mut self, text: &str) {
        let flat: String = text.trim_end_matches(['\n', '\r']).chars().filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        }).collect();
        self.ta.insert_str(flat);
    }

    pub fn set_focus(&mut self, on: bool) {
        self.ta.set_cursor_style(if on { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_counts_display_width() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abc…");
        // Wide CJK: two columns each.
        assert_eq!(width("蔵蔵"), 4);
        assert_eq!(width(&fit("蔵蔵蔵", 5)), 5);
        // Thai: the vowel and tone marks take no column of their own.
        assert_eq!(width("สวัสดี"), 4);
        assert_eq!(width(&fit("สวัสดีครับ", 6)), 6);
        assert_eq!(fit("x", 0), "");
    }

    #[test]
    fn truncate_left_keeps_the_end() {
        assert_eq!(truncate_left("/a/b/sample.sqlite", 10), "…le.sqlite");
        assert_eq!(truncate_left("short", 10), "short");
        assert_eq!(width(&truncate_left("/長い/パス/sample.sqlite", 9)), 9);
    }

    #[test]
    fn paste_flattens_lines() {
        let mut e = LineEdit::new("ab");
        e.paste("x\ny\r\nz\u{7}");
        assert_eq!(e.text(), "abx y  z");
    }

    #[test]
    fn buttons_stop_where_the_row_ends() {
        let b = buttons(0, 0, 14, &[("One", 1), ("Two", 2), ("Three", 3)]);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].rect, Rect::new(0, 0, 5, 1));
        assert_eq!(b[1].rect, Rect::new(6, 0, 5, 1));
        assert_eq!(hit(&b, 7, 0), Some(2));
        assert_eq!(hit(&b, 5, 0), None);
    }
}
