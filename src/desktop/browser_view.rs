//! Browser painting: the page flow (text, images, tables, forms), the
//! find bar, the address-bar notice and the history dropdown.
//!
//! Split out of `desktop.rs`; a child module may touch the window state.

use super::*;
use crate::browser;
use crate::text;

impl Desktop {
    /// Back-button chip in the browser toolbar.
    pub(super) fn browser_back_rect(&self, content: Rect) -> Rect {
        Rect {
            x: content.x + 8,
            y: content.y + 6,
            w: 24,
            h: 22,
        }
    }

    /// Forward-button chip, right of the back button.
    pub(super) fn browser_forward_rect(&self, content: Rect) -> Rect {
        let back = self.browser_back_rect(content);
        Rect {
            x: back.x + back.w as isize + 4,
            y: back.y,
            w: back.w,
            h: back.h,
        }
    }

    /// Spinner / stop chip at the right end of the toolbar.
    pub(super) fn browser_spinner_rect(&self, content: Rect) -> Rect {
        Rect {
            x: content.x + content.w as isize - 30,
            y: content.y + 8,
            w: 18,
            h: 18,
        }
    }

    /// Address bar, between the two chips and the spinner.
    pub(super) fn browser_address_rect(&self, content: Rect) -> Rect {
        let forward = self.browser_forward_rect(content);
        let left = forward.x + forward.w as isize + 6;
        Rect {
            x: left,
            y: content.y + 6,
            // Leave room for the spinner plus its "esc" hint.
            w: content
                .w
                .saturating_sub((left - content.x) as usize + 70),
            h: 22,
        }
    }

