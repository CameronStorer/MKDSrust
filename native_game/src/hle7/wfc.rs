//! Nintendo WFC through a replacement server (online play; the `online` built-in mod, `MKDS_ONLINE=1`).
//!
//! The game's own WFC code is unchanged: its TCP/IP stack, SSL and GameSpy clients are game code. A DS reaches the
//! internet through a home access point in "infrastructure" mode; here the WM service ([`super::wireless`])
//! answers the scan with one access point (SSID `MKDSrust`, open), and this module is the router behind it:
//!
//! - ARP: every address but the DS's own belongs to the router.
//! - DHCP: the DS gets this PC's own LAN address (else 10.a.b.2), and the DNS server is the WFC replacement's
//!   (WiiLink WFC by default; `MKDS_WFC_DNS` names another), as a DS owner types it into the console's settings.
//!   That server answers Nintendo's WFC names with its own addresses, so DNS is plain forwarded UDP.
//! - UDP: each DS port gets a socket on this PC, on the same port number when it is free. With the PC's address
//!   that makes the router transparent: the address and port the game reports for peer-to-peer play are this PC's
//!   (players on one network reach each other directly), and GameSpy's NAT negotiation sees only the home router.
//! - TCP: ended here and continued over a socket of this PC. The link to the DS cannot lose frames, so the DS side
//!   needs no congestion control; unacknowledged data is still resent after a second.
//!
//! The console's WFC settings (firmware 0x3FA00..0x3FD00, where the game saves the user ID the server gives it) and
//! its MAC address are kept in `MKDS_WFC_FILE`: the same player on every start.
//! The access-point and DCF layouts follow DS-Kart-Recompiled (MIT); see LICENSES/DS-Kart-Recompiled-MIT.txt.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const AP_MAC: [u8; 6] = [0x02, 0x4d, 0x4b, 0x41, 0x50, 0x01];
/// The access point's channel (1).
pub const AP_CHANNEL: u16 = 1;
pub const SSID: &[u8] = b"MKDSrust";
/// WiiLink WFC's DNS for the Nintendo DS (wfc.wiilink.ca/dns: "Works with any DS game").
pub const WIILINK_DNS: Ipv4Addr = Ipv4Addr::new(5, 161, 56, 11);
pub const SLOTS: usize = 0x3_FA00;
pub const SLOTS_LEN: usize = 0x300;
const FILE_MAGIC: &[u8; 4] = b"MKWF";

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("MKDS_ONLINE").as_deref() == Ok("1"))
}

/// The server chosen while the game runs (the Nintendo Wi-Fi Connection popup); `None` keeps the start's choice.
static DNS_NOW: Mutex<Option<Ipv4Addr>> = Mutex::new(None);

/// Uses `ip` from the next connection on (`WIILINK_DNS` for the default).
pub fn set_dns(ip: Ipv4Addr) {
    *DNS_NOW.lock().unwrap() = Some(ip);
}

pub fn dns() -> Ipv4Addr {
    if let Some(ip) = *DNS_NOW.lock().unwrap() {
        return ip;
    }
    std::env::var("MKDS_WFC_DNS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(WIILINK_DNS)
}

fn trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MKDS_WIFI_LOG").is_some())
}

macro_rules! wlog { ($($a:tt)*) => { if trace() { eprintln!($($a)*); } } }

/// `MKDS_WIFI_LOG=2`: every TCP segment, with the start of plain-text payloads.
fn trace_segments() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("MKDS_WIFI_LOG").as_deref() == Ok("2"))
}

fn show(dir: &str, port: u16, remote: SocketAddrV4, seq: u32, ack: u32, flags: u8, win: u32, data: &[u8]) {
    let text: String = if remote.port() == 443 { String::new() } else {
        data.iter().take(160).map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { '.' }).collect()
    };
    eprintln!("[wfc] {dir} {port}/{remote} seq={seq} ack={ack} flags={flags:02x} win={win} len={} {text}", data.len());
}

fn random_bytes() -> [u8; 8] {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish().to_le_bytes()
}

pub fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 }; }
    }
    crc
}

/// The three connection settings, the first set to this access point with automatic addresses.
pub fn default_slots() -> Vec<u8> {
    let mut s = vec![0u8; SLOTS_LEN];
    for k in 0..3 {
        let a = &mut s[0x100 * k..0x100 * (k + 1)];
        if k == 0 { a[0x40..0x40 + SSID.len()].copy_from_slice(SSID); }
        a[0xE7] = if k == 0 { 0x00 } else { 0xFF }; // status: normal / not configured
        a[0xEF] = 0x01; // configured slots (bit per slot)
        let c = crc16(0, &a[..0xFE]);
        a[0xFE..].copy_from_slice(&c.to_le_bytes());
    }
    s
}

struct Identity { mac: [u8; 6], slots: Vec<u8>, path: Option<PathBuf> }

