//! Mouse wheel routing: the pointer picks the window and that window scrolls.
//!
//! The wheel never changes focus or z-order (Windows behaves the same way), so
//! hovering over a background window scrolls it in place. Only the scrolling
//! viewport reacts: toolbars, title bars and the file manager's status line
//! ignore the wheel, which is what every desktop browser does.

use super::*;

/// Lines a single wheel notch moves in the text views.
const WHEEL_LINES: isize = 3;

/// Rows a single notch moves in the file list, which has taller rows.
const WHEEL_ROWS: isize = 2;

impl Desktop {
    /// The part of a window that scrolls with the wheel.
    fn scroll_viewport(&self, idx: usize) -> Option<Rect> {
        let content = self.content_rect(self.windows[idx]);
        Some(match self.windows[idx].kind {
            // The terminal scrolls as a whole: wheeling over the prompt line is
            // the natural way to look back at earlier output.
            WindowKind::Terminal => content,
            // Everything below the 34 px toolbar and the 2 px accent line, and
            // above the 10 px bottom padding.
            WindowKind::Browser => Rect {
                x: content.x,
                y: content.y + 36,
                w: content.w,
                h: content.h.saturating_sub(46),
            },
            // The editor's own title row (32 px) and footer (22 px) stay put.
            WindowKind::Notes => Rect {
                x: content.x,
                y: content.y + 32,
                w: content.w,
                h: content.h.saturating_sub(54),
            },
            WindowKind::Files => self.fm_list_rect(),
            _ => return None,
        })
    }

    /// Scroll the window under the pointer. `notches` is positive when the
    /// wheel turns away from the user, which shows earlier content.
    pub(super) fn scroll_at(&mut self, mx: usize, my: usize, notches: i32) {
        if notches == 0 {
            return;
        }
        let mut hit = None;
        for &idx in self.z_order.iter().rev() {
            if self.windows[idx].open
                && !self.windows[idx].minimized
                && self.window_rect(idx).contains(mx, my)
            {
                hit = Some(idx);
                break;
            }
        }
        let Some(idx) = hit else {
            return;
        };
        let Some(viewport) = self.scroll_viewport(idx) else {
            return;
        };
        if !viewport.contains(mx, my) {
            return;
        }

        let content = self.content_rect(self.windows[idx]);
        let lines = isize::from(notches as i16) * WHEEL_LINES;
        match self.windows[idx].kind {
            WindowKind::Terminal => self.term_scroll_by(lines),
            WindowKind::Browser => {
                // The history dropdown covers the page; leave it alone.
                if self.browser_panel && self.browser_panel_rect().contains(mx, my) {
                    return;
                }
                let max = self.browser_max_scroll() as isize;
                let next = (self.browser_scroll as isize - lines).clamp(0, max);
                if next as usize != self.browser_scroll {
                    self.browser_scroll = next as usize;
                    self.damage(content);
                }
            }
            WindowKind::Notes => {
                let rows = self.editor_rows();
                // `split` yields one more line than there are newlines, and the
                // renderer scrolls over exactly those lines.
                let count = self
                    .editor_buffer
                    .iter()
                    .filter(|byte| **byte == b'\n')
                    .count()
                    + 1;
                let max = count.saturating_sub(rows) as isize;
                let next = (self.editor_scroll as isize - lines).clamp(0, max);
                if next as usize != self.editor_scroll {
                    self.editor_scroll = next as usize;
                    self.damage(content);
                }
            }
            WindowKind::Files => {
                let visible = self.fm_visible_rows();
                let max = self.fm_entries.len().saturating_sub(visible) as isize;
                let step = isize::from(notches as i16) * WHEEL_ROWS;
                let next = (self.fm_scroll as isize - step).clamp(0, max);
                if next as usize != self.fm_scroll {
                    self.fm_scroll = next as usize;
                    self.damage(self.fm_list_rect());
                }
            }
            _ => {}
        }
    }
}
