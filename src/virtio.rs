//! Legacy virtio-net PCI driver (virtio 0.9/1.0 transitional).
//!
//! QEMU exposes `virtio-net-pci` as a transitional device with the legacy
//! device ID 0x1000 and I/O BAR0 when started with
//! `-device virtio-net-pci,netdev=net0`. The driver uses the legacy virtqueue
//! interface: descriptor table, available ring and used ring in physically
//! contiguous pages, with the queue address supplied as a page frame number.
//!
//! Interrupts stay masked: the main loop polls the used rings together with
//! smoltcp. The DMA arena is reserved from the bootloader's `Usable` memory and
//! accessed through the physical-memory mapping provided by `bootloader_api`.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use bootloader_api::info::{MemoryRegion, MemoryRegionKind};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};

use crate::serial;
use crate::serial_println;

const PCI_CONFIG_ADDRESS: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

const VIRTIO_PCI_VENDOR: u16 = 0x1AF4;
const VIRTIO_PCI_LEGACY_NET: u16 = 0x1000;

const VIRTIO_STATUS_ACK: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FAILED: u8 = 128;

const VIRTIO_NET_F_MAC: u32 = 1 << 5;

const VIRTQ_DESC_F_WRITE: u16 = 1 << 1;
const VIRTQ_DESC_F_NEXT: u16 = 1 << 0;

const BUF_SIZE: usize = 2048;
/// Legacy virtio-net prepends a 10-byte header to every frame. Without
/// VIRTIO_NET_F_MRG_RXBUF the header ends after `csum_offset`.
const VIRTIO_NET_HDR_LEN: usize = 10;
const MAX_QSIZE: usize = 256;
const QUEUE_STRIDE: usize = 0x4000;
const RX_QUEUE_OFF: usize = 0x0000;
const TX_QUEUE_OFF: usize = 0x4000;
const RX_BUF_OFF: usize = 0x8000;
pub(crate) const DMA_SIZE: u64 = 0x120000; // 1.125 MiB per device arena

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

