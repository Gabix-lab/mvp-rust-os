//! A tiny HTML/HTTP rendering model used by the native Firefox window.
//!
//! This is not a real browser engine: it strips tags, decodes the common
//! entities and groups text into headings, paragraphs, list items and links.
//! The desktop draws those blocks with its proportional-free bitmap font.
//! HTTP pages are fetched with the same blocking smoltcp client that pacman
//! uses, so external URLs and the local repository both work.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::net;
use crate::vfs;

/// Default link colour, matching the desktop's PAGE_LINK.
pub const LINK_COLOR: (u8, u8, u8) = (30, 92, 168);

/// Built-in start page, shown when the browser opens with no target.
pub const START_PAGE: &str = "/usr/share/firefox/start.html";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Heading,
    Subheading,
    Text,
    Link,
    Code,
    Bullet,
    Rule,
    /// One table row; the cell strings live in `Block::cells`.
    Table,
    /// An image, already decoded into `Block::image`.
    Image,
    /// A form control: text box, textarea, checkbox or submit button.
    Field,
}

/// The form controls the tiny engine understands.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Password,
    Textarea,
    Checkbox,
    Submit,
}

/// One form control, with its current value (the user can type into it).
pub struct Field {
    pub kind: FieldKind,
    pub name: String,
    pub value: String,
    /// Placeholder for empty text boxes; the caption of a button.
    pub label: String,
    pub checked: bool,
}

pub struct Block {
    pub text: String,
    pub style: Style,
    /// Text colour from CSS, if a rule matched this block.
    pub color: Option<(u8, u8, u8)>,
    /// Font size in pixels from CSS `font-size`.
    pub px: Option<usize>,
    /// Bold run (heading, `<b>`, `<strong>`, CSS `font-weight`).
    pub bold: bool,
    /// Inline runs with their own colour/size (`<b>`, `<span class=...>`).
    pub spans: Vec<Span>,
    /// Table cells when `style` is `Style::Table`.
    pub cells: Vec<String>,
    /// Decoded image when `style` is `Style::Image`.
    pub image: Option<Image>,
    /// CSS box model, all in pixels: space above the block, inner padding
    /// and an optional border (width, colour).
    pub margin_top: usize,
    pub padding: usize,
    pub border: Option<(usize, (u8, u8, u8))>,
    /// Block background from CSS.
    pub background: Option<(u8, u8, u8)>,
    /// Destination of an `<a href>` block, resolved lazily on click.
    pub href: Option<String>,
    /// Form control when `style` is `Style::Field`.
    pub field: Option<Field>,
}

impl Default for Block {
    fn default() -> Self {
        Block {
            text: String::new(),
            style: Style::Text,
            color: None,
            px: None,
            bold: false,
            spans: Vec::new(),
            cells: Vec::new(),
            image: None,
            margin_top: 0,
            padding: 0,
            border: None,
            background: None,
            href: None,
            field: None,
        }
    }
}

/// A bitmap image decoded from PPM, BMP or PNG. Other formats (JPEG) are not
/// supported: the page shows the alt text placeholder instead.
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<(u8, u8, u8)>,
    pub alt: String,
    /// True when the source could not be fetched or decoded.
    pub failed: bool,
}

/// One inline run of text inside a block.
pub struct Span {
    pub text: String,
    pub color: Option<(u8, u8, u8)>,
    pub px: Option<usize>,
    pub bold: bool,
    /// Set when this run is the text of an `<a href>`.
    pub href: Option<String>,
}

pub struct Page {
    pub url: String,
    pub title: String,
    pub blocks: Vec<Block>,
    /// Page background from CSS (`body { background: ... }`).
    pub background: Option<(u8, u8, u8)>,
    /// Where the last `<form>` sends its values (already resolved).
    pub action: Option<String>,
}

impl Page {
    /// Non-ASCII characters in the page text.
    ///
    /// Entities and UTF-8 both end up here as Unicode, and the font maps them
    /// to Latin-2 glyphs at paint time. Logging this count makes it obvious
    /// whether an accented page survived parsing or was flattened to `?`.
    pub fn unicode_chars(&self) -> usize {
        let mut count = 0usize;
        for block in &self.blocks {
            count += block.text.chars().filter(|ch| !ch.is_ascii()).count();
            for span in &block.spans {
                count += span.text.chars().filter(|ch| !ch.is_ascii()).count();
            }
            for cell in &block.cells {
                count += cell.chars().filter(|ch| !ch.is_ascii()).count();
            }
            if let Some(field) = block.field.as_ref() {
                count += field.value.chars().filter(|ch| !ch.is_ascii()).count();
            }
        }
        count
    }
}

/// The few CSS properties the tiny engine understands.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CssStyle {
    pub color: Option<(u8, u8, u8)>,
    pub px: Option<usize>,
    /// CSS font-weight: bold, or a <b> / <strong> run.
    pub bold: bool,
    pub background: Option<(u8, u8, u8)>,
    pub margin_top: Option<usize>,
    pub padding: Option<usize>,
    pub border: Option<(usize, (u8, u8, u8))>,
}

impl CssStyle {
    /// Later declarations win, missing ones fall through.
    fn merge(self, other: CssStyle) -> CssStyle {
        CssStyle {
            color: other.color.or(self.color),
            px: other.px.or(self.px),
            bold: other.bold || self.bold,
            background: other.background.or(self.background),
            margin_top: other.margin_top.or(self.margin_top),
            padding: other.padding.or(self.padding),
            border: other.border.or(self.border),
        }
    }

    fn is_empty(&self) -> bool {
        self.color.is_none()
            && self.px.is_none()
            && !self.bold
            && self.background.is_none()
            && self.margin_top.is_none()
            && self.padding.is_none()
            && self.border.is_none()
    }
}

#[derive(Clone)]
struct CssRule {
    tag: Option<String>,
    class: Option<String>,
    id: Option<String>,
    style: CssStyle,
}

/// Stylesheet assembled from `<style>` blocks and `<link rel=stylesheet>`.
#[derive(Default)]
struct Sheet {
    rules: Vec<CssRule>,
    base: CssStyle,
}

