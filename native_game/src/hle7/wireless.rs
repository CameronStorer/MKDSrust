// Protocol reference: DS-Kart-Recompiled by alontube (MIT).
// See LICENSES/DS-Kart-Recompiled-MIT.txt and docs/COUCH-CREDITS.md.
//! Experimental offline WM service. No network sockets or remote peers yet.
//! Based on the protocol documented in DS-Kart-Recompiled/runtime/wifi.c;
//! this implementation uses MKDSrust's own RAM and PXI router interfaces.
use super::{pack, tag};
use crate::ds_mem::{Bus, BUS_HZ};
use crate::rt::Mem;
use std::collections::{VecDeque,BTreeMap};
use std::sync::{Mutex,OnceLock};
use std::sync::atomic::AtomicUsize;
use std::net::{UdpSocket, SocketAddr};
use std::time::{Duration, Instant};

// MKDS_LOCAL_DISCOVERY_V03: loopback-only experiment, two processes.
const DISCOVERY_ADDR: &str = "127.0.0.1:28471";
/// The host's port, on this PC (Couch) or, with local network play, on every interface.
const PORT: u16 = 28471;

/// Local network play (the `lan` built-in mod, `MKDS_LAN=1`): groups on other PCs of the same network are found and
/// joined as nearby DS consoles would be. Without it everything stays on this PC (loopback), as Couch needs.
fn lan() -> bool {
    static LAN: OnceLock<bool> = OnceLock::new();
    *LAN.get_or_init(|| std::env::var("MKDS_LAN").as_deref() == Ok("1"))
}
/// Where a group's host listens: loopback only, or every interface with local network play.
fn host_bind() -> &'static str {
    if lan() { "0.0.0.0:28471" } else { DISCOVERY_ADDR }
}
/// Where a scan's probe goes: this PC, and with local network play the network too (the limited broadcast and the
/// broadcast of the interface that reaches other machines, which Windows needs with several network adapters).
fn probe_targets() -> Vec<SocketAddr> {
    let mut out = vec![SocketAddr::from(([127, 0, 0, 1], PORT))];
    if lan() {
        out.push(SocketAddr::from(([255, 255, 255, 255], PORT)));
        static SUBNET: OnceLock<Option<SocketAddr>> = OnceLock::new();
        let subnet = *SUBNET.get_or_init(|| {
            // Connecting a UDP socket sends nothing; it only picks the interface (TEST-NET-1 address).
            let s = UdpSocket::bind("0.0.0.0:0").ok()?;
            s.connect("192.0.2.1:9").ok()?;
            match s.local_addr().ok()?.ip() {
                std::net::IpAddr::V4(ip) if !ip.is_loopback() => {
                    let o = ip.octets();
                    Some(SocketAddr::from(([o[0], o[1], o[2], 255], PORT)))
                }
                _ => None,
            }
        });
        out.extend(subnet);
    }
    out
}
const PROBE: &[u8] = b"MKD3?";
const ANNOUNCE: &[u8] = b"MKD3!";
// MKDS_LOCAL_ASSOC_V04
const JOIN: &[u8] = b"MKD4J";
const ACCEPT: &[u8] = b"MKD4A";
const LEAVE: &[u8] = b"MKD4L";
// MKDS_LOCAL_MP_V05
const MP_DATA: &[u8] = b"MKD5D";
const MAX_PAYLOAD: usize = 512;
const MP_HEADER: usize = 17;
struct MpPacket { port: u16, aid: u16, mac: [u8;6], bytes: Vec<u8> }
// MKDS_COUCH_V13: bounded in-process mailbox for 3/4-player sessions.
// Keep discovery and association on loopback; preserve the tested 2-player transport.
#[derive(Default)]
struct Mailbox { queues:[VecDeque<MpPacket>;4], next:usize, refused:u64 }
impl Mailbox {
    fn push(&mut self,p:MpPacket)->bool {
        let Some(q)=self.queues.get_mut(p.aid as usize) else {return false;};
        if q.len()>=128 {self.refused+=1; if self.refused<=5 || self.refused%300==0 {eprintln!("[couch-net] mailbox backpressure #{} sender={}",self.refused,p.aid);} return false;}
        q.push_back(p); true
    }
    fn pop(&mut self)->Option<MpPacket> {
        for i in 0..4 {let a=(self.next+i)%4; if let Some(p)=self.queues[a].pop_front(){self.next=(a+1)%4;return Some(p);}}
        None
    }
}
static COUCH_COUNT:AtomicUsize=AtomicUsize::new(0);
static BOXES:OnceLock<Mutex<BTreeMap<SocketAddr,Mailbox>>>=OnceLock::new();
fn boxes()->&'static Mutex<BTreeMap<SocketAddr,Mailbox>> { BOXES.get_or_init(||Mutex::new(BTreeMap::new())) }
pub fn couch_set_count(n:usize) {
    COUCH_COUNT.store(n,Ordering::Release);
    for m in boxes().lock().unwrap().values_mut(){*m=Mailbox::default();}
}
fn direct()->bool { !lan() && COUCH_COUNT.load(Ordering::Acquire)>=3 && std::env::var("MKDS_COUCH_UDP").as_deref()!=Ok("1") }
fn slot()->u8 {COUCH_SLOT.with(|s|s.get())}
fn send_mp(s:&UdpSocket,data:&[u8],to:SocketAddr)->bool {
    if !direct(){return s.send_to(data,to).is_ok();}
    let mut mac=[0;6];mac.copy_from_slice(&data[5..11]);
    let p=MpPacket{port:u16_at(data,11),aid:u16_at(data,13),mac,bytes:data[MP_HEADER..].to_vec()};
    boxes().lock().unwrap().get_mut(&to).is_some_and(|m|m.push(p))
}
fn take_mp(s:&UdpSocket)->Option<MpPacket>{let a=s.local_addr().ok()?;boxes().lock().unwrap().get_mut(&a)?.pop()}
fn clear_mp(s:&UdpSocket){if let Ok(a)=s.local_addr(){if let Some(m)=boxes().lock().unwrap().get_mut(&a){*m=Mailbox::default();}}}


