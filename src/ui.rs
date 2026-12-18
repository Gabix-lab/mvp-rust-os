//! Repainting while the network blocks.
//!
//! The kernel has no scheduler: fetching a page waits inside the TCP client.
//! Without help the whole desktop would freeze for the length of the request.
//! The network code calls [`pump`] every few milliseconds from inside its wait
//! loops, which lets this module repaint the pending frame and move the
//! pointer, so the loading spinner turns and the machine stays responsive.
//!
//! The pump is only armed while the browser is fetching (see [`set_active`]).
//! Elsewhere the desktop is borrowed by its caller, and painting from a second
//! borrow would be unsound.

use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use crate::desktop::Desktop;

static DESKTOP: AtomicPtr<Desktop> = AtomicPtr::new(null_mut());
static BACK: AtomicPtr<u8> = AtomicPtr::new(null_mut());
static BACK_LEN: AtomicUsize = AtomicUsize::new(0);
static FRONT: AtomicPtr<u8> = AtomicPtr::new(null_mut());
static FRONT_LEN: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn register(
    desktop: *mut Desktop,
    back: *mut u8,
    back_len: usize,
    front: *mut u8,
    front_len: usize,
) {
    BACK_LEN.store(back_len, Ordering::Release);
    BACK.store(back, Ordering::Release);
    FRONT_LEN.store(front_len, Ordering::Release);
    FRONT.store(front, Ordering::Release);
    DESKTOP.store(desktop, Ordering::Release);
}

/// Arm or disarm the pump. Only armed around a browser fetch.
pub fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Release);
}

/// Repaint the dirty region and blit it. Called from the network wait loops.
pub fn pump() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let desktop_ptr = DESKTOP.load(Ordering::Acquire);
    let back_ptr = BACK.load(Ordering::Acquire);
    let front_ptr = FRONT.load(Ordering::Acquire);
    let (back_len, front_len) = (
        BACK_LEN.load(Ordering::Acquire),
        FRONT_LEN.load(Ordering::Acquire),
    );
    if desktop_ptr.is_null() || back_ptr.is_null() || front_ptr.is_null() {
        return;
    }
    // Safe: the pump only runs while the desktop is idle inside the network
    // call, and the two buffers are the ones registered for it.
    let desktop = unsafe { &mut *desktop_ptr };
    let back = unsafe { core::slice::from_raw_parts_mut(back_ptr, back_len) };
    let front = unsafe { core::slice::from_raw_parts_mut(front_ptr, front_len) };

    crate::input::poll_absolute();
    let (x, y) = crate::input::cursor();
    // Keep the spinner moving: damage its corner so a frame is always due.
    desktop.tick_loading(crate::millis());
    if desktop.render_damage(back, x, y) {
        desktop.present(front, back);
    }
}