const ZERO_DESC: Desc = Desc {
    addr: 0,
    len: 0,
    flags: 0,
    next: 0,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct UsedElem {
    id: u32,
    len: u32,
}

pub struct VirtioNic {
    io: u16,
    mac: [u8; 6],
    dma_phys: u64,
    dma_virt: *mut u8,
    qsize: usize,
    rx_last_used: u16,
    tx_last_used: u16,
    tx_next_desc: u16,
    tx_inflight: usize,
    ready: bool,
}

impl VirtioNic {
    /// Locate and initialize the transitional virtio-net controller.
    pub fn init(physical_memory_offset: u64, regions: &[MemoryRegion]) -> Option<Self> {
        let (bus, slot, function) = find_virtio_net()?;
        let command = pci_read32(bus, slot, function, 0x04);
        pci_write32(bus, slot, function, 0x04, command | 0x7);

        let bar0 = pci_read32(bus, slot, function, 0x10);
        if bar0 & 1 == 0 {
            serial_println!("NET: virtio-net BAR0 is not legacy I/O (modern-only device)");
            return None;
        }
        let io = (bar0 & !0x3) as u16;

        // Legacy virtio keeps everything in BAR0: common registers 0x00..0x13
        // and the device-specific configuration (the MAC address) at 0x14.
        let mut mac = [0u8; 6];
        for (index, byte) in mac.iter_mut().enumerate() {
            *byte = unsafe { serial::inb(io + 0x14 + index as u16) };
        }
        if mac == [0; 6] {
            mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
        }

        let Some(dma_phys) = reserve_dma_arena(regions, 0) else {
            serial_println!("NET: no usable DMA arena for virtio-net");
            return None;
        };
        let dma_virt = (physical_memory_offset + dma_phys) as *mut u8;

        // Reset and handshake.
        unsafe {
            serial::outb(io + 0x12, 0);
        }
        wait_us(1000);
        let mut status = 0u8;
        set_status(io, status, VIRTIO_STATUS_ACK);
        status |= VIRTIO_STATUS_ACK;
        set_status(io, status, VIRTIO_STATUS_DRIVER);
        status |= VIRTIO_STATUS_DRIVER;

        let device_features = unsafe { serial::inl(io) };
        let guest_features = device_features & VIRTIO_NET_F_MAC;
        unsafe {
            serial::outl(io + 0x04, guest_features);
        }

        let mut nic = Self {
            io,
            mac,
            dma_phys,
            dma_virt,
            qsize: 0,
            rx_last_used: 0,
            tx_last_used: 0,
            tx_next_desc: 0,
            tx_inflight: 0,
            ready: false,
        };

        if !nic.setup_queue(0, RX_QUEUE_OFF) || !nic.setup_queue(1, TX_QUEUE_OFF) {
            serial_println!("NET: virtio-net queue setup failed");
            set_status(io, status, VIRTIO_STATUS_FAILED);
            return None;
        }

        // Clear the whole queue area and both buffer pools.
        let used_bytes = QUEUE_STRIDE * 2 + nic.qsize * BUF_SIZE * 2;
        unsafe {
            core::ptr::write_bytes(dma_virt, 0, used_bytes.min(DMA_SIZE as usize));
            nic.init_rx_ring();
        }

        status |= VIRTIO_STATUS_DRIVER_OK;
        set_status(io, status, VIRTIO_STATUS_DRIVER_OK);
        nic.ready = true;

        // Make the pre-filled receive buffers available.
        nic.notify(0);

        serial_println!(
            "NET: virtio-net at {:02x}:{:02x}.{} io={:#x} dma={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} qsize={}",
            bus,
            slot,
            function,
            io,
            dma_phys,
            mac[0],
            mac[1],
            mac[2],
            mac[3],
            mac[4],
            mac[5],
            nic.qsize
        );
        Some(nic)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn setup_queue(&mut self, index: u16, queue_off: usize) -> bool {
        unsafe {
            serial::outw(self.io + 0x0E, index);
            let qsize = serial::inw(self.io + 0x0C) as usize;
            if qsize == 0 || qsize > MAX_QSIZE || !qsize.is_power_of_two() {
                serial_println!("NET: virtio queue {} unsupported size {}", index, qsize);
                return false;
            }
            self.qsize = qsize;
            let queue_phys = self.dma_phys + queue_off as u64;
            serial::outl(self.io + 0x08, (queue_phys >> 12) as u32);
        }
        true
    }

    unsafe fn init_rx_ring(&mut self) {
        let qsize = self.qsize;
        unsafe {
            for index in 0..qsize {
                let desc = self.desc(0, index);
                (*desc).addr = self.rx_buf_phys(index);
                (*desc).len = BUF_SIZE as u32;
                (*desc).flags = VIRTQ_DESC_F_WRITE;
                (*desc).next = 0;
                *self.avail_ring(0, index) = index as u16;
            }
            *self.avail_idx(0) = qsize as u16;
            *self.used_idx(0) = 0;
            *self.used_idx(TX_QUEUE_OFF) = 0;
            *self.avail_idx(TX_QUEUE_OFF) = 0;
        }
        fence(Ordering::SeqCst);
    }

    fn queue_used_offset(&self) -> usize {
        let desc_bytes = self.qsize * core::mem::size_of::<Desc>();
        let avail_bytes = 6 + 2 * self.qsize;
        (desc_bytes + avail_bytes + 0xFFF) & !0xFFF
    }

    unsafe fn desc(&self, queue_off: usize, index: usize) -> *mut Desc {
        unsafe { self.dma_virt.add(queue_off + index * core::mem::size_of::<Desc>()) as *mut Desc }
    }

    unsafe fn avail_idx(&self, queue_off: usize) -> *mut u16 {
        unsafe { self.dma_virt.add(queue_off + self.qsize * 16 + 2) as *mut u16 }
    }

    unsafe fn avail_ring(&self, queue_off: usize, slot: usize) -> *mut u16 {
        unsafe { self.dma_virt.add(queue_off + self.qsize * 16 + 4 + slot * 2) as *mut u16 }
    }

    fn used_offset(&self) -> usize {
        self.queue_used_offset()
    }

    unsafe fn used_idx(&self, queue_off: usize) -> *mut u16 {
        unsafe { self.dma_virt.add(queue_off + self.used_offset() + 2) as *mut u16 }
    }

    unsafe fn used_elem(&self, queue_off: usize, slot: usize) -> *mut UsedElem {
        unsafe {
            self.dma_virt
                .add(queue_off + self.used_offset() + 4 + slot * 8) as *mut UsedElem
        }
    }

    fn rx_buf_phys(&self, index: usize) -> u64 {
        self.dma_phys + (RX_BUF_OFF + index * BUF_SIZE) as u64
    }

    fn tx_buf_phys(&self, index: usize) -> u64 {
        self.dma_phys + (RX_BUF_OFF + self.qsize * BUF_SIZE + index * BUF_SIZE) as u64
    }

    unsafe fn rx_buf(&self, index: usize) -> *mut u8 {
        unsafe { self.dma_virt.add(RX_BUF_OFF + index * BUF_SIZE) }
    }

    unsafe fn tx_buf(&self, index: usize) -> *mut u8 {
        unsafe { self.dma_virt.add(RX_BUF_OFF + self.qsize * BUF_SIZE + index * BUF_SIZE) }
    }

    fn notify(&self, queue: u16) {
        unsafe {
            serial::outw(self.io + 0x10, queue);
        }
    }

    fn drain_tx(&mut self) {
        if !self.ready {
            return;
        }
        let used = unsafe { read_volatile(self.used_idx(TX_QUEUE_OFF)) };
        while self.tx_last_used != used {
            self.tx_last_used = self.tx_last_used.wrapping_add(1);
            self.tx_inflight = self.tx_inflight.saturating_sub(1);
        }
    }

    /// Remove one received Ethernet frame from the virtqueue.
    pub fn receive_into(&mut self, out: &mut [u8]) -> Option<usize> {
        if !self.ready {
            return None;
        }
        self.drain_tx();

        let used = unsafe { read_volatile(self.used_idx(0)) };
        if used == self.rx_last_used {
            return None;
        }

        fence(Ordering::SeqCst);
        let elem = unsafe { *self.used_elem(0, (self.rx_last_used as usize) & (self.qsize - 1)) };
        let desc_index = elem.id as usize;
        if desc_index >= self.qsize {
            self.rx_last_used = self.rx_last_used.wrapping_add(1);
            return None;
        }
        let len = (elem.len as usize).min(BUF_SIZE);
        if len < VIRTIO_NET_HDR_LEN {
            self.rx_last_used = self.rx_last_used.wrapping_add(1);
            return None;
        }
        let len = (len - VIRTIO_NET_HDR_LEN).min(out.len());
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.rx_buf(desc_index).add(VIRTIO_NET_HDR_LEN),
                out.as_mut_ptr(),
                len,
            );
        }
        self.rx_last_used = self.rx_last_used.wrapping_add(1);

        // Return the buffer to the available ring.
        let avail = unsafe { read_volatile(self.avail_idx(0)) };
        unsafe {
            *self.avail_ring(0, (avail as usize) & (self.qsize - 1)) = desc_index as u16;
        }
        fence(Ordering::SeqCst);
        unsafe {
            write_volatile(self.avail_idx(0), avail.wrapping_add(1));
        }
        self.notify(0);
        Some(len)
    }

    /// Queue one Ethernet frame for transmission.
    pub fn transmit_frame(&mut self, frame: &[u8]) -> bool {
        if !self.ready {
            return false;
        }
        self.drain_tx();
        if self.tx_inflight >= self.qsize.saturating_sub(1) {
            return false;
        }
        let len = frame.len().min(BUF_SIZE - VIRTIO_NET_HDR_LEN);
        let index = self.tx_next_desc as usize;
        unsafe {
            // Legacy virtio-net expects a zeroed virtio_net_hdr in front of
            // the Ethernet frame. We negotiate no offloads, so all zeros mean
            // "no GSO, no checksum offload".
            core::ptr::write_bytes(self.tx_buf(index), 0, VIRTIO_NET_HDR_LEN);
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                self.tx_buf(index).add(VIRTIO_NET_HDR_LEN),
                len,
            );
            let desc = self.desc(TX_QUEUE_OFF, index);
            (*desc).addr = self.tx_buf_phys(index);
            (*desc).len = (len + VIRTIO_NET_HDR_LEN) as u32;
            (*desc).flags = 0;
            (*desc).next = 0;

            let avail = read_volatile(self.avail_idx(TX_QUEUE_OFF));
            *self.avail_ring(TX_QUEUE_OFF, (avail as usize) & (self.qsize - 1)) = index as u16;
            fence(Ordering::SeqCst);
            write_volatile(self.avail_idx(TX_QUEUE_OFF), avail.wrapping_add(1));
        }
        self.notify(1);
        self.tx_next_desc = ((index + 1) % self.qsize) as u16;
        self.tx_inflight += 1;
        true
    }
}