const ST_AID: u32 = 0x184;
const ST_CHILDREN: u32 = 0x17e;
const ST_MAX_SEND: u32 = 0x18e;
const ST_CHILD_READY: u32 = 0xc2;
const ST_READY: u32 = 0x86;
struct PendingJoin {
    callback: u32,
    mac: [u8; 6],
    max_child: u16,
    packet: Vec<u8>,
    started: Instant,
    last_sent: Instant,
}
struct Peer { addr: SocketAddr, mac: [u8; 6] }
// MKDS_COUCH_NATIVE_V08
use std::sync::atomic::{AtomicBool, Ordering};
thread_local! { static COUCH_SLOT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }
static COUCH_PARENT: AtomicBool = AtomicBool::new(false);
thread_local! { static COUCH_JOINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static SCAN_STAGE:std::cell::Cell<u8>=const{std::cell::Cell::new(0)}; }
pub fn couch_scan_stage()->u8{SCAN_STAGE.with(|s|s.get())}
fn scan_stage(n:u8){SCAN_STAGE.with(|s|s.set(n));}
pub fn couch_set_slot(slot: u8) { COUCH_SLOT.with(|s| s.set(slot)); COUCH_JOINED.with(|s| s.set(false)); scan_stage(0); }
pub fn couch_parent_open() -> bool { COUCH_PARENT.load(Ordering::Acquire) }
pub fn couch_guest_joined() -> bool { COUCH_JOINED.with(|s| s.get()) }
fn couch_signal_parent(value: bool) {
    if COUCH_SLOT.with(|s| s.get()) == 0 { COUCH_PARENT.store(value, Ordering::Release); }
}
fn couch_signal_guest(value: bool) {
    if COUCH_SLOT.with(|s| s.get()) != 0 { COUCH_JOINED.with(|s| s.set(value)); }
}
pub(crate) fn local_mac() -> [u8; 6] {
    if std::env::var("MKDS_COUCH_NATIVE").as_deref()==Ok("1") {return [0x02,0x4d,0x44,0x53,0,slot().wrapping_add(1)];}
    // Online play: the console's own saved address (WFC servers know a console by it).
    if super::wfc::enabled() { return super::wfc::mac(); }
    // Local network play: process ids repeat between PCs, so each game draws its own address once.
    if lan() {
        static MAC: OnceLock<[u8; 6]> = OnceLock::new();
        return *MAC.get_or_init(|| {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u32(std::process::id());
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
            let r = h.finish().to_le_bytes();
            [0x02, 0x4d, r[0], r[1], r[2], r[3]]
        });
    }
    let id=std::process::id().to_le_bytes();
    [0x02,0x4d,id[0],id[1],id[2],id[3] ^ COUCH_SLOT.with(|s| s.get())]
}
fn free_event(hw: &mut Bus, base: u32) -> Option<u32> {
    if !ram(base,0x300) { return None; }
    for i in [2,0,1] {
        let b=base+i*0x100;
        if hw.r16(b)&0x8000!=0 {
            for j in 0..0x100 { hw.w8(b+j,0); }
            return Some(b);
        }
    }
    None
}
fn write_bytes(hw: &mut Bus, addr: u32, bytes: &[u8]) {
    for (i,v) in bytes.iter().enumerate() { hw.w8(addr+i as u32,*v); }
}
/// WMBssDesc of the online-play access point: an open home access point (no WMGameInfo).
fn ap_descriptor() -> [u8; 0x40] {
    let mut d = [0u8; 0x40];
    put16(&mut d, 0x00, 0x40 / 2); // length in halfwords
    put16(&mut d, 0x02, 50); // signal
    d[0x04..0x0a].copy_from_slice(&super::wfc::AP_MAC);
    put16(&mut d, 0x0a, super::wfc::SSID.len() as u16);
    d[0x0c..0x0c + super::wfc::SSID.len()].copy_from_slice(super::wfc::SSID);
    put16(&mut d, 0x2c, 0x0001); // capabilities: ESS, no encryption
    put16(&mut d, 0x2e, 0x0003); // basic rates 1 and 2 Mbps
    put16(&mut d, 0x30, 0x0003);
    put16(&mut d, 0x32, 100); // beacon period
    put16(&mut d, 0x34, 1); // DTIM period
    put16(&mut d, 0x36, super::wfc::AP_CHANNEL);
    d
}


#[derive(Clone)]
struct Group {
    mac: [u8; 6],
    param: [u8; 64],
    info: Vec<u8>,
    seen: Instant,
    /// Where its host answered from (joins and race data go there).
    addr: SocketAddr,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i+1]])
}
fn put16(b: &mut [u8], i: usize, v: u16) {
    b[i..i+2].copy_from_slice(&v.to_le_bytes());
}
// WM BSS descriptor, based on the layout documented by DS-Kart-Recompiled.
fn descriptor(g: &Group, channel: u16) -> [u8; 0xc0] {
    let mut b = [0u8; 0xc0];
    let p = &g.param;
    let gi = (16 + g.info.len()) as u16;
    put16(&mut b, 0, (0x40 + gi + 1)/2);
    put16(&mut b, 2, 40);
    b[4..10].copy_from_slice(&g.mac);
    put16(&mut b, 0x0a, 32);
    b[0x0c..0x12].copy_from_slice(&p[8..14]);
    put16(&mut b, 0x2c, 0x21);
    put16(&mut b, 0x2e, 3);
    put16(&mut b, 0x30, 3);
    b[0x32..0x34].copy_from_slice(&p[0x18..0x1a]);
    put16(&mut b, 0x34, 1);
    put16(&mut b, 0x36, channel);
    put16(&mut b, 0x3c, gi);
    put16(&mut b, 0x40, 1);
    b[0x42]=1;
    b[0x44..0x4a].copy_from_slice(&p[8..14]);
    b[0x4a]=g.info.len() as u8;
    b[0x4b]=(u16_at(p,0x0e)!=0) as u8
        | (((u16_at(p,0x12)!=0) as u8)<<1)
        | (((u16_at(p,0x14)!=0) as u8)<<2)
        | (((u16_at(p,0x16)!=0) as u8)<<3);
    b[0x4c..0x50].copy_from_slice(&p[0x34..0x38]);
    b[0x50..0x50+g.info.len()].copy_from_slice(&g.info);
    b
}


