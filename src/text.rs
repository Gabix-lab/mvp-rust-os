//! Real outline text: TrueType glyphs rasterized, cached and blended.
//!
//! The desktop chrome (terminal, editor, taskbar, menus) keeps the 5x7 bitmap
//! font: it is a fixed grid and its layout hangs off that grid. Web pages use
//! this engine instead, so a page reads like a page: proportional letters,
//! real pixel sizes, bold runs and antialiased edges.
//!
//! Glyphs are rasterized once per (character, size, face) and kept in a small
//! cache, because a page repaints on every scroll step and the guest CPU is
//! emulated. Text is measured with the same advances the renderer uses, so
//! wrapping, link hit boxes and the find highlight all agree with the pixels.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use spin::Mutex;

/// DejaVu Sans: the page's body and headings.
static REGULAR_BYTES: &[u8] = include_bytes!("../assets/DejaVuSans.ttf");
/// DejaVu Sans Bold: `<b>`, `<strong>` and CSS `font-weight: bold`.
static BOLD_BYTES: &[u8] = include_bytes!("../assets/DejaVuSans-Bold.ttf");
/// DejaVu Sans Mono: `<pre>`, `<code>` and file contents.
static MONO_BYTES: &[u8] = include_bytes!("../assets/DejaVuSansMono.ttf");

/// Which of the three bundled faces a run is drawn with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Regular,
    Bold,
    Mono,
}

impl Face {
    fn index(self) -> u8 {
        match self {
            Face::Regular => 0,
            Face::Bold => 1,
            Face::Mono => 2,
        }
    }
}

/// Vertical metrics of one size, in whole pixels.
#[derive(Clone, Copy)]
pub struct Metrics {
    /// Distance from the top of the line box down to the baseline.
    pub ascent: isize,
    /// Full line box, including descent and the font's line gap.
    pub line_h: usize,
}

struct Cached {
    /// Horizontal advance in pixels, fractional part included.
    advance: f32,
    /// Left edge of the coverage bitmap, relative to the pen position.
    left: i16,
    /// Top edge of the coverage bitmap, relative to the baseline (negative
    /// means above it).
    top: i16,
    w: u16,
    h: u16,
    /// One byte of coverage (0-255) per pixel, row major.
    coverage: Vec<u8>,
}

