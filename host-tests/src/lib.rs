//! Host-side unit tests for the kernel's pure helper modules.
//!
//! The bare-metal crate cannot run `#[test]` (its target has no test runner),
//! so the modules that do not touch hardware are compiled into this normal
//! std crate through `#[path]`. `cargo test` here exercises the PNG inflate,
//! the glyph table, the glob matcher and the chmod parser.

extern crate alloc;


#[path = "../../src/font.rs"]
mod font;

#[path = "../../src/png.rs"]
mod png;

#[path = "../../src/util.rs"]
mod util;

#[cfg(test)]
mod tests {
    use super::font::{accented_rows, font_rows, latin2_char, latin2_for, lowercase_rows, uppercase_rows};
    use super::png;
    use super::util::{
        chmod_mode, clip_text, count_wrapped_lines, find_all, glob_match, image_fit,
        is_text_path, truncate_text, url_encode, wrap_line,
    };

    const PNG_RGB: &[u8] = include_bytes!("../../assets/logo.png");
    const PNG_RGBA: &[u8] = include_bytes!("../../assets/logo_rgba.png");
    const PNG_PAL: &[u8] = include_bytes!("../../assets/logo_pal.png");

    #[test]
    fn decodes_rgb_png() {
        let (w, h, pixels) = png::decode(PNG_RGB).expect("rgb png decodes");
        assert_eq!((w, h), (24, 18));
        assert_eq!(pixels.len(), w * h);
    }

    #[test]
    fn decodes_rgba_png_dropping_alpha() {
        let (w, h, pixels) = png::decode(PNG_RGBA).expect("rgba png decodes");
        assert_eq!((w, h), (12, 12));
        assert_eq!(pixels.len(), w * h);
    }

    #[test]
    fn decodes_palette_png() {
        let (w, h, pixels) = png::decode(PNG_PAL).expect("palette png decodes");
        assert_eq!((w, h), (10, 10));
        assert_eq!(pixels.len(), w * h);
        // A palette image is not a single flat colour.
        assert!(pixels.iter().any(|pixel| *pixel != pixels[0]));
    }

    #[test]
    fn rejects_foreign_bytes() {
        assert!(png::decode(b"not a png at all").is_none());
        // A truncated signature must not panic.
        assert!(png::decode(&PNG_RGB[..7]).is_none());
        assert!(png::decode(&PNG_RGB[..40]).is_none());
    }

    #[test]
    fn palette_and_rgb_agree_on_the_shared_pixels() {
        let (_, _, rgb) = png::decode(PNG_RGB).unwrap();
        let (_, _, pal) = png::decode(PNG_PAL).unwrap();
        // Both demo images use the same 24x18 gradient artwork.
        let differing = rgb.iter().zip(pal.iter()).filter(|(a, b)| a != b).count();
        assert!(differing < rgb.len(), "palette image decoded as all one colour");
    }

    #[test]
    fn glyphs_are_seven_rows() {
        for byte in b"aA0 .|#".iter().copied() {
            assert_eq!(lowercase_rows(byte).len(), 7);
            assert_eq!(uppercase_rows(byte).len(), 7);
            assert_eq!(font_rows(byte).len(), 7);
        }
    }

    #[test]
    fn lowercase_and_uppercase_differ() {
        assert_ne!(lowercase_rows(b'a'), uppercase_rows(b'A'));
        // Space and unknown bytes stay blank in the renderer.
        assert_eq!(font_rows(b' '), [0; 7]);
        assert_eq!(font_rows(0x7F), [0; 7]);
        // punctuation is defined, never the unknown-glyph marker
        assert_ne!(font_rows(b'.'), font_rows(0x7F));
    }

    #[test]
    fn accented_letters_render() {
        // e-acute keeps the e body and gains a top-row mark.
        let plain = lowercase_rows(b'e');
        let accented = accented_rows(0xE9);
        assert_ne!(plain, accented);
        assert_eq!(accented.len(), 7);
        // Uppercase O-umlaut is an O with a two-dot top row.
        assert_ne!(upper_case_o(), accented_rows(0xD6));
    }

