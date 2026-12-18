//! The 5x7 bitmap font: glyph rows, case handling and accented letters.
//! No framebuffer access, so it can be unit tested on the host.

pub(crate) fn lowercase_rows(byte: u8) -> [u8; 7] {
    match byte {
        b'a' => [0b00000, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111, 0b00000],
        b'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b11110, 0b00000],
        b'c' => [0b00000, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110, 0b00000],
        b'd' => [0b00001, 0b00001, 0b01111, 0b10001, 0b10001, 0b01111, 0b00000],
        b'e' => [0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110, 0b00000],
        b'f' => [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b00000],
        b'g' => [0b00000, 0b01111, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        b'h' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b00000],
        b'i' => [0b00100, 0b00000, 0b01100, 0b00100, 0b00100, 0b01110, 0b00000],
        b'j' => [0b00010, 0b00000, 0b00110, 0b00010, 0b00010, 0b10010, 0b01100],
        b'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        b'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110, 0b00000],
        b'm' => [0b00000, 0b11010, 0b10101, 0b10101, 0b10101, 0b10101, 0b00000],
        b'n' => [0b00000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b00000],
        b'o' => [0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110, 0b00000],
        b'p' => [0b00000, 0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000],
        b'q' => [0b00000, 0b01111, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001],
        b'r' => [0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000, 0b00000],
        b's' => [0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110, 0b00000],
        b't' => [0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110, 0b00000],
        b'u' => [0b00000, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101, 0b00000],
        b'v' => [0b00000, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0b00000],
        b'w' => [0b00000, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010, 0b00000],
        b'x' => [0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b00000],
        b'y' => [0b00000, 0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        b'z' => [0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111, 0b00000],
        _ => [0b01110, 0b10001, 0b10101, 0b10101, 0b10001, 0b10001, 0b01110],
    }
}

pub(crate) fn with_accent(base: [u8; 7], accent: u8) -> [u8; 7] {
    if base[0] == 0 {
        let mut out = base;
        out[0] = accent;
        out
    } else {
        [
            accent, base[0], base[1], base[2], base[3], base[4], base[6],
        ]
    }
}

/// Latin-2 accented glyphs for the Hungarian letters.

pub(crate) const ACCENT_ACUTE: u8 = 0b00110;
pub(crate) const ACCENT_UMLAUT: u8 = 0b01010;
pub(crate) const ACCENT_DOUBLE: u8 = 0b10101;