impl Sheet {
    fn style_for(&self, tag: &str, class: &str, id: &str) -> CssStyle {
        let mut merged = self.base;
        for rule in &self.rules {
            if let Some(want) = &rule.tag {
                if !want.eq_ignore_ascii_case(tag) {
                    continue;
                }
            }
            if let Some(want) = &rule.class {
                if !class
                    .split_whitespace()
                    .any(|name| name.eq_ignore_ascii_case(want))
                {
                    continue;
                }
            }
            if let Some(want) = &rule.id {
                if !id.eq_ignore_ascii_case(want) {
                    continue;
                }
            }
            merged = merged.merge(rule.style);
        }
        merged
    }
}

/// Turn whatever the user typed into the address bar into a target.
///
/// A full scheme is kept, a path is passed to the VFS, something that looks
/// like a host name becomes `http://host/`, and everything else is a web
/// search, the way a real browser treats the same box.
pub fn resolve_input(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return String::from(START_PAGE);
    }
    if text.starts_with("http://")
        || text.starts_with("https://")
        || text.starts_with("file://")
        || text.starts_with('/')
        || text.starts_with("./")
        || text.starts_with("../")
    {
        return String::from(text);
    }
    // Host names have no spaces and carry a dot or an explicit port. A bare
    // word ("pacman", "rust") is a search instead of a broken host.
    if !text.contains(char::is_whitespace) && (text.contains('.') || text.contains(':')) {
        return format!("http://{}/", text);
    }
    search_url(text)
}

/// Search the web with the query encoded into a GET URL.
///
/// DuckDuckGo's HTML endpoint is used because it returns plain links and no
/// script-driven layout: this engine can render it, and the host proxy does
/// the TLS handshake.
pub fn search_url(query: &str) -> String {
    let mut encoded = String::new();
    crate::util::url_encode(query, &mut encoded);
    format!("https://duckduckgo.com/html/?q={}", encoded)
}

pub fn load(target: &str, cwd: &str) -> Result<Page, String> {
    let target = target.trim();
    if target.is_empty() {
        return load_path(START_PAGE);
    }

    if target.starts_with("http://") || target.starts_with("https://") {
        return load_http(target);
    }

    let local = vfs::normalize(cwd, target);
    if vfs::exists(&local) {
        return load_path(&local);
    }
    // A bare host name typed at the terminal still works: `firefox example.com`.
    if !target.starts_with('/') && !target.contains('/') && (target.contains('.') || target.contains(':'))
    {
        return load_http(&format!("http://{}/", target));
    }
    Err(format!("cannot open {}", local))
}

fn load_path(path: &str) -> Result<Page, String> {
    if vfs::is_dir(path) {
        return Err(format!("{} is a directory", path));
    }
    let data = vfs::read_file(path).map_err(|error| error.message().to_string())?;
    let text = String::from_utf8_lossy(&data);
    let sheet = build_sheet(&text, path, false);
    let mut page = parse(&text, &sheet, path, false);
    page.url = format!("file://{}", path);
    if page.title.is_empty() {
        page.title = path.rsplit('/').next().unwrap_or(path).to_string();
    }
    crate::serial_println!(
        "BROWSER: opened {} ({} bytes, {} blocks, {} css rules)",
        path,
        data.len(),
        page.blocks.len(),
        sheet.rules.len()
    );
    let accents = page.unicode_chars();
    if accents > 0 {
        crate::serial_println!("BROWSER: text unicode chars {}", accents);
    }
    Ok(page)
}

fn load_http(url: &str) -> Result<Page, String> {
    let response = net::http_get(url).map_err(|error| error.to_string())?;
    if response.status != 200 {
        return Err(format!("http status {}", response.status));
    }
    let text = String::from_utf8_lossy(&response.body);
    let final_url = response
        .final_url
        .clone()
        .unwrap_or_else(|| url.to_string());
    let sheet = build_sheet(&text, &final_url, true);
    let mut page = parse(&text, &sheet, &final_url, true);
    page.url = final_url;
    if page.title.is_empty() {
        page.title = page.url.clone();
    }
    crate::serial_println!(
        "BROWSER: rendered {} ({} bytes, {} blocks, {} css rules)",
        page.url,
        response.body.len(),
        page.blocks.len(),
        sheet.rules.len()
    );
    let accents = page.unicode_chars();
    if accents > 0 {
        crate::serial_println!("BROWSER: text unicode chars {}", accents);
    }
    Ok(page)
}

/// Wrap an arbitrary text file in a readable page (used by the file manager
/// for files that are not HTML).
pub fn plain(path: &str, text: &str) -> Page {
    let mut blocks = Vec::new();
    for line in text.lines() {
        blocks.push(Block {
            text: line.to_string(),
            style: Style::Code,
            ..Block::default()
        });
    }
    if blocks.is_empty() {
        blocks.push(Block {
            text: "(empty file)".to_string(),
            style: Style::Text,
            ..Block::default()
        });
    }
    Page {
        url: format!("file://{}", path),
        title: path.rsplit('/').next().unwrap_or(path).to_string(),
        blocks,
        background: None,
        action: None,
    }
}

pub fn error_page(url: &str, message: &str) -> Page {
    Page {
        url: url.to_string(),
        title: "page load failed".to_string(),
        blocks: alloc::vec![
            Block {
                text: "firefox could not load this page".to_string(),
                style: Style::Heading,
                ..Block::default()
            },
            Block {
                text: message.to_string(),
                style: Style::Text,
                ..Block::default()
            },
            Block {
                text: "check the connection, then try again.".to_string(),
                style: Style::Text,
                ..Block::default()
            },
            Block {
                text: "https needs the host proxy (scripts/webproxy.py).".to_string(),
                style: Style::Link,
                ..Block::default()
            },
        ],
        background: None,
        action: None,
    }
}