    pub(super) fn draw_browser(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        self.fill_rect(buf, content.x, content.y, content.w, content.h, PAGE_BG);

        // Light toolbar with a hairline above the page and a thin accent.
        self.fill_rect(buf, content.x, content.y, content.w, 34, Rgb(244, 247, 251));
        self.fill_rect(
            buf,
            content.x,
            content.y + 33,
            content.w,
            1,
            Rgb(206, 214, 226),
        );

        // Back and forward chips: flat, left of the address bar.
        let back = self.browser_back_rect(content);
        let can_go_back = !self.browser_history.is_empty();
        self.fill_rect(buf, back.x, back.y, back.w, back.h, Rgb(255, 255, 255));
        self.draw_rect_outline(buf, back.x, back.y, back.w, back.h, Rgb(206, 214, 226));
        let arrow = if can_go_back { ACCENT } else { Rgb(186, 196, 208) };
        self.draw_text(buf, back.x + 9, back.y + 7, 1, "<", arrow);

        let forward = self.browser_forward_rect(content);
        let can_go_forward = !self.browser_forward.is_empty();
        self.fill_rect(buf, forward.x, forward.y, forward.w, forward.h, Rgb(255, 255, 255));
        self.draw_rect_outline(buf, forward.x, forward.y, forward.w, forward.h, Rgb(206, 214, 226));
        let arrow = if can_go_forward { ACCENT } else { Rgb(186, 196, 208) };
        self.draw_text(buf, forward.x + 9, forward.y + 7, 1, ">", arrow);

        let address = self.browser_address_rect(content);
        let editing = self.browser_edit.is_some();
        self.fill_rect(buf, address.x, address.y, address.w, address.h, Rgb(255, 255, 255));
        self.draw_rect_outline(
            buf,
            address.x,
            address.y,
            address.w,
            address.h,
            if editing { ACCENT } else { Rgb(206, 214, 226) },
        );
        let url_chars = (address.w.saturating_sub(16) / 6).max(4);
        let (url, url_color) = match self.browser_edit.as_ref() {
            Some(buffer) => (clip_text(buffer, url_chars), TEXT_DARK),
            None => match self.browser_loading.as_ref() {
                Some(load) => (clip_text(&load.url, url_chars), FIREFOX_ORANGE),
                None => match self.browser_page.as_ref() {
                    Some(page) => (clip_text(&page.url, url_chars), PAGE_LINK),
                    None => ("search or enter address", Rgb(150, 162, 178)),
                },
            },
        };
        self.draw_text(buf, address.x + 8, address.y + 7, 1, url, url_color);
        if editing {
            // Blinking caret after the text, like the terminal's.
            let caret_x = address.x + 8 + (url.chars().count() * 6) as isize;
            if (crate::millis() / 500) % 2 == 0 && caret_x < address.x + address.w as isize - 6 {
                let caret_h = address.h.saturating_sub(8);
                self.fill_rect(buf, caret_x + 1, address.y + 4, 1, caret_h, ACCENT);
            }
        }

        // Loading spinner: eight dots in a ring, one lit per frame, with a
        // quiet stop hint. Clicking it (or Esc) abandons the request.
        if let Some(load) = self.browser_loading.as_ref() {
            let spin = self.browser_spinner_rect(content);
            let frame = ((crate::millis().saturating_sub(load.started)) / 90) % 8;
            let cx = spin.x + 8;
            let cy = spin.y + 8;
            let ring = [
                (0isize, -6isize),
                (4, -4),
                (6, 0),
                (4, 4),
                (0, 6),
                (-4, 4),
                (-6, 0),
                (-4, -4),
            ];
            for (index, (dx, dy)) in ring.iter().enumerate() {
                let color = if index as u64 == frame {
                    FIREFOX_ORANGE
                } else {
                    Rgb(198, 208, 220)
                };
                self.fill_rect(buf, cx + dx, cy + dy, 2, 2, color);
            }
            self.draw_text(buf, spin.x - 24, spin.y + 6, 1, "esc", Rgb(150, 162, 178));
        }
        self.fill_rect(
            buf,
            content.x,
            content.y + 34,
            content.w,
            2,
            FIREFOX_ORANGE,
        );

        let find_bar = self.browser_page.as_ref().and_then(|_| {
            self.browser_find.as_ref().map(|find| {
                (
                    find.query.clone(),
                    find.matches.len(),
                    find.current,
                )
            })
        });
        let find_h = if find_bar.is_some() { 28 } else { 0 };
        let top = content.y + 44 + find_h;
        let bottom = content.y + content.h as isize - 10;

        let Some(page) = self.browser_page.as_ref() else {
            self.draw_text(buf, content.x + 24, top + 8, 3, "firefox", FIREFOX_ORANGE);
            self.fill_rect(
                buf,
                content.x + 24,
                top + 40,
                content.w.saturating_sub(48),
                1,
                SEPARATOR,
            );
            self.draw_text(
                buf,
                content.x + 24,
                top + 54,
                2,
                "default browser for rust os.",
                TEXT_DARK,
            );
            self.draw_text(
                buf,
                content.x + 24,
                top + 78,
                2,
                "open files from the file manager",
                TEXT_DARK,
            );
            self.draw_text(
                buf,
                content.x + 24,
                top + 102,
                2,
                "or type: firefox <url>",
                TEXT_MUTED,
            );
            return;
        };

        // CSS body background paints the document area under the toolbar.
        if let Some(background) = page.background {
            let background = Rgb(background.0, background.1, background.2);
            self.fill_rect(
                buf,
                content.x,
                content.y + 36,
                content.w,
                content.h.saturating_sub(36),
                background,
            );
        }

        if let Some((query, count, current)) = find_bar.as_ref() {
            let bar = Rect {
                x: content.x + 8,
                y: content.y + 38,
                w: content.w.saturating_sub(16),
                h: 24,
            };
            self.fill_rect(buf, bar.x, bar.y, bar.w, bar.h, Rgb(255, 249, 214));
            self.draw_rect_outline(buf, bar.x, bar.y, bar.w, bar.h, WIN_BORDER);
            let prompt = if query.is_empty() {
                String::from("find: type to search")
            } else {
                format!("find: {}", query)
            };
            let chars = (bar.w.saturating_sub(110) / 6).max(4);
            self.draw_text(
                buf,
                bar.x + 6,
                bar.y + 8,
                1,
                &clip_text(&prompt, chars),
                TEXT_DARK,
            );
            let status = if query.is_empty() {
                String::new()
            } else if *count == 0 {
                String::from("no matches")
            } else {
                format!("{}/{}", *current + 1, count)
            };
            if !status.is_empty() {
                let width = status.chars().count() * 6;
                self.draw_text(
                    buf,
                    bar.x + bar.w as isize - width as isize - 6,
                    bar.y + 8,
                    1,
                    &status,
                    TEXT_MUTED,
                );
            }
        }

        let title_room = content.w.saturating_sub(48);
        let title_end = text::fit(&page.title, 15, text::Face::Bold, title_room);
        self.draw_rich_text(
            buf,
            content.x + 24,
            top + 2,
            15,
            text::Face::Bold,
            &page.title[..title_end],
            FIREFOX_ORANGE,
        );        self.fill_rect(
            buf,
            content.x + 24,
            top + 28,
            content.w.saturating_sub(48),
            1,
            SEPARATOR,
        );

        let mut y = top + 38;
        let mut line_index = 0usize;
        let mut total_lines = 0usize;
        let current_match = self
            .browser_find
            .as_ref()
            .and_then(|find| find.matches.get(find.current))
            .copied();

        // The link list is rebuilt on every full paint of the content area;
        // a partial repaint (window move) keeps the previous one.
        let mut links = self.browser_links.borrow_mut();
        let mut field_rects = self.browser_fields.borrow_mut();
        let clip = self.clip;
        if clip.x <= content.x
            && clip.y <= content.y
            && clip.x + clip.w as isize >= content.x + content.w as isize
            && clip.y + clip.h as isize >= content.y + content.h as isize
        {
            links.clear();
            field_rects.clear();
        }

        for (block_index, block) in page.blocks.iter().enumerate() {
            y += block.margin_top as isize;
            total_lines = line_index;

            // Images are their own flow item: no text wrapping inside.
            if block.style == browser::Style::Image {
                let mut advance = 42isize;
                if let Some(image) = block.image.as_ref() {
                    if !image.failed {
                        let (draw_w, draw_h) =
                            image_fit(image.width, image.height, content.w.saturating_sub(48), 240);
                        advance = draw_h as isize + 8;
                        if line_index >= self.browser_scroll
                            && draw_h > 0
                            && y + draw_h as isize <= bottom
                        {
                            let x0 = content.x + 24;
                            for dy in 0..draw_h {
                                let sy = dy * image.height / draw_h;
                                for dx in 0..draw_w {
                                    let sx = dx * image.width / draw_w;
                                    if let Some(&(r, g, b)) =
                                        image.pixels.get(sy * image.width + sx)
                                    {
                                        self.put_pixel(
                                            buf,
                                            (x0 as usize) + dx,
                                            (y as usize) + dy,
                                            Rgb(r, g, b),
                                        );
                                    }
                                }
                            }
                        }
                    } else if line_index >= self.browser_scroll && y + 34 <= bottom {
                        // Unsupported format: a bordered placeholder with alt text.
                        let box_w = content.w.saturating_sub(48).min(260);
                        self.fill_rect(buf, content.x + 24, y, box_w, 34, Rgb(238, 241, 246));
                        self.draw_rect_outline(
                            buf,
                            content.x + 24,
                            y,
                            box_w,
                            34,
                            WIN_BORDER,
                        );
                        let label = if image.alt.is_empty() {
                            String::from("[image]")
                        } else {
                            format!("[image] {}", image.alt)
                        };
                        let room = box_w.saturating_sub(16);
                        let end = text::fit(&label, 13, text::Face::Regular, room);
                        self.draw_rich_text(
                            buf,
                            content.x + 32,
                            y + 8,
                            13,
                            text::Face::Regular,
                            &label[..end],
                            TEXT_MUTED,
                        );
                    }
                }
                y += advance;
                line_index += self.browser_block_lines(block, content);
                total_lines = line_index;
                continue;
            }

            // Form controls: text boxes, textareas, checkboxes and buttons.
            if block.style == browser::Style::Field {
                let Some(field) = block.field.as_ref() else {
                    continue;
                };
                let focused = self.browser_focus == Some(block_index);
                let box_h = match field.kind {
                    browser::FieldKind::Textarea => 54usize,
                    browser::FieldKind::Checkbox => 18,
                    _ => 24,
                };
                let box_w = match field.kind {
                    browser::FieldKind::Submit => {
                        (text::width(&field.label, 15, text::Face::Regular) + 28).clamp(56, 240)
                    }
                    browser::FieldKind::Checkbox => 0,
                    _ => content.w.saturating_sub(48).min(420),
                };
                if line_index >= self.browser_scroll && y + box_h as isize <= bottom {
                    let x = content.x + 24;
                    match field.kind {
                        browser::FieldKind::Checkbox => {
                            let checked = field.checked;
                            self.fill_rect(buf, x, y + 2, 16, 16, Rgb(255, 255, 255));
                            self.draw_rect_outline(buf, x, y + 2, 16, 16, WIN_BORDER);
                            if checked {
                                // Two thick strokes: a tick that reads cleanly at
                                // 16px, drawn inside the box.
                                let top = y + 2;
                                for i in 0..4isize {
                                    self.fill_rect(buf, x + 5 + i, top + 6 + i, 2, 2, ACCENT);
                                }
                                for i in 0..6isize {
                                    self.fill_rect(buf, x + 8 + i, top + 9 - i, 2, 2, ACCENT);
                                }
                            }
                            let room = content.w.saturating_sub(80);
                            let end = text::fit(&field.label, 15, text::Face::Regular, room);
                            self.draw_rich_text(
                                buf,
                                x + 22,
                                y + 3,
                                15,
                                text::Face::Regular,
                                &field.label[..end],
                                TEXT_DARK,
                            );
                            field_rects.push((
                                Rect {
                                    x,
                                    y,
                                    w: content.w.saturating_sub(48),
                                    h: box_h,
                                },
                                block_index,
                            ));
                        }
                        browser::FieldKind::Submit => {
                            let face = if focused {
                                Rgb(198, 218, 240)
                            } else {
                                Rgb(214, 223, 233)
                            };
                            self.fill_rect(buf, x, y, box_w, box_h, face);
                            self.draw_rect_outline(buf, x, y, box_w, box_h, WIN_BORDER);
                            self.draw_rich_text(
                                buf,
                                x + 12,
                                y + 4,
                                15,
                                text::Face::Regular,
                                &field.label,
                                TEXT_DARK,
                            );
                            field_rects.push((
                                Rect {
                                    x,
                                    y,
                                    w: box_w,
                                    h: box_h,
                                },
                                block_index,
                            ));
                        }
                        _ => {
                            self.fill_rect(buf, x, y, box_w, box_h, Rgb(255, 255, 255));
                            self.draw_rect_outline(buf, x, y, box_w, box_h, WIN_BORDER);
                            let text = if field.kind == browser::FieldKind::Password {
                                "*".repeat(field.value.chars().count())
                            } else if field.value.is_empty() {
                                String::new()
                            } else {
                                field.value.clone()
                            };
                            let shown = if text.is_empty() && !focused {
                                field.label.clone()
                            } else {
                                text
                            };
                            let color = if shown == field.label && field.value.is_empty() {
                                TEXT_MUTED
                            } else {
                                TEXT_DARK
                            };
                            let room = box_w.saturating_sub(14);
                            if field.kind == browser::FieldKind::Textarea {
                                for (row, line) in shown
                                    .split('\n')
                                    .take(3)
                                    .enumerate()
                                {
                                    let end = text::fit(line, 15, text::Face::Regular, room);
                                    self.draw_rich_text(
                                        buf,
                                        x + 8,
                                        y + 5 + (row * 16) as isize,
                                        15,
                                        text::Face::Regular,
                                        &line[..end],
                                        color,
                                    );
                                }
                            } else {
                                let end = text::fit(&shown, 15, text::Face::Regular, room);
                                self.draw_rich_text(
                                    buf,
                                    x + 8,
                                    y + 3,
                                    15,
                                    text::Face::Regular,
                                    &shown[..end],
                                    color,
                                );
                            }
                            if focused {
                                // Caret after the value (or at the start).
                                let (line_text, row) = if field.kind
                                    == browser::FieldKind::Textarea
                                {
                                    let mut lines: Vec<&str> = shown.split('\n').collect();
                                    let last = lines.pop().unwrap_or("");
                                    let row = lines.len().min(2);
                                    (last.to_string(), row)
                                } else {
                                    (shown.clone(), 0)
                                };
                                let end = text::fit(&line_text, 15, text::Face::Regular, room);
                                let caret_x = x
                                    + 8
                                    + text::width(&line_text[..end], 15, text::Face::Regular)
                                        as isize;
                                self.fill_rect(
                                    buf,
                                    caret_x,
                                    y + 4 + (row * 16) as isize,
                                    2,
                                    16,
                                    ACCENT,
                                );
                            }
                            field_rects.push((
                                Rect {
                                    x,
                                    y,
                                    w: box_w,
                                    h: box_h,
                                },
                                block_index,
                            ));
                        }
                    }
                }
                y += box_h as isize + 8;
                line_index += (box_h + 7) / 14;
                total_lines = line_index;
                if y > bottom {
                    return;
                }
                continue;
            }

            // A table row: equal-width cells with grid lines.
            if block.style == browser::Style::Table {
                let columns = block.cells.len().max(1);
                let table_w = content.w.saturating_sub(48);
                let column_w = (table_w / columns).max(1);
                let row_h = 18isize;
                if line_index >= self.browser_scroll && y + row_h <= bottom {
                    let shade = if line_index % 2 == 0 {
                        Rgb(248, 250, 252)
                    } else {
                        Rgb(255, 255, 255)
                    };
                    self.fill_rect(buf, content.x + 24, y, table_w, row_h as usize, shade);
                    for column in 1..columns {
                        self.fill_rect(
                            buf,
                            content.x + 24 + (column * column_w) as isize,
                            y,
                            1,
                            row_h as usize,
                            SEPARATOR,
                        );
                    }
                    self.fill_rect(
                        buf,
                        content.x + 24,
                        y + row_h - 1,
                        table_w,
                        1,
                        SEPARATOR,
                    );
                    for (column, cell) in block.cells.iter().enumerate() {
                        let room = column_w.saturating_sub(10);
                        let end = text::fit(cell, 14, text::Face::Regular, room);
                        self.draw_rich_text(
                            buf,
                            content.x + 24 + (column * column_w) as isize + 5,
                            y + 2,
                            14,
                            text::Face::Regular,
                            &cell[..end],
                            TEXT_DARK,
                        );
                    }
                }
                y += row_h;
                line_index += 1;
                total_lines = line_index;
                continue;
            }

            if block.text.is_empty() {
                continue;
            }
            // Real text: sizes in pixels, bold headings, measured wrapping.
            let default_color = match block.style {
                browser::Style::Heading => PAGE_LINK,
                browser::Style::Subheading => ACCENT,
                browser::Style::Link => PAGE_LINK,
                browser::Style::Code => TEXT_MUTED,
                browser::Style::Rule => SEPARATOR,
                _ => TEXT_DARK,
            };
            let (px, face) = Self::browser_block_text_style(block);
            let color = block
                .color
                .map(|c| Rgb(c.0, c.1, c.2))
                .unwrap_or(default_color);
            let metrics = text::metrics(px, face);
            // A pixel or two of leading keeps paragraphs from running together.
            let line_h = metrics.line_h as isize + 3;
            let border = block.border.unwrap_or((0, (0, 0, 0)));
            let inset = block.padding + border.0;
            let boxed = inset > 0 || block.background.is_some();
            let full_w = content.w.saturating_sub(48);
            let max_px = full_w.saturating_sub(2 * inset).max(40);

            // Background and border are painted first, under the text.
            if boxed && line_index >= self.browser_scroll {
                let lines = text::count_lines(&block.text, px, face, max_px).max(1);
                let box_h = lines * line_h as usize + 2 * inset;
                if y + box_h as isize <= bottom {
                    if let Some(background) = block.background {
                        self.fill_rect(
                            buf,
                            content.x + 24,
                            y,
                            full_w,
                            box_h,
                            Rgb(background.0, background.1, background.2),
                        );
                    }
                    if border.0 > 0 {
                        let border_color = Rgb(border.1 .0, border.1 .1, border.1 .2);
                        for step in 0..border.0 {
                            self.draw_rect_outline(
                                buf,
                                content.x + 24 + step as isize,
                                y + step as isize,
                                full_w.saturating_sub(step * 2),
                                box_h.saturating_sub(step * 2),
                                border_color,
                            );
                        }
                    }
                }
            }

            // The box was painted at the outer edge; text sits inside it.
            if boxed {
                y += inset as isize;
            }
            let text_x = content.x + 24 + inset as isize;

            if !block.spans.is_empty() {
                // Inline runs share one line, each with its own face and colour.
                let mut pen = text_x;
                let mut first_span = true;
                for span in &block.spans {
                    let span_px = span.px.unwrap_or(px);
                    let span_face = if block.style == browser::Style::Code {
                        text::Face::Mono
                    } else if span.bold {
                        text::Face::Bold
                    } else {
                        text::Face::Regular
                    };
                    let span_metrics = text::metrics(span_px, span_face);
                    if !first_span {
                        pen += text::width(" ", span_px, span_face) as isize;
                    }
                    first_span = false;
                    // A link without an explicit CSS colour uses the link blue.
                    let fallback = if span.href.is_some() { PAGE_LINK } else { color };
                    let span_color = span
                        .color
                        .map(|c| Rgb(c.0, c.1, c.2))
                        .unwrap_or(fallback);
                    let mut start = 0usize;
                    while start < span.text.len() {
                        let room = (text_x + full_w as isize - pen).max(span_px as isize) as usize;
                        let (end, next) = text::wrap(&span.text, start, span_px, span_face, room);
                        let run = &span.text[start..end];
                        if line_index >= self.browser_scroll
                            && y + span_metrics.ascent <= bottom - 2
                        {
                            let width = self.draw_rich_text(
                                buf, pen, y, span_px, span_face, run, span_color,
                            );
                            if let Some(href) = span.href.as_ref() {
                                self.fill_rect(
                                    buf,
                                    pen,
                                    y + span_metrics.ascent + 2,
                                    width,
                                    1,
                                    span_color,
                                );
                                links.push((
                                    Rect {
                                        x: pen,
                                        y,
                                        w: width.max(6),
                                        h: span_metrics.line_h + 2,
                                    },
                                    href.clone(),
                                ));
                            }
                            pen += width as isize;
                        } else {
                            pen += text::width(run, span_px, span_face) as isize;
                        }
                        start = next;
                        if start < span.text.len() {
                            // Wrapped onto a new line.
                            y += line_h;
                            line_index += 1;
                            pen = text_x;
                            if y > bottom {
                                return;
                            }
                        }
                    }
                }
                line_index += 1;
                y += line_h;
                if y > bottom {
                    return;
                }
            } else {
                let mut start = 0usize;
                let mut char_base = 0usize;

                while start < block.text.len() {
                    let (end, next) = text::wrap(&block.text, start, px, face, max_px);
                    let line_text = &block.text[start..end];
                    let line_chars = line_text.chars().count();
                    if line_index >= self.browser_scroll {
                        // Paint the current find hit behind its line before the
                        // glyphs go on top of it.
                        if let Some(hit) = current_match {
                            if hit.block == block_index
                                && hit.start >= char_base
                                && hit.start < char_base + line_chars
                            {
                                let column = hit.start - char_base;
                                let width_chars = hit.len.min(line_chars - column);
                                let prefix = &line_text[..byte_index(line_text, column)];
                                let marked = &line_text[byte_index(line_text, column)
                                    ..byte_index(line_text, column + width_chars)];
                                let left = text::width(prefix, px, face);
                                let hit_w = text::width(marked, px, face).max(4);
                                self.fill_rect(
                                    buf,
                                    text_x + left as isize,
                                    y + 1,
                                    hit_w,
                                    (line_h - 2) as usize,
                                    Rgb(255, 226, 128),
                                );
                            }
                        }
                        if block.style == browser::Style::Rule {
                            self.fill_rect(
                                buf,
                                content.x + 24,
                                y + line_h / 2,
                                full_w,
                                1,
                                SEPARATOR,
                            );
                        } else if y + metrics.ascent <= bottom - 2 {
                            let width =
                                self.draw_rich_text(buf, text_x, y, px, face, line_text, color);
                            if block.style == browser::Style::Link {
                                self.fill_rect(
                                    buf,
                                    text_x,
                                    y + metrics.ascent + 2,
                                    width,
                                    1,
                                    color,
                                );
                                if let Some(href) = block.href.as_ref() {
                                    links.push((
                                        Rect {
                                            x: text_x,
                                            y,
                                            w: width.max(6),
                                            h: metrics.line_h + 2,
                                        },
                                        href.clone(),
                                    ));
                                }
                            }
                        }
                        y += line_h;
                        if y > bottom {
                            return;
                        }
                    }
                    line_index += 1;
                    char_base = block.text[..next].chars().count();
                    start = next;
                }
            }
            if boxed {
                y += inset as isize;
            }
            if line_index >= self.browser_scroll {
                y += 4;
            }
            total_lines = line_index;
        }

        if total_lines == 0 {
            self.draw_text(buf, content.x + 24, y, 1, "(empty page)", TEXT_MUTED);
        }
    }

