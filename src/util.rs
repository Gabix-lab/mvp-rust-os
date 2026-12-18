//! Pure helpers shared by the desktop: formatting, text wrapping, path
//! globbing and the chmod parser. Kept free of hardware access so the host
//! test crate can compile and exercise them.

use alloc::string::String;
use alloc::vec::Vec;

pub(crate) fn lerp(start: u8, end: u8, t: i32) -> u8 {
    let value = i32::from(start) + (i32::from(end) - i32::from(start)) * t / 255;
    value.clamp(0, 255) as u8
}

/// Horizontal inset (in pixels) for one row of a top-rounded rectangle.

pub(crate) fn top_corner_inset(row: isize, radius: isize) -> isize {
    if radius <= 0 || row >= radius {
        return 0;
    }
    let dy = radius - row;
    let mut dx = 0isize;
    while (dx + 1) * (dx + 1) + dy * dy <= radius * radius {
        dx += 1;
    }
    radius - dx
}

/// Horizontal inset for one row of a rectangle rounded on all four corners.

pub(crate) fn rounded_corner_inset(row: isize, height: isize, radius: isize) -> isize {
    if radius <= 0 || row >= height {
        return 0;
    }
    let dy = if row < radius {
        radius - row
    } else if row >= height - radius {
        row - (height - radius) + 1
    } else {
        return 0;
    };
    let mut dx = 0isize;
    while (dx + 1) * (dx + 1) + dy * dy <= radius * radius {
        dx += 1;
    }
    radius - dx
}

/// Format a dotted-quad IPv4 address into `buffer` (at most 15 bytes).

pub(crate) fn ip_str(ip: [u8; 4], buffer: &mut [u8; 15]) -> &str {
    let mut index = 0usize;
    for (part, byte) in ip.iter().enumerate() {
        if part > 0 {
            buffer[index] = b'.';
            index += 1;
        }
        if *byte >= 100 {
            buffer[index] = b'0' + *byte / 100;
            index += 1;
            buffer[index] = b'0' + (*byte / 10) % 10;
            index += 1;
            buffer[index] = b'0' + *byte % 10;
            index += 1;
        } else if *byte >= 10 {
            buffer[index] = b'0' + *byte / 10;
            index += 1;
            buffer[index] = b'0' + *byte % 10;
            index += 1;
        } else {
            buffer[index] = b'0' + *byte;
            index += 1;
        }
    }
    core::str::from_utf8(&buffer[..index]).unwrap_or("0.0.0.0")
}

/// Format a MAC address as `aa:bb:cc:dd:ee:ff` into `buffer` (17 bytes).

pub(crate) fn mac_str(mac: [u8; 6], buffer: &mut [u8; 17]) -> &str {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut index = 0usize;
    for (part, byte) in mac.iter().enumerate() {
        if part > 0 {
            buffer[index] = b':';
            index += 1;
        }
        buffer[index] = HEX[usize::from(*byte >> 4)];
        index += 1;
        buffer[index] = HEX[usize::from(*byte & 0x0F)];
        index += 1;
    }
    core::str::from_utf8(&buffer[..index]).unwrap_or("00:00:00:00:00:00")
}

pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let mut start = 0;
    while start + needle.len() <= haystack.len() {
        let mut offset = 0;
        while offset < needle.len()
            && haystack[start + offset].to_ascii_lowercase()
                == needle[offset].to_ascii_lowercase()
        {
            offset += 1;
        }
        if offset == needle.len() {
            return true;
        }
        start += 1;
    }
    false
}

