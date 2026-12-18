//! Minimal e1000 network driver and IPv4/ICMP ping stack.
//!
//! The kernel has no heap or scheduler, so this module uses a fixed DMA arena
//! reserved from a `Usable` physical-memory region reported by the bootloader.
//! The e1000 is polled from the main loop; its interrupts stay masked.
//!
//! Supported: Ethernet II, ARP (request/reply/cache), IPv4, and ICMP echo.
//! Network configuration is static: 10.0.2.15/24 with gateway 10.0.2.2,
//! matching QEMU's user-mode network.

use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{fence, Ordering};

use bootloader_api::info::{MemoryRegion, MemoryRegionKind};

use crate::serial;
use crate::serial_println;

// ---------------------------------------------------------------------------
// Fixed layout of the DMA arena
// ---------------------------------------------------------------------------

const RX_COUNT: usize = 32;
const TX_COUNT: usize = 16;
const BUF_SIZE: usize = 2048;
const DMA_SIZE: u64 = 0x2_0000; // 128 KiB

const RX_DESC_OFF: usize = 0x0000;
const TX_DESC_OFF: usize = 0x0400;
const RX_BUF_OFF: usize = 0x0800;
const TX_BUF_OFF: usize = 0x1_0800;

// ---------------------------------------------------------------------------
// e1000 registers
// ---------------------------------------------------------------------------

const REG_CTRL: u64 = 0x0000;
const REG_STATUS: u64 = 0x0008;
const REG_EERD: u64 = 0x0014;
const REG_ICR: u64 = 0x00C0;
const REG_IMC: u64 = 0x00D8;
const REG_RCTL: u64 = 0x0100;
const REG_TCTL: u64 = 0x0400;
const REG_RDBAL: u64 = 0x2800;
const REG_RDBAH: u64 = 0x2804;
const REG_RDLEN: u64 = 0x2808;
const REG_RDH: u64 = 0x2810;
const REG_RDT: u64 = 0x2818;
const REG_TDBAL: u64 = 0x3800;
const REG_TDBAH: u64 = 0x3804;
const REG_TDLEN: u64 = 0x3808;
const REG_TDH: u64 = 0x3810;
const REG_TDT: u64 = 0x3818;
const REG_MTA: u64 = 0x5200;
const REG_RAL: u64 = 0x5400;
const REG_RAH: u64 = 0x5404;

const CTRL_RST: u32 = 1 << 26;
const CTRL_SLU: u32 = 1 << 6;

const RCTL_EN: u32 = 1 << 1;
const RCTL_UPE: u32 = 1 << 3;
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;

const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_CT: u32 = 0x10 << 4;
const TCTL_COLD: u32 = 0x40 << 12;

const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;
const TX_STATUS_DD: u8 = 1 << 0;
const RX_STATUS_DD: u8 = 1 << 0;

const PCI_CONFIG_ADDRESS: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

const ETHERTYPE_ARP: u16 = 0x0806;
const ETHERTYPE_IPV4: u16 = 0x0800;
const IP_PROTO_ICMP: u8 = 1;
const ICMP_ECHO_REQUEST: u8 = 8;
const ICMP_ECHO_REPLY: u8 = 0;

const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
const NETMASK: [u8; 4] = [255, 255, 255, 0];
const PING_ID: u16 = 0x524F; // "RO"

const PING_COUNT: u8 = 4;
const PING_INTERVAL_MS: u64 = 1000;
const PING_TIMEOUT_MS: u64 = 1000;
const ARP_TIMEOUT_MS: u64 = 1000;
const ARP_TRIES: u8 = 3;

const ARP_ENTRIES: usize = 4;

// ---------------------------------------------------------------------------
// Descriptors and state
// ---------------------------------------------------------------------------

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

#[derive(Clone, Copy)]
struct ArpEntry {
    ip: [u8; 4],
    mac: [u8; 6],
    valid: bool,
}