#[derive(Default)]
pub(super) struct Wireless {
    buf7: u32,
    status: u32,
    response: u32,
    scheduled: VecDeque<(u64, u32)>,
    parent_param: u32,
    discovery: Option<UdpSocket>,
    discovery_host: bool,
    group: Option<Group>,
    /// Local network play: every group heard recently, reported one per scan as a DS lists nearby groups.
    groups: Vec<Group>,
    scan_next: usize,
    last_poll: Option<Instant>,
    pending_join: Option<PendingJoin>,
    peers: [Option<Peer>; 3],
    joined: bool,
    mp_recv: u32,
    mp_half: u32,
    mp_queue: VecDeque<MpPacket>,
    mp_tx_count: u64,
    mp_rx_count: u64,
    mp_drop_count: u64,
    /// Online play: the router behind the emulated access point, once connected to it ([`super::wfc`]).
    infra: Option<super::wfc::Net>,
    /// START_DCF's receive buffer and the size of each of its two halves.
    dcf_recv: u32,
    dcf_half: u32,
}

// Only the shared DS main-RAM range, no MMIO or wraparound.
fn ram(a: u32, n: u32) -> bool {
    a >= 0x0200_0000 && a.checked_add(n).is_some_and(|e| e <= 0x0280_0000)
        && (a & 0x003f_ffff) + n <= 0x0040_0000
}

fn state(hw: &mut Bus, a: u32, v: u16) {
    if ram(a, 2) { hw.w16(a, v); }
}

// MKDS_COUCH_V10: explicit shutdown releases the host socket and clears session signals.
impl Drop for Wireless {
    fn drop(&mut self) { self.stop_discovery(); }
}
impl Wireless {
    /// The host of the group this game joins (or asks to join).
    fn host_addr(&self) -> SocketAddr {
        self.group.as_ref().filter(|_| lan()).map_or_else(|| DISCOVERY_ADDR.parse().unwrap(), |g| g.addr)
    }
    /// Local network play: the next group to report in a scan on `channel` (0: any), in turn.
    fn next_group(&mut self, channel: u16) -> Option<Group> {
        self.groups.retain(|g| g.seen.elapsed() < Duration::from_secs(3));
        let n = self.groups.len();
        for i in 0..n {
            let g = &self.groups[(self.scan_next + i) % n];
            let host_channel = u16_at(&g.param, 0x32);
            if channel == 0 || host_channel == 0 || channel == host_channel {
                self.scan_next = (self.scan_next + i + 1) % n;
                return Some(g.clone());
            }
        }
        None
    }
    fn child_mask(&self) -> u16 {
        self.peers.iter().enumerate().fold(0, |mask,(i,p)| mask | if p.is_some() {1u16 << (i+1)} else {0})
    }
    fn update_children(&self, hw: &mut Bus) {
        let mask=self.child_mask();
        hw.w16(self.status+ST_CHILDREN,mask);
        hw.w16(self.status+ST_READY,mask|1);
    }
    fn stop_discovery(&mut self) {
        if self.discovery_host { couch_signal_parent(false); }
        couch_signal_guest(false);
        if let Some(s)=self.discovery.as_ref() {
            if let Ok(a)=s.local_addr(){boxes().lock().unwrap().remove(&a);}
            let mut bye=LEAVE.to_vec(); bye.extend_from_slice(&local_mac());
            if self.discovery_host {
                for peer in self.peers.iter().flatten() { let _=s.send_to(&bye,peer.addr); }
            } else if self.joined || self.pending_join.is_some() {
                let _=s.send_to(&bye,self.host_addr());
            }
        }
        self.discovery = None;
        self.discovery_host = false;
        // Scan results must survive END_SCAN and SDK reinitialization.
        self.last_poll = None;
        self.pending_join = None;
        self.peers = Default::default();
        self.joined = false;
        self.mp_recv=0; self.mp_half=0; self.mp_queue.clear();
    }

    fn open_discovery(&mut self, host: bool) {
        if self.discovery.is_some() && self.discovery_host == host { return; }
        self.stop_discovery();
        if host { self.group=None; }
        let address = if host { host_bind() } else if lan() { "0.0.0.0:0" } else { "127.0.0.1:0" };
        match UdpSocket::bind(address).and_then(|s| { s.set_nonblocking(true)?; if lan() { s.set_broadcast(true)?; } Ok(s) }) {
            Ok(s) => {
                eprintln!("[local-wm] discovery {} socket {:?}", if host { "host" } else { "guest" }, s.local_addr());
                if let Ok(a)=s.local_addr(){boxes().lock().unwrap().insert(a,Mailbox::default());}
                self.discovery = Some(s);
                self.discovery_host = host;
            }
            Err(e) => eprintln!("[local-wm] discovery bind failed: {e}"),
        }
    }