fn parse(source: &str, sheet: &Sheet, base: &str, remote: bool) -> Page {
    let mut page = Page {
        url: String::new(),
        title: String::new(),
        blocks: Vec::new(),
        background: sheet.base.background,
        action: None,
    };
    let mut text = TextBuf::default();
    let mut style = Style::Text;
    let mut css = sheet.base;
    // Inheritance stack: opening a tag pushes the parent look, closing pops it.
    let mut css_stack: Vec<CssStyle> = Vec::new();
    let mut position = 0usize;
    // Cells collected for the table row being read.
    let mut row: Vec<String> = Vec::new();
    // `<form action=...>` applies to the controls that follow it.
    let mut form_action: Option<String> = None;
    let bytes = source.as_bytes();

    while position < bytes.len() {
        if bytes[position] == b'<' {
            let Some(end_offset) = source[position..].find('>') else {
                break;
            };
            let raw_tag = &source[position + 1..position + end_offset];
            position += end_offset + 1;
            let tag = raw_tag.trim().trim_end_matches('/');
            let closing = tag.starts_with('/');
            let self_closing = raw_tag.trim_end().ends_with('/');
            let name = tag_name(tag);

            // Cascade: stylesheet rules for this element, then its style="".
            let element = sheet
                .style_for(
                    name,
                    attr_value(raw_tag, "class").unwrap_or(""),
                    attr_value(raw_tag, "id").unwrap_or(""),
                )
                .merge(parse_declarations(attr_value(raw_tag, "style").unwrap_or("")));

            if name == "title" {
                if !closing {
                    if let Some(end) = find_ci(&source[position..], "</title>") {
                        page.title = decode_entities(&source[position..position + end]);
                        position += end + "</title>".len();
                    }
                }
                continue;
            }
            if name == "script" || name == "style" {
                if !closing {
                    let closing_tag = format!("</{}>", name);
                    if let Some(end) = find_ci(&source[position..], &closing_tag) {
                        position += end + closing_tag.len();
                    }
                }
                continue;
            }

            match name {
                "h1" => {
                    flush(&mut page, &mut text, style, css);
                    style = if closing {
                        Style::Text
                    } else {
                        Style::Heading
                    };
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                    if !closing {
                        css.bold = true;
                    }
                }
                "h2" | "h3" | "h4" => {
                    flush(&mut page, &mut text, style, css);
                    style = if closing {
                        Style::Text
                    } else {
                        Style::Subheading
                    };
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                    if !closing {
                        css.bold = true;
                    }
                }
                "b" | "strong" => {
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                    if !closing {
                        css.bold = true;
                    }
                }
                "li" => {
                    flush(&mut page, &mut text, style, css);
                    if !closing {
                        text.text.push_str("- ");
                        style = Style::Bullet;
                    } else {
                        style = Style::Text;
                    }
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                }
                "pre" | "code" => {
                    format_break(&mut page, &mut text, style, css);
                    style = if closing {
                        Style::Text
                    } else {
                        Style::Code
                    };
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                }
                "a" => {
                    if closing {
                        // Close the run while the target is still known.
                        apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                        style = Style::Text;
                        text.href = None;
                    } else {
                        // Close the preceding run first, so only the link text
                        // is tagged with the href.
                        let inherited = css.color;
                        apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                        style = Style::Link;
                        // Browser default: a link is blue unless the author
                        // styled `a` explicitly. `element.color` always looks
                        // set because the sheet base carries the body colour,
                        // so compare against what the parent already had.
                        if css.color == inherited {
                            css.color = Some(LINK_COLOR);
                        }
                        text.href = attr_value(raw_tag, "href")
                            .filter(|href| !href.trim().is_empty())
                            .map(|href| resolve(base, href));
                    }
                }
                "body" => {
                    flush(&mut page, &mut text, style, css);
                    if closing {
                        style = Style::Text;
                    } else if let Some(background) = element.background {
                        page.background = Some(background);
                    }
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                }
                "form" => {
                    flush(&mut page, &mut text, style, css);
                    if closing {
                        style = Style::Text;
                        form_action = None;
                    } else {
                        let raw = attr_value(raw_tag, "action").unwrap_or("").trim();
                        let action = if raw.is_empty() {
                            base.to_string()
                        } else {
                            resolve(base, raw)
                        };
                        page.action = Some(action.clone());
                        form_action = Some(action);
                    }
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                }
                "p" | "div" | "section" | "article" | "header" | "footer" | "html"
                | "ul" | "ol" | "blockquote" | "center" => {
                    flush(&mut page, &mut text, style, css);
                    if closing {
                        style = Style::Text;
                    }
                    apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                }
                "table" => {
                    flush(&mut page, &mut text, style, css);
                    if closing {
                        style = Style::Text;
                    }
                }
                "tr" => {
                    if closing && !row.is_empty() {
                        let cells = core::mem::take(&mut row);
                        page.blocks.push(Block {
                            style: Style::Table,
                            cells,
                            ..Block::default()
                        });
                    }
                }
                "td" | "th" => {
                    if closing {
                        let mut cell = String::new();
                        text.close_span(css);
                        for span in &text.spans {
                            if !cell.is_empty() {
                                cell.push(' ');
                            }
                            cell.push_str(&span.text);
                        }
                        if !text.text.trim().is_empty() {
                            let extra = clean_text(&text.text);
                            if !extra.is_empty() {
                                if !cell.is_empty() {
                                    cell.push(' ');
                                }
                                cell.push_str(&extra);
                            }
                        }
                        text.text.clear();
                        text.spans.clear();
                        row.push(cell);
                    } else {
                        // A cell always starts from a clean run buffer.
                        text.text.clear();
                        text.spans.clear();
                    }
                }
                "img" => {
                    if !closing {
                        flush(&mut page, &mut text, style, css);
                        let source_url = attr_value(raw_tag, "src").unwrap_or("");
                        let alt = attr_value(raw_tag, "alt").unwrap_or("");
                        if !source_url.is_empty() {
                            page.blocks.push(Block {
                                style: Style::Image,
                                image: Some(load_image(source_url, base, remote, alt)),
                                ..Block::default()
                            });
                        }
                    }
                }
                "input" => {
                    if !closing {
                        let kind = attr_value(raw_tag, "type")
                            .unwrap_or("text")
                            .to_ascii_lowercase();
                        let name = attr_value(raw_tag, "name").unwrap_or("").to_string();
                        let value = attr_value(raw_tag, "value").unwrap_or("").to_string();
                        let placeholder =
                            attr_value(raw_tag, "placeholder").unwrap_or("").to_string();
                        let field = match kind.as_str() {
                            "submit" | "button" | "reset" => Field {
                                kind: FieldKind::Submit,
                                name,
                                value: String::new(),
                                label: if value.is_empty() {
                                    String::from("submit")
                                } else {
                                    value
                                },
                                checked: false,
                            },
                            "checkbox" | "radio" => Field {
                                kind: FieldKind::Checkbox,
                                name,
                                value,
                                label: placeholder,
                                checked: has_attr(raw_tag, "checked"),
                            },
                            "hidden" => continue,
                            "password" => Field {
                                kind: FieldKind::Password,
                                name,
                                value: String::new(),
                                label: placeholder,
                                checked: false,
                            },
                            _ => Field {
                                kind: FieldKind::Text,
                                name,
                                value: String::new(),
                                label: if placeholder.is_empty() { value } else { placeholder },
                                checked: false,
                            },
                        };
                        flush(&mut page, &mut text, style, css);
                        let checkbox = field.kind == FieldKind::Checkbox;
                        page.blocks.push(Block {
                            style: Style::Field,
                            field: Some(field),
                            ..Block::default()
                        });
                        if checkbox {
                            // The caption follows the control in the flow.
                            text.label_for = Some(page.blocks.len() - 1);
                        }
                    }
                }
                "textarea" => {
                    if closing {
                        let mut value = clean_text(&text.text);
                        text.text.clear();
                        text.spans.clear();
                        if value.ends_with('\n') {
                            value.pop();
                        }
                        page.blocks.push(Block {
                            style: Style::Field,
                            field: Some(Field {
                                kind: FieldKind::Textarea,
                                name: attr_value(raw_tag, "name").unwrap_or("").to_string(),
                                value,
                                label: attr_value(raw_tag, "placeholder")
                                    .unwrap_or("")
                                    .to_string(),
                                checked: false,
                            }),
                            ..Block::default()
                        });
                    } else {
                        // Collect the initial text verbatim until the close tag.
                        flush(&mut page, &mut text, style, css);
                        text.text.clear();
                        text.spans.clear();
                    }
                }
                "br" => flush(&mut page, &mut text, style, css),
                "hr" => {
                    flush(&mut page, &mut text, style, css);
                    page.blocks.push(Block {
                        text: "----------------------------------------".to_string(),
                        style: Style::Rule,
                        ..Block::default()
                    });
                }
                _ => {
                    // Inline and unknown elements still cascade: <b>, <span>,
                    // <strong> and friends change the colour of their contents.
                    if !self_closing {
                        apply_css(&mut css, &mut css_stack, &mut text, element, closing, sheet.base, name);
                    }
                }
            }
        } else {
            let end = source[position..]
                .find('<')
                .map(|offset| position + offset)
                .unwrap_or(source.len());
            text.text.push_str(&decode_entities(&source[position..end]));
            position = end;
        }
    }
    flush(&mut page, &mut text, style, css);
    if let Some(action) = form_action {
        page.action = Some(action);
    }
    page
}

