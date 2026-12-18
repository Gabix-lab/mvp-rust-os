//! PS/2 keyboard scancode decoding and a small IRQ-safe key queue.
//!
//! The 8042 is configured for translated scancode set 1. The IRQ handler only
//! decodes bytes and pushes printable ASCII (or a few control keys) into a
//! single-producer/single-consumer ring buffer; the desktop consumes it from
//! the main loop.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};

pub const KEY_BACKSPACE: u8 = 0x08;
pub const KEY_TAB: u8 = 0x09;
pub const KEY_ENTER: u8 = b'\n';
pub const KEY_ESCAPE: u8 = 0x1B;

pub const KEY_UP: u8 = 0x80;
pub const KEY_DOWN: u8 = 0x81;
pub const KEY_LEFT: u8 = 0x82;
pub const KEY_RIGHT: u8 = 0x83;
pub const KEY_DELETE: u8 = 0x84;
pub const KEY_PAGE_UP: u8 = 0x85;
pub const KEY_PAGE_DOWN: u8 = 0x86;
pub const KEY_HOME: u8 = 0x87;
pub const KEY_END: u8 = 0x88;
/// Ctrl+Backspace and Ctrl+Delete: delete a whole word.
pub const KEY_CTRL_BACKSPACE: u8 = 0x89;
pub const KEY_CTRL_DELETE: u8 = 0x8A;
/// Alt+Tab task switch: forward, reverse, and the Alt release that commits it.
pub const KEY_ALT_TAB: u8 = 0x8B;
pub const KEY_ALT_SHIFT_TAB: u8 = 0x8C;
pub const KEY_ALT_RELEASE: u8 = 0x8D;
/// Alt+F4: close the focused window.
pub const KEY_ALT_F4: u8 = 0x8E;
/// Alt+Space: the window menu (restore / minimise / maximise / close).
pub const KEY_ALT_SPACE: u8 = 0x8F;

/// Shifted motion keys, used for text selection.
pub const KEY_SHIFT_LEFT: u8 = 0x90;
pub const KEY_SHIFT_RIGHT: u8 = 0x91;
pub const KEY_SHIFT_UP: u8 = 0x92;
pub const KEY_SHIFT_DOWN: u8 = 0x93;
pub const KEY_SHIFT_HOME: u8 = 0x94;
pub const KEY_SHIFT_END: u8 = 0x95;

/// Ctrl+letter arrives as its ASCII control code.
pub const KEY_CTRL_C: u8 = 0x03;
pub const KEY_CTRL_L: u8 = 0x0C;
pub const KEY_CTRL_S: u8 = 0x13;
pub const KEY_CTRL_V: u8 = 0x16;
pub const KEY_CTRL_X: u8 = 0x18;
pub const KEY_CTRL_R: u8 = 0x12;
pub const KEY_CTRL_A: u8 = 0x01;
pub const KEY_CTRL_B: u8 = 0x02;
pub const KEY_CTRL_D: u8 = 0x04;
pub const KEY_CTRL_F: u8 = 0x06;
pub const KEY_CTRL_Z: u8 = 0x1A;

/// Keyboard layouts. US stays the default so paths and flags type as before;
/// `keyb hu` switches to the Hungarian letter layout.
pub const LAYOUT_US: u8 = 0;
pub const LAYOUT_HU: u8 = 1;

const QUEUE_SIZE: usize = 128;
static QUEUE: [AtomicU8; QUEUE_SIZE] = [const { AtomicU8::new(0) }; QUEUE_SIZE];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);

static LEFT_SHIFT: AtomicBool = AtomicBool::new(false);
static RIGHT_SHIFT: AtomicBool = AtomicBool::new(false);
static RIGHT_ALT: AtomicBool = AtomicBool::new(false);
/// Left Alt is the task-switch modifier (Alt+Tab, Alt+F4).
static LEFT_ALT: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicBool = AtomicBool::new(false);
static CAPS_LOCK: AtomicBool = AtomicBool::new(false);
static EXTENDED: AtomicBool = AtomicBool::new(false);
static LAYOUT: AtomicU8 = AtomicU8::new(LAYOUT_US);