#[derive(Clone, Copy)]
struct PingState {
    active: bool,
    target: [u8; 4],
    next_hop: [u8; 4],
    next_hop_mac: [u8; 6],
    have_mac: bool,
    next_seq: u16,
    out_seq: u16,
    sent: u8,
    received: u8,
    waiting: bool,
    send_ms: u64,
    deadline_ms: u64,
    next_send_ms: u64,
    arp_sent_ms: u64,
    arp_tries: u8,
}

const PING_IDLE: PingState = PingState {
    active: false,
    target: [0; 4],
    next_hop: [0; 4],
    next_hop_mac: [0; 6],
    have_mac: false,
    next_seq: 1,
    out_seq: 0,
    sent: 0,
    received: 0,
    waiting: false,
    send_ms: 0,
    deadline_ms: 0,
    next_send_ms: 0,
    arp_sent_ms: 0,
    arp_tries: 0,
};

struct Network {
    ready: bool,
    mmio: *mut u8,
    mac: [u8; 6],
    ip: [u8; 4],
    gateway: [u8; 4],
    dma_phys: u64,
    dma_virt: *mut u8,
    rx_tail: usize,
    tx_tail: usize,
    ip_id: u16,
    arp: [ArpEntry; ARP_ENTRIES],
    arp_next: usize,
    ping: PingState,
}

impl Network {
    const fn new() -> Self {
        Self {
            ready: false,
            mmio: core::ptr::null_mut(),
            mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x56],
            ip: OUR_IP,
            gateway: GATEWAY_IP,
            dma_phys: 0,
            dma_virt: core::ptr::null_mut(),
            rx_tail: 0,
            tx_tail: 0,
            ip_id: 1,
            arp: [ArpEntry {
                ip: [0; 4],
                mac: [0; 6],
                valid: false,
            }; ARP_ENTRIES],
            arp_next: 0,
            ping: PING_IDLE,
        }
    }
}

static mut NET: Network = Network::new();

fn network() -> &'static mut Network {
    unsafe { &mut *addr_of_mut!(NET) }
}

/// Event produced by [`poll`] for the desktop terminal to display.
#[derive(Clone, Copy)]
pub enum NetEvent {
    ArpResolved { ip: [u8; 4], mac: [u8; 6] },
    PingReply {
        from: [u8; 4],
        seq: u16,
        rtt_ms: u32,
        ttl: u8,
        bytes: u16,
    },
    PingTimeout { seq: u16 },
    PingDone { sent: u8, received: u8 },
}

// ---------------------------------------------------------------------------
// Public interface
// ---------------------------------------------------------------------------

