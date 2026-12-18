//! smoltcp based TCP/IP stack for the virtio-net driver.
//!
//! The guest uses QEMU's user-mode network: static address 10.0.2.15/24,
//! gateway and DNS at 10.0.2.2/10.0.2.3. The stack is polled from the main
//! loop and from the (synchronous) HTTP client. This is intentional: the MVP
//! has no scheduler, so package downloads block the terminal until they finish
//! or time out.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::addr_of_mut;

use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::socket::{icmp, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address};

use crate::serial_println;
use crate::virtio::VirtioNic;

const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
const DNS_IP: [u8; 4] = [10, 0, 2, 3];
/// Host-side HTTP/HTTPS forward proxy (scripts/webproxy.py). QEMU user
/// networking exposes the host loopback as the gateway address.
const PROXY_IP: [u8; 4] = GATEWAY_IP;
const PROXY_PORT: u16 = 8080;
const HTTP_TIMEOUT_MS: u64 = 40_000;
const TCP_RX_BYTES: usize = 64 * 1024;
const TCP_TX_BYTES: usize = 64 * 1024;

/// The desktop registers a hook here. The HTTP client and the DNS resolver
/// call it while they wait, so the screen keeps repainting and the pointer
/// keeps moving during a page load instead of freezing the machine.
static PUMP_HOOK: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
static PUMP_LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Set by the UI (Esc / the stop button) to abandon the request in flight.
static ABORT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn set_pump_hook(hook: fn()) {
    PUMP_HOOK.store(hook as usize, core::sync::atomic::Ordering::Release);
}

/// Abort the request in flight (Esc or the stop button in the browser).
pub fn request_abort() {
    ABORT.store(true, core::sync::atomic::Ordering::Release);
}

pub fn clear_abort() {
    ABORT.store(false, core::sync::atomic::Ordering::Release);
}

pub fn aborted() -> bool {
    ABORT.load(core::sync::atomic::Ordering::Acquire)
}

/// Run the desktop hook at most once every 16 ms. Called from every wait loop
/// in the network code.
fn pump_ui() {
    let hook = PUMP_HOOK.load(core::sync::atomic::Ordering::Acquire);
    if hook == 0 {
        return;
    }
    let now = crate::millis();
    let last = PUMP_LAST.load(core::sync::atomic::Ordering::Acquire);
    if now.saturating_sub(last) < 16 {
        return;
    }
    PUMP_LAST.store(now, core::sync::atomic::Ordering::Release);
    let hook: fn() = unsafe { core::mem::transmute(hook) };
    hook();
}

struct NetStack {
    device: VirtioNic,
    iface: Interface,
    sockets: SocketSet<'static>,
    ip: [u8; 4],
    gateway: [u8; 4],
    dns: [u8; 4],
}

static mut NET_STACK: Option<NetStack> = None;

fn stack() -> Option<&'static mut NetStack> {
    unsafe { (*addr_of_mut!(NET_STACK)).as_mut() }
}

