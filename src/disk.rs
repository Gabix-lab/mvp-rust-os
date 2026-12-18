//! Persistent storage for the virtual filesystem.
//!
//! The disk image holds two independent snapshot regions. A flush always
//! writes into the region that is *not* live, then rewrites the superblock in
//! sector 0 to point at the fresh copy. If power is lost mid-write, the old
//! superblock still refers to the previous complete snapshot, so the
//! filesystem never comes back half written.
//!
//! Superblock layout (sector 0, little endian):
//!   magic[8] = "MVPDSK01", version u32, sequence u32, region u32,
//!   length u32, checksum u32 (FNV-1a over the snapshot bytes).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use spin::Mutex;

use crate::serial_println;
use crate::{block, vfs};

const SECTOR: usize = 512;
const MAGIC: &[u8; 8] = b"MVPDSK01";
const VERSION: u32 = 2;
const HEADER_SECTORS: u64 = 1;
/// Snapshot is flushed at most this often while the filesystem is dirty.
const FLUSH_INTERVAL_MS: u64 = 1_500;

static DIRTY: AtomicBool = AtomicBool::new(false);
static LAST_FLUSH: AtomicU64 = AtomicU64::new(0);

struct State {
    region_sectors: u64,
    live_region: u32,
    live_len: u32,
    sequence: u32,
    mounted: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn fnv1a(data: &[u8]) -> u32 {
    let mut hash = 0x811C_9DC5u32;
    for &byte in data {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}


/// Region size is cached in the atomic pair so the hot path avoids the lock.
static REGION_SECTORS: AtomicU64 = AtomicU64::new(0);

fn state_region_sectors() -> u64 {
    REGION_SECTORS.load(Ordering::Relaxed)
}

/// Mark the filesystem dirty; the main loop flushes it after a short delay.
pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Relaxed);
}

/// True when there are unsaved changes.
pub fn dirty() -> bool {
    DIRTY.load(Ordering::Relaxed)
}

fn read_sector(lba: u64) -> Option<[u8; SECTOR]> {
    let mut buffer = [0u8; SECTOR];
    if block::read_sector(lba, &mut buffer) {
        Some(buffer)
    } else {
        None
    }
}

fn write_sector(lba: u64, data: &[u8; SECTOR]) -> bool {
    block::write_sector(lba, data)
}

/// Read the snapshot pointed at by the superblock and restore it into the VFS.
fn load_snapshot() -> bool {
    let Some(header) = read_sector(0) else {
        serial_println!("DISK: cannot read the superblock");
        return false;
    };
    if &header[0..8] != MAGIC {
        serial_println!("DISK: blank superblock, starting with a fresh filesystem");
        return false;
    }
    let version = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let sequence = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    let region = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
    let len = u32::from_le_bytes([header[20], header[21], header[22], header[23]]);
    let checksum = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);

    let region_sectors = state_region_sectors();
    // Version 1 stored no permission bits; both layouts are still readable.
    if (version != 1 && version != VERSION)
        || region > 1
        || u64::from(len) > region_sectors * SECTOR as u64
    {
        serial_println!(
            "DISK: superblock rejected (version {}, region {}, len {})",
            version,
            region,
            len
        );
        return false;
    }

    let start = HEADER_SECTORS + u64::from(region) * region_sectors;
    let mut data = Vec::with_capacity(len as usize);
    let mut lba = start;
    while data.len() < len as usize {
        let Some(sector) = read_sector(lba) else {
            serial_println!("DISK: read error at lba {}", lba);
            return false;
        };
        let take = (len as usize - data.len()).min(SECTOR);
        data.extend_from_slice(&sector[..take]);
        lba += 1;
    }

    if fnv1a(&data) != checksum {
        serial_println!("DISK: snapshot checksum mismatch, ignoring it");
        return false;
    }
    if !vfs::restore(&data, version >= 2) {
        serial_println!("DISK: snapshot could not be restored");
        return false;
    }

    if let Some(state) = STATE.lock().as_mut() {
        state.live_region = region;
        state.live_len = len;
        state.sequence = sequence;
    }
    serial_println!(
        "DISK: loaded {} bytes from region {} (sequence {})",
        len,
        region,
        sequence
    );
    true
}