fn identity() -> &'static Mutex<Identity> {
    static ID: OnceLock<Mutex<Identity>> = OnceLock::new();
    ID.get_or_init(|| {
        let path = std::env::var_os("MKDS_WFC_FILE").map(PathBuf::from);
        let saved = path.as_ref().and_then(|p| std::fs::read(p).ok())
            .filter(|d| d.len() == 4 + 6 + SLOTS_LEN && &d[..4] == FILE_MAGIC);
        let id = match saved {
            Some(d) => Identity { mac: d[4..10].try_into().unwrap(), slots: d[10..].to_vec(), path },
            None => {
                let r = random_bytes();
                let id = Identity { mac: [0x02, 0x4d, r[0], r[1], r[2], r[3]], slots: default_slots(), path };
                save(&id);
                id
            }
        };
        Mutex::new(id)
    })
}

fn save(id: &Identity) {
    let Some(p) = id.path.as_ref() else { return };
    let mut d = FILE_MAGIC.to_vec();
    d.extend_from_slice(&id.mac);
    d.extend_from_slice(&id.slots);
    if let Some(dir) = p.parent() { let _ = std::fs::create_dir_all(dir); }
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, &d).and_then(|_| std::fs::rename(&tmp, p)).is_err() {
        eprintln!("[wfc] cannot save the WFC settings to {}", p.display());
    }
}

/// This console's MAC address (firmware and wireless).
pub fn mac() -> [u8; 6] { identity().lock().unwrap().mac }

/// Puts the saved WFC settings and MAC into a firmware image.
pub fn prepare_firmware(f: &mut [u8]) {
    let id = identity().lock().unwrap();
    f[0x36..0x3C].copy_from_slice(&id.mac);
    f[SLOTS..SLOTS + SLOTS_LEN].copy_from_slice(&id.slots);
}

/// Saves the WFC settings when the game has written new ones (its WFC user ID) to the firmware.
pub fn persist(firmware: &[u8]) {
    let Some(now) = firmware.get(SLOTS..SLOTS + SLOTS_LEN) else { return };
    let mut id = identity().lock().unwrap();
    if id.slots != now {
        id.slots = now.to_vec();
        wlog!("[wfc] WFC settings changed: saved");
        save(&id);
    }
}

// ---- Packets -------------------------------------------------------------------------------------------------------

fn be16(b: &[u8], i: usize) -> u16 { u16::from_be_bytes([b[i], b[i + 1]]) }
fn be32(b: &[u8], i: usize) -> u32 { u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) }

fn sum(data: &[u8], mut s: u32) -> u32 {
    let mut i = 0;
    while i + 1 < data.len() { s += u32::from(be16(data, i)); i += 2; }
    if data.len() & 1 == 1 { s += u32::from(data[data.len() - 1]) << 8; }
    s
}
fn fold(mut s: u32) -> u16 {
    while s >> 16 != 0 { s = (s & 0xFFFF) + (s >> 16); }
    !(s as u16)
}

const LLC: [u8; 6] = [0xAA, 0xAA, 0x03, 0, 0, 0];
const ETH_IP: u16 = 0x0800;
const ETH_ARP: u16 = 0x0806;