pub fn layout() -> u8 {
    LAYOUT.load(Ordering::Relaxed)
}

pub fn set_layout(layout: u8) {
    LAYOUT.store(if layout == LAYOUT_HU { LAYOUT_HU } else { LAYOUT_US }, Ordering::Relaxed);
}

pub fn layout_name() -> &'static str {
    if layout() == LAYOUT_HU {
        "hu"
    } else {
        "us"
    }
}

fn push(key: u8) {
    let head = HEAD.load(Ordering::Relaxed);
    let next = (head + 1) % QUEUE_SIZE;
    if next == TAIL.load(Ordering::Acquire) {
        return; // queue full: drop the newest key
    }
    QUEUE[head].store(key, Ordering::Relaxed);
    HEAD.store(next, Ordering::Release);
}

/// Pop the oldest key, if any. Safe to call from the main loop.
pub fn pop() -> Option<u8> {
    let tail = TAIL.load(Ordering::Relaxed);
    if tail == HEAD.load(Ordering::Acquire) {
        return None;
    }
    let key = QUEUE[tail].load(Ordering::Relaxed);
    TAIL.store((tail + 1) % QUEUE_SIZE, Ordering::Release);
    Some(key)
}

static ESC_PRESSES: AtomicU32 = AtomicU32::new(0);

/// Number of Esc presses so far. A blocking load compares this against the
/// value it saw when it started, so Esc can abort it while the main loop is
/// still inside the network wait.
pub fn escape_presses() -> u32 {
    ESC_PRESSES.load(Ordering::Relaxed)
}

fn letter(lower: u8, shift: bool, caps: bool) -> u8 {
    if shift ^ caps {
        lower.to_ascii_uppercase()
    } else {
        lower
    }
}

fn symbol(normal: u8, shifted: u8, shift: bool) -> u8 {
    if shift {
        shifted
    } else {
        normal
    }
}

/// Either Shift key held. Used to turn motion keys into selection keys.
fn shift_down() -> bool {
    LEFT_SHIFT.load(Ordering::Relaxed) || RIGHT_SHIFT.load(Ordering::Relaxed)
}

/// Shift state for the mouse code: Shift+click extends a file selection.
pub fn shift_held() -> bool {
    shift_down()
}

/// Ctrl state for the mouse code: Ctrl+click toggles one file.
pub fn ctrl_held() -> bool {
    CTRL.load(Ordering::Relaxed)
}