impl Device for VirtioNic {
    type RxToken<'a> = NicRxToken;

    type TxToken<'a> = NicTxToken<'a>;

    fn receive(
        &mut self,
        _timestamp: smoltcp::time::Instant,
    ) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let mut token = NicRxToken {
            data: [0; BUF_SIZE],
            len: 0,
        };
        let len = self.receive_into(&mut token.data)?;
        token.len = len;
        Some((token, NicTxToken { nic: self }))
    }

    fn transmit(
        &mut self,
        _timestamp: smoltcp::time::Instant,
    ) -> Option<Self::TxToken<'_>> {
        Some(NicTxToken { nic: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1500;
        caps.max_burst_size = Some(1);
        caps
    }
}

pub struct NicRxToken {
    data: [u8; BUF_SIZE],
    len: usize,
}

impl RxToken for NicRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.data[..self.len])
    }
}

pub struct NicTxToken<'a> {
    nic: &'a mut VirtioNic,
}

impl<'a> TxToken for NicTxToken<'a> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut frame = [0u8; BUF_SIZE];
        let len = len.min(frame.len());
        let result = f(&mut frame[..len]);
        self.nic.transmit_frame(&frame[..len]);
        result
    }
}

fn set_status(io: u16, current: u8, bits: u8) {
    unsafe {
        serial::outb(io + 0x12, current | bits);
    }
}

