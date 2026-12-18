//! Browser behaviour: navigation, links, forms, find (Ctrl+F), the
//! history/bookmark panel (Ctrl+B, Ctrl+D) and saving pages (Ctrl+S).
//!
//! Split out of `desktop.rs`; a child module may touch the window state.

use super::*;
use crate::browser;
use crate::font::latin2_char;
use crate::util::find_all;

impl Desktop {
    /// Load `target` in the browser window, keeping a back history.
    ///
    /// The fetch itself does not happen here: the request is queued and the
    /// main loop performs it, so the desktop is not borrowed while the network
    /// blocks and the UI pump can keep painting.
    pub(super) fn browser_navigate(&mut self, target: &str, record: bool) {
        self.browser_navigate_from(target, record, LoadOrigin::Browse);
    }

    pub(super) fn browser_navigate_from(&mut self, target: &str, record: bool, origin: LoadOrigin) {
        let trimmed = target.trim();
        let target = if trimmed.is_empty() {
            String::from(browser::START_PAGE)
        } else {
            browser::resolve_input(trimmed)
        };
        if record {
            self.browser_forward.clear();
        }
        self.browser_edit = None;
        self.browser_edit_select = false;
        self.browser_find = None;
        // A fetch already in flight is abandoned: the new page wins, and the
        // stale result is ignored by `finish_browser_request`.
        if self.browser_loading.is_some() {
            net::request_abort();
        }
        self.browser_loading = Some(BrowserLoad {
            url: target.clone(),
            started: crate::millis(),
            esc: keyboard::escape_presses(),
        });
        self.browser_notice.clear();
        self.browser_spin = 0;
        self.browser_request = Some(BrowserRequest {
            target: target.clone(),
            origin,
            record,
        });
        self.windows[WIN_BROWSER].installed = true;
        self.windows[WIN_BROWSER].open = true;
        self.bring_to_front(WIN_BROWSER);
        self.damage_window_state();
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        crate::serial_println!("BROWSER: loading {}", target);
    }

    /// Hand the queued request to the main loop.
    pub fn take_browser_request(&mut self) -> Option<BrowserRequest> {
        self.browser_request.take()
    }

    /// Push the page on screen onto the back stack (newest last).
    fn browser_record_history(&mut self) {
        if let Some(page) = self.browser_page.as_ref() {
            let url = page.url.clone();
            if self.browser_history.len() >= 24 {
                self.browser_history.remove(0);
            }
            self.browser_history.push(url);
        }
    }

    /// Install the fetched page (or its error page) and report to the caller.
    pub fn finish_browser_request(
        &mut self,
        request: BrowserRequest,
        result: Result<browser::Page, String>,
    ) {
        // The abort flag only belongs to the fetch that just ended: a later
        // pacman download or page load must start clean.
        net::clear_abort();
        // Ctrl+L while a page is loading queues a new request and replaces the
        // spinner. The old fetch then finishes late; its result must not hide
        // the new spinner or overwrite the newer page.
        let still_current = self
            .browser_loading
            .as_ref()
            .map(|load| load.url == request.target)
            .unwrap_or(false);
        if still_current {
            self.browser_loading = None;
        }
        match result {
            Ok(page) => {
                let title = page.title.clone();
                if request.record {
                    self.browser_record_history();
                }
                self.show_page(page);
                // The log lines keep the older suites working: they grep for
                // "followed <url>" and "opened <title>".
                crate::serial_println!("BROWSER: followed {}", request.target);
                crate::serial_println!("BROWSER: opened {}", title);
                match request.origin {
                    LoadOrigin::Terminal => self.term_push_parts(&["firefox: ", &title]),
                    LoadOrigin::FileManager(name) => {
                        self.fm_message = format!("opened {}", name);
                    }
                    _ => {}
                }
            }
            Err(error) if error == "HTTP: STOPPED" => {
                crate::serial_println!("BROWSER: stopped {}", request.target);
                if still_current {
                    self.browser_notice = String::from("stopped loading");
                }
            }
            Err(error) => {
                crate::serial_println!("BROWSER: failed {} ({})", request.target, error);
                if still_current {
                    // The error page is a page too: back must lead out of it.
                    if request.record {
                        self.browser_record_history();
                    }
                    let page = browser::error_page(&request.target, &error);
                    self.show_page(page);
                    if let LoadOrigin::Terminal = request.origin {
                        self.term_push_parts(&["firefox: ", &error]);
                    }
                }
            }
        }
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
    }