/// Decode one translated set-1 scancode. Called from the IRQ1 handler.
pub fn handle_scancode(code: u8) {
    if code == 0xE0 {
        EXTENDED.store(true, Ordering::Relaxed);
        return;
    }
    if code == 0xE1 {
        return; // Pause/Break prefix; not used by the desktop
    }

    let extended = EXTENDED.swap(false, Ordering::Relaxed);

    if (code & 0x80) != 0 {
        // Key release. Only the shift and alt keys need state tracking.
        if !extended {
            match code {
                0x9D => CTRL.store(false, Ordering::Relaxed),
                0xAA => LEFT_SHIFT.store(false, Ordering::Relaxed),
                0xB6 => RIGHT_SHIFT.store(false, Ordering::Relaxed),
                0xB8 => {
                    if LEFT_ALT.swap(false, Ordering::Relaxed) {
                        // Releasing Alt commits an Alt+Tab switch in progress.
                        push(KEY_ALT_RELEASE);
                    }
                }
                _ => {}
            }
        }
        return;
    }

    if extended {
        match code {
            0x38 => {
                RIGHT_ALT.store(true, Ordering::Relaxed);
                return;
            }
            0xB8 => {
                RIGHT_ALT.store(false, Ordering::Relaxed);
                return;
            }
            0x1D => {
                CTRL.store(true, Ordering::Relaxed);
                return;
            }
            0x9D => {
                CTRL.store(false, Ordering::Relaxed);
                return;
            }
            0x1C => push(KEY_ENTER),
            0x48 => push(if shift_down() {
                KEY_SHIFT_UP
            } else {
                KEY_UP
            }),
            0x50 => push(if shift_down() {
                KEY_SHIFT_DOWN
            } else {
                KEY_DOWN
            }),
            0x4B => push(if shift_down() {
                KEY_SHIFT_LEFT
            } else {
                KEY_LEFT
            }),
            0x4D => push(if shift_down() {
                KEY_SHIFT_RIGHT
            } else {
                KEY_RIGHT
            }),
            0x53 => push(if CTRL.load(Ordering::Relaxed) {
                KEY_CTRL_DELETE
            } else {
                KEY_DELETE
            }),
            0x49 => push(KEY_PAGE_UP),
            0x51 => push(KEY_PAGE_DOWN),
            0x47 => push(if shift_down() {
                KEY_SHIFT_HOME
            } else {
                KEY_HOME
            }),
            0x4F => push(if shift_down() {
                KEY_SHIFT_END
            } else {
                KEY_END
            }),
            _ => {}
        }
        return;
    }

    match code {
        0x1D => CTRL.store(true, Ordering::Relaxed),
        0x2A => LEFT_SHIFT.store(true, Ordering::Relaxed),
        0x36 => RIGHT_SHIFT.store(true, Ordering::Relaxed),
        0x38 => LEFT_ALT.store(true, Ordering::Relaxed),
        0x3A => {
            let caps = CAPS_LOCK.load(Ordering::Relaxed);
            CAPS_LOCK.store(!caps, Ordering::Relaxed);
        }
        0x0E => push(if CTRL.load(Ordering::Relaxed) {
            KEY_CTRL_BACKSPACE
        } else {
            KEY_BACKSPACE
        }),
        0x39 if LEFT_ALT.load(Ordering::Relaxed) => push(KEY_ALT_SPACE),
        0x0F => {
            // Alt+Tab cycles the task switcher instead of sending a Tab.
            let shift =
                LEFT_SHIFT.load(Ordering::Relaxed) || RIGHT_SHIFT.load(Ordering::Relaxed);
            push(if LEFT_ALT.load(Ordering::Relaxed) {
                if shift {
                    KEY_ALT_SHIFT_TAB
                } else {
                    KEY_ALT_TAB
                }
            } else {
                KEY_TAB
            })
        }
        0x3E if LEFT_ALT.load(Ordering::Relaxed) => push(KEY_ALT_F4),
        0x1C => push(KEY_ENTER),
        0x01 => {
            ESC_PRESSES.fetch_add(1, Ordering::Relaxed);
            push(KEY_ESCAPE)
        }
        _ => {
            let shift =
                LEFT_SHIFT.load(Ordering::Relaxed) || RIGHT_SHIFT.load(Ordering::Relaxed);
            let caps = CAPS_LOCK.load(Ordering::Relaxed);
            if CTRL.load(Ordering::Relaxed) {
                if let Some(ascii) = translate(code, false, false) {
                    let lower = ascii.to_ascii_lowercase();
                    if lower.is_ascii_lowercase() {
                        push(lower & 0x1F);
                    }
                }
                return;
            }
            if RIGHT_ALT.load(Ordering::Relaxed) {
                let accented = if layout() == LAYOUT_HU {
                    altgr_hu(code, shift ^ caps)
                } else {
                    altgr(code, shift ^ caps)
                };
                if let Some(accented) = accented {
                    push(accented);
                }
                return;
            }
            if let Some(ascii) = translate(code, shift, caps) {
                push(ascii);
            }
        }
    }
}

fn translate(code: u8, shift: bool, caps: bool) -> Option<u8> {
    if layout() == LAYOUT_HU {
        translate_hu(code, shift, caps)
    } else {
        translate_us(code, shift, caps)
    }
}

/// Latin-2 byte for an accented letter, uppercase when `shift` is set.
fn accented(lower: u8, upper: u8, shift: bool) -> u8 {
    if shift {
        upper
    } else {
        lower
    }
}