/// Find the e1000, map its registers and DMA arena, and bring the link up.
pub fn init(physical_memory_offset: u64, regions: &[MemoryRegion]) -> bool {
    let Some((bus, slot, function)) = find_e1000() else {
        serial_println!("NET: no e1000 controller found");
        return false;
    };

    let command = pci_read32(bus, slot, function, 0x04);
    pci_write32(bus, slot, function, 0x04, command | 0x7); // I/O, memory, bus master

    let bar0 = pci_read32(bus, slot, function, 0x10);
    if bar0 & 1 != 0 {
        serial_println!("NET: e1000 BAR0 is not memory-mapped");
        return false;
    }
    let mut mmio_phys = (bar0 & !0xF) as u64;
    if (bar0 & 0x6) == 0x4 {
        mmio_phys |= (pci_read32(bus, slot, function, 0x14) as u64) << 32;
    }
    if mmio_phys == 0 {
        serial_println!("NET: e1000 BAR0 is unassigned");
        return false;
    }

    let Some(dma_phys) = reserve_dma_arena(regions) else {
        serial_println!("NET: no usable DMA arena found");
        return false;
    };

    let net = network();
    net.ready = false;
    net.mmio = (physical_memory_offset + mmio_phys) as *mut u8;
    net.dma_phys = dma_phys;
    net.dma_virt = (physical_memory_offset + dma_phys) as *mut u8;
    net.rx_tail = 0;
    net.tx_tail = 0;
    net.arp = [ArpEntry {
        ip: [0; 4],
        mac: [0; 6],
        valid: false,
    }; ARP_ENTRIES];
    net.arp_next = 0;
    net.ping = PING_IDLE;

    if !reset(net) {
        serial_println!("NET: e1000 reset timed out");
        return false;
    }

    mmio_write(net, REG_IMC, 0xFFFF_FFFF);
    mmio_write(net, REG_ICR, 0xFFFF_FFFF);

    net.mac = read_eeprom_mac(net).unwrap_or([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    setup_descriptors(net);
    write_mac_registers(net);

    for index in 0..128 {
        mmio_write(net, REG_MTA + index * 4, 0);
    }

    mmio_write(
        net,
        REG_RCTL,
        RCTL_EN | RCTL_UPE | RCTL_MPE | RCTL_BAM | RCTL_SECRC,
    );
    mmio_write(
        net,
        REG_TCTL,
        TCTL_EN | TCTL_PSP | TCTL_CT | TCTL_COLD,
    );

    let ctrl = mmio_read(net, REG_CTRL);
    mmio_write(net, REG_CTRL, ctrl | CTRL_SLU);

    let mut link_up = false;
    for _ in 0..200_000 {
        if mmio_read(net, REG_STATUS) & 0x2 != 0 {
            link_up = true;
            break;
        }
        core::hint::spin_loop();
    }

    net.ready = true;
    serial_println!(
        "NET: e1000 at {:02x}:{:02x}.{} mmio={:#x} dma={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} link={}",
        bus,
        slot,
        function,
        mmio_phys,
        dma_phys,
        net.mac[0],
        net.mac[1],
        net.mac[2],
        net.mac[3],
        net.mac[4],
        net.mac[5],
        if link_up { "up" } else { "down" }
    );
    serial_println!("NET: ip 10.0.2.15/24 gateway 10.0.2.2");
    true
}

pub fn ready() -> bool {
    network().ready
}

pub fn ping_active() -> bool {
    network().ping.active
}

pub fn cancel_ping() {
    network().ping.active = false;
}

/// Parse a dotted-quad IPv4 address such as `10.0.2.2`.
pub fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut result = [0u8; 4];
    let mut index = 0usize;
    let mut value: u32 = 0;
    let mut digits = 0u32;
    for byte in text.bytes() {
        match byte {
            b'0'..=b'9' => {
                value = value * 10 + u32::from(byte - b'0');
                digits += 1;
                if value > 255 || digits > 3 {
                    return None;
                }
            }
            b'.' => {
                if digits == 0 || index >= 3 {
                    return None;
                }
                result[index] = value as u8;
                index += 1;
                value = 0;
                digits = 0;
            }
            _ => return None,
        }
    }
    if digits == 0 || index != 3 {
        return None;
    }
    result[3] = value as u8;
    Some(result)
}

/// Begin a four-request ping. ARP resolution happens asynchronously.
pub fn start_ping(target: [u8; 4], now_ms: u64) -> Result<(), &'static str> {
    let net = network();
    if !net.ready {
        return Err("PING ERROR: NETWORK NOT READY");
    }
    if net.ping.active {
        return Err("PING ERROR: ALREADY RUNNING");
    }
    if target == [0, 0, 0, 0] || target == [255, 255, 255, 255] {
        return Err("PING ERROR: INVALID TARGET");
    }

    let next_hop = if same_subnet(target, net.ip) {
        target
    } else {
        net.gateway
    };
    let cached = arp_lookup(net, next_hop);
    net.ping = PingState {
        active: true,
        target,
        next_hop,
        next_hop_mac: cached.unwrap_or([0; 6]),
        have_mac: cached.is_some(),
        next_seq: 1,
        out_seq: 0,
        sent: 0,
        received: 0,
        waiting: false,
        send_ms: 0,
        deadline_ms: 0,
        next_send_ms: now_ms,
        arp_sent_ms: now_ms,
        arp_tries: if cached.is_some() { 0 } else { 1 },
    };
    if cached.is_none() {
        send_arp_request(net, next_hop);
    }
    Ok(())
}