/// True when a valueless attribute is present (`checked`, `disabled`).
fn has_attr(tag: &str, name: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let mut position = 0usize;
    while let Some(offset) = lower[position..].find(&needle) {
        let start = position + offset;
        let end = start + needle.len();
        let before_ok = start == 0
            || lower.as_bytes()[start - 1].is_ascii_whitespace()
            || lower.as_bytes()[start - 1] == b'/';
        let after = lower.as_bytes().get(end).copied().unwrap_or(b' ');
        let after_ok = after.is_ascii_whitespace() || after == b'/' || after == b'>';
        if before_ok && after_ok {
            return true;
        }
        position = end;
    }
    false
}

fn tag_name(tag: &str) -> &str {
    let tag = tag.trim_start_matches('/').trim();
    let end = tag
        .find(|ch: char| ch.is_ascii_whitespace() || ch == '/' || ch == '>')
        .unwrap_or(tag.len());
    &tag[..end]
}

/// Elements that never have a closing tag, so they must not push the stack.
const VOID_TAGS: [&str; 13] = [
    "br", "hr", "img", "input", "meta", "link", "area", "base", "col", "embed", "param",
    "source", "wbr",
];

/// Push or pop inherited CSS for one element.
fn apply_css(
    css: &mut CssStyle,
    stack: &mut Vec<CssStyle>,
    text: &mut TextBuf,
    element: CssStyle,
    closing: bool,
    base: CssStyle,
    name: &str,
) {
    if VOID_TAGS.iter().any(|void| void.eq_ignore_ascii_case(name)) {
        return;
    }
    // Whatever was typed under the old style keeps it.
    text.close_span(*css);
    if closing {
        *css = stack.pop().unwrap_or(base);
    } else {
        stack.push(*css);
        // Children inherit the parent colour, then their own rules win.
        *css = css.merge(element);
    }
}

/// Accumulates the text of one block plus inline colour/size runs.
#[derive(Default)]
struct TextBuf {
    text: String,
    spans: Vec<Span>,
    /// Target of the `<a>` currently open, if any.
    href: Option<String>,
    /// Index of a checkbox waiting for the text right after it as caption.
    label_for: Option<usize>,
}

impl TextBuf {
    /// Close the current inline run, keeping the style it was typed with.
    fn close_span(&mut self, css: CssStyle) {
        if self.text.trim().is_empty() {
            self.text.clear();
            return;
        }
        let clean = clean_text(&self.text);
        self.text.clear();
        if clean.is_empty() {
            return;
        }
            // Merge with the previous run when the style is identical.
        if let Some(last) = self.spans.last_mut() {
            if last.color == css.color && last.px == css.px && last.bold == css.bold {
                last.text.push(' ');
                last.text.push_str(&clean);
                return;
            }
        }
        self.spans.push(Span {
            text: clean,
            color: css.color,
            px: css.px,
            bold: css.bold,
            href: self.href.clone(),
        });
    }
}

