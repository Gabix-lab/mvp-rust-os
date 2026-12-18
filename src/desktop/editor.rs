//! Text editor: opening and saving files, the caret, find (Ctrl+F),
//! undo (Ctrl+Z) and the clipboard keys.
//!
//! These are methods on [`Desktop`], split out of `desktop.rs`; the child
//! module can read the window state because it is a descendant of `desktop`.

use super::*;
use crate::util::find_all_bytes;

/// A shifted motion key: the same caret moves, but the anchor stays put and
/// the selection grows.
#[derive(Clone, Copy)]
enum ShiftMotion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

fn shift_motion(key: u8) -> Option<ShiftMotion> {
    Some(match key {
        keyboard::KEY_SHIFT_LEFT => ShiftMotion::Left,
        keyboard::KEY_SHIFT_RIGHT => ShiftMotion::Right,
        keyboard::KEY_SHIFT_UP => ShiftMotion::Up,
        keyboard::KEY_SHIFT_DOWN => ShiftMotion::Down,
        keyboard::KEY_SHIFT_HOME => ShiftMotion::Home,
        keyboard::KEY_SHIFT_END => ShiftMotion::End,
        _ => return None,
    })
}

impl Desktop {
    /// Load `path` into the editor; an empty path starts a new buffer.
    pub(super) fn editor_open(&mut self, path: &str) {
        let mut buffer = Vec::new();
        let mut status = String::from("new file - ctrl+s saves");
        if !path.is_empty() {
            match vfs::read_file(path) {
                Ok(data) => {
                    status = format!("{} bytes", data.len());
                    buffer = data;
                }
                Err(error) => status = String::from(error.message()),
            }
        }
        self.editor_path = path.to_string();
        self.editor_buffer = buffer;
        self.editor_cursor = 0;
        self.editor_scroll = 0;
        self.editor_dirty = false;
        self.editor_status = status;
        self.editor_find = None;
        self.editor_undo.clear();
        // The editor is part of the system, not an optional package.
        self.windows[WIN_NOTES].installed = true;
        self.windows[WIN_NOTES].open = true;
        self.bring_to_front(WIN_NOTES);
        self.damage_window_state();
        crate::serial_println!(
            "EDITOR: opened {} ({} bytes)",
            if path.is_empty() { "(untitled)" } else { path },
            self.editor_buffer.len()
        );
    }

    pub(super) fn editor_save(&mut self) {
        if self.editor_path.is_empty() {
            self.editor_path = String::from("/home/user/untitled.txt");
        }
        let path = self.editor_path.clone();
        let len = self.editor_buffer.len();
        match vfs::write_file(&path, &self.editor_buffer) {
            Ok(()) => {
                self.editor_dirty = false;
                self.editor_status = format!("saved {} bytes to {}", len, path);
                crate::serial_println!("EDITOR: saved {} {} bytes", path, len);
            }
            Err(error) => {
                self.editor_status = String::from(error.message());
                crate::serial_println!("EDITOR: save failed {} {}", path, error.message());
            }
        }
    }

    /// Line number (0 based) containing `cursor`.
    pub(super) fn editor_line_index(&self, cursor: usize) -> usize {
        self.editor_buffer[..cursor.min(self.editor_buffer.len())]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
    }

    /// Byte range of the line containing `cursor`, newline excluded.
    pub(super) fn editor_line_bounds(&self, cursor: usize) -> (usize, usize) {
        let cursor = cursor.min(self.editor_buffer.len());
        let start = self.editor_buffer[..cursor]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let end = self.editor_buffer[cursor..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|offset| cursor + offset)
            .unwrap_or(self.editor_buffer.len());
        (start, end)
    }

    pub(super) fn editor_rows(&self) -> usize {
        let content = self.content_rect(self.windows[WIN_NOTES]);
        (content.h.saturating_sub(54) / 12).max(1)
    }

    /// Ordered selection range, when the anchor and the caret differ.
    pub(super) fn editor_selection(&self) -> Option<(usize, usize)> {
        let anchor = self.editor_anchor?;
        let cursor = self.editor_cursor.min(self.editor_buffer.len());
        let anchor = anchor.min(self.editor_buffer.len());
        if anchor == cursor {
            None
        } else if anchor < cursor {
            Some((anchor, cursor))
        } else {
            Some((cursor, anchor))
        }
    }