pub(crate) fn u32_to_str(mut value: u32, buffer: &mut [u8; 10]) -> &str {
    let mut index = buffer.len();
    if value == 0 {
        buffer[buffer.len() - 1] = b'0';
        return core::str::from_utf8(&buffer[buffer.len() - 1..]).unwrap_or("0");
    }
    while value > 0 {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    core::str::from_utf8(&buffer[index..]).unwrap_or("0")
}

/// Return at most `max_chars` characters from the start of `text`.

pub(crate) fn clip_text(text: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Split one wrapped line out of `text` starting at byte `start`.
/// Returns the end of the visible line and the start of the next one.

pub(crate) fn wrap_line(text: &str, start: usize, max_chars: usize) -> (usize, usize) {
    let max_chars = max_chars.max(1);
    let mut count = 0usize;
    let mut end = start;
    let mut last_space = None;

    for (offset, ch) in text[start..].char_indices() {
        if ch == ' ' {
            last_space = Some(start + offset);
        }
        if count >= max_chars {
            break;
        }
        count += 1;
        end = start + offset + ch.len_utf8();
    }

    if end < text.len() {
        if let Some(space) = last_space {
            if space > start {
                end = space;
            }
        }
    }
    if end == start {
        if let Some(ch) = text[start..].chars().next() {
            end = start + ch.len_utf8();
        } else {
            end = text.len();
        }
    }

    let mut next = end;
    while next < text.len() && text.as_bytes()[next] == b' ' {
        next += 1;
    }
    if next == start {
        next = end.max(start + 1);
    }
    (end, next)
}

pub(crate) fn count_wrapped_lines(text: &str, max_chars: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut lines = 0usize;
    let mut start = 0usize;
    while start < text.len() {
        let (_, next) = wrap_line(text, start, max_chars);
        if next <= start {
            break;
        }
        lines += 1;
        start = next;
    }
    lines.max(1)
}

pub(crate) fn image_fit(width: usize, height: usize, max_w: usize, max_h: usize) -> (usize, usize) {
    if width == 0 || height == 0 || max_w == 0 {
        return (0, 0);
    }
    let mut draw_w = width;
    let mut draw_h = height;
    while draw_w > max_w || draw_h > max_h {
        draw_w = (draw_w + 1) / 2;
        draw_h = (draw_h + 1) / 2;
    }
    (draw_w.max(1), draw_h.max(1))
}

/// Parse a chmod spec into permission bits.
///
/// Accepts octal (`644`, `6444`), symbolic (`+x`, `u+w`, `go-r`, `a+r`) and a
/// bare `x` as shorthand for `a+x`.

pub(crate) fn chmod_mode(spec: &str, current: u16) -> Option<u16> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    if spec.chars().all(|ch| ch.is_ascii_digit()) {
        let value = u32::from_str_radix(spec, 8).ok()?;
        return Some((value & 0o777) as u16);
    }
    // `u+w,g-r` applies the clauses left to right, like chmod(1).
    if spec.contains(',') {
        let mut mode = current;
        for clause in spec.split(',') {
            if clause.trim().is_empty() {
                return None;
            }
            mode = chmod_clause(clause, mode)?;
        }
        return Some(mode);
    }
    chmod_clause(spec, current)
}

fn chmod_clause(spec: &str, current: u16) -> Option<u16> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    // A bare `rwx` sets the owner bits: no who prefix and no operator.
    let first = *spec.as_bytes().first()?;
    if matches!(first, b'r' | b'w' | b'x') && spec.len() <= 3 {
        let mut bits = 0u16;
        for &ch in spec.as_bytes() {
            bits |= match ch {
                b'r' => 0o400,
                b'w' => 0o200,
                b'x' => 0o100,
                _ => return None,
            };
        }
        return Some(bits);
    }

    // Symbolic form: [ugoa][+-=][rwx]
    let bytes = spec.as_bytes();
    let mut who = 0u16; // bit mask of the owner classes touched
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'u' => who |= 0o700,
            b'g' => who |= 0o070,
            b'o' => who |= 0o007,
            b'a' => who |= 0o777,
            _ => break,
        }
        index += 1;
    }
    if who == 0 {
        who = 0o777;
    }
    let Some(&op) = bytes.get(index) else {
        return None;
    };
    if op != b'+' && op != b'-' && op != b'=' {
        return None;
    }
    let mut perms = 0u16;
    for &ch in &bytes[index + 1..] {
        perms |= match ch {
            b'r' => 0o444,
            b'w' => 0o222,
            b'x' => 0o111,
            b'X' => 0o111,
            b's' | b't' => 0,
            _ => return None,
        };
    }
    let perms = perms & who;
    Some(match op {
        b'+' => current | perms,
        b'-' => current & !perms,
        _ => (current & !who) | perms,
    })
}

/// Percent-encode one GET parameter (`+` for spaces).

pub(crate) fn url_encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
}

/// `*` and `?` wildcard match for one path component.

pub(crate) fn glob_match(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let mut pi = 0usize;
    let mut ni = 0usize;
    let mut star: Option<(usize, usize)> = None;
    while ni < name.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == name[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((star_pi, star_ni)) = star {
            pi = star_pi + 1;
            ni = star_ni + 1;
            star = Some((star_pi, star_ni + 1));
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// Borrow at most `max_chars` characters of `text`, never splitting one.

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Extensions the built-in editor can handle.

pub(crate) fn is_text_path(path: &str) -> bool {
    const EXTENSIONS: [&str; 10] = [
        ".txt", ".md", ".css", ".js", ".sh", ".rs", ".toml", ".ini", ".cfg", ".log",
    ];
    EXTENSIONS.iter().any(|extension| path.ends_with(extension))
}

/// Case-insensitive search for a literal substring.
///
/// Returns `(char offset, char length)` pairs in the original text, in order
/// and without overlaps. Backs the browser's find bar (Ctrl+F).
pub(crate) fn find_all(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    fn lower(c: char) -> char {
        c.to_lowercase().next().unwrap_or(c)
    }
    let needle: Vec<char> = needle.chars().map(lower).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let hay: Vec<char> = haystack.chars().collect();
    let mut hits = Vec::new();
    let mut at = 0usize;
    while at + needle.len() <= hay.len() {
        if (0..needle.len()).all(|k| lower(hay[at + k]) == needle[k]) {
            hits.push((at, needle.len()));
            at += needle.len();
        } else {
            at += 1;
        }
    }
    hits
}

/// ASCII case-insensitive search over raw bytes.
///
/// The editor keeps its buffer as bytes, so this variant never assumes valid
/// UTF-8. Returns `(byte offset, byte length)` pairs in order.
pub(crate) fn find_all_bytes(haystack: &[u8], needle: &[u8]) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    if needle.is_empty() || needle.len() > haystack.len() {
        return hits;
    }
    let mut at = 0usize;
    while at + needle.len() <= haystack.len() {
        let found = (0..needle.len()).all(|k| {
            haystack[at + k].to_ascii_lowercase() == needle[k].to_ascii_lowercase()
        });
        if found {
            hits.push((at, needle.len()));
            at += needle.len();
        } else {
            at += 1;
        }
    }
    hits
}

/// Strip leading and trailing ASCII whitespace from a byte slice.

pub(crate) fn trim_bytes(bytes: &[u8]) -> &[u8] {
    let mut start = 0usize;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &bytes[start..end]
}