/// Hungarian 102-key (QWERTZ) layout, matching the standard `hu` map:
/// `0` sits left of the `1` and the accented letters replace the US
/// punctuation keys, while AltGr carries the programming symbols.
fn translate_hu(code: u8, shift: bool, caps: bool) -> Option<u8> {
    let upper = shift ^ caps;
    let key = match code {
        // Number row: digits with the Hungarian symbols above them.
        0x29 => symbol(b'0', 0xA7, shift),  // 0, section sign
        0x02 => symbol(b'1', b'\'', shift),
        0x03 => symbol(b'2', b'"', shift),
        0x04 => symbol(b'3', b'+', shift),
        0x05 => symbol(b'4', b'!', shift),
        0x06 => symbol(b'5', b'%', shift),
        0x07 => symbol(b'6', b'/', shift),
        0x08 => symbol(b'7', b'=', shift),
        0x09 => symbol(b'8', b'(', shift),
        0x0A => symbol(b'9', b')', shift),
        0x0B => accented(0xF6, 0xD6, upper), // o umlaut
        0x0C => accented(0xFC, 0xDC, upper), // u umlaut
        0x0D => accented(0xF3, 0xD3, upper), // o acute
        // Top letter row.
        0x10 => letter(b'q', shift, caps),
        0x11 => letter(b'w', shift, caps),
        0x12 => letter(b'e', shift, caps),
        0x13 => letter(b'r', shift, caps),
        0x14 => letter(b't', shift, caps),
        0x15 => letter(b'z', shift, caps),
        0x16 => letter(b'u', shift, caps),
        0x17 => letter(b'i', shift, caps),
        0x18 => letter(b'o', shift, caps),
        0x19 => letter(b'p', shift, caps),
        0x1A => accented(0xF5, 0xD5, upper), // o double acute
        0x1B => accented(0xFA, 0xDA, upper), // u acute
        // Home row.
        0x1E => letter(b'a', shift, caps),
        0x1F => letter(b's', shift, caps),
        0x20 => letter(b'd', shift, caps),
        0x21 => letter(b'f', shift, caps),
        0x22 => letter(b'g', shift, caps),
        0x23 => letter(b'h', shift, caps),
        0x24 => letter(b'j', shift, caps),
        0x25 => letter(b'k', shift, caps),
        0x26 => letter(b'l', shift, caps),
        0x27 => accented(0xE9, 0xC9, upper), // e acute
        0x28 => accented(0xE1, 0xC1, upper), // a acute
        // Bottom row: the ISO key left of Y carries the i acute.
        0x56 => accented(0xED, 0xCD, upper),
        0x2C => letter(b'y', shift, caps),
        0x2D => letter(b'x', shift, caps),
        0x2E => letter(b'c', shift, caps),
        0x2F => letter(b'v', shift, caps),
        0x30 => letter(b'b', shift, caps),
        0x31 => letter(b'n', shift, caps),
        0x32 => letter(b'm', shift, caps),
        0x33 => symbol(b',', b'?', shift),
        0x34 => symbol(b'.', b':', shift),
        0x35 => symbol(b'-', b'_', shift),
        0x2B => accented(0xFB, 0xDB, upper), // u double acute
        0x39 => b' ',
        _ => return None,
    };
    Some(key)
}

/// AltGr layer of the Hungarian layout: the brackets, braces, `@`, `#`,
/// `&`, `|`, `\\`, `*`, `$`, `~`, `^`, backtick and angle brackets.
fn altgr_hu(code: u8, upper: bool) -> Option<u8> {
    let key = match code {
        0x02 => b'~',
        0x04 => b'^',
        0x06 => 0xB0, // degree
        0x08 => b'`',
        0x56 => symbol(b'<', b'>', upper),
        0x10 => b'\\',
        0x11 => b'|',
        0x17 => accented(0xED, 0xCD, upper), // i acute
        0x18 => b'"',                        // opening quote
        0x19 => b'"',                        // closing quote
        0x1A => 0xF7,                        // division
        0x1B => 0xD7,                        // multiplication
        0x21 => b'[',
        0x22 => b']',
        0x24 => accented(0xED, 0xCD, upper), // i acute
        0x27 => b'$',
        0x2D => b'#',
        0x2E => b'&',
        0x2F => b'@',
        0x30 => b'{',
        0x31 => b'}',
        0x32 => b'<',
        0x33 => b';',
        0x34 => b'>',
        0x35 => b'*',
        _ => return None,
    };
    Some(key)
}