struct Engine {
    faces: [FontRef<'static>; 3],
    /// Keyed by (size in tenths of a pixel, face, char).
    cache: BTreeMap<(u16, u8, u32), Cached>,
}

// The engine is only ever touched from the main thread (the UI pump included);
// the mutex keeps the borrow rules honest without any real contention.
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

fn with_engine<T>(f: impl FnOnce(&mut Engine) -> T) -> T {
    let mut guard = ENGINE.lock();
    if guard.is_none() {
        let faces = [
            FontRef::try_from_slice(REGULAR_BYTES).expect("bundled sans font parses"),
            FontRef::try_from_slice(BOLD_BYTES).expect("bundled bold font parses"),
            FontRef::try_from_slice(MONO_BYTES).expect("bundled mono font parses"),
        ];
        *guard = Some(Engine {
            faces,
            cache: BTreeMap::new(),
        });
    }
    f(guard.as_mut().expect("engine initialised above"))
}

/// Rasterize one glyph and hand back its cached metrics and coverage.
fn glyph(engine: &mut Engine, ch: char, px: usize, face: Face) -> (f32, i16, i16, u16, u16) {
    let key = (px as u16 * 10, face.index(), ch as u32);
    if let Some(hit) = engine.cache.get(&key) {
        return (hit.advance, hit.left, hit.top, hit.w, hit.h);
    }

    // Keep the cache bounded: a long browse session would otherwise collect
    // every size and character it ever saw.
    if engine.cache.len() > 2400 {
        engine.cache.clear();
    }

    let font = &engine.faces[face.index() as usize];
    let scale = PxScale::from(px as f32);
    let scaled = font.as_scaled(scale);
    let id = font.glyph_id(ch);
    let advance = scaled.h_advance(id);

    let mut entry = Cached {
        advance,
        left: 0,
        top: 0,
        w: 0,
        h: 0,
        coverage: Vec::new(),
    };

    // Whitespace has an advance but no ink.
    if let Some(outline) = scaled.outline_glyph(id.with_scale(scale)) {
        let bounds = outline.px_bounds();
        let left = libm::floorf(bounds.min.x);
        let top = libm::floorf(bounds.min.y);
        let w = libm::ceilf(bounds.max.x - left).max(0.0) as usize;
        let h = libm::ceilf(bounds.max.y - top).max(0.0) as usize;
        if w > 0 && h > 0 && w < 512 && h < 512 {
            let mut coverage = vec![0u8; w * h];
            outline.draw(|gx, gy, c| {
                let (gx, gy) = (gx as usize, gy as usize);
                if gx < w && gy < h {
                    let value = c * 255.0 + 0.5;
                    coverage[gy * w + gx] = if value > 255.0 { 255 } else { value as u8 };
                }
            });
            entry.left = left as i16;
            entry.top = top as i16;
            entry.w = w as u16;
            entry.h = h as u16;
            entry.coverage = coverage;
        }
    }

    let result = (entry.advance, entry.left, entry.top, entry.w, entry.h);
    engine.cache.insert(key, entry);
    result
}

/// Baseline offset and line box for a size.
pub fn metrics(px: usize, face: Face) -> Metrics {
    let px = px.max(4);
    with_engine(|engine| {
        let scaled = engine.faces[face.index() as usize].as_scaled(PxScale::from(px as f32));
        let ascent = libm::ceilf(scaled.ascent()) as isize;
        let descent = libm::ceilf(scaled.descent()) as isize;
        let gap = libm::roundf(scaled.line_gap()) as isize;
        let line_h = (ascent - descent + gap).max(px as isize + 2) as usize;
        Metrics { ascent, line_h }
    })
}

/// Width of a run in pixels, rounded up to a whole pixel.
pub fn width(text: &str, px: usize, face: Face) -> usize {
    let px = px.max(4);
    with_engine(|engine| {
        let mut total = 0.0f32;
        for ch in text.chars() {
            if ch == '\t' {
                let space = glyph(engine, ' ', px, face).0;
                total += space * 4.0;
                continue;
            }
            total += glyph(engine, ch, px, face).0;
        }
        libm::ceilf(total) as usize
    })
}

/// Draw a run with the pen at `x` and the top of the line box at `y`.
///
/// `plot` receives absolute pixel coordinates and a coverage value; the caller
/// owns the pixel format and does the blending. Returns the width drawn.
pub fn draw(
    text: &str,
    x: isize,
    y: isize,
    px: usize,
    face: Face,
    mut plot: impl FnMut(isize, isize, u8),
) -> usize {
    let px = px.max(4);
    let metrics = metrics(px, face);
    with_engine(|engine| {
        let mut pen = x as f32;
        for ch in text.chars() {
            if ch == '\t' {
                pen += glyph(engine, ' ', px, face).0 * 4.0;
                continue;
            }
            let (advance, _left, _top, w, h) = glyph(engine, ch, px, face);
            if w > 0 && h > 0 {
                let key = (px as u16 * 10, face.index(), ch as u32);
                if let Some(entry) = engine.cache.get(&key) {
                    let base = y + metrics.ascent;
                    for row in 0..entry.h as usize {
                        let py = base + entry.top as isize + row as isize;
                        for col in 0..entry.w as usize {
                            let coverage = entry.coverage[row * entry.w as usize + col];
                            if coverage > 0 {
                                plot(
                                    pen as isize + entry.left as isize + col as isize,
                                    py,
                                    coverage,
                                );
                            }
                        }
                    }
                }
            }
            pen += advance;
        }
        libm::ceilf(pen - x as f32) as usize
    })
}

/// Width-aware word wrapping, mirroring `util::wrap_line`'s contract:
/// returns the end of the line (exclusive) and where the next line starts.
pub fn wrap(text: &str, start: usize, px: usize, face: Face, max_px: usize) -> (usize, usize) {
    let px = px.max(4);
    let max_px = max_px.max(px);
    with_engine(|engine| {
        let mut used = 0.0f32;
        let mut end = start;
        let mut last_space = None;
        for (offset, ch) in text[start..].char_indices() {
            let advance = if ch == '\t' {
                glyph(engine, ' ', px, face).0 * 4.0
            } else {
                glyph(engine, ch, px, face).0
            };
            if used + advance > max_px as f32 && end > start {
                break;
            }
            used += advance;
            if ch == ' ' {
                last_space = Some(start + offset);
            }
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
    })
}

/// Number of lines a run wraps to at the given width.
pub fn count_lines(text: &str, px: usize, face: Face, max_px: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut lines = 0usize;
    let mut start = 0usize;
    while start < text.len() {
        let (_, next) = wrap(text, start, px, face, max_px);
        lines += 1;
        if next <= start {
            break;
        }
        start = next;
    }
    lines
}

/// Byte length of the longest prefix of `text` that fits in `max_px`.
///
/// Used for cells and labels, where text is clipped rather than wrapped.
pub fn fit(text: &str, px: usize, face: Face, max_px: usize) -> usize {
    let px = px.max(4);
    with_engine(|engine| {
        let mut used = 0.0f32;
        let mut end = 0usize;
        for (offset, ch) in text.char_indices() {
            let advance = glyph(engine, ch, px, face).0;
            if used + advance > max_px as f32 {
                break;
            }
            used += advance;
            end = offset + ch.len_utf8();
        }
        end
    })
}