fn frame(kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = LLC.to_vec();
    f.extend_from_slice(&kind.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn ipv4(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, body: &[u8], id: u16) -> Vec<u8> {
    let mut h = vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, proto, 0, 0];
    let len = (20 + body.len()) as u16;
    h[2..4].copy_from_slice(&len.to_be_bytes());
    h[4..6].copy_from_slice(&id.to_be_bytes());
    h.extend_from_slice(&src.octets());
    h.extend_from_slice(&dst.octets());
    let c = fold(sum(&h, 0));
    h[10..12].copy_from_slice(&c.to_be_bytes());
    h.extend_from_slice(body);
    h
}

fn pseudo(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, len: usize) -> u32 {
    let mut p = Vec::with_capacity(12);
    p.extend_from_slice(&src.octets());
    p.extend_from_slice(&dst.octets());
    p.extend_from_slice(&[0, proto]);
    p.extend_from_slice(&(len as u16).to_be_bytes());
    sum(&p, 0)
}

fn udp(src: SocketAddrV4, dst: SocketAddrV4, data: &[u8]) -> Vec<u8> {
    let mut u = Vec::with_capacity(8 + data.len());
    u.extend_from_slice(&src.port().to_be_bytes());
    u.extend_from_slice(&dst.port().to_be_bytes());
    u.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
    u.extend_from_slice(&[0, 0]);
    u.extend_from_slice(data);
    let mut c = fold(sum(&u, pseudo(*src.ip(), *dst.ip(), 17, u.len())));
    if c == 0 { c = 0xFFFF; }
    u[6..8].copy_from_slice(&c.to_be_bytes());
    u
}

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

#[allow(clippy::too_many_arguments)]
fn tcp(src: SocketAddrV4, dst: SocketAddrV4, seq: u32, ack: u32, flags: u8, window: u16, mss: Option<u16>, data: &[u8]) -> Vec<u8> {
    let opt = if mss.is_some() { 4 } else { 0 };
    let mut t = Vec::with_capacity(20 + opt + data.len());
    t.extend_from_slice(&src.port().to_be_bytes());
    t.extend_from_slice(&dst.port().to_be_bytes());
    t.extend_from_slice(&seq.to_be_bytes());
    t.extend_from_slice(&ack.to_be_bytes());
    t.push(((20 + opt) / 4 << 4) as u8);
    t.push(flags);
    t.extend_from_slice(&window.to_be_bytes());
    t.extend_from_slice(&[0, 0, 0, 0]);
    if let Some(m) = mss { t.extend_from_slice(&[2, 4]); t.extend_from_slice(&m.to_be_bytes()); }
    t.extend_from_slice(data);
    let c = fold(sum(&t, pseudo(*src.ip(), *dst.ip(), 6, t.len())));
    t[16..18].copy_from_slice(&c.to_be_bytes());
    t
}

/// A GameSpy QR2 client message (`FE FD 06`, session, key, message) carrying a DWC match command (`SBCM` or its
/// older magic) that breaks the format's own limits, as WiiLink WFC's server checks them (qr2/message.go): 0x14 to
/// 0x94 bytes, and its length byte (+9) plus the 0x14-byte header equal to its size. Such a message overflows the
/// game's buffer: that is how a server runs its patch code on a real DS. The recompiled game cannot run code sent
/// to it (it stops), so these are not passed on.
fn overflowing_match_command(d: &[u8]) -> bool {
    if d.len() < 11 || d[..3] != [0xFE, 0xFD, 0x06] { return false; }
    let m = &d[11..];
    let magic = m.len() >= 4 && (m[..4] == *b"SBCM" || m[..4] == [0xBB, 0x49, 0xCC, 0x4D]);
    magic && (m.len() < 0x14 || m.len() > 0x94 || usize::from(m[9]) + 0x14 != m.len())
}

/// Games on one PC (each with `MKDS_WFC_IP` set to a different address of the PC) find each other's addresses: each
/// records, in the temp folder, the address its console uses for each port it holds.
mod same_pc {
    use std::net::Ipv4Addr;
    fn path(port: u16) -> std::path::PathBuf { std::env::temp_dir().join("MKDSrust-wfc").join(port.to_string()) }
    pub fn record(port: u16, ip: Ipv4Addr) {
        let p = path(port);
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(p, ip.to_string());
    }
    pub fn lookup(port: u16) -> Option<Ipv4Addr> {
        std::fs::read_to_string(path(port)).ok()?.trim().parse().ok()
    }
}

// ---- TCP connections --------------------------------------------------------------------------------------------

/// The key of a TCP connection: the DS's port and the remote end.
type TcpKey = (u16, SocketAddrV4);

struct Conn {
    connecting: Option<mpsc::Receiver<std::io::Result<TcpStream>>>,
    stream: Option<TcpStream>,
    /// Next sequence number expected from the DS.
    rcv_nxt: u32,
    /// Our initial sequence number, and the oldest unacknowledged one / the next one to send.
    snd_una: u32,
    snd_nxt: u32,
    /// Bytes from the server: [snd_una..] not yet acknowledged by the DS.
    unacked: VecDeque<u8>,
    ds_window: u32,
    mss: usize,
    to_server: Vec<u8>,
    ds_fin: bool,
    server_eof: bool,
    fin_sent: bool,
    syn_acked: bool,
    last_progress: Instant,
    closed: bool,
}

/// The router behind the access point.
pub struct Net {
    ds_ip: Ipv4Addr,
    router_ip: Ipv4Addr,
    dns: Ipv4Addr,
    /// Frames for the DS (LLC/SNAP and their payload).
    out: VecDeque<Vec<u8>>,
    udp: HashMap<u16, (UdpSocket, Instant)>,
    tcp: HashMap<TcpKey, Conn>,
    ip_id: u16,
    /// The largest frame the DS can take (its DCF receive half, less the header).
    pub max_frame: usize,
    /// When the sockets were last asked for data (see [`Net::poll`]).
    polled: Option<Instant>,
}

/// This PC's address on its local network (the interface toward the internet), if private.
fn lan_ipv4() -> Option<Ipv4Addr> {
    // MKDS_WFC_IP: another of this PC's addresses, so two games on one PC are told apart by their peers.
    if let Some(ip) = std::env::var("MKDS_WFC_IP").ok().and_then(|v| v.trim().parse::<Ipv4Addr>().ok()) {
        return Some(ip);
    }
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // no packet is sent: this only picks the outgoing interface
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if a.ip().is_private() => Some(*a.ip()),
        _ => None,
    }
}

/// How often [`Net::poll`] asks the sockets for data.
const POLL_EVERY: Duration = Duration::from_micros(500);