fn clean_text(text: &str) -> String {
    let mut clean = String::new();
    for word in text.split_whitespace() {
        if !clean.is_empty() {
            clean.push(' ');
        }
        clean.push_str(word);
    }
    clean
}

fn format_break(page: &mut Page, text: &mut TextBuf, style: Style, css: CssStyle) {
    if !text.text.trim().is_empty() {
        flush(page, text, style, css);
    }
}

fn flush(page: &mut Page, text: &mut TextBuf, style: Style, css: CssStyle) {
    text.close_span(css);
    let spans = core::mem::take(&mut text.spans);
    let mut joined = String::new();
    for span in &spans {
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(&span.text);
    }
    if joined.is_empty() {
        // No caption text followed the control: the next paragraph is its own.
        text.label_for = None;
        return;
    }
    if let Some(index) = text.label_for.take() {
        if let Some(field) = page
            .blocks
            .get_mut(index)
            .and_then(|block| block.field.as_mut())
        {
            if field.label.is_empty() {
                field.label = joined;
            } else if field.kind == FieldKind::Checkbox {
                field.label.push(' ');
                field.label.push_str(&joined);
            }
        }
        return;
    }
    // A single run needs no per-span drawing; use the block-level style.
    let single = spans.len() <= 1
        && spans.first().map_or(true, |span| span.href.is_none());
    page.blocks.push(Block {
        text: joined,
        style,
        href: text.href.clone(),
        color: css.color,
        px: css.px,
        bold: css.bold,
        spans: if single { Vec::new() } else { spans },
        margin_top: css.margin_top.unwrap_or(0),
        padding: css.padding.unwrap_or(0),
        border: css.border,
        background: css.background,
        ..Block::default()
    });
}

/// Largest stylesheet we will download, to keep the RAM filesystem happy.
const CSS_MAX_BYTES: usize = 64 * 1024;
const CSS_MAX_SHEETS: usize = 4;

/// Build the stylesheet for a document: inline `<style>` blocks first, then
/// each `<link rel="stylesheet">` in document order.
fn build_sheet(source: &str, base: &str, remote: bool) -> Sheet {
    let mut css = String::new();
    collect_inline_css(source, &mut css);

    let mut sheets = 0usize;
    let mut position = 0usize;
    while sheets < CSS_MAX_SHEETS {
        let Some(offset) = find_ci(&source[position..], "<link") else {
            break;
        };
        let start = position + offset;
        let Some(end) = source[start..].find('>') else {
            break;
        };
        let raw = &source[start + 1..start + end];
        position = start + end + 1;

        let rel = attr_value(raw, "rel").unwrap_or("").to_ascii_lowercase();
        if !rel.contains("stylesheet") {
            continue;
        }
        let href = attr_value(raw, "href").unwrap_or("");
        if href.is_empty() {
            continue;
        }
        if let Some(text) = fetch_css(href, base, remote) {
            css.push('\n');
            css.push_str(&text);
            sheets += 1;
        }
    }

    let mut sheet = Sheet {
        rules: parse_css(&css),
        base: CssStyle::default(),
    };
    // Body/html rules become the inherited default for every element.
    sheet.base = sheet.style_for("html", "", "").merge(sheet.style_for("body", "", ""));
    sheet
}

fn collect_inline_css(source: &str, out: &mut String) {
    let mut position = 0usize;
    while let Some(offset) = find_ci(&source[position..], "<style") {
        let start = position + offset;
        let Some(gt) = source[start..].find('>') else {
            break;
        };
        let content = start + gt + 1;
        let Some(end) = find_ci(&source[content..], "</style") else {
            break;
        };
        out.push('\n');
        out.push_str(&source[content..content + end]);
        position = content + end;
    }
}

/// Read a linked stylesheet either over HTTP(S) or from the RAM filesystem.
fn fetch_css(href: &str, base: &str, remote: bool) -> Option<String> {
    let href = href.trim();
    if remote || href.starts_with("http://") || href.starts_with("https://") {
        let url = resolve_url(base, href);
        let response = net::http_get(&url).ok()?;
        if response.status != 200 || response.body.is_empty() {
            crate::serial_println!("BROWSER: css {} failed ({})", url, response.status);
            return None;
        }
        crate::serial_println!("BROWSER: css {} ({} bytes)", url, response.body.len());
        let limit = response.body.len().min(CSS_MAX_BYTES);
        Some(String::from_utf8_lossy(&response.body[..limit]).to_string())
    } else {
        let path = local_css_path(base, href);
        match vfs::read_file(&path) {
            Ok(data) => {
                crate::serial_println!("BROWSER: css {} ({} bytes)", path, data.len());
                let limit = data.len().min(CSS_MAX_BYTES);
                Some(String::from_utf8_lossy(&data[..limit]).to_string())
            }
            Err(error) => {
                crate::serial_println!("BROWSER: css {} missing ({})", path, error.message());
                None
            }
        }
    }
}

fn local_css_path(base: &str, href: &str) -> String {
    if href.starts_with('/') {
        return vfs::normalize("/", href);
    }
    let dir = match base.rfind('/') {
        Some(index) if index > 0 => &base[..index],
        _ => "/",
    };
    vfs::normalize(dir, href)
}

/// Fetch and decode one `<img>`. Only PPM and BMP are understood, which
/// keeps the kernel small; other formats render their alt text.
fn load_image(source: &str, base: &str, remote: bool, alt: &str) -> Image {
    let placeholder = |alt: &str| Image {
        width: 0,
        height: 0,
        pixels: Vec::new(),
        alt: String::from(alt),
        failed: true,
    };

    let data = if source.starts_with("http://") || source.starts_with("https://") {
        match net::http_get(source) {
            Ok(response) if response.status == 200 => response.body,
            _ => return placeholder(alt),
        }
    } else if remote {
        let url = resolve_url(base, source);
        match net::http_get(&url) {
            Ok(response) if response.status == 200 => response.body,
            _ => return placeholder(alt),
        }
    } else {
        let dir = match base.rfind('/') {
            Some(index) => &base[..index],
            None => "/",
        };
        let path = vfs::normalize(dir, source);
        match vfs::read_file(&path) {
            Ok(data) => data,
            Err(_) => return placeholder(alt),
        }
    };
    decode_image(&data, alt).unwrap_or_else(|| placeholder(alt))
}