    // Deliver WMPortRecvCallback (0x82) in one of the two receive slots.
    // Never overwrite the receive RAM until ARM9 has returned that callback.
    fn deliver_mp(&mut self, hw: &mut Bus) {
        if self.mp_recv==0 || self.mp_half==0 || !ram(self.status,0x190)
            || !matches!(hw.r16(self.status),9|10) || !ram(self.buf7,0x300) { return; }
        loop {
            let Some(k)=(0u32..2).find(|&k| hw.r16(self.buf7+k*0x100)&0x8000!=0) else { break; };
            let c=self.buf7+k*0x100;
            let zone=self.mp_recv+k*self.mp_half;
            if !ram(zone,self.mp_half) { break; }
            let q=if direct(){self.discovery.as_ref().and_then(take_mp)}else{self.mp_queue.pop_front()};
            let Some(q)=q else{break;};
            if q.bytes.len() as u32>self.mp_half {
                self.mp_drop_count+=1;
                eprintln!("[local-wm] J{} MP_DROP oversized receive {}>{}",slot()+1,q.bytes.len(),self.mp_half); continue;
            }
            // Reject packets from departed peers (the direct mailbox is local-only).
            if direct() && self.discovery_host && !((1..=3).contains(&q.aid) && self.peers[(q.aid-1) as usize].as_ref().is_some_and(|p|p.mac==q.mac)){continue;}
            if direct() && !self.discovery_host && !(q.aid==0 && self.joined && self.group.as_ref().is_some_and(|g|g.mac==q.mac)){continue;}
            write_bytes(hw,zone,&q.bytes);
            for i in 0..0x100 { hw.w8(c+i,0); }
            hw.w16(c,0x82); hw.w16(c+4,0x15); hw.w16(c+6,q.port);
            hw.w32(c+8,zone); hw.w32(c+0xc,zone);
            hw.w16(c+0x10,q.bytes.len() as u16); hw.w16(c+0x12,q.aid);
            write_bytes(hw,c+0x14,&q.mac);
            let aid=hw.r16(self.status+ST_AID); hw.w16(c+0x20,aid);
            self.scheduled.push_back((hw.cycles,pack(tag::WM,c,false)));
            self.mp_rx_count+=1;
            if self.mp_rx_count<=20 || self.mp_rx_count%300==0 {
                eprintln!("[local-wm] J{} MP_RX #{} port={} aid={} len={}",slot()+1,self.mp_rx_count,q.port,q.aid,q.bytes.len());
            }
        }
    }

    /// Online play: network work, then frames for the DS, each in a free half of START_DCF's receive buffer with
    /// a START_DCF indication (+4 = 15, +8 the WMDcfRecvBuf: +6 length, +0x18 destination, +0x1E source, +0x2C data).
    fn poll_infra(&mut self, hw: &mut Bus) {
        let Some(net) = self.infra.as_mut() else { return };
        net.poll();
        if self.dcf_recv == 0 || self.dcf_half <= 0x2c || !ram(self.buf7, 0x300) { return; }
        while let Some(len) = net.peek_len() {
            let Some(k) = (0u32..2).find(|&k| hw.r16(self.buf7 + k * 0x100) & 0x8000 != 0) else { break };
            let f = net.next_frame().unwrap();
            if len as u32 + 0x2c > self.dcf_half {
                eprintln!("[wfc] frame of {len} bytes does not fit the DS's buffer ({}): dropped", self.dcf_half);
                continue;
            }
            let zone = self.dcf_recv + self.dcf_half * k;
            if !ram(zone, self.dcf_half) { break; }
            for i in 0..0x2c { hw.w8(zone + i, 0); }
            hw.w16(zone + 6, len as u16);
            hw.w16(zone + 0x0e, 0x2000); // signal quality
            write_bytes(hw, zone + 0x18, &local_mac());
            write_bytes(hw, zone + 0x1e, &super::wfc::AP_MAC);
            write_bytes(hw, zone + 0x2c, &f);
            let c = self.buf7 + k * 0x100;
            for i in 0..0x100 { hw.w8(c + i, 0); }
            hw.w16(c, 0x11);
            hw.w16(c + 4, 15);
            hw.w32(c + 8, zone);
            self.scheduled.push_back((hw.cycles, pack(tag::WM, c, false)));
        }
    }