impl Net {
    pub fn new() -> Net {
        let m = mac();
        let (ds_ip, router_ip) = match lan_ipv4() {
            Some(ip) => {
                let o = ip.octets();
                (ip, Ipv4Addr::new(o[0], o[1], o[2], if o[3] == 1 { 254 } else { 1 }))
            }
            None => (Ipv4Addr::new(10, m[4].max(1), m[5].max(1), 2), Ipv4Addr::new(10, m[4].max(1), m[5].max(1), 1)),
        };
        Net {
            ds_ip,
            router_ip,
            dns: dns(),
            out: VecDeque::new(),
            udp: HashMap::new(),
            tcp: HashMap::new(),
            ip_id: 1,
            max_frame: 1500,
            polled: None,
        }
    }

    pub fn next_frame(&mut self) -> Option<Vec<u8>> { self.out.pop_front() }
    pub fn peek_len(&self) -> Option<usize> { self.out.front().map(Vec::len) }

    fn to_ds_ip(&mut self, src: Ipv4Addr, proto: u8, body: &[u8]) {
        self.ip_id = self.ip_id.wrapping_add(1);
        let p = ipv4(src, self.ds_ip, proto, body, self.ip_id);
        self.out.push_back(frame(ETH_IP, &p));
    }

    /// A frame the DS sent (the 802.11 payload: LLC/SNAP and the packet).
    pub fn send(&mut self, f: &[u8]) {
        if f.len() < 8 || f[..6] != LLC { return; }
        let body = &f[8..];
        match be16(f, 6) {
            ETH_ARP => self.arp(body),
            ETH_IP => self.ip(body),
            _ => {}
        }
    }

    fn arp(&mut self, a: &[u8]) {
        if a.len() < 28 || be16(a, 6) != 1 { return; }
        let target = Ipv4Addr::new(a[24], a[25], a[26], a[27]);
        if target == self.ds_ip || target.is_unspecified() { return; }
        let mut r = vec![0, 1, 8, 0, 6, 4, 0, 2];
        r.extend_from_slice(&AP_MAC);
        r.extend_from_slice(&a[24..28]);
        r.extend_from_slice(&a[8..14]);
        r.extend_from_slice(&a[14..18]);
        self.out.push_back(frame(ETH_ARP, &r));
    }

    fn ip(&mut self, p: &[u8]) {
        if p.len() < 20 || p[0] >> 4 != 4 { return; }
        let ihl = usize::from(p[0] & 15) * 4;
        let total = usize::from(be16(p, 2)).min(p.len());
        if ihl < 20 || total < ihl { return; }
        if be16(p, 6) & 0x3FFF != 0 { wlog!("[wfc] fragmented packet dropped"); return; }
        let src = Ipv4Addr::new(p[12], p[13], p[14], p[15]);
        let dst = Ipv4Addr::new(p[16], p[17], p[18], p[19]);
        let body = &p[ihl..total];
        match p[9] {
            17 if body.len() >= 8 => {
                let (sp, dp) = (be16(body, 0), be16(body, 2));
                let data = &body[8..usize::from(be16(body, 4)).clamp(8, body.len())];
                if dp == 67 { self.dhcp(data); } else { self.udp_out(sp, SocketAddrV4::new(dst, dp), data); }
            }
            6 if body.len() >= 20 => self.tcp_in(src, dst, body),
            _ => {}
        }
    }

    // ---- DHCP --------------------------------------------------------------------------------------------------