/// Poll the RX ring and drive the ping state machine. Returns at most one
/// event per call; the caller should loop until `None`.
pub fn poll(now_ms: u64) -> Option<NetEvent> {
    let net = network();
    if !net.ready {
        return None;
    }
    if let Some(event) = poll_rx(net, now_ms) {
        return Some(event);
    }
    ping_tick(net, now_ms)
}

// ---------------------------------------------------------------------------
// PCI
// ---------------------------------------------------------------------------

fn pci_read32(bus: u8, slot: u8, function: u8, offset: u8) -> u32 {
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

fn pci_write32(bus: u8, slot: u8, function: u8, offset: u8, value: u32) {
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

fn find_e1000() -> Option<(u8, u8, u8)> {
    for slot in 0..32u8 {
        let id = pci_read32(0, slot, 0, 0x00);
        if id & 0xFFFF == 0xFFFF {
            continue;
        }
        let vendor = (id & 0xFFFF) as u16;
        let device = (id >> 16) as u16;
        if vendor == 0x8086 && matches!(device, 0x100E | 0x100F | 0x10D3) {
            return Some((0, slot, 0));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// DMA arena
// ---------------------------------------------------------------------------

fn reserve_dma_arena(regions: &[MemoryRegion]) -> Option<u64> {
    let mut best: Option<u64> = None;
    for region in regions {
        if !matches!(region.kind, MemoryRegionKind::Usable) {
            continue;
        }
        let start = (region.start + 0xFFF) & !0xFFF;
        let start = start.max(0x20_0000); // stay above low-memory structures
        let end = region.end & !0xFFF;
        if end <= start || end - start < DMA_SIZE {
            continue;
        }
        if best.map_or(true, |current| start < current) {
            best = Some(start);
        }
    }
    best
}

// ---------------------------------------------------------------------------
// e1000 register and descriptor helpers
// ---------------------------------------------------------------------------

fn mmio_read(net: &Network, register: u64) -> u32 {
    unsafe { core::ptr::read_volatile(net.mmio.add(register as usize) as *const u32) }
}

fn mmio_write(net: &Network, register: u64, value: u32) {
    unsafe {
        core::ptr::write_volatile(net.mmio.add(register as usize) as *mut u32, value);
    }
}

fn reset(net: &Network) -> bool {
    let ctrl = mmio_read(net, REG_CTRL);
    mmio_write(net, REG_CTRL, ctrl | CTRL_RST);
    for _ in 0..200_000 {
        if mmio_read(net, REG_CTRL) & CTRL_RST == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn read_eeprom_mac(net: &Network) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    for index in 0..3u32 {
        mmio_write(net, REG_EERD, (index << 8) | 1);
        let mut value = None;
        for _ in 0..100_000 {
            let eerd = mmio_read(net, REG_EERD);
            if eerd & (1 << 4) != 0 {
                value = Some(eerd >> 16);
                break;
            }
            core::hint::spin_loop();
        }
        let word = value?;
        mac[(index * 2) as usize] = word as u8;
        mac[(index * 2 + 1) as usize] = (word >> 8) as u8;
    }
    if mac.iter().all(|&byte| byte == 0 || byte == 0xFF) {
        None
    } else {
        Some(mac)
    }
}

fn setup_descriptors(net: &Network) {
    let rx_desc = unsafe { net.dma_virt.add(RX_DESC_OFF) as *mut RxDesc };
    for index in 0..RX_COUNT {
        let descriptor = unsafe { rx_desc.add(index) };
        unsafe {
            core::ptr::write_volatile(
                addr_of_mut!((*descriptor).addr),
                net.dma_phys + RX_BUF_OFF as u64 + (index * BUF_SIZE) as u64,
            );
            core::ptr::write_volatile(addr_of_mut!((*descriptor).length), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).checksum), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).status), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).errors), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).special), 0);
        }
    }

    let tx_desc = unsafe { net.dma_virt.add(TX_DESC_OFF) as *mut TxDesc };
    for index in 0..TX_COUNT {
        let descriptor = unsafe { tx_desc.add(index) };
        unsafe {
            core::ptr::write_volatile(
                addr_of_mut!((*descriptor).addr),
                net.dma_phys + TX_BUF_OFF as u64 + (index * BUF_SIZE) as u64,
            );
            core::ptr::write_volatile(addr_of_mut!((*descriptor).length), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).cso), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).cmd), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).status), TX_STATUS_DD);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).css), 0);
            core::ptr::write_volatile(addr_of_mut!((*descriptor).special), 0);
        }
    }

    let rx_ring = net.dma_phys + RX_DESC_OFF as u64;
    let tx_ring = net.dma_phys + TX_DESC_OFF as u64;
    mmio_write(net, REG_RDBAL, rx_ring as u32);
    mmio_write(net, REG_RDBAH, (rx_ring >> 32) as u32);
    mmio_write(net, REG_RDLEN, (RX_COUNT * 16) as u32);
    mmio_write(net, REG_RDH, 0);
    mmio_write(net, REG_RDT, (RX_COUNT - 1) as u32);

    mmio_write(net, REG_TDBAL, tx_ring as u32);
    mmio_write(net, REG_TDBAH, (tx_ring >> 32) as u32);
    mmio_write(net, REG_TDLEN, (TX_COUNT * 16) as u32);
    mmio_write(net, REG_TDH, 0);
    mmio_write(net, REG_TDT, 0);
}