    /// Delete the selected range, used before typing or deleting.
    pub(super) fn editor_delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.editor_selection() else {
            self.editor_anchor = None;
            return false;
        };
        self.editor_push_undo();
        self.editor_buffer.drain(start..end);
        self.editor_cursor = start;
        self.editor_anchor = None;
        self.editor_dirty = true;
        true
    }

    pub(super) fn editor_ensure_visible(&mut self) {
        let row = self.editor_line_index(self.editor_cursor);
        let rows = self.editor_rows();
        if row < self.editor_scroll {
            self.editor_scroll = row;
        } else if row >= self.editor_scroll + rows {
            self.editor_scroll = row + 1 - rows;
        }
    }

    /// Move up or down one line, keeping the column where possible.
    pub(super) fn editor_move_vertical(&mut self, delta: isize) {
        let (start, _) = self.editor_line_bounds(self.editor_cursor);
        let column = self.editor_cursor - start;
        let line = self.editor_line_index(self.editor_cursor) as isize + delta;
        if line < 0 {
            self.editor_cursor = 0;
            return;
        }
        let mut target_start = 0usize;
        let mut line_no = 0isize;
        for (offset, byte) in self.editor_buffer.iter().enumerate() {
            if *byte == b'\n' {
                line_no += 1;
                if line_no == line {
                    target_start = offset + 1;
                    break;
                }
            }
        }
        if line_no < line {
            // Below the last line: park at the end of the buffer.
            self.editor_cursor = self.editor_buffer.len();
            return;
        }
        let (target_start, target_end) = self.editor_line_bounds(target_start);
        let offset = column.min(target_end - target_start);
        self.editor_cursor = target_start + offset;
    }

    /// Remember the buffer before a change, so Ctrl+Z can restore it.
    pub(super) fn editor_push_undo(&mut self) {
        const LIMIT: usize = 64;
        if self.editor_undo.len() >= LIMIT {
            self.editor_undo.remove(0);
        }
        self.editor_undo.push((self.editor_buffer.clone(), self.editor_cursor));
    }

    pub(super) fn editor_undo_pop(&mut self) {
        let Some((buffer, cursor)) = self.editor_undo.pop() else {
            self.editor_status = String::from("nothing to undo");
            return;
        };
        self.editor_buffer = buffer;
        self.editor_cursor = cursor.min(self.editor_buffer.len());
        self.editor_dirty = true;
        self.editor_status = String::from("undone");
        crate::serial_println!("EDITOR: undo {} bytes", self.editor_buffer.len());
        self.editor_ensure_visible();
    }

    /// Copy the line under the caret into the shared clipboard, or the
    /// selection when there is one.
    pub(super) fn editor_copy_line(&mut self) {
        if let Some((start, end)) = self.editor_selection() {
            let text = String::from_utf8_lossy(&self.editor_buffer[start..end]).into_owned();
            self.clipboard = text;
            self.editor_status = format!("copied {} bytes", self.clipboard.len());
            crate::serial_println!("EDITOR: copied selection {} bytes", self.clipboard.len());
            return;
        }
        let (start, end) = self.editor_line_bounds(self.editor_cursor);
        let mut text =
            String::from_utf8_lossy(&self.editor_buffer[start..end]).into_owned();
        if !text.is_empty() {
            text.push('\n');
        }
        self.clipboard = text;
        self.editor_status = format!("copied {} bytes", self.clipboard.len());
        crate::serial_println!("EDITOR: copied {} bytes", self.clipboard.len());
    }

    pub(super) fn editor_cut_line(&mut self) {
        // A cut with a selection removes exactly that range.
        if let Some((start, end)) = self.editor_selection() {
            let text = String::from_utf8_lossy(&self.editor_buffer[start..end]).into_owned();
            self.clipboard = text;
            self.editor_push_undo();
            self.editor_buffer.drain(start..end);
            self.editor_cursor = start;
            self.editor_anchor = None;
            self.editor_dirty = true;
            self.editor_ensure_visible();
            crate::serial_println!("EDITOR: cut selection {} bytes", self.clipboard.len());
            self.editor_status = format!("cut {} bytes", self.clipboard.len());
            return;
        }
        self.editor_copy_line();
        self.editor_push_undo();
        let (start, end) = self.editor_line_bounds(self.editor_cursor);
        let cut_end = if end < self.editor_buffer.len() { end + 1 } else { end };
        self.editor_buffer.drain(start..cut_end);
        self.editor_cursor = start.min(self.editor_buffer.len());
        self.editor_dirty = true;
        crate::serial_println!("EDITOR: cut {} bytes", self.clipboard.len());
    }

    pub(super) fn editor_paste(&mut self) {
        if self.clipboard.is_empty() {
            self.editor_status = String::from("clipboard is empty");
            return;
        }
        self.editor_push_undo();
        let text = self.clipboard.clone();
        let at = self.editor_cursor;
        for (offset, byte) in text.bytes().enumerate() {
            self.editor_buffer.insert(at + offset, byte);
        }
        self.editor_cursor = at + text.len();
        self.editor_dirty = true;
        self.editor_status = format!("pasted {} bytes", text.len());
        crate::serial_println!("EDITOR: pasted {} bytes", text.len());
    }

    /// Recompute the editor's find hits and select the first one.
    pub(super) fn editor_find_refresh(&mut self) {
        let Some(query) = self.editor_find.as_ref().map(|find| find.query.clone()) else {
            return;
        };
        let matches = if query.is_empty() {
            Vec::new()
        } else {
            find_all_bytes(&self.editor_buffer, query.as_bytes())
        };
        crate::serial_println!("EDITOR: find {} {} matches", query, matches.len());
        if let Some(find) = self.editor_find.as_mut() {
            find.matches = matches;
            find.current = 0;
        }
        self.editor_find_goto();
    }

    /// Put the caret on the current hit and scroll it into view.
    pub(super) fn editor_find_goto(&mut self) {
        let Some((start, _)) = self
            .editor_find
            .as_ref()
            .and_then(|find| find.matches.get(find.current).copied())
        else {
            return;
        };
        self.editor_cursor = start.min(self.editor_buffer.len());
        self.editor_ensure_visible();
    }

    pub(super) fn editor_find_step(&mut self, delta: isize) -> bool {
        let Some(len) = self.editor_find.as_ref().map(|find| find.matches.len()) else {
            return false;
        };
        if len == 0 {
            return false;
        }
        if let Some(find) = self.editor_find.as_mut() {
            find.current = (find.current as isize + delta).rem_euclid(len as isize) as usize;
        }
        self.editor_find_goto();
        self.damage(self.content_rect(self.windows[WIN_NOTES]));
        true
    }

    /// Keys while the editor's find bar is open.
    pub(super) fn editor_find_key(&mut self, key: u8) -> bool {
        match key {
            keyboard::KEY_CTRL_F | keyboard::KEY_ESCAPE => {
                self.editor_find = None;
                self.editor_status.clear();
            }
            keyboard::KEY_ENTER | keyboard::KEY_DOWN => {
                return self.editor_find_step(1);
            }
            keyboard::KEY_UP => {
                return self.editor_find_step(-1);
            }
            keyboard::KEY_BACKSPACE => {
                if let Some(find) = self.editor_find.as_mut() {
                    find.query.pop();
                }
                self.editor_find_refresh();
            }
            keyboard::KEY_DELETE => {
                if let Some(find) = self.editor_find.as_mut() {
                    find.query.clear();
                }
                self.editor_find_refresh();
            }
            byte if (0x20..0x7F).contains(&byte) || byte >= 0xA0 => {
                if let Some(find) = self.editor_find.as_mut() {
                    if find.query.chars().count() < 40 {
                        find.query.push(byte as char);
                    }
                }
                self.editor_find_refresh();
            }
            _ => return false,
        }
        self.damage(self.content_rect(self.windows[WIN_NOTES]));
        true
    }

    pub(super) fn editor_key(&mut self, key: u8) -> bool {
        if self.editor_find.is_some() && self.editor_find_key(key) {
            return true;
        }
        // Shift+arrows, Shift+Home/End and Ctrl+A build a selection; a bare
        // motion key drops it. Ctrl+C copies the selection when there is one.
        if let Some(delta) = shift_motion(key) {
            if self.editor_selection().is_none() {
                self.editor_anchor = Some(self.editor_cursor);
            }
            match delta {
                ShiftMotion::Left => self.editor_cursor = self.editor_cursor.saturating_sub(1),
                ShiftMotion::Right => {
                    if self.editor_cursor < self.editor_buffer.len() {
                        self.editor_cursor += 1;
                    }
                }
                ShiftMotion::Up => self.editor_move_vertical(-1),
                ShiftMotion::Down => self.editor_move_vertical(1),
                ShiftMotion::Home => {
                    let (start, _) = self.editor_line_bounds(self.editor_cursor);
                    self.editor_cursor = start;
                }
                ShiftMotion::End => {
                    let (_, end) = self.editor_line_bounds(self.editor_cursor);
                    self.editor_cursor = end;
                }
            }
            self.editor_ensure_visible();
            self.damage(self.content_rect(self.windows[WIN_NOTES]));
            return true;
        }
        let plain_motion = matches!(
            key,
            keyboard::KEY_LEFT
                | keyboard::KEY_RIGHT
                | keyboard::KEY_UP
                | keyboard::KEY_DOWN
                | keyboard::KEY_HOME
                | keyboard::KEY_END
                | keyboard::KEY_CTRL_A
        );
        if plain_motion && self.editor_anchor.take().is_some() {
            // Collapse the selection, then let the normal handler move the
            // caret exactly as it always has.
        }
        match key {
            keyboard::KEY_CTRL_F => {
                self.editor_find = Some(EditorFind::default());
                self.editor_status = String::from("find: type to search");
            }
            keyboard::KEY_CTRL_Z => self.editor_undo_pop(),
            keyboard::KEY_CTRL_C => self.editor_copy_line(),
            keyboard::KEY_CTRL_X => self.editor_cut_line(),
            keyboard::KEY_CTRL_V => self.editor_paste(),
            keyboard::KEY_CTRL_S => self.editor_save(),
            keyboard::KEY_LEFT => {
                self.editor_cursor = self.editor_cursor.saturating_sub(1);
            }
            keyboard::KEY_RIGHT => {
                if self.editor_cursor < self.editor_buffer.len() {
                    self.editor_cursor += 1;
                }
            }
            keyboard::KEY_UP => self.editor_move_vertical(-1),
            keyboard::KEY_DOWN => self.editor_move_vertical(1),
            keyboard::KEY_HOME => {
                let (start, _) = self.editor_line_bounds(self.editor_cursor);
                self.editor_cursor = start;
            }
            keyboard::KEY_CTRL_A => {
                // Select the whole buffer; a second Ctrl+A keeps it selected.
                self.editor_anchor = Some(0);
                self.editor_cursor = self.editor_buffer.len();
                self.editor_status = format!("selected {} bytes", self.editor_buffer.len());
            }
            keyboard::KEY_END => {
                let (_, end) = self.editor_line_bounds(self.editor_cursor);
                self.editor_cursor = end;
            }
            keyboard::KEY_PAGE_UP => {
                let rows = self.editor_rows();
                self.editor_scroll = self.editor_scroll.saturating_sub(rows);
                self.damage(self.content_rect(self.windows[WIN_NOTES]));
                return true;
            }
            keyboard::KEY_PAGE_DOWN => {
                let rows = self.editor_rows();
                self.editor_scroll += rows;
                self.editor_ensure_visible();
                self.damage(self.content_rect(self.windows[WIN_NOTES]));
                return true;
            }
            keyboard::KEY_BACKSPACE => {
                if self.editor_delete_selection() {
                    // The selection was the thing being deleted.
                } else if self.editor_cursor > 0 {
                    self.editor_push_undo();
                    self.editor_cursor -= 1;
                    self.editor_buffer.remove(self.editor_cursor);
                    self.editor_dirty = true;
                }
            }
            keyboard::KEY_DELETE => {
                if self.editor_delete_selection() {
                    // The selection was the thing being deleted.
                } else if self.editor_cursor < self.editor_buffer.len() {
                    self.editor_push_undo();
                    self.editor_buffer.remove(self.editor_cursor);
                    self.editor_dirty = true;
                }
            }
            keyboard::KEY_ENTER => {
                self.editor_delete_selection();
                self.editor_push_undo();
                self.editor_buffer.insert(self.editor_cursor, b'\n');
                self.editor_cursor += 1;
                self.editor_dirty = true;
            }
            keyboard::KEY_TAB => {
                self.editor_delete_selection();
                self.editor_push_undo();
                for _ in 0..4 {
                    self.editor_buffer.insert(self.editor_cursor, b' ');
                    self.editor_cursor += 1;
                }
                self.editor_dirty = true;
            }
            byte if (0x20..0x7F).contains(&byte) || byte >= 0xA0 => {
                self.editor_delete_selection();
                self.editor_push_undo();
                self.editor_buffer.insert(self.editor_cursor, byte);
                self.editor_cursor += 1;
                self.editor_dirty = true;
            }
            _ => return false,
        }
        self.editor_ensure_visible();
        self.damage(self.content_rect(self.windows[WIN_NOTES]));
        true
    }

    /// Press inside the text area: a second press on the same spot within the
    /// double-click window selects the word, otherwise a drag selection starts.
    pub(super) fn editor_press(&mut self, mx: usize, my: usize) {
        let Some(cursor) = self.editor_position_at(mx, my) else {
            return;
        };
        let now = crate::millis();
        let double = match self.editor_last_click {
            Some((last, last_ms)) => {
                now.saturating_sub(last_ms) < DOUBLE_CLICK_MS && cursor.abs_diff(last) <= 2
            }
            None => false,
        };
        if double {
            self.editor_last_click = None;
            self.editor_double_click(mx, my);
            return;
        }
        self.editor_last_click = Some((cursor, now));
        self.editor_cursor = cursor;
        self.editor_anchor = Some(cursor);
        self.editor_dragging = true;
        self.damage(self.content_rect(self.windows[WIN_NOTES]));
    }

    /// Mouse held after a press: extend the selection to the pointer.
    pub(super) fn editor_drag(&mut self, mx: usize, my: usize) {
        if !self.editor_dragging {
            return;
        }
        if let Some(cursor) = self.editor_position_at(mx, my) {
            if cursor != self.editor_cursor {
                self.editor_cursor = cursor;
                self.damage(self.content_rect(self.windows[WIN_NOTES]));
            }
        }
    }

    /// Mouse released: keep the selection, stop tracking the drag.
    pub(super) fn editor_release(&mut self) {
        self.editor_dragging = false;
        if let Some((start, end)) = self.editor_selection() {
            self.editor_status = format!("selected {} bytes", end - start);
            crate::serial_println!("EDITOR: selected {} bytes", end - start);
        }
    }

    pub(super) fn editor_double_click(&mut self, mx: usize, my: usize) {
        let Some(cursor) = self.editor_position_at(mx, my) else {
            return;
        };
        let (start, end) = self.editor_line_bounds(cursor);
        let bytes = &self.editor_buffer;
        // Walk the word around the click point, not the whole line.
        let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        let mut from = cursor.min(end);
        while from > start && is_word(bytes[from - 1]) {
            from -= 1;
        }
        let mut to = cursor.min(end);
        while to < end && is_word(bytes[to]) {
            to += 1;
        }
        if from == to {
            // Clicked on whitespace or punctuation: select the single cell.
            to = (from + 1).min(end);
        }
        self.editor_anchor = Some(from);
        self.editor_cursor = to;
        self.editor_status = format!("selected {} bytes", to - from);
        self.damage(self.content_rect(self.windows[WIN_NOTES]));
    }

    /// Buffer offset for a point in the text area, if the point is inside it.
    fn editor_position_at(&self, mx: usize, my: usize) -> Option<usize> {
        let content = self.content_rect(self.windows[WIN_NOTES]);
        let top = content.y + 32;
        let bottom = content.y + content.h as isize - 22;
        if (my as isize) < top || (my as isize) >= bottom {
            return None;
        }
        let row = ((my as isize - top) / 12) as usize + self.editor_scroll;
        let text_x = content.x + 10;
        let column = ((mx as isize - text_x).max(0) / 6) as usize;
        let mut line_start = 0usize;
        for (index, line) in self.editor_buffer.split(|byte| *byte == b'\n').enumerate() {
            if index == row {
                return Some(line_start + column.min(line.len()));
            }
            line_start += line.len() + 1;
        }
        Some(self.editor_buffer.len())
    }

    pub(super) fn draw_editor(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        self.fill_rect(buf, content.x, content.y, content.w, content.h, EDITOR_BG);
        self.fill_rect(buf, content.x, content.y, content.w, 28, EDITOR_HEADER);
        self.fill_rect(buf, content.x, content.y + 28, content.w, 1, EDITOR_LINE);

        let columns = content.w.saturating_sub(20) / 6;
        let mut title = if self.editor_path.is_empty() {
            String::from("untitled")
        } else {
            self.editor_path.clone()
        };
        if self.editor_dirty {
            title.push_str(" *");
        }
        let title = truncate_text(&title, columns);
        self.draw_text(buf, content.x + 8, content.y + 7, 1, title, TEXT_DARK);

        let top = content.y + 32;
        let bottom = content.y + content.h as isize - 22;
        let rows = self.editor_rows();

        // Selection wash sits under the glyphs so the text stays readable.
        if let Some((sel_start, sel_end)) = self.editor_selection() {
            let mut line_start = 0usize;
            for (index, line) in self.editor_buffer.split(|byte| *byte == b'\n').enumerate() {
                let line_len = line.len();
                let line_end = line_start + line_len;
                if index >= self.editor_scroll
                    && index < self.editor_scroll + rows
                    && sel_start < line_end + 1
                    && sel_end > line_start
                {
                    let from = sel_start.max(line_start) - line_start;
                    let to = sel_end.min(line_end) - line_start;
                    // A selection that spans whole lines also covers the
                    // newline, which shows as a thin cell after the last one.
                    let to = if sel_end > line_end { to + 1 } else { to };
                    let from = from.min(columns);
                    let to = to.min(columns + 1);
                    if to > from {
                        let row = index - self.editor_scroll;
                        let y = top + (row * 12) as isize;
                        self.fill_rect(
                            buf,
                            content.x + 10 + (from * 6) as isize,
                            y,
                            (to - from) * 6,
                            12,
                            EDITOR_SELECTION,
                        );
                    }
                }
                line_start = line_end + 1;
            }
        }

        for (index, line) in self.editor_buffer.split(|byte| *byte == b'\n').enumerate() {
            if index < self.editor_scroll || index >= self.editor_scroll + rows {
                continue;
            }
            let row = index - self.editor_scroll;
            let y = top + (row * 12) as isize;
            let visible = &line[..line.len().min(columns)];
            self.draw_text_bytes(buf, content.x + 10, y, 1, visible, TEXT_DARK);
        }

        // Find hits sit behind the glyphs, so the text stays readable.
        if let Some(find) = self.editor_find.as_ref() {
            let mut line_start = 0usize;
            for (index, line) in self.editor_buffer.split(|byte| *byte == b'\n').enumerate() {
                let line_len = line.len();
                if index >= self.editor_scroll && index < self.editor_scroll + rows {
                    let row = index - self.editor_scroll;
                    let y = top + (row * 12) as isize;
                    for (hit, &(start, len)) in find.matches.iter().enumerate() {
                        if start + len <= line_start || start >= line_start + line_len {
                            continue;
                        }
                        let from = start.saturating_sub(line_start).min(columns);
                        let to = (start + len - line_start).min(line_len).min(columns);
                        if to <= from {
                            continue;
                        }
                        let color = if hit == find.current {
                            EDITOR_FIND_CURRENT
                        } else {
                            EDITOR_FIND
                        };
                        self.fill_rect(
                            buf,
                            content.x + 10 + (from * 6) as isize,
                            y,
                            (to - from) * 6,
                            12,
                            color,
                        );
                    }
                }
                line_start += line_len + 1;
            }
        }

        // Caret: a thin bar in front of the current cell.
        let line = self.editor_line_index(self.editor_cursor);
        if line >= self.editor_scroll && line < self.editor_scroll + rows {
            let (start, _) = self.editor_line_bounds(self.editor_cursor);
            let column = self.editor_cursor - start;
            if column <= columns {
                let x = content.x + 10 + (column * 6) as isize;
                let y = top + ((line - self.editor_scroll) * 12) as isize;
                self.fill_rect(buf, x, y, 2, 11, EDITOR_CURSOR);
            }
        }

        self.fill_rect(buf, content.x, bottom, content.w, 1, EDITOR_LINE);
        self.fill_rect(
            buf,
            content.x,
            content.y + content.h as isize - 20,
            content.w,
            20,
            EDITOR_HEADER,
        );
        let hint = if let Some(find) = self.editor_find.as_ref() {
            let counter = if find.query.is_empty() {
                String::new()
            } else if find.matches.is_empty() {
                String::from("  no matches")
            } else {
                format!("  {}/{}", find.current + 1, find.matches.len())
            };
            format!("find: {}{}", find.query, counter)
        } else if self.editor_status.is_empty() {
            String::from("ctrl+s saves, ctrl+f finds, ctrl+z undoes")
        } else {
            self.editor_status.clone()
        };
        let status = format!(
            "{}  |  line {}",
            truncate_text(&hint, columns.saturating_sub(14)),
            self.editor_line_index(self.editor_cursor) + 1
        );
        self.draw_text(
            buf,
            content.x + 8,
            content.y + content.h as isize - 15,
            1,
            &status,
            EDITOR_HINT,
        );
    }
}