    /// Go back to the previous page; false when there is none.
    pub(super) fn browser_back(&mut self) -> bool {
        if self.browser_loading.is_some() {
            net::request_abort();
            return true;
        }
        let Some(previous) = self.browser_history.pop() else {
            return false;
        };
        if let Some(page) = self.browser_page.as_ref() {
            if self.browser_forward.len() >= 24 {
                self.browser_forward.remove(0);
            }
            self.browser_forward.push(page.url.clone());
        }
        let target = strip_scheme(&previous);
        self.browser_navigate_from(&target, false, LoadOrigin::History);
        true
    }

    /// Go forward again after a back step.
    pub(super) fn browser_forward(&mut self) -> bool {
        let Some(next) = self.browser_forward.pop() else {
            return false;
        };
        if let Some(page) = self.browser_page.as_ref() {
            if self.browser_history.len() >= 24 {
                self.browser_history.remove(0);
            }
            self.browser_history.push(page.url.clone());
        }
        let target = strip_scheme(&next);
        self.browser_navigate_from(&target, false, LoadOrigin::History);
        true
    }

    /// Reload the current page.
    pub(super) fn browser_reload(&mut self) {
        let target = match self.browser_page.as_ref() {
            Some(page) => strip_scheme(&page.url),
            None => String::from("/usr/share/firefox/start.html"),
        };
        self.browser_navigate_from(&target, false, LoadOrigin::Browse);
    }

    /// Start editing the address bar, with the current URL pre-filled.
    pub(super) fn browser_edit_start(&mut self) {
        let text = match self.browser_page.as_ref() {
            Some(page) => strip_scheme(&page.url),
            None => String::new(),
        };
        self.browser_edit = Some(text);
        self.browser_edit_select = true;
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        crate::serial_println!("BROWSER: address bar focused");
    }

    /// Typing while the address bar is focused. Returns false when the key is
    /// not one the bar uses, so the window can fall back to its own keys.
    pub(super) fn browser_edit_key(&mut self, key: u8) -> bool {
        let select = self.browser_edit_select;
        let Some(buffer) = self.browser_edit.as_mut() else {
            return false;
        };
        match key {
            keyboard::KEY_ENTER => {
                let text = buffer.trim().to_string();
                self.browser_edit = None;
                self.browser_edit_select = false;
                if text.is_empty() {
                    self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                    return true;
                }
                self.browser_navigate(&text, true);
            }
            keyboard::KEY_ESCAPE => {
                self.browser_edit = None;
                self.browser_edit_select = false;
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                crate::serial_println!("BROWSER: address bar cancelled");
            }
            keyboard::KEY_BACKSPACE | keyboard::KEY_CTRL_BACKSPACE => {
                if select {
                    buffer.clear();
                    self.browser_edit_select = false;
                } else if buffer.pop().is_none() {
                    return true;
                }
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
            }
            0x20..=0x7E => {
                if select {
                    buffer.clear();
                    self.browser_edit_select = false;
                }
                buffer.push(key as char);
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
            }
            // Latin-2 accented letters typed on the Hungarian layout.
            byte @ 0xA0..=0xFF => {
                if let Some(ch) = latin2_char(byte) {
                    if select {
                        buffer.clear();
                        self.browser_edit_select = false;
                    }
                    buffer.push(ch);
                    self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                }
            }
            _ => return false,
        }
        true
    }

    /// The link under the pointer, if any.
    /// The form control under the pointer, if any.
    pub(super) fn browser_field_at(&self, mx: usize, my: usize) -> Option<usize> {
        let fields = self.browser_fields.borrow();
        fields
            .iter()
            .find(|(rect, _)| rect.contains(mx, my))
            .map(|(_, index)| *index)
    }