/// Right-Alt accents, available on both layouts: AltGr + vowel.
fn altgr(code: u8, upper: bool) -> Option<u8> {
    let key = match code {
        0x1E => accented(0xE1, 0xC1, upper), // a
        0x12 => accented(0xE9, 0xC9, upper), // e
        0x17 => accented(0xED, 0xCD, upper), // i
        0x18 => accented(0xF3, 0xD3, upper), // o
        0x16 => accented(0xFA, 0xDA, upper), // u
        0x27 => accented(0xF6, 0xD6, upper), // o umlaut
        0x28 => accented(0xF5, 0xD5, upper), // o double acute
        0x1A => accented(0xFC, 0xDC, upper), // u umlaut
        0x1B => accented(0xFB, 0xDB, upper), // u double acute
        _ => return None,
    };
    Some(key)
}

fn translate_us(code: u8, shift: bool, caps: bool) -> Option<u8> {
    let key = match code {
        0x02 => symbol(b'1', b'!', shift),
        0x03 => symbol(b'2', b'@', shift),
        0x04 => symbol(b'3', b'#', shift),
        0x05 => symbol(b'4', b'$', shift),
        0x06 => symbol(b'5', b'%', shift),
        0x07 => symbol(b'6', b'^', shift),
        0x08 => symbol(b'7', b'&', shift),
        0x09 => symbol(b'8', b'*', shift),
        0x0A => symbol(b'9', b'(', shift),
        0x0B => symbol(b'0', b')', shift),
        0x0C => symbol(b'-', b'_', shift),
        0x0D => symbol(b'=', b'+', shift),
        0x10 => letter(b'q', shift, caps),
        0x11 => letter(b'w', shift, caps),
        0x12 => letter(b'e', shift, caps),
        0x13 => letter(b'r', shift, caps),
        0x14 => letter(b't', shift, caps),
        0x15 => letter(b'y', shift, caps),
        0x16 => letter(b'u', shift, caps),
        0x17 => letter(b'i', shift, caps),
        0x18 => letter(b'o', shift, caps),
        0x19 => letter(b'p', shift, caps),
        0x1A => symbol(b'[', b'{', shift),
        0x1B => symbol(b']', b'}', shift),
        0x1E => letter(b'a', shift, caps),
        0x1F => letter(b's', shift, caps),
        0x20 => letter(b'd', shift, caps),
        0x21 => letter(b'f', shift, caps),
        0x22 => letter(b'g', shift, caps),
        0x23 => letter(b'h', shift, caps),
        0x24 => letter(b'j', shift, caps),
        0x25 => letter(b'k', shift, caps),
        0x26 => letter(b'l', shift, caps),
        0x27 => symbol(b';', b':', shift),
        0x28 => symbol(b'\'', b'"', shift),
        0x29 => symbol(b'`', b'~', shift),
        0x2B => symbol(b'\\', b'|', shift),
        0x2C => letter(b'z', shift, caps),
        0x2D => letter(b'x', shift, caps),
        0x2E => letter(b'c', shift, caps),
        0x2F => letter(b'v', shift, caps),
        0x30 => letter(b'b', shift, caps),
        0x31 => letter(b'n', shift, caps),
        0x32 => letter(b'm', shift, caps),
        0x33 => symbol(b',', b'<', shift),
        0x34 => symbol(b'.', b'>', shift),
        0x35 => symbol(b'/', b'?', shift),
        0x39 => b' ',
        _ => return None,
    };
    Some(key)
}
