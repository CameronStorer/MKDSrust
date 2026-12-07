//! Getting the APK onto your phone without a cable: this PC serves it on your home network at an address only
//! the QR code knows (a random token in the path), until the build script (or the launcher) is closed.
//! The phone's camera opens the address, the browser downloads the APK and Android offers to install it.
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub struct Share {
    pub url: String,
    pub qr: qrcode::QrCode,
    stop: Arc<AtomicBool>,
    /// Downloads started (to say "your phone is downloading").
    pub downloads: Arc<AtomicUsize>,
    pub port: u16,
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees `stop`.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// This PC's address on the home network: the interface the system would use to reach the internet (nothing is
/// sent; a UDP "connect" only picks the route).
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

fn token() -> String {
    // Unguessable enough for a home network: 128 bits from the system's hasher seeds and the clock.
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Serves `apk` on this PC's home-network address.
pub fn start(apk: PathBuf) -> Result<Share, String> {
    let ip = lan_ip().ok_or("This PC is not on a network the phone can reach (no Wi-Fi or Ethernet address).")?;
    start_on(apk, ip)
}

fn start_on(apk: PathBuf, ip: IpAddr) -> Result<Share, String> {
    let listener = TcpListener::bind((IpAddr::from([0, 0, 0, 0]), 0)).map_err(|e| format!("Cannot open a port for the phone: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = token();
    let path = format!("/{token}/MarioKartDS.apk");
    let url = format!("http://{ip}:{port}{path}");
    let qr = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::M).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let downloads = Arc::new(AtomicUsize::new(0));
    let (s, d) = (stop.clone(), downloads.clone());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if s.load(Ordering::SeqCst) {
                break;
            }
            let Ok(conn) = conn else { continue };
            let (apk, path, d) = (apk.clone(), path.clone(), d.clone());
            std::thread::spawn(move || {
                let _ = serve(conn, &apk, &path, &d);
            });
        }
    });
    Ok(Share { url, qr, stop, downloads, port })
}

fn serve(mut conn: TcpStream, apk: &std::path::Path, path: &str, downloads: &AtomicUsize) -> std::io::Result<()> {
    conn.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    // Headers: read and ignore.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut parts = request.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if (method != "GET" && method != "HEAD") || target != path {
        return conn.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let mut file = std::fs::File::open(apk)?;
    let len = file.metadata()?.len();
    write!(
        conn,
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.android.package-archive\r\nContent-Length: {len}\r\n\
         Content-Disposition: attachment; filename=\"MarioKartDS.apk\"\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if method == "GET" {
        downloads.fetch_add(1, Ordering::SeqCst);
        std::io::copy(&mut file, &mut conn)?;
    }
    conn.flush()
}

impl Share {
    /// The QR code as rows of dark (true) modules, without the quiet zone.
    pub fn modules(&self) -> (usize, Vec<bool>) {
        (self.qr.width(), self.qr.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect())
    }

    /// The QR code for a terminal: two rows per text line with half-block characters, printed light on dark (a
    /// light QR module is a filled block), so it scans from the usual dark terminal.
    pub fn terminal_qr(&self) -> String {
        let (n, dark) = self.modules();
        let quiet = 2usize;
        let w = n + 2 * quiet;
        let light = |x: usize, y: usize| -> bool {
            !(x >= quiet && y >= quiet && x < quiet + n && y < quiet + n && dark[(y - quiet) * n + (x - quiet)])
        };
        let mut out = String::new();
        let mut y = 0;
        while y < w {
            for x in 0..w {
                let (top, bottom) = (light(x, y), y + 1 < w && light(x, y + 1));
                out.push(match (top, bottom) {
                    (true, true) => '\u{2588}',
                    (true, false) => '\u{2580}',
                    (false, true) => '\u{2584}',
                    (false, false) => ' ',
                });
            }
            out.push('\n');
            y += 2;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn serves_the_apk_only_at_its_secret_path() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("a.apk");
        std::fs::write(&apk, b"PK-apk-bytes").unwrap();
        let share = start_on(apk, IpAddr::from([127, 0, 0, 1])).unwrap();
        let after_host = share.url.splitn(4, '/').nth(3).unwrap().to_string();
        let get = |path: &str| -> String {
            let mut c = TcpStream::connect(("127.0.0.1", share.port)).unwrap();
            write!(c, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut s = String::new();
            c.read_to_string(&mut s).unwrap();
            s
        };
        let ok = get(&format!("/{after_host}"));
        assert!(ok.starts_with("HTTP/1.1 200") && ok.ends_with("PK-apk-bytes"), "{ok}");
        assert!(get("/MarioKartDS.apk").starts_with("HTTP/1.1 404"));
        assert_eq!(share.downloads.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod qr_tests {
    /// Prints the terminal QR code for a look (`cargo test -- --ignored --nocapture prints_terminal_qr`).
    #[test]
    #[ignore]
    fn prints_terminal_qr() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("a.apk");
        std::fs::write(&apk, b"x").unwrap();
        let share = super::start_on(apk, std::net::IpAddr::from([192, 168, 1, 23])).unwrap();
        println!("URL {}\n{}", share.url, share.terminal_qr());
    }
}