    fn dhcp(&mut self, d: &[u8]) {
        if d.len() < 240 || d[0] != 1 || d[236..240] != [99, 130, 83, 99] { return; }
        let mut kind = 0;
        let mut i = 240;
        while i + 1 < d.len() && d[i] != 255 {
            if d[i] == 0 { i += 1; continue; }
            let n = usize::from(d[i + 1]);
            if d[i] == 53 && n >= 1 && i + 2 < d.len() { kind = d[i + 2]; }
            i += 2 + n;
        }
        let reply = match kind { 1 => 2, 3 => 5, _ => return };
        let mut r = vec![0u8; 240];
        r[0] = 2; r[1] = 1; r[2] = 6;
        r[4..8].copy_from_slice(&d[4..8]); // xid
        r[10..12].copy_from_slice(&d[10..12]); // flags
        r[16..20].copy_from_slice(&self.ds_ip.octets()); // yiaddr
        r[20..24].copy_from_slice(&self.router_ip.octets()); // siaddr
        r[28..44].copy_from_slice(&d[28..44]); // chaddr
        r[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let rt = self.router_ip.octets();
        r.extend_from_slice(&[53, 1, reply]);
        r.extend_from_slice(&[54, 4]); r.extend_from_slice(&rt);
        r.extend_from_slice(&[51, 4, 0, 1, 0x51, 0x80]); // lease: one day
        r.extend_from_slice(&[1, 4, 255, 255, 255, 0]);
        r.extend_from_slice(&[3, 4]); r.extend_from_slice(&rt);
        r.extend_from_slice(&[6, 4]); r.extend_from_slice(&self.dns.octets());
        r.push(255);
        let u = udp(SocketAddrV4::new(self.router_ip, 67), SocketAddrV4::new(Ipv4Addr::BROADCAST, 68), &r);
        self.ip_id = self.ip_id.wrapping_add(1);
        let p = ipv4(self.router_ip, Ipv4Addr::BROADCAST, 17, &u, self.ip_id);
        self.out.push_back(frame(ETH_IP, &p));
        wlog!("[wfc] DHCP {}: DS {} DNS {}", if reply == 2 { "offer" } else { "ack" }, self.ds_ip, self.dns);
    }

    // ---- UDP ---------------------------------------------------------------------------------------------------

    fn udp_out(&mut self, port: u16, to: SocketAddrV4, data: &[u8]) {
        if to.ip().is_broadcast() || to.ip().is_multicast() || *to.ip() == self.router_ip { return; }
        if !self.udp.contains_key(&port) {
            let Ok(s) = UdpSocket::bind(("0.0.0.0", port)).or_else(|_| UdpSocket::bind("0.0.0.0:0")) else { return };
            let _ = s.set_nonblocking(true);
            wlog!("[wfc] UDP port {port} via {:?}", s.local_addr());
            if let Ok(a) = s.local_addr() { same_pc::record(a.port(), self.ds_ip); }
            self.udp.insert(port, (s, Instant::now()));
        }
        if trace_segments() {
            eprintln!("[wfc] UDP DS:{port} -> {to} len={} {:02x?}", data.len(), &data[..data.len().min(24)]);
            if to.port() == 27900 && data.first() == Some(&3) && data.len() > 5 {
                let kv: Vec<String> = data[5..].split(|&b| b == 0).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
                eprintln!("[wfc] QR2 heartbeat: {}", kv.join("|"));
            }
        }
        if let Some((s, used)) = self.udp.get_mut(&port) {
            *used = Instant::now();
            if let Err(e) = s.send_to(data, to) { wlog!("[wfc] UDP to {to}: {e}"); }
        }
    }

    fn udp_poll(&mut self) {
        let mut got = Vec::new();
        let mut buf = [0u8; 2048];
        for (&port, (s, used)) in self.udp.iter_mut() {
            while let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut buf) {
                *used = Instant::now();
                got.push((port, from, buf[..n].to_vec()));
            }
        }
        self.udp.retain(|_, (_, used)| used.elapsed() < Duration::from_secs(600));
        for (port, mut from, data) in got {
            // A packet from this console's own address comes from another game on this PC (the system gives
            // local traffic the receiver's address as its source): that game recorded its address by port.
            if *from.ip() == self.ds_ip {
                if let Some(ip) = same_pc::lookup(from.port()) { from = SocketAddrV4::new(ip, from.port()); }
            }
            if overflowing_match_command(&data) {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| eprintln!("[wfc] a malformed matchmaking message from {from} ({} bytes) was not passed to the game: it would overflow the game's buffer (servers use this to run their own code on a DS; MKDSrust does not run code sent over the network)", data.len()));
                wlog!("[wfc] dropped an oversized match command from {from} ({} bytes)", data.len());
                continue;
            }
            if trace_segments() && data.len() > 3 && data[..3] == [0xFE, 0xFD, 0x06] {
                eprintln!("[wfc] QR2 client message from {from}: {:02x?}", &data[..data.len().min(64)]);
            }
            if trace_segments() { eprintln!("[wfc] UDP {from} -> DS:{port} len={} {:02x?}", data.len(), &data[..data.len().min(24)]); }
            if 20 + 8 + 8 + data.len() > self.max_frame { wlog!("[wfc] UDP from {from} too large ({})", data.len()); continue; }
            let u = udp(from, SocketAddrV4::new(self.ds_ip, port), &data);
            self.to_ds_ip(*from.ip(), 17, &u);
        }
    }

    // ---- TCP ---------------------------------------------------------------------------------------------------

    fn segment(&mut self, key: TcpKey, seq: u32, ack: u32, flags: u8, mss: Option<u16>, data: &[u8]) {
        if trace_segments() { show("->DS", key.0, key.1, seq, ack, flags, 0x4000, data); }
        let t = tcp(key.1, SocketAddrV4::new(self.ds_ip, key.0), seq, ack, flags, 0x4000, mss, data);
        self.to_ds_ip(*key.1.ip(), 6, &t);
    }

    fn tcp_in(&mut self, src: Ipv4Addr, dst: Ipv4Addr, t: &[u8]) {
        let (sp, dp) = (be16(t, 0), be16(t, 2));
        let (seq, ack) = (be32(t, 4), be32(t, 8));
        let off = usize::from(t[12] >> 4) * 4;
        let flags = t[13];
        let window = u32::from(be16(t, 14));
        if off < 20 || off > t.len() || src != self.ds_ip { return; }
        let data = &t[off..];
        let key = (sp, SocketAddrV4::new(dst, dp));
        if trace_segments() { show("DS->", sp, key.1, seq, ack, flags, window, data); }
        if flags & RST != 0 {
            if let Some(c) = self.tcp.get_mut(&key) { c.closed = true; }
            return;
        }
        if flags & SYN != 0 && flags & ACK == 0 {
            if self.tcp.contains_key(&key) { return; } // a resent SYN while connecting
            let mut mss = 536usize;
            let mut i = 20;
            while i < off {
                match t[i] {
                    0 => break,
                    1 => i += 1,
                    k => {
                        let n = usize::from(t.get(i + 1).copied().unwrap_or(2)).max(2);
                        if k == 2 && n == 4 && i + 4 <= off { mss = usize::from(be16(t, i + 2)); }
                        i += n;
                    }
                }
            }
            let (tx, rx) = mpsc::channel();
            let to = key.1;
            std::thread::spawn(move || { let _ = tx.send(TcpStream::connect_timeout(&SocketAddr::V4(to), Duration::from_secs(10))); });
            let isn = u32::from_le_bytes(random_bytes()[..4].try_into().unwrap());
            wlog!("[wfc] TCP {} -> {to}", sp);
            self.tcp.insert(key, Conn {
                connecting: Some(rx), stream: None, rcv_nxt: seq.wrapping_add(1), snd_una: isn, snd_nxt: isn,
                unacked: VecDeque::new(), ds_window: window, mss: mss.clamp(64, 1460), to_server: Vec::new(),
                ds_fin: false, server_eof: false, fin_sent: false, syn_acked: false, last_progress: Instant::now(), closed: false,
            });
            return;
        }
        let Some(c) = self.tcp.get_mut(&key) else {
            // Not ours (any more): reset, so the DS gives up at once.
            if flags & FIN == 0 || !data.is_empty() {
                let t = tcp(key.1, SocketAddrV4::new(self.ds_ip, sp), ack, seq.wrapping_add(data.len() as u32), RST | ACK, 0, None, &[]);
                self.to_ds_ip(dst, 6, &t);
            }
            return;
        };
        if flags & ACK != 0 {
            let acked = ack.wrapping_sub(c.snd_una);
            let in_flight = c.snd_nxt.wrapping_sub(c.snd_una);
            if acked <= in_flight && acked > 0 {
                let mut n = acked;
                if !c.syn_acked { c.syn_acked = true; n -= 1; }
                let data_acked = (n as usize).min(c.unacked.len());
                c.unacked.drain(..data_acked);
                c.snd_una = ack;
                c.last_progress = Instant::now();
            }
            c.ds_window = window;
        }
        let mut reply = false;
        if !data.is_empty() || flags & FIN != 0 {
            if seq == c.rcv_nxt {
                c.to_server.extend_from_slice(data);
                c.rcv_nxt = c.rcv_nxt.wrapping_add(data.len() as u32);
                if flags & FIN != 0 && !c.ds_fin { c.ds_fin = true; c.rcv_nxt = c.rcv_nxt.wrapping_add(1); }
            }
            reply = true; // in order: acknowledge; resent or early: repeat the current acknowledgement
        }
        if reply {
            let (s, a) = (c.snd_nxt, c.rcv_nxt);
            self.segment(key, s, a, ACK, None, &[]);
        }
    }

    fn tcp_poll(&mut self) {
        let keys: Vec<TcpKey> = self.tcp.keys().copied().collect();
        let mut buf = vec![0u8; 8192];
        for key in keys {
            let mut segs: Vec<(u32, u32, u8, Option<u16>, Vec<u8>)> = Vec::new();
            {
                let c = self.tcp.get_mut(&key).unwrap();
                if let Some(rx) = c.connecting.as_ref() {
                    match rx.try_recv() {
                        Ok(Ok(s)) => {
                            let _ = s.set_nonblocking(true);
                            let _ = s.set_nodelay(true);
                            c.stream = Some(s);
                            c.connecting = None;
                            segs.push((c.snd_nxt, c.rcv_nxt, SYN | ACK, Some(1400), Vec::new()));
                            c.snd_nxt = c.snd_nxt.wrapping_add(1);
                            c.last_progress = Instant::now();
                            wlog!("[wfc] TCP {} connected to {}", key.0, key.1);
                        }
                        Ok(Err(e)) => {
                            wlog!("[wfc] TCP to {} failed: {e}", key.1);
                            segs.push((0, c.rcv_nxt, RST | ACK, None, Vec::new()));
                            c.closed = true;
                            c.connecting = None;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) => { c.closed = true; c.connecting = None; }
                    }
                }
                if let Some(s) = c.stream.as_mut() {
                    // DS -> server
                    while !c.to_server.is_empty() {
                        match s.write(&c.to_server) {
                            Ok(0) => break,
                            Ok(n) => { c.to_server.drain(..n); }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                            Err(_) => { c.closed = true; segs.push((c.snd_nxt, c.rcv_nxt, RST | ACK, None, Vec::new())); break; }
                        }
                    }
                    if c.ds_fin && c.to_server.is_empty() { let _ = s.shutdown(Shutdown::Write); }
                    // server -> DS, within the DS's window (and a bound on what waits here)
                    while !c.server_eof && c.unacked.len() < 64 * 1024 {
                        match s.read(&mut buf) {
                            Ok(0) => { c.server_eof = true; }
                            Ok(n) => {
                                // unacked holds everything not yet acknowledged; the unsent tail starts at snd_nxt
                                c.unacked.extend(&buf[..n]);
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                            Err(_) => { c.server_eof = true; break; }
                        }
                    }
                }
                if c.stream.is_some() && c.syn_acked {
                    // Resend from the oldest unacknowledged byte when the DS has not acknowledged for a second.
                    if c.snd_nxt != c.snd_una && c.last_progress.elapsed() > Duration::from_secs(1) {
                        let fin_was_sent = c.fin_sent;
                        c.snd_nxt = c.snd_una;
                        c.fin_sent = false;
                        c.last_progress = Instant::now();
                        if fin_was_sent { wlog!("[wfc] TCP {} resending", key.0); }
                    }
                    let max = c.mss.min(self.max_frame.saturating_sub(8 + 20 + 20)).max(64);
                    loop {
                        let sent = c.snd_nxt.wrapping_sub(c.snd_una) as usize;
                        let pending = c.unacked.len().saturating_sub(sent);
                        let room = (c.ds_window as usize).saturating_sub(sent);
                        let n = pending.min(room).min(max);
                        if n == 0 { break; }
                        let data: Vec<u8> = c.unacked.range(sent..sent + n).copied().collect();
                        segs.push((c.snd_nxt, c.rcv_nxt, ACK | PSH, None, data));
                        c.snd_nxt = c.snd_nxt.wrapping_add(n as u32);
                    }
                    let all_sent = c.snd_nxt.wrapping_sub(c.snd_una) as usize == c.unacked.len();
                    if c.server_eof && all_sent && !c.fin_sent {
                        segs.push((c.snd_nxt, c.rcv_nxt, FIN | ACK, None, Vec::new()));
                        c.snd_nxt = c.snd_nxt.wrapping_add(1);
                        c.fin_sent = true;
                    }
                    // Both sides done and our FIN acknowledged.
                    if c.ds_fin && c.fin_sent && c.snd_una == c.snd_nxt { c.closed = true; }
                }
            }
            for (s, a, f, m, d) in segs { self.segment(key, s, a, f, m, &d); }
        }
        self.tcp.retain(|k, c| { if c.closed { wlog!("[wfc] TCP {} -> {} closed", k.0, k.1); } !c.closed });
    }

    /// Network work due now: answers from the internet become frames for the DS.
    /// The sockets are asked at most every [`POLL_EVERY`]: the WM service calls this every few game instructions,
    /// and a system call per socket each time slowed the game to a few frames a second while online, so the game
    /// answered the server's TLS handshake after the server had given up (WiiLink closes it after 10 seconds).
    pub fn poll(&mut self) {
        let now = Instant::now();
        if self.polled.is_some_and(|t| now.duration_since(t) < POLL_EVERY) { return; }
        self.polled = Some(now);
        self.udp_poll();
        self.tcp_poll();
    }
}