fn decode_image(data: &[u8], alt: &str) -> Option<Image> {
    if data.starts_with(b"P6") || data.starts_with(b"P3") {
        return decode_ppm(data, alt);
    }
    if data.starts_with(b"BM") {
        return decode_bmp(data, alt);
    }
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return crate::png::decode(data).map(|(width, height, pixels)| Image {
            width,
            height,
            pixels,
            alt: String::from(alt),
            failed: false,
        });
    }
    None
}

fn decode_ppm(data: &[u8], alt: &str) -> Option<Image> {
    // Header: magic, width, height, max value, separated by whitespace or #.
    let mut tokens: Vec<&[u8]> = Vec::new();
    let mut index = 0usize;
    while tokens.len() < 4 && index < data.len() {
        while index < data.len() && (data[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if index < data.len() && data[index] == b'#' {
            while index < data.len() && data[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        let start = index;
        while index < data.len() && !(data[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if start == index {
            break;
        }
        tokens.push(&data[start..index]);
    }
    if tokens.len() < 4 {
        return None;
    }
    let text = |token: &[u8]| core::str::from_utf8(token).ok().and_then(|s| s.parse::<usize>().ok());
    let width = text(tokens[1])?;
    let height = text(tokens[2])?;
    let max = text(tokens[3])?.max(1);
    if width == 0 || height == 0 || width * height > 262_144 {
        return None;
    }
    while index < data.len() && (data[index] as char).is_ascii_whitespace() {
        index += 1;
    }
    let binary = data.starts_with(b"P6");
    let mut pixels = Vec::with_capacity(width * height);
    if binary {
        if data.len() < index + width * height * 3 {
            return None;
        }
        for chunk in data[index..].chunks_exact(3).take(width * height) {
            pixels.push((
                (u32::from(chunk[0]) * 255 / max as u32) as u8,
                (u32::from(chunk[1]) * 255 / max as u32) as u8,
                (u32::from(chunk[2]) * 255 / max as u32) as u8,
            ));
        }
    } else {
        let numbers: Vec<u32> = core::str::from_utf8(&data[index..])
            .ok()?
            .split_whitespace()
            .filter_map(|value| value.parse::<u32>().ok())
            .take(width * height * 3)
            .collect();
        if numbers.len() < width * height * 3 {
            return None;
        }
        for chunk in numbers.chunks_exact(3) {
            pixels.push((
                (chunk[0] * 255 / max as u32) as u8,
                (chunk[1] * 255 / max as u32) as u8,
                (chunk[2] * 255 / max as u32) as u8,
            ));
        }
    }
    Some(Image {
        width,
        height,
        pixels,
        alt: String::from(alt),
        failed: false,
    })
}

fn decode_bmp(data: &[u8], alt: &str) -> Option<Image> {
    if data.len() < 54 {
        return None;
    }
    let u32_at = |offset: usize| -> u32 {
        u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ])
    };
    let offset = u32_at(10) as usize;
    let width = u32_at(18) as i32;
    let mut height = u32_at(22) as i32;
    let bits = u16::from_le_bytes([data[28], data[29]]) as usize;
    if width <= 0 || height == 0 || bits < 24 || bits > 32 {
        return None;
    }
    let top_down = height < 0;
    if top_down {
        height = -height;
    }
    let width = width as usize;
    let height = height as usize;
    if width * height > 262_144 {
        return None;
    }
    let bytes_per_pixel = bits / 8;
    let row_bytes = (width * bytes_per_pixel + 3) & !3;
    if data.len() < offset + row_bytes * height {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height);
    for row in 0..height {
        let source_row = if top_down { row } else { height - 1 - row };
        let base = offset + source_row * row_bytes;
        for column in 0..width {
            let pixel = base + column * bytes_per_pixel;
            pixels.push((data[pixel + 2], data[pixel + 1], data[pixel]));
        }
    }
    Some(Image {
        width,
        height,
        pixels,
        alt: String::from(alt),
        failed: false,
    })
}

/// Resolve an href against the page it was found on, for click navigation.
pub fn resolve(base: &str, href: &str) -> String {
    let href = href.trim();
    let local = base.starts_with("file://") || base.starts_with('/');
    if local {
        // Local pages resolve to absolute VFS paths.
        let page = base.trim_start_matches("file://");
        let dir = match page.rfind('/') {
            Some(index) => &page[..index],
            None => "/",
        };
        if href.starts_with('/') {
            return href.to_string();
        }
        return vfs::normalize(dir, href);
    }
    resolve_url(base, href)
}

fn resolve_url(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    let Some(scheme_end) = base.find("://") else {
        return href.to_string();
    };
    let scheme = &base[..scheme_end];
    let rest = &base[scheme_end + 3..];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if href.starts_with("//") {
        return format!("{}:{}", scheme, href);
    }
    if href.starts_with('/') {
        return format!("{}://{}{}", scheme, authority, href);
    }
    let path = &rest[authority_end..];
    let dir_end = path.rfind('/').map(|index| index + 1).unwrap_or(0);
    format!("{}://{}{}{}", scheme, authority, &path[..dir_end], href)
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn parse_css(text: &str) -> Vec<CssRule> {
    let mut rules = Vec::new();
    let cleaned = strip_comments(text);
    let mut rest: &str = &cleaned;
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];

        if selector.starts_with('@') {
            continue; // @media, @font-face ... not supported
        }
        let style = parse_declarations(body);
        if style.is_empty() {
            continue;
        }
        for part in selector.split(',') {
            if let Some(rule) = parse_selector(part, style) {
                rules.push(rule);
            }
        }
    }
    rules
}

fn parse_selector(raw: &str, style: CssStyle) -> Option<CssRule> {
    let mut text = raw.trim();
    // A descendant chain applies to its last simple selector.
    if let Some(split) = text.rfind(|ch: char| {
        ch.is_ascii_whitespace() || ch == '>' || ch == '+' || ch == '~'
    }) {
        text = text[split + 1..].trim();
    }
    if text.is_empty() {
        return None;
    }
    if text.contains(':') {
        return None; // :hover, :first-child and friends are not supported
    }

    let mut rule = CssRule {
        tag: None,
        class: None,
        id: None,
        style,
    };
    if text == "*" {
        return Some(rule);
    }

    let mut tag_end = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '.' || ch == '#' {
            break;
        }
        tag_end = index + ch.len_utf8();
    }
    if tag_end > 0 {
        rule.tag = Some(text[..tag_end].to_string());
    }

    let mut rest = &text[tag_end..];
    while !rest.is_empty() {
        let (kind, tail) = rest.split_at(1);
        if kind != "." && kind != "#" {
            return None;
        }
        let end = tail
            .find(|ch| ch == '.' || ch == '#')
            .unwrap_or(tail.len());
        let name = &tail[..end];
        if name.is_empty() {
            return None;
        }
        if kind == "." {
            rule.class = Some(name.to_string());
        } else {
            rule.id = Some(name.to_string());
        }
        rest = &tail[end..];
    }
    Some(rule)
}

fn parse_declarations(text: &str) -> CssStyle {
    let mut style = CssStyle::default();
    for part in text.split(';') {
        let Some((name, value)) = part.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "color" => {
                if let Some(color) = parse_color(value) {
                    style.color = Some(color);
                }
            }
            "background" | "background-color" => {
                if let Some(color) = parse_color(value) {
                    style.background = Some(color);
                }
            }
            "font-weight" => {
                let value = value.trim().to_ascii_lowercase();
                if value == "bold"
                    || value == "bolder"
                    || value == "600"
                    || value == "700"
                    || value == "800"
                    || value == "900"
                {
                    style.bold = true;
                }
            }
            "font-size" => {
                if let Some(px) = parse_font_size(value) {
                    style.px = Some(px);
                }
            }
            // `font: 16px/1.6 system-ui` is common shorthand.
            "font" => {
                if let Some(px) = parse_font_shorthand(value) {
                    style.px = Some(px);
                }
            }
            "margin" | "margin-top" | "margin-block-start" => {
                if let Some(px) = parse_px(value) {
                    style.margin_top = Some(px.min(64));
                }
            }
            "padding" | "padding-top" | "padding-left" | "padding-inline" => {
                if let Some(px) = parse_px(value) {
                    style.padding = Some(px.min(48));
                }
            }
            "border" | "border-top" | "border-width" => {
                if let Some(border) = parse_border(value) {
                    style.border = Some(border);
                }
            }
            _ => {}
        }
    }
    style
}

/// First pixel length in a declaration (`16px`, `1px solid #ccc`, `0 auto`).
fn parse_px(value: &str) -> Option<usize> {
    let lower = value.trim().to_ascii_lowercase();
    let digits: String = lower
        .chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// `border: 1px solid #c8ccd2` -> (width, colour). A missing colour falls
/// back to the window separator grey, and `none` disables the border.
fn parse_border(value: &str) -> Option<(usize, (u8, u8, u8))> {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "none" || lower == "0" || lower.starts_with("0 ") {
        return None;
    }
    let width = parse_px(value).unwrap_or(1).clamp(1, 6);
    let color = value
        .split_whitespace()
        .find_map(|part| parse_color(part))
        .unwrap_or((200, 205, 212));
    Some((width, color))
}

fn parse_color(value: &str) -> Option<(u8, u8, u8)> {
    let value = value.trim();
    // `light-dark(#eee, #222)` and similar wrappers: use the first colour.
    let lower_value = value.to_ascii_lowercase();
    if let Some(start) = lower_value.find("light-dark(") {
        let inner = &value[start + "light-dark(".len()..];
        let inner = inner.split(')').next().unwrap_or(inner);
        let first = inner.split(',').next().unwrap_or(inner);
        if let Some(color) = parse_color(first) {
            return Some(color);
        }
    }
    if let Some(hex) = value.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .take_while(|ch| ch.is_ascii_hexdigit())
            .map(|ch| ch.to_digit(16).unwrap_or(0) as u8)
            .collect();
        return match digits.len() {
            3 => Some((
                digits[0] * 17,
                digits[1] * 17,
                digits[2] * 17,
            )),
            6 => Some((
                digits[0] * 16 + digits[1],
                digits[2] * 16 + digits[3],
                digits[4] * 16 + digits[5],
            )),
            _ => None,
        };
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("rgb(") || lower.starts_with("rgba(") {
        let inner = lower
            .trim_start_matches("rgba(")
            .trim_start_matches("rgb(")
            .trim_end_matches(')');
        let mut numbers = inner
            .split(',')
            .filter_map(|part| part.trim().parse::<u16>().ok());
        let red = numbers.next()?;
        let green = numbers.next()?;
        let blue = numbers.next()?;
        return Some((
            red.min(255) as u8,
            green.min(255) as u8,
            blue.min(255) as u8,
        ));
    }
    named_color(lower.as_str())
}

fn named_color(name: &str) -> Option<(u8, u8, u8)> {
    let color = match name {
        "black" => (0, 0, 0),
        "white" => (255, 255, 255),
        "red" => (200, 0, 0),
        "green" => (0, 128, 0),
        "blue" => (0, 0, 200),
        "navy" => (0, 0, 128),
        "teal" => (0, 128, 128),
        "olive" => (128, 128, 0),
        "maroon" => (128, 0, 0),
        "purple" => (128, 0, 128),
        "gray" | "grey" => (128, 128, 128),
        "silver" => (192, 192, 192),
        "orange" => (255, 140, 0),
        "gold" => (255, 215, 0),
        "yellow" => (255, 255, 0),
        "pink" => (255, 192, 203),
        "brown" => (139, 69, 19),
        "crimson" => (220, 20, 60),
        "tomato" => (255, 99, 71),
        "coral" => (255, 127, 80),
        "salmon" => (250, 128, 114),
        "skyblue" => (135, 206, 235),
        "steelblue" => (70, 130, 180),
        "royalblue" => (65, 105, 225),
        "dodgerblue" => (30, 144, 255),
        "darkblue" => (0, 0, 139),
        "darkgreen" => (0, 100, 0),
        "darkred" => (139, 0, 0),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "whitesmoke" => (245, 245, 245),
        "ivory" => (255, 255, 240),
        "beige" => (245, 245, 220),
        "khaki" => (240, 230, 140),
        "indigo" => (75, 0, 130),
        "violet" => (238, 130, 238),
        "magenta" | "fuchsia" => (255, 0, 255),
        "cyan" | "aqua" => (0, 255, 255),
        "lime" => (0, 255, 0),
        "transparent" | "inherit" | "initial" => return None,
        _ => return None,
    };
    Some(color)
}

fn parse_font_size(value: &str) -> Option<usize> {
    let value = value.trim().to_ascii_lowercase();
    let digits: String = value
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let size: f32 = digits.parse().ok()?;
    // `em`, `rem` and `%` are relative to the 16px browser default.
    let px = if value.contains("em") {
        size * 16.0
    } else if value.ends_with('%') {
        size * 16.0 / 100.0
    } else {
        size
    };
    // Anything outside this range would be unreadable or absurd on a page.
    Some((px as usize).clamp(9, 48))
}

/// Pull the font size out of the `font:` shorthand, e.g. `16px/1.6 system-ui`.
fn parse_font_shorthand(value: &str) -> Option<usize> {
    let lower = value.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit() || bytes[index] == b'.' {
            let start = index;
            while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
                index += 1;
            }
            let number = &lower[start..index];
            let unit = &lower[index..(index + 2).min(lower.len())];
            if unit == "px" || unit == "pt" {
                return parse_font_size(&format!("{}{}", number, unit));
            }
            if unit == "em" || unit == "re" {
                return parse_font_size(&format!("{}{}", number, "em"));
            }
        } else {
            index += 1;
        }
    }
    None
}