/// Mount the data disk: probe the block device, restore the last snapshot.
pub fn init() {
    if !block::available() {
        serial_println!("DISK: no data disk, filesystem stays in RAM");
        return;
    }
    let capacity = block::sectors();
    if capacity < 1 + 2 * 64 {
        serial_println!("DISK: data disk too small ({} sectors)", capacity);
        return;
    }
    let region_sectors = (capacity - HEADER_SECTORS) / 2;
    REGION_SECTORS.store(region_sectors, Ordering::Relaxed);
    *STATE.lock() = Some(State {
        region_sectors,
        live_region: 1,
        live_len: 0,
        sequence: 0,
        mounted: true,
    });

    if !load_snapshot() {
        // Nothing usable on disk: persist the freshly created default tree so
        // the next boot starts from the same state.
        serial_println!("DISK: mounted empty, writing the initial snapshot");
        mark_dirty();
        flush();
    }
    DIRTY.store(false, Ordering::Relaxed);
}

/// Write the current filesystem to the inactive region, then flip the header.
pub fn flush() {
    if !block::available() {
        DIRTY.store(false, Ordering::Relaxed);
        return;
    }
    let mut guard = STATE.lock();
    let Some(state) = guard.as_mut() else {
        DIRTY.store(false, Ordering::Relaxed);
        return;
    };
    if !state.mounted {
        DIRTY.store(false, Ordering::Relaxed);
        return;
    }

    let mut data = Vec::new();
    vfs::snapshot(&mut data);
    let region_sectors = state.region_sectors;
    if data.len() as u64 > region_sectors * SECTOR as u64 {
        serial_println!(
            "DISK: snapshot too large ({} bytes > {}), not saved",
            data.len(),
            region_sectors * SECTOR as u64
        );
        DIRTY.store(false, Ordering::Relaxed);
        return;
    }
    let len = data.len() as u32;
    let checksum = fnv1a(&data);

    let target = state.live_region ^ 1;
    let start = HEADER_SECTORS + u64::from(target) * region_sectors;
    data.resize((data.len() + SECTOR - 1) / SECTOR * SECTOR, 0);

    let mut lba = start;
    for chunk in data.chunks(SECTOR) {
        let mut sector = [0u8; SECTOR];
        sector[..chunk.len()].copy_from_slice(chunk);
        if !write_sector(lba, &sector) {
            serial_println!("DISK: write error at lba {}, snapshot aborted", lba);
            return;
        }
        lba += 1;
    }

    // The superblock is written last: until this sector lands, the previous
    // snapshot is still the live one.
    let sequence = state.sequence.wrapping_add(1);
    let mut header = [0u8; SECTOR];
    header[0..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&sequence.to_le_bytes());
    header[16..20].copy_from_slice(&target.to_le_bytes());
    header[20..24].copy_from_slice(&len.to_le_bytes());
    header[24..28].copy_from_slice(&checksum.to_le_bytes());
    if !write_sector(0, &header) {
        serial_println!("DISK: superblock write failed");
        return;
    }

    state.live_region = target;
    state.live_len = len;
    state.sequence = sequence;
    DIRTY.store(false, Ordering::Relaxed);
    serial_println!(
        "DISK: saved {} bytes to region {} (sequence {})",
        len,
        target,
        sequence
    );
}

/// Called from the main loop: flush at most once per interval.
pub fn poll(now_ms: u64) {
    if !dirty() {
        return;
    }
    let last = LAST_FLUSH.load(Ordering::Relaxed);
    if now_ms.saturating_sub(last) < FLUSH_INTERVAL_MS {
        return;
    }
    LAST_FLUSH.store(now_ms, Ordering::Relaxed);
    flush();
}

/// Force a save, used by the terminal `save` command.
pub fn save_now() -> bool {
    if !block::available() {
        serial_println!("DISK: no data disk attached");
        return false;
    }
    mark_dirty();
    flush();
    true
}

/// Bytes currently stored in the live region (0 before the first snapshot).
pub fn live_len() -> u32 {
    STATE
        .lock()
        .as_ref()
        .map_or(0, |state| state.live_len)
}