fn write_mac_registers(net: &Network) {
    let mac = net.mac;
    let ral = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    let rah = u32::from(mac[4]) | (u32::from(mac[5]) << 8) | 0x8000_0000;
    mmio_write(net, REG_RAL, ral);
    mmio_write(net, REG_RAH, rah);
}

fn send_frame(net: &mut Network, frame: &[u8]) -> bool {
    if !net.ready || frame.is_empty() || frame.len() > BUF_SIZE {
        return false;
    }

    let index = net.tx_tail;
    let tx_desc = unsafe { net.dma_virt.add(TX_DESC_OFF) as *mut TxDesc };
    let descriptor = unsafe { tx_desc.add(index) };
    for _ in 0..100_000 {
        if unsafe { core::ptr::read_volatile(addr_of!((*descriptor).status)) } & TX_STATUS_DD != 0 {
            break;
        }
        core::hint::spin_loop();
    }

    let mut length = frame.len();
    if length < 60 {
        length = 60;
    }
    let buffer = unsafe {
        net.dma_virt
            .add(TX_BUF_OFF + index * BUF_SIZE) as *mut u8
    };
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
        if length > frame.len() {
            core::ptr::write_bytes(buffer.add(frame.len()), 0, length - frame.len());
        }
        core::ptr::write_volatile(addr_of_mut!((*descriptor).length), length as u16);
        core::ptr::write_volatile(addr_of_mut!((*descriptor).cso), 0);
        core::ptr::write_volatile(
            addr_of_mut!((*descriptor).cmd),
            TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS,
        );
        core::ptr::write_volatile(addr_of_mut!((*descriptor).status), 0);
        core::ptr::write_volatile(addr_of_mut!((*descriptor).css), 0);
        core::ptr::write_volatile(addr_of_mut!((*descriptor).special), 0);
    }
    fence(Ordering::SeqCst);

    net.tx_tail = (index + 1) % TX_COUNT;
    mmio_write(net, REG_TDT, net.tx_tail as u32);

    for _ in 0..100_000 {
        if unsafe { core::ptr::read_volatile(addr_of!((*descriptor).status)) } & TX_STATUS_DD != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

// ---------------------------------------------------------------------------
// RX handling
// ---------------------------------------------------------------------------

fn poll_rx(net: &mut Network, now_ms: u64) -> Option<NetEvent> {
    let index = net.rx_tail;
    let rx_desc = unsafe { net.dma_virt.add(RX_DESC_OFF) as *mut RxDesc };
    let descriptor = unsafe { rx_desc.add(index) };
    let status = unsafe { core::ptr::read_volatile(addr_of!((*descriptor).status)) };
    if status & RX_STATUS_DD == 0 {
        return None;
    }

    let length = unsafe { core::ptr::read_volatile(addr_of!((*descriptor).length)) } as usize;
    let length = length.min(BUF_SIZE);
    let buffer = unsafe { net.dma_virt.add(RX_BUF_OFF + index * BUF_SIZE) as *const u8 };
    let frame = unsafe { core::slice::from_raw_parts(buffer, length) };
    let event = handle_frame(net, frame, now_ms);

    unsafe {
        core::ptr::write_volatile(addr_of_mut!((*descriptor).status), 0);
    }
    mmio_write(net, REG_RDT, index as u32);
    net.rx_tail = (index + 1) % RX_COUNT;
    event
}

fn handle_frame(net: &mut Network, frame: &[u8], now_ms: u64) -> Option<NetEvent> {
    if frame.len() < 14 {
        return None;
    }
    let ethertype = read_be16(&frame[12..14]);
    match ethertype {
        ETHERTYPE_ARP => handle_arp(net, frame),
        ETHERTYPE_IPV4 => handle_ipv4(net, frame, now_ms),
        _ => None,
    }
}

fn handle_arp(net: &mut Network, frame: &[u8]) -> Option<NetEvent> {
    if frame.len() < 42 {
        return None;
    }
    let htype = read_be16(&frame[14..16]);
    let ptype = read_be16(&frame[16..18]);
    if htype != 1 || ptype != ETHERTYPE_IPV4 || frame[18] != 6 || frame[19] != 4 {
        return None;
    }

    let operation = read_be16(&frame[20..22]);
    let sender_mac = mac_from_bytes(&frame[22..28]);
    let sender_ip = ip_from_bytes(&frame[28..32]);
    let target_ip = ip_from_bytes(&frame[38..42]);

    arp_update(net, sender_ip, sender_mac);

    if operation == 1 && target_ip == net.ip {
        send_arp_reply(net, sender_mac, sender_ip);
        return None;
    }

    if operation == 2 {
        let mut ping = net.ping;
        if ping.active && !ping.have_mac && sender_ip == ping.next_hop {
            ping.next_hop_mac = sender_mac;
            ping.have_mac = true;
            net.ping = ping;
            return Some(NetEvent::ArpResolved {
                ip: sender_ip,
                mac: sender_mac,
            });
        }
    }
    None
}

fn handle_ipv4(net: &mut Network, frame: &[u8], now_ms: u64) -> Option<NetEvent> {
    if frame.len() < 34 {
        return None;
    }
    let version_ihl = frame[14];
    if version_ihl >> 4 != 4 {
        return None;
    }
    let header_len = usize::from(version_ihl & 0x0F) * 4;
    if header_len < 20 || frame.len() < 14 + header_len {
        return None;
    }
    let total_len = usize::from(read_be16(&frame[16..18]));
    if total_len < header_len || frame.len() < 14 + total_len {
        return None;
    }
    if checksum(&frame[14..14 + header_len]) != 0 {
        return None;
    }

    let source_mac = mac_from_bytes(&frame[6..12]);
    let source_ip = ip_from_bytes(&frame[26..30]);
    let destination_ip = ip_from_bytes(&frame[30..34]);
    if destination_ip != net.ip {
        return None;
    }
    if frame[23] != IP_PROTO_ICMP {
        return None;
    }

    let icmp = &frame[14 + header_len..14 + total_len];
    if icmp.len() < 8 || checksum(icmp) != 0 {
        return None;
    }
    let icmp_type = icmp[0];
    let identifier = read_be16(&icmp[4..6]);
    let sequence = read_be16(&icmp[6..8]);

    if icmp_type == ICMP_ECHO_REQUEST {
        let payload = &icmp[8..];
        if payload.len() <= 1472 {
            send_icmp(
                net,
                source_mac,
                source_ip,
                ICMP_ECHO_REPLY,
                identifier,
                sequence,
                payload,
            );
        }
        return None;
    }

    if icmp_type == ICMP_ECHO_REPLY && identifier == PING_ID {
        let mut ping = net.ping;
        if ping.active && ping.waiting && sequence == ping.out_seq {
            ping.waiting = false;
            ping.received = ping.received.saturating_add(1);
            ping.next_send_ms = now_ms + PING_INTERVAL_MS;
            net.ping = ping;
            return Some(NetEvent::PingReply {
                from: source_ip,
                seq: sequence,
                rtt_ms: now_ms.saturating_sub(ping.send_ms) as u32,
                ttl: frame[22],
                bytes: (total_len - header_len) as u16,
            });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Packet construction
// ---------------------------------------------------------------------------

fn send_arp_request(net: &mut Network, target: [u8; 4]) {
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&net.mac);
    frame[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());
    frame[14..16].copy_from_slice(&1u16.to_be_bytes());
    frame[16..18].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&1u16.to_be_bytes());
    frame[22..28].copy_from_slice(&net.mac);
    frame[28..32].copy_from_slice(&net.ip);
    frame[38..42].copy_from_slice(&target);
    send_frame(net, &frame);
}

fn send_arp_reply(net: &mut Network, target_mac: [u8; 6], target_ip: [u8; 4]) {
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&target_mac);
    frame[6..12].copy_from_slice(&net.mac);
    frame[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());
    frame[14..16].copy_from_slice(&1u16.to_be_bytes());
    frame[16..18].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&2u16.to_be_bytes());
    frame[22..28].copy_from_slice(&net.mac);
    frame[28..32].copy_from_slice(&net.ip);
    frame[32..38].copy_from_slice(&target_mac);
    frame[38..42].copy_from_slice(&target_ip);
    send_frame(net, &frame);
}

