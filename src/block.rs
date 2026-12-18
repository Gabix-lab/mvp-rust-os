//! Legacy virtio-blk driver: 512-byte sector reads and writes, polled.
//!
//! QEMU exposes a second virtual disk with
//! `-drive file=disk.img,if=virtio,format=raw` as the transitional device
//! 0x1001 with the legacy I/O BAR0. One request virtqueue is enough: every
//! request is a three-descriptor chain (header, data sector, status byte) and
//! the driver waits for the used ring instead of taking an interrupt. The
//! device is only used by [the disk image layer](crate::disk), which snapshots
//! the filesystem after changes.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use bootloader_api::info::MemoryRegion;
use spin::Mutex;

use crate::serial;
use crate::serial_println;
use crate::virtio::{pci_read32, pci_write32, reserve_dma_arena};

const PCI_CONFIG_COMMAND: u8 = 0x04;
const PCI_BAR0: u8 = 0x10;
const VIRTIO_PCI_VENDOR: u16 = 0x1AF4;
const VIRTIO_PCI_LEGACY_BLK: u16 = 0x1001;

const VIRTIO_STATUS_ACK: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FAILED: u8 = 128;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

const SECTOR_SIZE: usize = 512;
const MAX_QSIZE: usize = 256;

/// Layout inside the reserved DMA arena.
const QUEUE_OFF: usize = 0x0000;
const HEADER_OFF: usize = 0x4000;
const DATA_OFF: usize = 0x5000;
const STATUS_OFF: usize = 0x5F00;
const ARENA_SIZE: u64 = 0x6000;

const BLK_REQ_IN: u32 = 0;
const BLK_REQ_OUT: u32 = 1;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct RequestHeader {
    kind: u32,
    reserved: u32,
    sector: u64,
}

struct VirtioBlk {
    io: u16,
    dma_phys: u64,
    dma: *mut u8,
    qsize: usize,
    last_used: u16,
    capacity: u64,
    ready: bool,
}

// The DMA arena is a fixed physical reservation owned by the device; only the
// main core ever touches it, so moving the handle between statics is sound.
unsafe impl Send for VirtioBlk {}

impl VirtioBlk {
unsafe fn desc(&self, index: usize) -> *mut Desc {
    unsafe { self.dma.add(QUEUE_OFF + index * core::mem::size_of::<Desc>()) as *mut Desc }
}

unsafe fn avail_idx(&self) -> *mut u16 {
    unsafe { self.dma.add(QUEUE_OFF + self.qsize * 16 + 2) as *mut u16 }
}

unsafe fn avail_ring(&self, slot: usize) -> *mut u16 {
    unsafe { self.dma.add(QUEUE_OFF + self.qsize * 16 + 4 + slot * 2) as *mut u16 }
}

fn used_offset(qsize: usize) -> usize {
    let desc_bytes = qsize * core::mem::size_of::<Desc>();
    let avail_bytes = 6 + 2 * qsize;
    (desc_bytes + avail_bytes + 0xFFF) & !0xFFF
}

unsafe fn used_idx(&self) -> *mut u16 {
    unsafe { self.dma.add(QUEUE_OFF + Self::used_offset(self.qsize) + 2) as *mut u16 }
}
}

impl VirtioBlk {
    fn init(physical_memory_offset: u64, regions: &[MemoryRegion]) -> Option<Self> {
        let (bus, slot, function) = find_virtio_blk()?;
        let command = pci_read32(bus, slot, function, PCI_CONFIG_COMMAND);
        pci_write32(bus, slot, function, PCI_CONFIG_COMMAND, command | 0x7);

        let bar0 = pci_read32(bus, slot, function, PCI_BAR0);
        if bar0 & 1 == 0 {
            serial_println!("DISK: virtio-blk BAR0 is not legacy I/O");
            return None;
        }
        let io = (bar0 & !0x3) as u16;

        // The arena after the NIC's: slot 1 never overlaps the network driver.
        let dma_phys = reserve_dma_arena(regions, 1)?;
        let dma = (physical_memory_offset + dma_phys) as *mut u8;

        unsafe {
            serial::outb(io + 0x12, 0);
        }
        for _ in 0..3000 {
            core::hint::spin_loop();
        }
        let mut status = 0u8;
        status |= VIRTIO_STATUS_ACK;
        unsafe {
            serial::outb(io + 0x12, status);
        }
        status |= VIRTIO_STATUS_DRIVER;
        unsafe {
            serial::outb(io + 0x12, status);
        }
        // No feature bits are needed: plain 512-byte sector I/O.
        unsafe {
            serial::outl(io + 0x04, 0);
        }

        let qsize = unsafe {
            serial::outw(io + 0x0E, 0);
            serial::inw(io + 0x0C) as usize
        };
        if qsize == 0 || qsize > MAX_QSIZE || !qsize.is_power_of_two() {
            serial_println!("DISK: virtio-blk queue size {} unsupported", qsize);
            unsafe {
                serial::outb(io + 0x12, status | VIRTIO_STATUS_FAILED);
            }
            return None;
        }
        unsafe {
            serial::outl(io + 0x08, (dma_phys >> 12) as u32);
            core::ptr::write_bytes(dma, 0, ARENA_SIZE as usize);
        }

        // Legacy virtio-blk device config starts at 0x14: 64-bit capacity in
        // 512-byte sectors.
        let capacity = unsafe {
            let low = serial::inl(io + 0x14) as u64;
            let high = serial::inl(io + 0x18) as u64;
            low | (high << 32)
        };

        let blk = Self {
            io,
            dma_phys,
            dma,
            qsize,
            last_used: 0,
            capacity,
            ready: false,
        };
        unsafe {
            write_volatile(blk.used_idx(), 0);
        }
        status |= VIRTIO_STATUS_DRIVER_OK;
        unsafe {
            serial::outb(io + 0x12, status);
        }

        serial_println!(
            "DISK: virtio-blk at {:02x}:{:02x}.{} io={:#x} sectors={} qsize={}",
            bus,
            slot,
            function,
            io,
            capacity,
            qsize
        );
        Some(Self {
            ready: true,
            ..blk
        })
    }