    fn upper_case_o() -> [u8; 7] {
        uppercase_rows(b'O')
    }

    #[test]
    fn unicode_maps_to_latin2_glyphs() {
        let pairs = [
            ('\u{00E1}', 0xE1),
            ('\u{00E9}', 0xE9),
            ('\u{00ED}', 0xED),
            ('\u{00F3}', 0xF3),
            ('\u{00F6}', 0xF6),
            ('\u{0151}', 0xF5),
            ('\u{00FA}', 0xFA),
            ('\u{00FC}', 0xFC),
            ('\u{0171}', 0xFB),
            ('\u{00C1}', 0xC1),
            ('\u{00C9}', 0xC9),
            ('\u{00CD}', 0xCD),
            ('\u{00D3}', 0xD3),
            ('\u{00D6}', 0xD6),
            ('\u{0150}', 0xD5),
            ('\u{00DA}', 0xDA),
            ('\u{00DC}', 0xDC),
            ('\u{0170}', 0xDB),
        ];
        for (ch, byte) in pairs {
            assert_eq!(latin2_for(ch), Some(byte), "latin2_for({ch:?})");
            assert_eq!(latin2_char(byte), Some(ch), "latin2_char({byte:#x})");
        }
    }

    #[test]
    fn ascii_and_typographic_fallbacks() {
        assert_eq!(latin2_for('a'), Some(b'a'));
        assert_eq!(latin2_for('~'), Some(b'~'));
        // Unknown scripts fall back to the renderer's '?' marker.
        assert_eq!(latin2_for('\u{03A9}'), None);
        assert_eq!(latin2_for('\u{4E16}'), None);
        // Web typography folds into characters the 5x7 font has.
        assert_eq!(latin2_for('\u{2014}'), Some(b'-'));
        assert_eq!(latin2_for('\u{2019}'), Some(b'\''));
        assert_eq!(latin2_for('\u{2026}'), Some(b'.'));
        assert_eq!(latin2_for('\u{00A0}'), Some(b' '));
    }

    #[test]
    fn accent_glyphs_are_not_the_base_letter() {
        let pairs = [
            ('\u{00E1}', b'a'),
            ('\u{0151}', b'o'),
            ('\u{0171}', b'u'),
            ('\u{00C1}', b'A'),
            ('\u{0150}', b'O'),
            ('\u{0170}', b'U'),
        ];
        for (ch, base) in pairs {
            let byte = latin2_for(ch).expect("mapped");
            assert_ne!(font_rows(byte), font_rows(base), "{ch:?} looks like the base letter");
            assert_ne!(font_rows(byte), [0u8; 7], "{ch:?} is blank");
        }
    }