fn send_icmp(
    net: &mut Network,
    destination_mac: [u8; 6],
    destination_ip: [u8; 4],
    icmp_type: u8,
    identifier: u16,
    sequence: u16,
    payload: &[u8],
) {
    let icmp_len = 8 + payload.len();
    let total_len = 20 + icmp_len;
    if total_len > 1500 || payload.len() > 1472 {
        return;
    }

    let mut frame = [0u8; 1514];
    frame[0..6].copy_from_slice(&destination_mac);
    frame[6..12].copy_from_slice(&net.mac);
    frame[12..14].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());

    let ip = &mut frame[14..34];
    ip[0] = 0x45;
    ip[1] = 0;
    ip[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
    let packet_id = net.ip_id;
    net.ip_id = net.ip_id.wrapping_add(1);
    ip[4..6].copy_from_slice(&packet_id.to_be_bytes());
    ip[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
    ip[8] = 64;
    ip[9] = IP_PROTO_ICMP;
    ip[12..16].copy_from_slice(&net.ip);
    ip[16..20].copy_from_slice(&destination_ip);
    let ip_checksum = checksum(ip);
    frame[24..26].copy_from_slice(&ip_checksum.to_be_bytes());

    let icmp_start = 34;
    frame[icmp_start] = icmp_type;
    frame[icmp_start + 1] = 0;
    frame[icmp_start + 4..icmp_start + 6].copy_from_slice(&identifier.to_be_bytes());
    frame[icmp_start + 6..icmp_start + 8].copy_from_slice(&sequence.to_be_bytes());
    frame[icmp_start + 8..icmp_start + 8 + payload.len()].copy_from_slice(payload);
    let icmp_checksum = checksum(&frame[icmp_start..icmp_start + icmp_len]);
    frame[icmp_start + 2..icmp_start + 4].copy_from_slice(&icmp_checksum.to_be_bytes());

    send_frame(net, &frame[..14 + total_len]);
}

fn send_ping_request(net: &mut Network, target: [u8; 4], mac: [u8; 6], sequence: u16) {
    let mut payload = [0u8; 32];
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte = b'a' + (index % 26) as u8;
    }
    send_icmp(net, mac, target, ICMP_ECHO_REQUEST, PING_ID, sequence, &payload);
}