    pub(super) fn poll_discovery(&mut self, hw: &mut Bus) {
        self.poll_infra(hw);
        // The game can return a receive slot between two socket polls. Drain then,
        // not only every 5 ms, so the three guest streams do not starve each other.
        if direct(){self.deliver_mp(hw);}
        let host = self.host_addr();
        let Some(s) = self.discovery.as_ref() else { return; };
        let now=Instant::now();
        let period=if direct(){1}else{5};
        if self.last_poll.is_some_and(|t| now.duration_since(t) < Duration::from_millis(period)) { return; }
        self.last_poll=Some(now);
        if self.pending_join.as_ref().is_some_and(|j| now.duration_since(j.started)>=Duration::from_secs(3)) {
            if let Some(j)=self.pending_join.take() {
                state(hw,self.status,2);
                hw.w16(j.callback+2,1);
                self.scheduled.push_back((hw.cycles,pack(tag::WM,j.callback,false)));
                scan_stage(2); eprintln!("[local-wm] J{} JOIN timeout",slot()+1);
            }
        }
        if let Some(j)=self.pending_join.as_mut() {
            if now.duration_since(j.last_sent)>=Duration::from_millis(150) {
                let _=s.send_to(&j.packet,host);
                j.last_sent=now;
            }
        }
        let mut packet=[0u8; 600];
        for _ in 0..16 {
            let Ok((n, from))=s.recv_from(&mut packet) else { break; };
            if !from.ip().is_loopback() && !lan() { continue; }
            if n>=MP_HEADER && &packet[..5]==MP_DATA {
                let port=u16_at(&packet,11);
                let aid=u16_at(&packet,13);
                let len=usize::from(u16_at(&packet,15));
                let mut mac=[0u8;6]; mac.copy_from_slice(&packet[5..11]);
                let valid=if self.discovery_host {
                    (1..=3).contains(&aid) && self.peers[(aid-1) as usize].as_ref().is_some_and(|p| p.addr==from && p.mac==mac)
                } else {
                    aid==0 && from.port()==28471 && self.joined
                        && self.group.as_ref().is_some_and(|g| g.mac==mac && (!lan() || g.addr.ip()==from.ip()))
                };
                if valid && port<16 && len<=MAX_PAYLOAD && n==MP_HEADER+len {
                    if self.mp_queue.len()<192 {
                        self.mp_queue.push_back(MpPacket{port,aid,mac,bytes:packet[MP_HEADER..n].to_vec()});
                    } else {
                        self.mp_drop_count+=1;
                        if self.mp_drop_count<=10 || self.mp_drop_count%300==0 { eprintln!("[local-wm] MP_DROP queue full #{}",self.mp_drop_count); }
                    }
                }
                continue;
            }
            if self.discovery_host {
                if n==35 && &packet[..5]==JOIN {
                    if !ram(self.status,0x190) || !matches!(hw.r16(self.status),7|9) || !ram(self.parent_param,0x40) { continue; }
                    let mut mac=[0u8;6]; mac.copy_from_slice(&packet[5..11]);
                    let existing=self.peers.iter().position(|p| p.as_ref().is_some_and(|p|p.addr==from && p.mac==mac));
                    let limit=usize::from(hw.r16(self.parent_param+0x10)).min(self.peers.len());
                    let Some(idx)=existing.or_else(||(0..limit).find(|&i|self.peers[i].is_none())) else { continue; };
                    let aid=(idx+1) as u16;
                    if existing.is_none() {
                        let Some(c)=free_event(hw,self.buf7) else { continue; };
                        self.peers[idx]=Some(Peer{addr:from,mac});
                        hw.w16(self.status+ST_AID,0);
                        self.update_children(hw);
                        let max_send=hw.r16(self.parent_param+0x34).saturating_add(4);
                        hw.w16(self.status+ST_MAX_SEND,max_send);
                        hw.w16(c,0x08); hw.w16(c+8,7);
                        write_bytes(hw,c+0x0a,&mac);
                        hw.w16(c+0x10,aid);
                        write_bytes(hw,c+0x14,&packet[11..35]);
                        self.scheduled.push_back((hw.cycles,pack(tag::WM,c,false)));
                        eprintln!("[local-wm] JOIN accepted peer={from} aid={aid} mask={:04x}",self.child_mask());
                    }
                    let mut ack=ACCEPT.to_vec(); ack.extend_from_slice(&local_mac()); ack.push(aid as u8);
                    let _=s.send_to(&ack,from);
                    continue;
                }
                if n==11 && &packet[..5]==LEAVE {
                    let idx=self.peers.iter().position(|p|p.as_ref().is_some_and(|p|p.addr==from && p.mac.as_slice()==&packet[5..11]));
                    if let Some(idx)=idx.filter(|_|ram(self.status,0x190)) {
                        if let Some(c)=free_event(hw,self.buf7) {
                            let aid=(idx+1) as u16;
                            self.peers[idx]=None; self.mp_queue.retain(|p|p.aid!=aid);
                            self.update_children(hw);
                            hw.w16(c,8); hw.w16(c+8,9); write_bytes(hw,c+0xa,&packet[5..11]); hw.w16(c+0x10,aid);
                            self.scheduled.push_back((hw.cycles,pack(tag::WM,c,false)));
                            eprintln!("[local-wm] peer left aid={aid}");
                        }
                    }
                    continue;
                }
                if &packet[..n] != PROBE || !ram(self.status,2) || !matches!(hw.r16(self.status),7|9) || !ram(self.parent_param,64) { continue; }
                let mut param=[0u8;64];
                for (i,v) in param.iter_mut().enumerate() { *v=hw.r8(self.parent_param+i as u32); }
                let info_ptr=u32::from_le_bytes([param[0],param[1],param[2],param[3]]);
                let len=usize::from(u16_at(&param,4)).min(112);
                let len=if len>0 && ram(info_ptr,len as u32) { len } else { 0 };
                let mac=local_mac();
                let mut out=Vec::with_capacity(76+len);
                out.extend_from_slice(ANNOUNCE);
                out.extend_from_slice(&mac);
                out.extend_from_slice(&param);
                out.push(len as u8);
                for i in 0..len { out.push(hw.r8(info_ptr+i as u32)); }
                if let Err(e)=s.send_to(&out,from) { eprintln!("[local-wm] discovery reply failed: {e}"); }
            } else if from.port()==28471 && n==12 && &packet[..5]==ACCEPT {
                let aid=u16::from(packet[11]);
                if !(1..=3).contains(&aid) || !ram(self.status,0x190) { continue; }
                if !self.pending_join.as_ref().is_some_and(|j| j.mac.as_slice()==&packet[5..11]) { continue; }
                let Some(j)=self.pending_join.take() else { continue; };
                self.joined=true;
                state(hw,self.status,8);
                hw.w16(self.status+ST_AID,aid);
                hw.w16(self.status+ST_CHILDREN,1);
                hw.w16(self.status+ST_MAX_SEND,j.max_child.saturating_add(2));
                hw.w16(self.status+ST_CHILD_READY,1);
                let c=j.callback;
                hw.w16(c,0x0c); hw.w16(c+2,0); hw.w16(c+8,7); hw.w16(c+0xa,aid);
                write_bytes(hw,c+0xc,&j.mac);
                // Match the reference callback layout used by the game.
                hw.w16(c+0x10,aid);
                self.scheduled.push_back((hw.cycles,pack(tag::WM,c,false)));
                couch_signal_guest(true);
                eprintln!("[local-wm] JOIN connected aid={aid}");
            } else if from.port()==28471 && n==11 && &packet[..5]==LEAVE {
                if self.joined && self.group.as_ref().is_some_and(|g| g.mac.as_slice()==&packet[5..11]) {
                    if let Some(c)=free_event(hw,self.buf7) {
                        self.joined=false; self.mp_queue.clear(); self.mp_recv=0; self.mp_half=0;
                        state(hw,self.status,2);
                        hw.w16(self.status+ST_CHILDREN,0);
                        hw.w16(c,0x0c); hw.w16(c+8,9);
                        self.scheduled.push_back((hw.cycles,pack(tag::WM,c,false)));
                    }
                }
            } else if from.port()==28471 && n>=76 && &packet[..5]==ANNOUNCE {
                let len=usize::from(packet[75]);
                if len>112 || n!=76+len { continue; }
                let mut mac=[0u8;6]; mac.copy_from_slice(&packet[5..11]);
                let mut param=[0u8;64]; param.copy_from_slice(&packet[11..75]);
                if self.group.as_ref().is_none_or(|g| g.mac!=mac) {
                    eprintln!("[local-wm] discovered host {:02x?}, channel={}, info_len={len}",mac,u16_at(&param,0x32));
                }
                let g=Group{mac,param,info:packet[76..n].to_vec(),seen:now,addr:from};
                if lan() {
                    // The same host can answer twice (this PC's loopback and its network address): one entry.
                    match self.groups.iter().position(|x| x.mac==mac) {
                        Some(i) => { let x=&mut self.groups[i]; x.param=g.param; x.info=g.info.clone(); x.seen=now; }
                        None if self.groups.len()<16 => self.groups.push(g.clone()),
                        None => {}
                    }
                }
                if !self.joined && (!lan() || self.group.as_ref().is_none_or(|x| x.mac==mac)) { self.group=Some(g); }
            }
        }
        self.deliver_mp(hw);
    }