/// Read one attribute out of a raw tag body (the text between `<` and `>`).
fn attr_value<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && !bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        let start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric()
                || bytes[index] == b'-'
                || bytes[index] == b':')
        {
            index += 1;
        }
        let word = &raw[start..index];
        let mut cursor = index;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'=' && word.eq_ignore_ascii_case(name) {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len() && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                let quote = bytes[cursor];
                let value_start = cursor + 1;
                let mut end = value_start;
                while end < bytes.len() && bytes[end] != quote {
                    end += 1;
                }
                return Some(&raw[value_start..end]);
            }
            let value_start = cursor;
            while cursor < bytes.len()
                && !bytes[cursor].is_ascii_whitespace()
                && bytes[cursor] != b'>'
            {
                cursor += 1;
            }
            return Some(&raw[value_start..cursor]);
        }
        if index == start {
            index = start + 1;
        }
    }
    None
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    for index in 0..=haystack.len() - needle.len() {
        if haystack[index..index + needle.len()]
            .iter()
            .zip(needle)
            .all(|(left, right)| left.to_ascii_lowercase() == *right)
        {
            return Some(index);
        }
    }
    None
}

fn decode_entities(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'&' {
            let mut end = index + 1;
            while end < bytes.len() && end - index <= 10 {
                if bytes[end] == b';' {
                    break;
                }
                end += 1;
            }
            if end < bytes.len() && bytes[end] == b';' {
                let entity = &text[index + 1..end];
                if let Some(value) = named_entity(entity).or_else(|| numeric_entity(entity)) {
                    output.push(value);
                    index = end + 1;
                    continue;
                }
            }
        }
        // Text is Unicode now; the font maps it to Latin-2 glyphs when it
        // paints, so accents survive the parser.
        let ch = text[index..].chars().next().unwrap_or('?');
        output.push(ch);
        index += ch.len_utf8();
    }
    output
}