    fn sectors(&self) -> u64 {
        self.capacity
    }

    /// Submit one sector request and wait for the device to complete it.
    fn request(&mut self, kind: u32, lba: u64) -> bool {
        if !self.ready || lba >= self.capacity {
            return false;
        }
        unsafe {
            let header = self.dma.add(HEADER_OFF) as *mut RequestHeader;
            (*header).kind = kind;
            (*header).reserved = 0;
            (*header).sector = lba;

            let status = self.dma.add(STATUS_OFF);
            *status = 0xFF;

            let first = self.desc(0);
            (*first).addr = self.dma_phys + HEADER_OFF as u64;
            (*first).len = core::mem::size_of::<RequestHeader>() as u32;
            (*first).flags = VIRTQ_DESC_F_NEXT;
            (*first).next = 1;

            let data = self.desc(1);
            (*data).addr = self.dma_phys + DATA_OFF as u64;
            (*data).len = SECTOR_SIZE as u32;
            (*data).flags = VIRTQ_DESC_F_NEXT
                | if kind == BLK_REQ_IN { VIRTQ_DESC_F_WRITE } else { 0 };
            (*data).next = 2;

            let last = self.desc(2);
            (*last).addr = self.dma_phys + STATUS_OFF as u64;
            (*last).len = 1;
            (*last).flags = VIRTQ_DESC_F_WRITE;
            (*last).next = 0;

            let avail = read_volatile(self.avail_idx());
            let slot = (avail as usize) & (self.qsize - 1);
            *self.avail_ring(slot) = 0;
            fence(Ordering::SeqCst);
            write_volatile(self.avail_idx(), avail.wrapping_add(1));

            // Legacy notification: writing the queue index to 0x10.
            serial::outw(self.io + 0x10, 0);

            for _ in 0..50_000_000u64 {
                fence(Ordering::SeqCst);
                if read_volatile(self.used_idx()) != self.last_used {
                    self.last_used = self.last_used.wrapping_add(1);
                    return *status == 0;
                }
                core::hint::spin_loop();
            }
        }
        serial_println!("DISK: request timeout at lba {}", lba);
        false
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> bool {
        if !self.request(BLK_REQ_IN, lba) {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(self.dma.add(DATA_OFF), out.as_mut_ptr(), SECTOR_SIZE);
        }
        true
    }

    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> bool {
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.dma.add(DATA_OFF), SECTOR_SIZE);
        }
        self.request(BLK_REQ_OUT, lba)
    }
}

fn find_virtio_blk() -> Option<(u8, u8, u8)> {
    for slot in 0..32u8 {
        let id = pci_read32(0, slot, 0, 0x00);
        if id & 0xFFFF == 0xFFFF {
            continue;
        }
        let vendor = (id & 0xFFFF) as u16;
        let device = (id >> 16) as u16;
        if vendor == VIRTIO_PCI_VENDOR && device == VIRTIO_PCI_LEGACY_BLK {
            return Some((0, slot, 0));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Global handle
// ---------------------------------------------------------------------------

static BLK: Mutex<Option<VirtioBlk>> = Mutex::new(None);

/// Probe the second virtio device. Returns false when the VM has no data disk.
pub fn init(physical_memory_offset: u64, regions: &[MemoryRegion]) -> bool {
    let Some(blk) = VirtioBlk::init(physical_memory_offset, regions) else {
        serial_println!("DISK: no virtio-blk device attached");
        return false;
    };
    *BLK.lock() = Some(blk);
    true
}

pub fn available() -> bool {
    BLK.lock().is_some()
}

pub fn sectors() -> u64 {
    BLK.lock().as_ref().map_or(0, |blk| blk.sectors())
}

pub fn read_sector(lba: u64, out: &mut [u8; SECTOR_SIZE]) -> bool {
    match BLK.lock().as_mut() {
        Some(blk) => blk.read_sector(lba, out),
        None => false,
    }
}

pub fn write_sector(lba: u64, data: &[u8; SECTOR_SIZE]) -> bool {
    match BLK.lock().as_mut() {
        Some(blk) => blk.write_sector(lba, data),
        None => false,
    }
}