// ---------------------------------------------------------------------------
// Ping state machine
// ---------------------------------------------------------------------------

fn ping_tick(net: &mut Network, now_ms: u64) -> Option<NetEvent> {
    let mut ping = net.ping;
    if !ping.active {
        return None;
    }

    if !ping.have_mac {
        if now_ms >= ping.arp_sent_ms + ARP_TIMEOUT_MS {
            if ping.arp_tries >= ARP_TRIES {
                ping.active = false;
                net.ping = ping;
                return Some(NetEvent::PingDone {
                    sent: 0,
                    received: 0,
                });
            }
            ping.arp_tries += 1;
            ping.arp_sent_ms = now_ms;
            let next_hop = ping.next_hop;
            net.ping = ping;
            send_arp_request(net, next_hop);
        }
        return None;
    }

    if ping.waiting {
        if now_ms >= ping.deadline_ms {
            ping.waiting = false;
            ping.next_send_ms = now_ms + 200;
            let sequence = ping.out_seq;
            net.ping = ping;
            return Some(NetEvent::PingTimeout { seq: sequence });
        }
        return None;
    }

    if ping.sent >= PING_COUNT {
        ping.active = false;
        net.ping = ping;
        return Some(NetEvent::PingDone {
            sent: ping.sent,
            received: ping.received,
        });
    }

    if now_ms >= ping.next_send_ms {
        ping.out_seq = ping.next_seq;
        ping.next_seq = ping.next_seq.wrapping_add(1);
        ping.sent += 1;
        ping.waiting = true;
        ping.send_ms = now_ms;
        ping.deadline_ms = now_ms + PING_TIMEOUT_MS;
        let target = ping.target;
        let mac = ping.next_hop_mac;
        let sequence = ping.out_seq;
        net.ping = ping;
        send_ping_request(net, target, mac, sequence);
    }
    None
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn same_subnet(left: [u8; 4], right: [u8; 4]) -> bool {
    let mut index = 0;
    while index < 4 {
        if left[index] & NETMASK[index] != right[index] & NETMASK[index] {
            return false;
        }
        index += 1;
    }
    true
}

fn arp_lookup(net: &Network, ip: [u8; 4]) -> Option<[u8; 6]> {
    for entry in net.arp.iter() {
        if entry.valid && entry.ip == ip {
            return Some(entry.mac);
        }
    }
    None
}

fn arp_update(net: &mut Network, ip: [u8; 4], mac: [u8; 6]) {
    for entry in net.arp.iter_mut() {
        if entry.valid && entry.ip == ip {
            entry.mac = mac;
            return;
        }
    }
    let index = net.arp_next;
    net.arp[index] = ArpEntry {
        ip,
        mac,
        valid: true,
    };
    net.arp_next = (index + 1) % ARP_ENTRIES;
}

fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut index = 0;
    while index + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[index], data[index + 1]]));
        index += 2;
    }
    if index < data.len() {
        sum += u32::from(data[index]) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn read_be16(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

fn mac_from_bytes(data: &[u8]) -> [u8; 6] {
    [
        data[0], data[1], data[2], data[3], data[4], data[5],
    ]
}

fn ip_from_bytes(data: &[u8]) -> [u8; 4] {
    [data[0], data[1], data[2], data[3]]
}