    /// Focus a control; buttons act immediately, checkboxes toggle.
    pub(super) fn browser_field_click(&mut self, index: usize) {
        let kind = self
            .browser_page
            .as_ref()
            .and_then(|page| page.blocks.get(index))
            .and_then(|block| block.field.as_ref())
            .map(|field| field.kind);
        match kind {
            Some(browser::FieldKind::Submit) => self.browser_submit(),
            Some(browser::FieldKind::Checkbox) => {
                if let Some(page) = self.browser_page.as_mut() {
                    if let Some(field) = page
                        .blocks
                        .get_mut(index)
                        .and_then(|block| block.field.as_mut())
                    {
                        field.checked = !field.checked;
                    }
                }
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
            }
            _ => {
                self.browser_focus = Some(index);
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
            }
        }
    }

    /// Send the form values as a GET query.
    pub(super) fn browser_submit(&mut self) {
        let Some(page) = self.browser_page.as_ref() else {
            return;
        };
        let action = page
            .action
            .clone()
            .unwrap_or_else(|| page.url.clone());
        let mut query = String::new();
        let mut count = 0usize;
        for block in &page.blocks {
            let Some(field) = block.field.as_ref() else {
                continue;
            };
            match field.kind {
                browser::FieldKind::Submit => continue,
                browser::FieldKind::Checkbox if !field.checked => continue,
                _ => {}
            }
            if field.name.is_empty() {
                continue;
            }
            if !query.is_empty() {
                query.push('&');
            }
            url_encode(&field.name, &mut query);
            query.push('=');
            let value = if field.kind == browser::FieldKind::Checkbox
                && field.value.is_empty()
            {
                String::from("on")
            } else {
                field.value.clone()
            };
            url_encode(&value, &mut query);
            count += 1;
        }
        let full = if query.is_empty() {
            action.clone()
        } else if action.contains('?') {
            format!("{}{}{}", action, if action.ends_with('?') { "" } else { "&" }, query)
        } else {
            format!("{}?{}", action, query)
        };
        crate::serial_println!("BROWSER: submit {} ({} fields)", full, count);
        // The VFS has no query string, so local pages load without one.
        let target = if action.starts_with("file://") || action.starts_with('/') {
            action
        } else {
            full
        };
        self.browser_focus = None;
        self.browser_navigate(&target, true);
    }

    /// Typing inside a focused control.
    pub(super) fn browser_field_key(&mut self, index: usize, key: u8) -> bool {
        let Some(page) = self.browser_page.as_mut() else {
            return false;
        };
        let Some(field) = page
            .blocks
            .get_mut(index)
            .and_then(|block| block.field.as_mut())
        else {
            return false;
        };
        if field.kind == browser::FieldKind::Submit {
            return false;
        }
        match key {
            keyboard::KEY_ENTER => {
                if field.kind == browser::FieldKind::Textarea {
                    if field.value.chars().count() < 120 {
                        field.value.push('\n');
                    }
                    self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                    return true;
                }
                let text_len = field.value.chars().count();
                let _ = text_len;
                // Enter walks the form: the button is the last stop.
                self.browser_focus_next(index, false);
                return true;
            }
            keyboard::KEY_TAB => {
                self.browser_focus_next(index, false);
                return true;
            }
            keyboard::KEY_ESCAPE => {
                self.browser_focus = None;
                return true;
            }
            keyboard::KEY_BACKSPACE => {
                field.value.pop();
            }
            keyboard::KEY_DELETE => {
                field.value.clear();
            }
            byte if (0x20..0x7F).contains(&byte) => {
                if field.value.chars().count() < 120 {
                    field.value.push(byte as char);
                }
            }
            // Latin-2 accented letters arrive as their Hungarian code points.
            byte @ 0xA0..=0xFF => {
                if let Some(ch) = latin2_char(byte) {
                    if field.value.chars().count() < 120 {
                        field.value.push(ch);
                    }
                }
            }
            _ => return false,
        }
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        true
    }

    /// Tab moves forward to the next control, shift+tab could go back.
    pub(super) fn browser_focus_next(&mut self, from: usize, backwards: bool) {
        let Some(page) = self.browser_page.as_ref() else {
            return;
        };
        let len = page.blocks.len();
        let mut step = 0usize;
        while step < len {
            step += 1;
            let next = if backwards {
                (from + len - step) % len
            } else {
                (from + step) % len
            };
            let usable = page
                .blocks
                .get(next)
                .and_then(|block| block.field.as_ref())
                .is_some();
            if usable {
                self.browser_focus = Some(next);
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                return;
            }
        }
    }