pub(crate) fn accented_rows(byte: u8) -> [u8; 7] {
    match byte {
        // Lowercase: acute.
        0xE1 => with_accent(lowercase_rows(b'a'), ACCENT_ACUTE),
        0xE9 => with_accent(lowercase_rows(b'e'), ACCENT_ACUTE),
        0xED => [ACCENT_ACUTE, 0b00000, 0b01100, 0b00100, 0b00100, 0b01110, 0b00000],
        0xF3 => with_accent(lowercase_rows(b'o'), ACCENT_ACUTE),
        0xFA => with_accent(lowercase_rows(b'u'), ACCENT_ACUTE),
        // Lowercase: umlaut and double acute.
        0xF6 => with_accent(lowercase_rows(b'o'), ACCENT_UMLAUT),
        0xFC => with_accent(lowercase_rows(b'u'), ACCENT_UMLAUT),
        0xF5 => with_accent(lowercase_rows(b'o'), ACCENT_DOUBLE),
        0xFB => with_accent(lowercase_rows(b'u'), ACCENT_DOUBLE),
        // Uppercase forms.
        0xC1 => with_accent(uppercase_rows(b'A'), ACCENT_ACUTE),
        0xC9 => with_accent(uppercase_rows(b'E'), ACCENT_ACUTE),
        0xCD => [ACCENT_ACUTE, 0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        0xD3 => with_accent(uppercase_rows(b'O'), ACCENT_ACUTE),
        0xDA => with_accent(uppercase_rows(b'U'), ACCENT_ACUTE),
        0xD6 => with_accent(uppercase_rows(b'O'), ACCENT_UMLAUT),
        0xDC => with_accent(uppercase_rows(b'U'), ACCENT_UMLAUT),
        0xD5 => with_accent(uppercase_rows(b'O'), ACCENT_DOUBLE),
        0xDB => with_accent(uppercase_rows(b'U'), ACCENT_DOUBLE),
        _ => [0b01110, 0b10001, 0b10101, 0b10101, 0b10001, 0b10001, 0b01110],
    }
}

/// Map one Unicode character to the Latin-2 byte the glyph table uses.
///
/// Page text is UTF-8, while the 5x7 font is indexed by Latin-2 code points.
/// This is the bridge between the two: Hungarian letters keep their accent,
/// common typographic marks fold into ASCII, and anything the font cannot draw
/// becomes `?`.
pub(crate) fn latin2_for(ch: char) -> Option<u8> {
    if ch.is_ascii() {
        return Some(ch as u8);
    }
    let byte = match ch {
        // Hungarian lowercase.
        '\u{00E1}' => 0xE1,
        '\u{00E9}' => 0xE9,
        '\u{00ED}' => 0xED,
        '\u{00F3}' => 0xF3,
        '\u{00F6}' => 0xF6,
        '\u{0151}' => 0xF5,
        '\u{00FA}' => 0xFA,
        '\u{00FC}' => 0xFC,
        '\u{0171}' => 0xFB,
        // Hungarian uppercase.
        '\u{00C1}' => 0xC1,
        '\u{00C9}' => 0xC9,
        '\u{00CD}' => 0xCD,
        '\u{00D3}' => 0xD3,
        '\u{00D6}' => 0xD6,
        '\u{0150}' => 0xD5,
        '\u{00DA}' => 0xDA,
        '\u{00DC}' => 0xDC,
        '\u{0170}' => 0xDB,
        // Typographic punctuation from web pages.
        '\u{00A0}' => b' ',
        '\u{2013}' | '\u{2014}' => b'-',
        '\u{2018}' | '\u{2019}' => b'\'',
        '\u{201C}' | '\u{201D}' => b'"',
        '\u{2026}' => b'.',
        '\u{2022}' => b'*',
        '\u{00B7}' | '\u{00A7}' => 0xA7,
        '\u{00B0}' => 0xB0,
        '\u{00D7}' => 0xD7,
        '\u{00F7}' => 0xF7,
        '\u{20AC}' => 0xA4,
        _ => return None,
    };
    Some(byte)
}

/// The inverse of [`latin2_for`] for the letters a keyboard can produce.
pub(crate) fn latin2_char(byte: u8) -> Option<char> {
    let ch = match byte {
        0xC1 => '\u{00C1}',
        0xC9 => '\u{00C9}',
        0xCD => '\u{00CD}',
        0xD3 => '\u{00D3}',
        0xD5 => '\u{0150}',
        0xD6 => '\u{00D6}',
        0xDA => '\u{00DA}',
        0xDB => '\u{0170}',
        0xDC => '\u{00DC}',
        0xE1 => '\u{00E1}',
        0xE9 => '\u{00E9}',
        0xED => '\u{00ED}',
        0xF3 => '\u{00F3}',
        0xF5 => '\u{0151}',
        0xF6 => '\u{00F6}',
        0xFA => '\u{00FA}',
        0xFB => '\u{0171}',
        0xFC => '\u{00FC}',
        0xA4 => '\u{20AC}',
        0xA7 => '\u{00A7}',
        0xB0 => '\u{00B0}',
        0xD7 => '\u{00D7}',
        0xF7 => '\u{00F7}',
        _ => return None,
    };
    Some(ch)
}

pub(crate) fn font_rows(byte: u8) -> [u8; 7] {
    match byte {
        b'a'..=b'z' => lowercase_rows(byte),
        0xA4 | 0xA7 | 0xB0 | 0xD0 | 0xD7 | 0xF0 | 0xF7 => uppercase_rows(byte),
        // Latin-2 accented letters used by the Hungarian keyboard.
        0xC1 | 0xC9 | 0xCD | 0xD3 | 0xD5 | 0xD6 | 0xDA | 0xDB | 0xDC => accented_rows(byte),
        0xE1 | 0xE9 | 0xED | 0xF3 | 0xF5 | 0xF6 | 0xFA | 0xFB | 0xFC => accented_rows(byte),
        _ => uppercase_rows(byte.to_ascii_uppercase()),
    }
}

pub(crate) fn uppercase_rows(byte: u8) -> [u8; 7] {
    match byte {
        b'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        // Symbols the Hungarian AltGr layer produces (Latin-2 codes).
        0xA7 => [0b00110, 0b01001, 0b01000, 0b00110, 0b00010, 0b10010, 0b01100],
        0xB0 => [0b01100, 0b10010, 0b10010, 0b01100, 0b00000, 0b00000, 0b00000],
        0xD7 => [0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b00000],
        0xF7 => [0b00000, 0b00100, 0b00000, 0b11111, 0b00000, 0b00100, 0b00000],
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        b':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        b'!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        b'+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        b'-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        b'.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00110, 0b00110],
        b',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b01000],
        b'/' => [0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000],
        b'?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        b'[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        b']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        b'\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        b'"' => [0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        b'<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        b'>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        b'_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        b'\\' => [0b10000, 0b10000, 0b01000, 0b00100, 0b00010, 0b00001, 0b00001],
        b'*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        b';' => [0b00000, 0b00100, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        b'|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        _ => [0; 7],
    }
}