/// Bring up virtio-net and configure smoltcp with QEMU's user-network address.
pub fn init(physical_memory_offset: u64, regions: &[bootloader_api::info::MemoryRegion]) -> bool {
    let Some(device) = VirtioNic::init(physical_memory_offset, regions) else {
        serial_println!("NET: no virtio-net controller found");
        return false;
    };

    let mac = device.mac();
    let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
    config.random_seed = crate::millis().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let now = Instant::from_millis(crate::millis() as i64);
    let mut device = device;
    let mut iface = Interface::new(config, &mut device, now);
    iface.update_ip_addrs(|addrs| {
        let _ = addrs.push(IpCidr::new(IpAddress::v4(10, 0, 2, 15), 24));
    });
    let _ = iface
        .routes_mut()
        .add_default_ipv4_route(Ipv4Address::new(10, 0, 2, 2));

    let sockets = SocketSet::new(Vec::new());
    unsafe {
        *addr_of_mut!(NET_STACK) = Some(NetStack {
            device,
            iface,
            sockets,
            ip: OUR_IP,
            gateway: GATEWAY_IP,
            dns: DNS_IP,
        });
    }

    serial_println!(
        "NET: smoltcp up ip 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    );
    true
}

pub fn ready() -> bool {
    stack().is_some()
}

/// Local address configured on the virtio-net interface.
pub fn local_ip() -> [u8; 4] {
    OUR_IP
}

pub fn gateway_ip() -> [u8; 4] {
    GATEWAY_IP
}

pub fn dns_server() -> [u8; 4] {
    DNS_IP
}

pub fn proxy_port() -> u16 {
    PROXY_PORT
}

/// Poll smoltcp: ARP, TCP retransmissions, received frames, etc.
pub fn poll(_now_ms: u64) {
    if let Some(net) = stack() {
        pump(net);
    }
}

fn pump(net: &mut NetStack) {
    let now = Instant::from_millis(crate::millis() as i64);
    net.iface.poll(now, &mut net.device, &mut net.sockets);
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

pub fn ip_string(ip: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

// ---------------------------------------------------------------------------
// HTTP client
// ---------------------------------------------------------------------------

pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    /// `Location` header for redirects, if the server sent one.
    pub location: Option<String>,
    /// Final URL after the proxy followed redirects (X-Final-Url header).
    pub final_url: Option<String>,
    pub body: Vec<u8>,
}

struct Url {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

pub fn http_get(url: &str) -> Result<HttpResponse, &'static str> {
    // Follow redirects: plain HTTP sites often upgrade to HTTPS, and HTTPS is
    // fetched through the host-side proxy.
    let mut current = url.to_string();
    for _ in 0..4 {
        let response = http_get_once(&current)?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.location.as_deref() {
                current = resolve_location(&current, location)?;
                serial_println!("HTTP: redirect -> {}", current);
                continue;
            }
        }
        return Ok(response);
    }
    Err("HTTP: TOO MANY REDIRECTS")
}

fn resolve_location(base: &str, location: &str) -> Result<String, &'static str> {
    let location = location.trim();
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(location.to_string());
    }
    let parsed = parse_url(base)?;
    let authority = if parsed.port == if parsed.https { 443 } else { 80 } {
        parsed.host.clone()
    } else {
        alloc::format!("{}:{}", parsed.host, parsed.port)
    };
    let scheme = if parsed.https { "https" } else { "http" };
    if location.starts_with('/') {
        return Ok(alloc::format!("{}://{}{}", scheme, authority, location));
    }
    // Relative to the current directory; rare in practice.
    let dir = match parsed.path.rfind('/') {
        Some(index) => &parsed.path[..index + 1],
        None => "/",
    };
    Ok(alloc::format!("{}://{}{}{}", scheme, authority, dir, location))
}