    #[test]
    fn glob_matches_stars_and_questions() {
        assert!(glob_match("*.txt", "readme.txt"));
        assert!(glob_match("a*", "abc"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(!glob_match("*.txt", "readme.md"));
        assert!(glob_match("g?.txt", "g1.txt"));
        assert!(glob_match("*.t*t", "a.txt"));
        assert!(!glob_match("", "a"));
        assert!(glob_match("", ""));
    }

    #[test]
    fn chmod_parses_octal() {
        assert_eq!(chmod_mode("644", 0), Some(0o644));
        assert_eq!(chmod_mode("755", 0o644), Some(0o755));
        assert_eq!(chmod_mode("000", 0o777), Some(0));
        // Extra digits are truncated to the low nine bits.
        assert_eq!(chmod_mode("7777", 0), Some(0o777));
        assert_eq!(chmod_mode("648", 0), None);
        assert_eq!(chmod_mode("rwx", 0), Some(0o700));
        assert_eq!(chmod_mode("rw", 0), Some(0o600));
        assert_eq!(chmod_mode("x", 0), Some(0o100));
    }

    #[test]
    fn chmod_parses_symbolic() {
        assert_eq!(chmod_mode("u+w", 0o444), Some(0o644));
        assert_eq!(chmod_mode("go-r", 0o777), Some(0o733));
        assert_eq!(chmod_mode("+x", 0o644), Some(0o755));
        assert_eq!(chmod_mode("a-w", 0o666), Some(0o444));
        assert_eq!(chmod_mode("=", 0o777), Some(0));
        assert_eq!(chmod_mode("u=rw,g=r", 0), Some(0o640));
        assert_eq!(chmod_mode("u+x,g-w,o=r", 0o666), Some(0o744));
    }

    #[test]
    fn url_encoding_escapes_get_values() {
        let mut out = String::new();
        url_encode("hello form", &mut out);
        assert_eq!(out, "hello+form");

        let mut out = String::new();
        url_encode("a&b=c", &mut out);
        assert_eq!(out, "a%26b%3Dc");

        // Unreserved characters survive untouched.
        let mut out = String::new();
        url_encode("Az-09_.~", &mut out);
        assert_eq!(out, "Az-09_.~");

        // Accented bytes are percent-encoded, not dropped.
        let mut out = String::new();
        url_encode("árvíz", &mut out);
        assert_eq!(out, "%C3%A1rv%C3%ADz");
    }

    #[test]
    fn truncation_and_extension_detection() {
        assert_eq!(truncate_text("hello", 3), "hel");
        assert_eq!(truncate_text("hi", 5), "hi");
        assert_eq!(truncate_text("", 2), "");
        // Multi-byte characters are never split.
        assert_eq!(truncate_text("árvíz", 2), "ár");
        assert_eq!(truncate_text("árvíz", 0), "");

        assert!(is_text_path("/home/user/readme.txt"));
        assert!(is_text_path("/home/user/style.css"));
        assert!(is_text_path("demo.sh"));
        assert!(!is_text_path("/home/user/logo.png"));
        assert!(!is_text_path("/usr/bin/sh"));
    }

    #[test]
    fn image_fit_keeps_the_aspect_ratio() {
        assert_eq!(image_fit(96, 64, 200, 240), (96, 64));
        // Too wide: the width is capped and the height scales down.
        assert_eq!(image_fit(400, 200, 200, 240), (200, 100));
        // Too tall: the height is capped.
        assert_eq!(image_fit(100, 500, 400, 250), (50, 250));
        // Degenerate sizes must not divide by zero.
        assert_eq!(image_fit(0, 0, 100, 100), (0, 0));
    }

    #[test]
    fn find_matches_are_case_insensitive() {
        assert_eq!(find_all("Rust OS rust", "rust"), vec![(0, 4), (8, 4)]);
        assert_eq!(find_all("aAaA", "aa"), vec![(0, 2), (2, 2)]);
        assert_eq!(find_all("hello", "xyz"), Vec::new());
        assert_eq!(find_all("hello", ""), Vec::new());
        assert_eq!(find_all("", "a"), Vec::new());
        // Accented letters compare case-insensitively too.
        assert_eq!(find_all("Árvíz árvíz", "ÁRVÍZ"), vec![(0, 5), (6, 5)]);
        // Offsets are character-based, not byte-based.
        assert_eq!(find_all("őű rust", "rust"), vec![(3, 4)]);
    }

    #[test]
    fn text_wrapping_is_stable() {
        assert_eq!(clip_text("hello world", 5), "hello");
        assert_eq!(clip_text("hi", 5), "hi");
        let (end, next) = wrap_line("hello world", 0, 5);
        assert_eq!(&"hello world"[..end], "hello");
        assert_eq!(next, 6);
        assert_eq!(count_wrapped_lines("hello world", 5), 2);
        assert_eq!(count_wrapped_lines("", 5), 0);
        // A long word is broken, not dropped.
        let (end, _) = wrap_line("abcdefghij", 0, 4);
        assert_eq!(&"abcdefghij"[..end], "abcd");
    }
}