impl Default for Net { fn default() -> Self { Net::new() } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn ds_frame(net: &Net, proto: u8, body: &[u8], dst: Ipv4Addr) -> Vec<u8> {
        frame(ETH_IP, &ipv4(net.ds_ip, dst, proto, body, 7))
    }
    fn parse_ip(f: &[u8]) -> (Ipv4Addr, u8, Vec<u8>) {
        assert_eq!(&f[..6], &LLC);
        let p = &f[8..];
        assert_eq!(fold(sum(&p[..20], 0)), 0, "IP checksum");
        (Ipv4Addr::new(p[12], p[13], p[14], p[15]), p[9], p[20..].to_vec())
    }

    #[test]
    fn slots_have_valid_crcs() {
        let s = default_slots();
        for k in 0..3 {
            let a = &s[0x100 * k..0x100 * (k + 1)];
            assert_eq!(crc16(0, &a[..0xFE]).to_le_bytes(), [a[0xFE], a[0xFF]]);
        }
        assert_eq!(&s[0x40..0x48], SSID);
    }

    #[test]
    fn arp_and_dhcp() {
        let mut net = Net::new();
        let mut arp = vec![0, 1, 8, 0, 6, 4, 0, 1, 1, 2, 3, 4, 5, 6];
        arp.extend_from_slice(&net.ds_ip.octets());
        arp.extend_from_slice(&[0; 6]);
        arp.extend_from_slice(&net.router_ip.octets());
        net.send(&frame(ETH_ARP, &arp));
        let r = net.next_frame().unwrap();
        assert_eq!(be16(&r, 6), ETH_ARP);
        assert_eq!(&r[8 + 8..8 + 14], &AP_MAC);

        let mut d = vec![0u8; 240];
        d[0] = 1; d[4..8].copy_from_slice(&[9, 9, 9, 9]);
        d[236..240].copy_from_slice(&[99, 130, 83, 99]);
        d.extend_from_slice(&[53, 1, 1, 255]);
        let u = udp(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 68), SocketAddrV4::new(Ipv4Addr::BROADCAST, 67), &d);
        net.send(&frame(ETH_IP, &ipv4(Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST, 17, &u, 1)));
        let (_, proto, body) = parse_ip(&net.next_frame().unwrap());
        assert_eq!(proto, 17);
        let o = &body[8..];
        assert_eq!(o[0], 2);
        assert_eq!(&o[4..8], &[9, 9, 9, 9]);
        assert_eq!(Ipv4Addr::new(o[16], o[17], o[18], o[19]), net.ds_ip);
        assert!(o[240..].windows(6).any(|w| w[..2] == [6, 4] && w[2..] == net.dns.octets()));
    }

    #[test]
    fn oversized_match_commands_are_recognised() {
        let mut ok = vec![0xFE, 0xFD, 0x06, 1, 2, 3, 4, 0, 0, 0, 1];
        let mut cmd = b"SBCM".to_vec();
        cmd.extend_from_slice(&3u32.to_le_bytes());
        cmd.extend_from_slice(&[0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
        ok.extend_from_slice(&cmd);
        assert!(!overflowing_match_command(&ok), "a valid 0x18-byte command passes");
        let mut big = ok.clone();
        big.extend(std::iter::repeat_n(0x41, 0x100));
        assert!(overflowing_match_command(&big));
        let natneg = [0xFE, 0xFD, 0x06, 1, 2, 3, 4, 0, 0, 0, 1, 0xFD, 0xFC, 0x1E, 0x66, 0x6A, 0xB2, 1, 2, 3, 4];
        assert!(!overflowing_match_command(&natneg));
    }

    #[test]
    fn udp_round_trip() {
        let echo = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = match echo.local_addr().unwrap() { SocketAddr::V4(a) => a, _ => unreachable!() };
        let mut net = Net::new();
        let u = udp(SocketAddrV4::new(net.ds_ip, 5000), to, b"ping");
        let f = ds_frame(&net, 17, &u, *to.ip());
        net.send(&f);
        let mut b = [0u8; 16];
        let (n, from) = echo.recv_from(&mut b).unwrap();
        assert_eq!(&b[..n], b"ping");
        echo.send_to(b"pong", from).unwrap();
        let start = Instant::now();
        let f = loop {
            net.poll();
            if let Some(f) = net.next_frame() { break f; }
            assert!(start.elapsed() < Duration::from_secs(5));
        };
        let (src, proto, body) = parse_ip(&f);
        assert_eq!((src, proto), (*to.ip(), 17));
        assert_eq!(be16(&body, 2), 5000);
        assert_eq!(&body[8..], b"pong");
    }

    #[test]
    fn tcp_echo() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = match l.local_addr().unwrap() { SocketAddr::V4(a) => a, _ => unreachable!() };
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 64];
            let n = s.read(&mut b).unwrap();
            let mut r = b"echo:".to_vec(); r.extend_from_slice(&b[..n]);
            s.write_all(&r).unwrap();
        });
        let mut net = Net::new();
        let me = SocketAddrV4::new(net.ds_ip, 40000);
        let wait = |net: &mut Net| { let t = Instant::now(); loop { net.poll(); if let Some(f) = net.next_frame() { return parse_ip(&f).2; } assert!(t.elapsed() < Duration::from_secs(5)); } };
        let syn = tcp(me, to, 1000, 0, SYN, 8192, Some(1200), &[]);
        net.send(&ds_frame(&net, 6, &syn, *to.ip()));
        let sa = wait(&mut net);
        assert_eq!(sa[13], SYN | ACK);
        assert_eq!(be32(&sa, 8), 1001);
        let server_isn = be32(&sa, 4);
        let data = tcp(me, to, 1001, server_isn + 1, ACK | PSH, 8192, None, b"hi");
        net.send(&ds_frame(&net, 6, &data, *to.ip()));
        let a = wait(&mut net);
        assert_eq!((a[13], be32(&a, 8)), (ACK, 1003));
        let mut got = Vec::new();
        let mut fin = false;
        while !fin {
            let s = wait(&mut net);
            let off = usize::from(s[12] >> 4) * 4;
            got.extend_from_slice(&s[off..]);
            fin = s[13] & FIN != 0;
            let next = be32(&s, 4) + (s.len() - off) as u32 + u32::from(fin);
            net.send(&ds_frame(&net, 6, &tcp(me, to, 1003, next, ACK, 8192, None, &[]), *to.ip()));
        }
        assert_eq!(got, b"echo:hi");
    }
}