    /// Address-bar notice, plus the history and bookmark dropdown.
    pub(super) fn draw_browser_panel(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        let address = self.browser_address_rect(content);
        if !self.browser_notice.is_empty() {
            let room = address.w.saturating_sub(24) / 6;
            let text = clip_text(&self.browser_notice, room);
            let width = text.chars().count() * 6;
            if width > 0 {
                self.draw_text(
                    buf,
                    address.x + address.w as isize - width as isize - 6,
                    address.y + 7,
                    1,
                    &text,
                    FIREFOX_ORANGE,
                );
            }
        }

        if !self.browser_panel {
            self.browser_panel_rows.borrow_mut().clear();
            return;
        }
        let entries = self.browser_panel_entries();
        let area = self.browser_panel_rect();
        let bottom = content.y as usize + content.h;
        let area = Rect {
            x: area.x,
            y: area.y,
            w: area.w,
            h: area.h.min(bottom.saturating_sub(area.y as usize)),
        };
        self.fill_rect(buf, area.x, area.y, area.w, area.h, Rgb(255, 255, 255));
        self.draw_rect_outline(buf, area.x, area.y, area.w, area.h, WIN_BORDER);

        let mut rows = self.browser_panel_rows.borrow_mut();
        rows.clear();
        let chars = (area.w.saturating_sub(12) / 6).max(4);
        let mut y = area.y + 4;
        for (url, label) in entries {
            if (y as usize) + 18 > area.y as usize + area.h {
                break;
            }
            let is_bookmark = label.starts_with('*');
            self.draw_text(
                buf,
                area.x + 6,
                y + 5,
                1,
                &clip_text(&label, chars),
                if is_bookmark { FIREFOX_ORANGE } else { TEXT_DARK },
            );
            rows.push((
                Rect {
                    x: area.x + 2,
                    y,
                    w: area.w.saturating_sub(4),
                    h: 18,
                },
                url,
            ));
            y += 18;
        }
    }
}