fn wait_us(micros: u32) {
    // The PIT is not initialized yet when some callers run; a calibrated busy
    // loop is sufficient for the virtio reset delay.
    for _ in 0..micros.saturating_mul(3) {
        core::hint::spin_loop();
    }
}

pub(crate) fn pci_read32(bus: u8, slot: u8, function: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | (u32::from(bus) << 16)
        | (u32::from(slot) << 11)
        | (u32::from(function) << 8)
        | u32::from(offset & 0xFC);
    unsafe {
        serial::outl(PCI_CONFIG_ADDRESS, address);
        serial::inl(PCI_CONFIG_DATA)
    }
}

pub(crate) fn pci_write32(bus: u8, slot: u8, function: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | (u32::from(bus) << 16)
        | (u32::from(slot) << 11)
        | (u32::from(function) << 8)
        | u32::from(offset & 0xFC);
    unsafe {
        serial::outl(PCI_CONFIG_ADDRESS, address);
        serial::outl(PCI_CONFIG_DATA, value);
    }
}

fn find_virtio_net() -> Option<(u8, u8, u8)> {
    for slot in 0..32u8 {
        let id = pci_read32(0, slot, 0, 0x00);
        if id & 0xFFFF == 0xFFFF {
            continue;
        }
        let vendor = (id & 0xFFFF) as u16;
        let device = (id >> 16) as u16;
        if vendor == VIRTIO_PCI_VENDOR && device == VIRTIO_PCI_LEGACY_NET {
            return Some((0, slot, 0));
        }
    }
    None
}

/// Reserve one DMA arena. `slot` 0 is the NIC, 1 is the block device, so
/// the two drivers never overlap.
pub(crate) fn reserve_dma_arena(regions: &[MemoryRegion], slot: usize) -> Option<u64> {
    let need = DMA_SIZE * (slot as u64 + 1);
    let mut best: Option<u64> = None;
    for region in regions {
        if !matches!(region.kind, MemoryRegionKind::Usable) {
            continue;
        }
        let start = (region.start + 0xFFF) & !0xFFF;
        let start = start.max(0x20_0000);
        let end = region.end & !0xFFF;
        if end <= start || end - start < need {
            continue;
        }
        if best.map_or(true, |current| start < current) {
            best = Some(start);
        }
    }
    best.map(|base| base + slot as u64 * DMA_SIZE)
}