fn http_get_once(url: &str) -> Result<HttpResponse, &'static str> {
    let parsed = parse_url(url)?;
    let Some(net) = stack() else {
        return Err("HTTP: NETWORK IS NOT READY");
    };

    // The guest has no TLS stack, so HTTPS requests are sent in absolute-URI
    // form to the host proxy, which does the TLS handshake.
    let (connect_ip, connect_port) = if parsed.https {
        (PROXY_IP, PROXY_PORT)
    } else {
        (resolve_host(&parsed.host, net)?, parsed.port)
    };

    let mut socket = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0u8; TCP_RX_BYTES]),
        tcp::SocketBuffer::new(vec![0u8; TCP_TX_BYTES]),
    );
    socket.set_timeout(Some(Duration::from_secs(40)));
    socket.set_keep_alive(None);

    let local_port = 49_152 + ((crate::millis() as u16) % 16_000);
    let remote = (
        IpAddress::v4(
            connect_ip[0],
            connect_ip[1],
            connect_ip[2],
            connect_ip[3],
        ),
        connect_port,
    );
    let handle = net.sockets.add(socket);
    {
        let NetStack {
            iface, sockets, ..
        } = net;
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        if socket
            .connect(iface.context(), remote, local_port)
            .is_err()
        {
            sockets.remove(handle);
            return Err("HTTP: CONNECT FAILED");
        }
    }

    let host_header = if parsed.port == if parsed.https { 443 } else { 80 } {
        parsed.host.clone()
    } else {
        alloc::format!("{}:{}", parsed.host, parsed.port)
    };
    let target = if parsed.https {
        alloc::format!("https://{}{}", host_header, parsed.path)
    } else {
        parsed.path.clone()
    };
    let request = alloc::format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: rust-os-browser/0.3\r\nAccept: text/html,application/xhtml+xml,*/*;q=0.8\r\nConnection: close\r\n\r\n",
        target, host_header
    );

    let result = http_exchange(net, handle, request.as_bytes());
    let NetStack { sockets, .. } = net;
    sockets.remove(handle);
    result
}

fn http_exchange(
    net: &mut NetStack,
    handle: smoltcp::iface::SocketHandle,
    request: &[u8],
) -> Result<HttpResponse, &'static str> {
    let deadline = crate::millis() + HTTP_TIMEOUT_MS;

    // Wait for the TCP handshake.
    loop {
        pump(net);
        pump_ui();
        if aborted() {
            return Err("HTTP: STOPPED");
        }
        let state = {
            let NetStack { sockets, .. } = net;
            sockets.get_mut::<tcp::Socket>(handle).state()
        };
        match state {
            tcp::State::Established => break,
            tcp::State::Closed => return Err("HTTP: CONNECTION REFUSED"),
            _ => {}
        }
        if crate::millis() > deadline {
            return Err("HTTP: CONNECT TIMEOUT");
        }
        core::hint::spin_loop();
    }

    // Send the request. TCP may accept it in pieces.
    let mut sent = 0usize;
    while sent < request.len() {
        pump(net);
        pump_ui();
        if aborted() {
            return Err("HTTP: STOPPED");
        }
        let NetStack { sockets, .. } = net;
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        if socket.can_send() {
            match socket.send_slice(&request[sent..]) {
                Ok(0) => {}
                Ok(written) => sent += written,
                Err(_) => {}
            }
        } else if socket.state() == tcp::State::Closed {
            return Err("HTTP: CONNECTION CLOSED WHILE SENDING");
        }
        if crate::millis() > deadline {
            return Err("HTTP: SEND TIMEOUT");
        }
    }
    serial_println!("HTTP: request sent {} bytes", sent);

    let mut raw = Vec::new();
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut content_type = String::new();
    let mut status = 0u16;
    let mut location: Option<String> = None;
    let mut final_url: Option<String> = None;

    loop {
        pump(net);
        pump_ui();
        if aborted() {
            return Err("HTTP: STOPPED");
        }
        {
            let NetStack { sockets, .. } = net;
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            let mut chunk = [0u8; 4096];
            loop {
                match socket.recv_slice(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => raw.extend_from_slice(&chunk[..count]),
                    Err(_) => break,
                }
            }
        }

        if header_end.is_none() {
            if let Some(position) = find_bytes(&raw, b"\r\n\r\n") {
                let end = position + 4;
                header_end = Some(end);
                parse_headers(
                    &raw[..position],
                    &mut status,
                    &mut content_length,
                    &mut chunked,
                    &mut content_type,
                    &mut location,
                    &mut final_url,
                );
            }
        }

        if let Some(end) = header_end {
            if let Some(length) = content_length {
                if raw.len() >= end + length {
                    break;
                }
            }
            if chunked && chunk_complete(&raw[end..]) {
                break;
            }
        }

        let closed = {
            let NetStack { sockets, .. } = net;
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            // The peer may be in CloseWait/LastAck after sending everything it
            // wants to; treat any half-closed state without queued data as the
            // end of the response. Many servers use `Connection: close` and no
            // Content-Length, so this is the only reliable terminator.
            matches!(
                socket.state(),
                tcp::State::Closed
                    | tcp::State::CloseWait
                    | tcp::State::Closing
                    | tcp::State::LastAck
                    | tcp::State::TimeWait
            ) && socket.recv_queue() == 0
        };
        if closed {
            break;
        }
        if crate::millis() > deadline {
            return Err("HTTP: RECEIVE TIMEOUT");
        }
    }

    let Some(end) = header_end else {
        return Err("HTTP: NO RESPONSE HEADERS");
    };
    let body_bytes = &raw[end..];
    let body = if chunked {
        decode_chunked(body_bytes).ok_or("HTTP: BAD CHUNKED BODY")?
    } else if let Some(length) = content_length {
        body_bytes[..body_bytes.len().min(length)].to_vec()
    } else {
        body_bytes.to_vec()
    };
    if status == 0 {
        return Err("HTTP: INVALID STATUS LINE");
    }
    serial_println!("HTTP: {} {} bytes {}", status, body.len(), content_type);
    Ok(HttpResponse {
        status,
        content_type,
        location,
        final_url,
        body,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn parse_headers(
    headers: &[u8],
    status: &mut u16,
    content_length: &mut Option<usize>,
    chunked: &mut bool,
    content_type: &mut String,
    location: &mut Option<String>,
    final_url: &mut Option<String>,
) {
    let Ok(text) = core::str::from_utf8(headers) else {
        return;
    };
    for (index, line) in text.split("\r\n").enumerate() {
        if index == 0 {
            let mut parts = line.split_whitespace();
            let _ = parts.next();
            if let Some(code) = parts.next() {
                *status = code.parse().unwrap_or(0);
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            *content_length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            *chunked = value.eq_ignore_ascii_case("chunked")
                || value.to_ascii_lowercase().contains("chunked");
        } else if name.eq_ignore_ascii_case("content-type") {
            *content_type = value.to_string();
        } else if name.eq_ignore_ascii_case("location") {
            *location = Some(value.to_string());
        } else if name.eq_ignore_ascii_case("x-final-url") {
            *final_url = Some(value.to_string());
        }
    }
}

fn chunk_complete(body: &[u8]) -> bool {
    let mut rest = body;
    loop {
        let Some(position) = find_bytes(rest, b"\r\n") else {
            return false;
        };
        let Ok(size_text) = core::str::from_utf8(&rest[..position]) else {
            return false;
        };
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            return false;
        };
        rest = &rest[position + 2..];
        if size == 0 {
            return true;
        }
        if rest.len() < size + 2 {
            return false;
        }
        rest = &rest[size + 2..];
    }
}

fn decode_chunked(body: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut rest = body;
    loop {
        let position = find_bytes(rest, b"\r\n")?;
        let size_text = core::str::from_utf8(&rest[..position]).ok()?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        rest = &rest[position + 2..];
        if size == 0 {
            return Some(output);
        }
        if rest.len() < size + 2 {
            return None;
        }
        output.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

fn parse_url(url: &str) -> Result<Url, &'static str> {
    let (https, rest, default_port) = if let Some(rest) = url.strip_prefix("http://") {
        (false, rest, 80u16)
    } else if let Some(rest) = url.strip_prefix("https://") {
        (true, rest, 443u16)
    } else {
        return Err("HTTP: ONLY http:// AND https:// URLS ARE SUPPORTED");
    };
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("HTTP: EMPTY HOST");
    }
    let (host_text, port) = match authority.rfind(':') {
        Some(index) => {
            let port = authority[index + 1..]
                .parse::<u16>()
                .map_err(|_| "HTTP: INVALID PORT")?;
            (&authority[..index], port)
        }
        None => (authority, default_port),
    };
    if host_text.is_empty() {
        return Err("HTTP: EMPTY HOST");
    }
    Ok(Url {
        https,
        host: host_text.to_string(),
        port,
        path: path.to_string(),
    })
}

// ---------------------------------------------------------------------------
// DNS (A records over QEMU's user-network resolver at 10.0.2.3)
// ---------------------------------------------------------------------------

fn resolve_host(host: &str, net: &mut NetStack) -> Result<[u8; 4], &'static str> {
    if let Some(ip) = parse_ipv4(host) {
        return Ok(ip);
    }
    match dns_lookup(host, net) {
        Some(ip) => Ok(ip),
        None if aborted() => Err("HTTP: STOPPED"),
        None => Err("HTTP: DNS LOOKUP FAILED"),
    }
}

/// Resolve a dotted-quad address or a hostname to IPv4 (used by `ping`).
pub fn lookup(host: &str) -> Result<[u8; 4], &'static str> {
    if let Some(ip) = parse_ipv4(host) {
        return Ok(ip);
    }
    let Some(net) = stack() else {
        return Err("NETWORK IS NOT READY");
    };
    match dns_lookup(host, net) {
        Some(ip) => {
            serial_println!("DNS: {} -> {}", host, ip_string(ip));
            Ok(ip)
        }
        None => Err("DNS LOOKUP FAILED"),
    }
}

fn dns_lookup(host: &str, net: &mut NetStack) -> Option<[u8; 4]> {
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    let mut query = Vec::with_capacity(64);
    let id = (crate::millis() & 0xFFFF) as u16;
    query.extend_from_slice(&id.to_be_bytes());
    query.extend_from_slice(&[0x01, 0x00]); // recursion desired
    query.extend_from_slice(&[0x00, 0x01]); // QDCOUNT
    query.extend_from_slice(&[0x00, 0x00]); // ANCOUNT
    query.extend_from_slice(&[0x00, 0x00]); // NSCOUNT
    query.extend_from_slice(&[0x00, 0x00]); // ARCOUNT
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.push(0);
    query.extend_from_slice(&[0x00, 0x01]); // QTYPE A
    query.extend_from_slice(&[0x00, 0x01]); // QCLASS IN

    let rx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; 4],
        vec![0u8; 2048],
    );
    let tx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; 4],
        vec![0u8; 512],
    );
    let mut socket = udp::Socket::new(rx, tx);
    let local_port = 40_000 + ((crate::millis() as u16) % 10_000);
    if socket.bind(local_port).is_err() {
        return None;
    }
    let handle = net.sockets.add(socket);
    let server = IpEndpoint::new(IpAddress::v4(DNS_IP[0], DNS_IP[1], DNS_IP[2], DNS_IP[3]), 53);
    {
        let socket = net.sockets.get_mut::<udp::Socket>(handle);
        if socket.send_slice(&query, server).is_err() {
            net.sockets.remove(handle);
            return None;
        }
    }

    let deadline = crate::millis() + 5000;
    let mut result = None;
    while crate::millis() < deadline {
        pump(net);
        pump_ui();
        if aborted() {
            break;
        }
        let mut response = [0u8; 1024];
        let received = {
            let socket = net.sockets.get_mut::<udp::Socket>(handle);
            socket
                .recv_slice(&mut response)
                .ok()
                .map(|(len, _meta)| len)
        };
        if let Some(len) = received {
            if let Some(ip) = parse_dns_a(&response[..len], id) {
                result = Some(ip);
                break;
            }
        }
        core::hint::spin_loop();
    }
    net.sockets.remove(handle);
    result
}

fn parse_dns_a(packet: &[u8], id: u16) -> Option<[u8; 4]> {
    if packet.len() < 12 || u16::from_be_bytes([packet[0], packet[1]]) != id {
        return None;
    }
    let questions = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let answers = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let mut offset = 12usize;
    for _ in 0..questions {
        offset = skip_dns_name(packet, offset)?;
        offset += 4;
        if offset > packet.len() {
            return None;
        }
    }
    for _ in 0..answers {
        offset = skip_dns_name(packet, offset)?;
        if offset + 10 > packet.len() {
            return None;
        }
        let kind = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let class = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]);
        let length = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset += 10;
        if offset + length > packet.len() {
            return None;
        }
        if kind == 1 && class == 1 && length == 4 {
            return Some([
                packet[offset],
                packet[offset + 1],
                packet[offset + 2],
                packet[offset + 3],
            ]);
        }
        offset += length;
    }
    None
}

fn skip_dns_name(packet: &[u8], mut offset: usize) -> Option<usize> {
    loop {
        let length = *packet.get(offset)?;
        if length == 0 {
            return Some(offset + 1);
        }
        if length & 0xC0 == 0xC0 {
            return Some(offset + 2);
        }
        offset += 1 + length as usize;
        if offset > packet.len() {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------
// ICMP echo (ping)
// ---------------------------------------------------------------------------

pub struct PingSummary {
    pub sent: u8,
    pub received: u8,
}

/// Send `count` ICMP echo requests, blocking until they finish or time out.
pub fn ping(target: [u8; 4], count: u8) -> Result<PingSummary, &'static str> {
    let Some(net) = stack() else {
        return Err("PING: NETWORK IS NOT READY");
    };
    let rx = icmp::PacketBuffer::new(
        vec![smoltcp::storage::PacketMetadata::EMPTY; 8],
        vec![0u8; 2048],
    );
    let tx = icmp::PacketBuffer::new(
        vec![smoltcp::storage::PacketMetadata::EMPTY; 8],
        vec![0u8; 2048],
    );
    let mut socket = icmp::Socket::new(rx, tx);
    socket
        .bind(icmp::Endpoint::Ident(0x524F))
        .map_err(|_| "PING: BIND FAILED")?;

    let NetStack { sockets, .. } = net;
    let handle = sockets.add(socket);
    let mut summary = PingSummary { sent: 0, received: 0 };
    let total_ms = crate::millis() + u64::from(count) * 1100;

    for seq in 0..count {
        let mut packet = [0u8; 40];
        packet[0] = 8; // echo request
        packet[1] = 0;
        packet[4] = 0x52; // id high
        packet[5] = 0x4F; // id low
        packet[6] = 0;
        packet[7] = seq;
        for (index, byte) in packet[8..].iter_mut().enumerate() {
            *byte = index as u8;
        }
        let checksum = internet_checksum(&packet);
        packet[2] = (checksum >> 8) as u8;
        packet[3] = checksum as u8;
        let remote = IpAddress::v4(target[0], target[1], target[2], target[3]);
        {
            let NetStack { sockets, .. } = net;
            let socket = sockets.get_mut::<icmp::Socket>(handle);
            let _ = socket.send_slice(&packet, remote);
            summary.sent += 1;
        }

        let deadline = crate::millis() + 1000;
        let mut got = false;
        while crate::millis() < deadline && crate::millis() < total_ms {
            pump(net);
            let mut reply = [0u8; 128];
            let mut received = None;
            {
                let NetStack { sockets, .. } = net;
                let socket = sockets.get_mut::<icmp::Socket>(handle);
                if let Ok((length, _from)) = socket.recv_slice(&mut reply) {
                    received = Some(length);
                }
            }
            if let Some(length) = received {
                if length >= 8 && reply[0] == 0 {
                    summary.received += 1;
                    serial_println!("PING: reply from {}", ip_string(target));
                    got = true;
                    break;
                }
            }
            core::hint::spin_loop();
        }
        if !got {
            serial_println!("PING: timeout seq={}", seq);
        }
    }

    let NetStack { sockets, .. } = net;
    sockets.remove(handle);
    serial_println!(
        "PING: done {} sent, {} received",
        summary.sent,
        summary.received
    );
    Ok(summary)
}

fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut index = 0;
    while index + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[index], data[index + 1]]));
        index += 2;
    }
    if index < data.len() {
        sum += u32::from(data[index]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}