/// Named entities seen on ordinary pages, including the Hungarian letters.
fn named_entity(entity: &str) -> Option<char> {
    // HTML entity names are case-sensitive, so the capitalised Hungarian
    // letters are matched before the lowercase table.
    let exact = match entity {
        "Aacute" => '\u{00C1}',
        "Eacute" => '\u{00C9}',
        "Iacute" => '\u{00CD}',
        "Oacute" => '\u{00D3}',
        "Uacute" => '\u{00DA}',
        "Ouml" => '\u{00D6}',
        "Uuml" => '\u{00DC}',
        "Odblac" => '\u{0150}',
        "Udblac" => '\u{0170}',
        _ => '\0',
    };
    if exact != '\0' {
        return Some(exact);
    }
    let lower = entity.to_ascii_lowercase();
    let ch = match lower.as_str() {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" | "mdash" => '-',
        "copy" => '\u{00A9}',
        "reg" => '\u{00AE}',
        "hellip" => '\u{2026}',
        "laquo" => '\u{00AB}',
        "raquo" => '\u{00BB}',
        "bull" => '\u{2022}',
        "middot" => '\u{00B7}',
        "deg" => '\u{00B0}',
        "euro" => '\u{20AC}',
        "aacute" => '\u{00E1}',
        "eacute" => '\u{00E9}',
        "iacute" => '\u{00ED}',
        "oacute" => '\u{00F3}',
        "uacute" => '\u{00FA}',
        "ouml" => '\u{00F6}',
        "uuml" => '\u{00FC}',
        "odblac" => '\u{0151}',
        "udblac" => '\u{0171}',
        _ => return None,
    };
    Some(ch)
}

/// `&#233;` and `&#xE9;` form numeric character references.
fn numeric_entity(entity: &str) -> Option<char> {
    let digits = entity.strip_prefix('#')?;
    let (radix, digits) = if digits.starts_with('x') || digits.starts_with('X') {
        (16u32, &digits[1..])
    } else {
        (10u32, digits)
    };
    let value = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(value)
}