/// Byte offset of the `index`-th character, clamped to the end of the string.
fn byte_index(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map(|(offset, _)| offset)
        .unwrap_or(text.len())
}

impl Desktop {
    /// Size and face for a block's text: the single source of truth for the
    /// renderer, the scroll math and the find jump.
    pub(super) fn browser_block_text_style(block: &browser::Block) -> (usize, text::Face) {
        let (default_px, default_bold, default_face) = match block.style {
            browser::Style::Heading => (30usize, true, text::Face::Bold),
            browser::Style::Subheading => (22, true, text::Face::Bold),
            browser::Style::Code => (14, false, text::Face::Mono),
            browser::Style::Rule => (14, false, text::Face::Regular),
            _ => (15, false, text::Face::Regular),
        };
        let px = block.px.unwrap_or(default_px);
        let face = if block.style == browser::Style::Code {
            text::Face::Mono
        } else if block.bold || default_bold {
            text::Face::Bold
        } else {
            default_face
        };
        (px, face)
    }

    /// Usable text width inside a block's box.
    pub(super) fn browser_block_max_px(block: &browser::Block, content: Rect) -> usize {
        let inset = block.padding as usize + block.border.map_or(0, |border| border.0);
        content.w.saturating_sub(48).saturating_sub(2 * inset).max(40)
    }

    /// Wrapped line count, measured with the same font the page is drawn with.
    pub(super) fn browser_block_wrapped_lines(
        &self,
        block: &browser::Block,
        content: Rect,
    ) -> usize {
        let (px, face) = Self::browser_block_text_style(block);
        let max_px = Self::browser_block_max_px(block, content);
        text::count_lines(&block.text, px, face, max_px)
    }

    /// Lines a wrapped block takes before character `chars` (for find jumps).
    pub(super) fn browser_block_lines_before(
        &self,
        block: &browser::Block,
        content: Rect,
        chars: usize,
    ) -> usize {
        let (px, face) = Self::browser_block_text_style(block);
        let max_px = Self::browser_block_max_px(block, content);
        let mut lines = 0usize;
        let mut start = 0usize;
        let mut seen = 0usize;
        while start < block.text.len() && seen < chars {
            let (end, next) = text::wrap(&block.text, start, px, face, max_px);
            seen += block.text[start..end].chars().count();
            lines += 1;
            if next <= start {
                break;
            }
            start = next;
        }
        lines
    }
}