    pub(super) fn browser_link_at(&self, mx: usize, my: usize) -> Option<String> {
        let links = self.browser_links.borrow();
        links
            .iter()
            .find(|(rect, _)| rect.contains(mx, my))
            .map(|(_, href)| href.clone())
    }

    pub(super) fn show_page(&mut self, page: browser::Page) {
        self.browser_page = Some(page);
        self.browser_scroll = 0;
        self.browser_find = None;
        self.browser_panel = false;
        self.browser_notice.clear();
        self.browser_links.borrow_mut().clear();
        self.windows[WIN_BROWSER].installed = true;
        self.windows[WIN_BROWSER].open = true;
        self.bring_to_front(WIN_BROWSER);
        self.damage_window_state();
    }

    /// Lines a block occupies in the page flow; also used for scrolling.
    pub(super) fn browser_block_lines(&self, block: &browser::Block, content: Rect) -> usize {
        match block.style {
            browser::Style::Table => 1,
            browser::Style::Field => match block.field.as_ref().map(|field| field.kind) {
                Some(browser::FieldKind::Textarea) => 5,
                Some(browser::FieldKind::Checkbox) => 2,
                _ => 3,
            },
            browser::Style::Image => match block.image.as_ref() {
                Some(image) if !image.failed => {
                    let (_, height) =
                        image_fit(image.width, image.height, content.w.saturating_sub(48), 240);
                    (height + 8 + 13) / 14
                }
                _ => 3,
            },
            _ => self.browser_block_wrapped_lines(block, content),
        }
    }

    pub(super) fn browser_max_scroll(&self) -> usize {
        let Some(page) = self.browser_page.as_ref() else {
            return 0;
        };
        let content = self.content_rect(self.windows[WIN_BROWSER]);
        let total: usize = page
            .blocks
            .iter()
            .map(|block| self.browser_block_lines(block, content))
            .sum();
        let bar = if self.browser_find.is_some() { 28 } else { 0 };
        let visible = (content.h.saturating_sub(110 + bar) / 12).max(1);
        total.saturating_sub(visible)
    }

    /// Recompute the hits for the current query and jump to the first one.
    pub(super) fn browser_find_refresh(&mut self) {
        let Some(query) = self.browser_find.as_ref().map(|find| find.query.clone()) else {
            return;
        };
        let mut matches = Vec::new();
        if !query.is_empty() {
            if let Some(page) = self.browser_page.as_ref() {
                for (index, block) in page.blocks.iter().enumerate() {
                    if matches!(
                        block.style,
                        browser::Style::Field | browser::Style::Image | browser::Style::Rule
                    ) {
                        continue;
                    }
                    for (start, len) in find_all(&block.text, &query) {
                        matches.push(BrowserMatch { block: index, start, len });
                    }
                }
            }
        }
        crate::serial_println!("BROWSER: find {} {} matches", query, matches.len());
        if let Some(find) = self.browser_find.as_mut() {
            find.matches = matches;
            find.current = 0;
        }
        self.browser_find_scroll_to_current();
    }

    /// Scroll so the current hit is visible under the find bar.
    pub(super) fn browser_find_scroll_to_current(&mut self) {
        let Some(target) = self
            .browser_find
            .as_ref()
            .and_then(|find| find.matches.get(find.current).copied())
        else {
            return;
        };
        let Some(page) = self.browser_page.as_ref() else {
            return;
        };
        let content = self.content_rect(self.windows[WIN_BROWSER]);
        let mut line = 0usize;
        for (index, block) in page.blocks.iter().enumerate() {
            if index == target.block {
                line += self.browser_block_lines_before(block, content, target.start);
                break;
            }
            line += self.browser_block_lines(block, content);
        }
        self.browser_scroll = line.saturating_sub(2).min(self.browser_max_scroll());
    }