    pub(super) fn take_due(&mut self, now: u64) -> Option<u32> {
        let i = self.scheduled.iter().position(|&(t, _)| t <= now)?;
        self.scheduled.remove(i).map(|(_, w)| w)
    }

    fn buffer(&self, hw: &mut Bus) -> Option<u32> {
        for i in [2, 0, 1] {
            let b = self.buf7 + i * 0x100;
            if self.buf7 != 0 && ram(b, 0x100) && hw.r16(b) & 0x8000 != 0 {
                return Some(b);
            }
        }
        // Fallback to the ARM9's callback buffer, only if not queued already.
        if ram(self.response, 0x100) && !self.pending_join.as_ref().is_some_and(|j| j.callback==self.response) && !self.scheduled.iter().any(|&(_, w)| w >> 6 == self.response) {
            return Some(self.response);
        }
        None
    }

    /// True means a WM response has been scheduled; false retains the old PXI error.
    pub(super) fn receive(&mut self, hw: &mut Bus, dir: u32) -> bool {
        if !ram(dir, 0x100) || dir & 1 != 0 { return false; }
        let raw = hw.r16(dir);
        let api = raw & 0x7fff;
        let p = [hw.r32(dir + 4), hw.r32(dir + 8), hw.r32(dir + 12)];
        let old_state = if ram(self.status, 2) { hw.r16(self.status) } else { 0xffff };
        if api!=0x0f || self.mp_tx_count<20 {
            eprintln!("[local-wm] api={api:02x} dir={dir:08x} state={old_state:04x} args={p:08x?}");
        }
        if matches!(api,0x00|0x01|0x02|0x03|0x04|0x06|0x09|0x0d) {
            self.stop_discovery();
            if api!=0x0b { self.parent_param=0; }
        }
        // WM_Initialize / WM_Enable provide their buffers dynamically. Do not copy EU ROM addresses.
        if api == 0 || (api == 3 && ram(p[0], 0x300)) {
            if !ram(p[0], 0x300) || !ram(p[1], 0x200) || !ram(p[2], 0x100) {
                eprintln!("[local-wm] invalid initialization buffers");
                return false;
            }
            self.buf7 = p[0]; self.status = p[1]; self.response = p[2];
            self.scheduled.clear();
            for i in 0..3 { hw.w16(self.buf7 + i * 0x100, 0x8000); }
        }
        let Some(b) = self.buffer(hw) else {
            eprintln!("[local-wm] no callback buffer available");
            return false;
        };
        // Acknowledge the request buffer; reserve and clear the callback buffer.
        hw.w16(dir, raw | 0x8000);
        for i in 0..0x100 { hw.w8(b + i, 0); }
        hw.w16(b, api);
        let mut delay_ms = 0u64;
        let mut error = 0u16;
        match api {
            0x00 | 0x01 | 0x05 => state(hw, self.status, 2), // initialize/reset/power on: IDLE
            0x02 | 0x04 => state(hw, self.status, 0), // end/disable: READY
            0x03 | 0x06 => state(hw, self.status, 1), // enable/power off: STOP
            0x07 => {
                if ram(p[0],0x40) { self.parent_param=p[0]; } else { error=1; }
            }
            0x08 => { // start parent, answer local discovery probes
                state(hw, self.status, 7);
                hw.w16(b + 8, 0);
                self.open_discovery(true);
                if ram(self.status,0x190) && ram(self.parent_param,0x40) {
                    hw.w16(self.status+ST_AID,0);
                    hw.w16(self.status+ST_CHILDREN,0);
                    hw.w16(self.status+ST_READY,1);
                    let max_send=hw.r16(self.parent_param+0x34).saturating_add(4);
                    hw.w16(self.status+ST_MAX_SEND,max_send);
                }
            }

            // WM_StartMP: initialize multiplayer exchange.
            0x0e => {
                let receive_size = p[1].checked_mul(2);
                if matches!(old_state, 7 | 8)
                    && receive_size.is_some_and(|n| n > 0 && ram(p[0], n))
                    && ram(p[2], 2)
                    && ram(self.status + 0x0c, 4)
                {
                    let next_state = if old_state == 8 { 10 } else { 9 };
                    state(hw, self.status, next_state);
                    hw.w32(self.status + 0x0c, 1);
                    hw.w16(b + 4, 10);
                    self.mp_recv=p[0]; self.mp_half=p[1]&!3;
                    eprintln!("[local-wm] MP buffer={:08x} half={}",self.mp_recv,self.mp_half);
                    if next_state == 9 { couch_signal_parent(true); }
                    eprintln!(
                        "[local-wm] START_MP initialized, state={next_state}"
                    );
                } else {
                    error = 1;
                }
            }

            // WM_EndMP: stop multiplayer exchange.
            0x0f => {
                // WM_SetMPDataToPortEx: parameters +4 through +28.
                let addr=p[0]; let len=(p[1]&0xffff) as usize;
                let mask=p[2] as u16; let port=hw.r16(dir+16);
                let callback=hw.r32(dir+24); let arg=hw.r32(dir+28);
                let mut sent=0u16;
                let valid=matches!(old_state,9|10) && ram(self.status,0x190)
                    && port<16 && len<=MAX_PAYLOAD && (len==0 || ram(addr,len as u32));
                if valid {
                    let aid=hw.r16(self.status+ST_AID);
                    let mut data=Vec::with_capacity(MP_HEADER+len);
                    data.extend_from_slice(MP_DATA); data.extend_from_slice(&local_mac());
                    data.extend_from_slice(&port.to_le_bytes()); data.extend_from_slice(&aid.to_le_bytes());
                    data.extend_from_slice(&(len as u16).to_le_bytes());
                    for i in 0..len { data.push(hw.r8(addr+i as u32)); }
                    if let Some(s)=self.discovery.as_ref() {
                        if old_state==9 {
                            for (i,p) in self.peers.iter().enumerate() {
                                let bit=1u16<<(i+1);
                                if mask&bit!=0 {
                                    if let Some(peer)=p { if send_mp(s,&data,peer.addr) {sent|=bit;} }
                                }
                            }
                        } else if old_state==10 && self.joined && mask&1!=0 {
                            if send_mp(s,&data,self.host_addr()) { sent=1; }
                        }
                    }
                    self.mp_tx_count+=1;
                    if self.mp_tx_count<=20 || self.mp_tx_count%300==0 {
                        eprintln!("[local-wm] J{} MP_TX #{} port={port} aid={aid} len={len} mask={mask:04x} sent={sent:04x}",slot()+1,self.mp_tx_count);
                    }
                } else {
                    error=1;
                    eprintln!("[local-wm] MP_TX invalid port={port} len={len} state={old_state}");
                }
                // WMPortSendCallback: not the generic API 0x0f callback.
                // Direct transport: sent means enqueued in the destination mailbox.
                // UDP transport retains the previous SDK callback semantics.
                hw.w16(b,0x81); hw.w16(b+8,20); hw.w16(b+0xa,port);
                hw.w16(b+0xc,mask); hw.w16(b+0x10,sent);
                hw.w32(b+0x14,addr); hw.w16(b+0x18,len as u16);
                hw.w32(b+0x1c,callback); hw.w32(b+0x20,arg);
            }
            0x10 => {
                if matches!(old_state, 9 | 10)
                    && ram(self.status + 0x0c, 4)
                {
                    if let Some(s)=self.discovery.as_ref(){clear_mp(s);}
                    hw.w32(self.status + 0x0c, 0);
                    self.mp_recv=0; self.mp_half=0; self.mp_queue.clear();
                    state(hw, self.status,
                          if old_state == 10 { 8 } else { 7 });
                    eprintln!("[local-wm] END_MP");
                } else {
                    error = 1;
                }
            }

            // Online play (infrastructure mode): the access-point scan, connecting to it, and DCF data.
            0x26 if super::wfc::enabled() => {
                // START_SCAN_EX: +2 channel mask, +4 descriptor buffer, +0xA dwell (ms). Callback: +8 state
                // (4 none, 5 found), +0xA channels, +0xE count, +0x10 descriptor pointers, +0x50 link quality.
                let channels = hw.r16(dir + 2);
                delay_ms = u64::from(hw.r16(dir + 0x0a).clamp(10, 500));
                state(hw, self.status, 5);
                hw.w16(b + 8, 4);
                hw.w16(b + 0x0a, channels);
                let found = channels & (1 << (super::wfc::AP_CHANNEL - 1)) != 0 && ram(p[0], 0x40);
                if found {
                    write_bytes(hw, p[0], &ap_descriptor());
                    hw.w16(b + 8, 5);
                    hw.w16(b + 0x0e, 1);
                    hw.w32(b + 0x10, p[0]);
                    hw.w16(b + 0x50, 3);
                }
                if std::env::var_os("MKDS_WIFI_LOG").is_some() {
                    let req: Vec<u8> = (0..0x40).map(|i| hw.r8(dir + i)).collect();
                    eprintln!("[wfc] scan channels={channels:04x} found={found} request={req:02x?}");
                }
            }
            0x0c if super::wfc::enabled() && ram(p[0], 0x40)
                && (0..6).all(|i| hw.r8(p[0] + 4 + i) == super::wfc::AP_MAC[i as usize]) => {
                // START_CONNECT to the access point: always accepted (callback +8 state 7 connected, +0xA aid,
                // +0xC the access point's MAC).
                state(hw, self.status, 8);
                if ram(self.status, 0x190) { hw.w16(self.status + ST_AID, 1); }
                hw.w16(b + 8, 7);
                hw.w16(b + 0x0a, 1);
                write_bytes(hw, b + 0x0c, &super::wfc::AP_MAC);
                hw.w16(b + 0x10, 1);
                self.infra = Some(super::wfc::Net::new());
                eprintln!("[wfc] connected to the access point (DNS {})", super::wfc::dns());
            }
            0x11 if self.infra.is_some() => {
                // START_DCF: +4 receive buffer, +8 its size. Callback +4 = 14 (started), a moment later: the WCM
                // waits for it only after sending the command.
                self.dcf_recv = p[0];
                self.dcf_half = p[1] / 2 & !3;
                if let Some(n) = self.infra.as_mut() { n.max_frame = (self.dcf_half as usize).saturating_sub(0x2c); }
                state(hw, self.status, 11);
                if ram(self.status, 0x14) { hw.w32(self.status + 0x10, 1); } // dcf_flag: SET_DCF_DATA may send
                hw.w16(b + 4, 14);
                delay_ms = 2;
            }
            0x12 if self.infra.is_some() => {
                // SET_DCF_DATA: +4 destination MAC, +0xC data, +0x10 length (the 802.11 payload).
                let (data, len) = (p[2], hw.r16(dir + 0x10) as u32);
                if len > 0 && len <= 2048 && ram(data, len) {
                    let f: Vec<u8> = (0..len).map(|i| hw.r8(data + i)).collect();
                    if let Some(n) = self.infra.as_mut() { n.send(&f); }
                }
            }
            0x13 => {
                // END_DCF
                self.dcf_recv = 0;
                state(hw, self.status, 8);
                if ram(self.status, 0x14) { hw.w32(self.status + 0x10, 0); }
            }
            0x0c => {
                // START_CONNECT: BSS pointer at +4, 24-byte SSID inline at +8.
                let bss_mac:Option<[u8;6]>=ram(p[0],0x40).then(|| std::array::from_fn(|i| hw.r8(p[0]+4+i as u32)));
                let bss=|g:&Group| bss_mac==Some(g.mac);
                // Local network play: the group the player picked from the list.
                if lan() {
                    if let Some(g)=self.groups.iter().find(|g| bss(g)).cloned() { self.group=Some(g); }
                }
                let group=self.group.as_ref().filter(|g| bss(g));
                if let Some(g)=group {
                    let (mac,host)=(g.mac,if lan() {g.addr} else {DISCOVERY_ADDR.parse().unwrap()});
                    let max_child=u16_at(&g.param,0x36);
                    self.open_discovery(false);
                    if let Some(s)=self.discovery.as_ref().filter(|_| self.pending_join.is_none() && ram(self.status,0x190)) {
                        let mut packet=JOIN.to_vec(); packet.extend_from_slice(&local_mac());
                        for i in 0..24 { packet.push(hw.r8(dir+8+i)); }
                        if s.send_to(&packet,host).is_ok() {
                            let now=Instant::now();
                            state(hw,self.status,6);
                            self.pending_join=Some(PendingJoin{callback:b,mac,max_child,packet,started:now,last_sent:now});
                            scan_stage(3); eprintln!("[local-wm] JOIN requested");
                            return true; // callback only on ACCEPT or timeout
                        }
                    }
                }
                eprintln!("[local-wm] JOIN rejected locally: missing BSS or socket");
                error=1;
            }
            0x09 | 0x0b | 0x0d => { // end parent / end scan / disconnect
                if api == 0x0d { self.infra = None; self.dcf_recv = 0; }
                state(hw, self.status, 2)
            }
            0x0a => { // scan: honestly report no parent, after requested dwell
                if couch_scan_stage()==0 {scan_stage(1);}
                let channel = hw.r16(dir + 2);
                delay_ms = u64::from(hw.r16(dir + 8).clamp(10, 500));
                state(hw, self.status, 5);
                hw.w16(b + 8, 4);
                hw.w16(b + 0x10, channel);
                self.open_discovery(false);
                self.poll_discovery(hw);
                if let Some(s)=self.discovery.as_ref() { for t in probe_targets() { let _=s.send_to(PROBE,t); } }
                let found=if lan() { self.next_group(channel) } else { self.group.clone().filter(|g| g.seen.elapsed()<Duration::from_secs(3)) };
                if let Some(g)=found.as_ref() {
                    let host_channel=u16_at(&g.param,0x32);
                    if (channel==0 || host_channel==0 || channel==host_channel) && ram(p[0],0xc0) {
                        let desc=descriptor(g,if channel==0 {host_channel} else {channel});
                        for (i,v) in desc.iter().enumerate() { hw.w8(p[0]+i as u32,*v); }
                        hw.w16(b+8,5);
                        for (i,v) in g.mac.iter().enumerate() { hw.w8(b+0x0a+i as u32,*v); }
                        hw.w16(b+0x12,3);
                        if couch_scan_stage()<3{scan_stage(2);}
                        eprintln!("[local-wm] PARENT_FOUND channel={channel}");
                    }
                }
            }
            0x1e => { // measure channel: empty virtual channel
                let channel = hw.r16(dir + 6);
                delay_ms = u64::from(hw.r16(dir + 8).clamp(5, 200));
                hw.w16(b + 8, channel);
                hw.w16(b + 0x0a, 0);
            }
            // Configuration-only commands accepted by the reference implementation.
            0x18 | 0x19 | 0x1d | 0x21 | 0x22 | 0x23 | 0x24 | 0x25 | 0x27 | 0x28 => {}
            // No fake connect, no fake data sharing, no online services.
            _ => { error = 1; }
        }
        hw.w16(b + 2, error);
        let reply = pack(tag::WM, b, false);
        self.scheduled.push_back((hw.cycles.saturating_add(delay_ms * BUS_HZ / 1000), reply));
        if api!=0x0f || error!=0 || self.mp_tx_count<=20 {
            eprintln!("[local-wm] callback api={api:02x} error={error} buf={b:08x} delay_ms={delay_ms}");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn four_player_masks() {
        let mut wm=Wireless::default();
        for i in 0..3 {
            wm.peers[i]=Some(Peer{addr:format!("127.0.0.1:{}",30000+i).parse().unwrap(),mac:[i as u8;6]});
        }
        assert_eq!(wm.child_mask(),0x000e);
        wm.peers[1]=None;
        assert_eq!(wm.child_mask(),0x000a);
    }
    #[test]
    fn init_scan_and_unknown() {
        let mut hw = Bus::new();
        let mut wm = Wireless::default();
        let (req, buf, status, resp) = (0x02001000, 0x02002000, 0x02003000, 0x02004000);
        hw.w16(req, 0);
        hw.w32(req+4, buf); hw.w32(req+8, status); hw.w32(req+12, resp);
        assert!(wm.receive(&mut hw, req));
        assert_eq!(hw.r16(req), 0x8000);
        assert_eq!(hw.r16(status), 2);
        let cb = wm.take_due(hw.cycles).unwrap() >> 6;
        assert_eq!(hw.r16(cb), 0); assert_eq!(hw.r16(cb+2), 0);
        hw.w16(cb, 0x8000);
        hw.w16(req, 0x0a); hw.w16(req+2, 6); hw.w16(req+8, 20);
        assert!(wm.receive(&mut hw, req));
        assert!(wm.take_due(hw.cycles).is_none());
        let cb = wm.take_due(hw.cycles + BUS_HZ/50).unwrap() >> 6;
        assert_eq!(hw.r16(cb+8), 4); assert_eq!(hw.r16(cb+0x10), 6);
        hw.w16(cb, 0x8000);
        hw.w16(req, 0x0c); // no peer connection yet
        assert!(wm.receive(&mut hw, req));
        let cb = wm.take_due(hw.cycles).unwrap() >> 6;
        assert_eq!(hw.r16(cb+2), 1);
        assert!(!wm.receive(&mut hw, 0x04000000));
    }
}