    pub(super) fn browser_find_step(&mut self, delta: isize) -> bool {
        let Some(len) = self.browser_find.as_ref().map(|find| find.matches.len()) else {
            return false;
        };
        if len == 0 {
            return false;
        }
        if let Some(find) = self.browser_find.as_mut() {
            find.current = (find.current as isize + delta).rem_euclid(len as isize) as usize;
        }
        self.browser_find_scroll_to_current();
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        true
    }

    /// Keys while the find bar is open. Returns false for unhandled keys.
    pub(super) fn browser_find_key(&mut self, key: u8) -> bool {
        match key {
            keyboard::KEY_CTRL_F | keyboard::KEY_ESCAPE => {
                self.browser_find = None;
            }
            keyboard::KEY_ENTER | keyboard::KEY_DOWN => {
                return self.browser_find_step(1);
            }
            keyboard::KEY_UP => {
                return self.browser_find_step(-1);
            }
            keyboard::KEY_BACKSPACE => {
                if let Some(find) = self.browser_find.as_mut() {
                    find.query.pop();
                }
                self.browser_find_refresh();
            }
            keyboard::KEY_DELETE => {
                if let Some(find) = self.browser_find.as_mut() {
                    find.query.clear();
                }
                self.browser_find_refresh();
            }
            byte if (0x20..0x7F).contains(&byte) || byte >= 0xA0 => {
                if let Some(find) = self.browser_find.as_mut() {
                    if find.query.chars().count() < 40 {
                        find.query.push(byte as char);
                    }
                }
                self.browser_find_refresh();
            }
            _ => return false,
        }
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        true
    }

    /// One line of the browser's history/bookmark panel.
    pub(super) fn browser_panel_entries(&self) -> Vec<(String, String)> {
        fn short(url: &str) -> String {
            let path = url.strip_prefix("file://").unwrap_or(url);
            let name = path.rsplit('/').next().unwrap_or(path);
            if name.is_empty() {
                String::from(path)
            } else {
                String::from(name)
            }
        }
        let mut entries = Vec::new();
        for url in self.browser_bookmarks.iter().rev() {
            entries.push((url.clone(), format!("* {}", short(url))));
        }
        for url in self.browser_history.iter().rev() {
            entries.push((url.clone(), format!("  {}", short(url))));
        }
        entries.truncate(10);
        entries
    }

    pub(super) fn browser_panel_toggle(&mut self) {
        self.browser_panel = !self.browser_panel;
        if self.browser_panel {
            crate::serial_println!(
                "BROWSER: panel {} entries",
                self.browser_panel_entries().len()
            );
        }
    }

    /// Bookmark the current page.
    pub(super) fn browser_bookmark_add(&mut self) {
        let Some(raw) = self.browser_page.as_ref().map(|page| page.url.clone()) else {
            return;
        };
        // Store plain paths so the panel rows navigate the same way links do.
        let url = raw.strip_prefix("file://").unwrap_or(raw.as_str()).to_string();
        if !self.browser_bookmarks.iter().any(|item| *item == url) {
            if self.browser_bookmarks.len() >= 12 {
                self.browser_bookmarks.remove(0);
            }
            self.browser_bookmarks.push(url.clone());
            self.browser_notice = String::from("bookmark added");
        } else {
            self.browser_notice = String::from("already bookmarked");
        }
        crate::serial_println!(
            "BROWSER: bookmark {} ({})",
            url,
            self.browser_bookmarks.len()
        );
    }

    /// Save the loaded document next to its source (or the page text for
    /// remote pages) so it can be opened again from the file manager.
    pub(super) fn browser_save_page(&mut self) {
        let Some(page) = self.browser_page.as_ref() else {
            return;
        };
        let url = page.url.clone();
        let source = url.strip_prefix("file://").unwrap_or(url.as_str()).to_string();
        let data = if source.starts_with('/') {
            vfs::read_file(&source).ok()
        } else {
            None
        };
        let (data, extension) = match data {
            Some(bytes) => (bytes, ".html"),
            None => {
                // Remote or generated page: keep the readable text.
                let mut text = String::new();
                text.push_str(&page.title);
                text.push_str("\n\n");
                for block in &page.blocks {
                    if !block.text.trim().is_empty() {
                        text.push_str(&block.text);
                        text.push_str("\n\n");
                    }
                }
                (text.into_bytes(), ".txt")
            }
        };
        let (dir, stem) = match source.rfind('/') {
            Some(index) => {
                let name = &source[index + 1..];
                let stem = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name);
                (&source[..index], stem)
            }
            None => ("/home/user", "page"),
        };
        if stem.is_empty() {
            self.browser_notice = String::from("nothing to save");
            return;
        }
        let target = format!("{}/{}.saved{}", dir, stem, extension);
        match vfs::write_file(&target, &data) {
            Ok(()) => {
                self.browser_notice = format!("saved to {}", target);
                crate::serial_println!("BROWSER: saved {} bytes to {}", data.len(), target);
            }
            Err(error) => {
                self.browser_notice = String::from(error.message());
                crate::serial_println!("BROWSER: save failed {} {}", target, error.message());
            }
        }
    }

    /// Click inside the open panel; true when the click was consumed.
    pub(super) fn browser_panel_click(&mut self, mx: usize, my: usize) -> bool {
        if !self.browser_panel {
            return false;
        }
        let hit = self
            .browser_panel_rows
            .borrow()
            .iter()
            .find(|(rect, _)| rect.contains(mx, my))
            .map(|(_, url)| url.clone());
        if let Some(url) = hit {
            self.browser_navigate(&url, true);
            return true;
        }
        if self.browser_panel_rect().contains(mx, my) {
            return true;
        }
        self.browser_panel = false;
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        true
    }

    pub(super) fn browser_panel_rect(&self) -> Rect {
        let content = self.content_rect(self.windows[WIN_BROWSER]);
        let rows = self.browser_panel_entries().len().max(1);
        Rect {
            x: content.x + 16,
            y: content.y + 42,
            w: content.w.saturating_sub(32).min(360),
            h: (rows * 18 + 8) as usize,
        }
    }

    pub(super) fn browser_key(&mut self, key: u8) -> bool {
        // The address bar owns the keyboard while it is being edited.
        if self.browser_edit.is_some() && self.browser_edit_key(key) {
            return true;
        }
        if self.browser_find.is_some() && self.browser_find_key(key) {
            return true;
        }
        match key {
            keyboard::KEY_CTRL_L => {
                self.browser_edit_start();
                return true;
            }
            keyboard::KEY_CTRL_R => {
                self.browser_reload();
                return true;
            }
            keyboard::KEY_ESCAPE if self.browser_loading.is_some() => {
                net::request_abort();
                crate::serial_println!("BROWSER: stop requested");
                return true;
            }
            keyboard::KEY_CTRL_B => {
                self.browser_panel_toggle();
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                return true;
            }
            keyboard::KEY_CTRL_D => {
                self.browser_bookmark_add();
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                return true;
            }
            keyboard::KEY_CTRL_S => {
                self.browser_save_page();
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                return true;
            }
            keyboard::KEY_ESCAPE if self.browser_panel => {
                self.browser_panel = false;
                self.damage(self.content_rect(self.windows[WIN_BROWSER]));
                return true;
            }
            _ => {}
        }
        if key == keyboard::KEY_CTRL_F && self.browser_page.is_some() {
            self.browser_find = Some(BrowserFind::default());
            self.damage(self.content_rect(self.windows[WIN_BROWSER]));
            return true;
        }
        if let Some(index) = self.browser_focus {
            if self.browser_field_key(index, key) {
                return true;
            }
        }
        match key {
            keyboard::KEY_BACKSPACE => {
                if !self.browser_back() {
                    return false;
                }
            }
            keyboard::KEY_UP => self.browser_scroll = self.browser_scroll.saturating_sub(3),
            keyboard::KEY_DOWN => {
                let max = self.browser_max_scroll();
                self.browser_scroll = (self.browser_scroll + 3).min(max);
            }
            _ => return false,
        }
        self.damage(self.content_rect(self.windows[WIN_BROWSER]));
        true
    }
}

/// Drop the `file://` prefix for a fresh request. Local paths are handed to
/// the VFS; anything else keeps its scheme so the network client sees it.
fn strip_scheme(url: &str) -> String {
    match url.strip_prefix("file://") {
        Some(rest) => String::from(rest),
        None => String::from(url),
    }
}
