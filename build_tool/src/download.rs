//! Downloads with the system's curl (Windows 10 and later ship it), for the precompiled runtime and the Android
//! parts. A connection that goes quiet is dropped after [`STALL_SECONDS`] and the download resumes where it stopped:
//! without that limit curl waits for ever (issue #26). `launcher/install-toolchain.*` follow the same rules.
use crate::rom::BuildError;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// A transfer below [`STALL_BYTES`] a second for this long counts as stopped.
const STALL_SECONDS: u32 = 30;
const STALL_BYTES: u32 = 1000;
/// Tries in a row that bring nothing new before giving up.
const TRIES: u32 = 4;

fn curl() -> PathBuf {
    match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => PathBuf::from(root).join("System32").join("curl.exe"),
        _ => PathBuf::from("curl"),
    }
}

/// The percentage in a line of curl's progress meter ("45 98.5M   45 44.3M    0     0  5120k ...").
pub fn meter_percent(line: &str) -> Option<u32> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() != 12 || cols[2].parse::<u32>().is_err() {
        return None;
    }
    cols[0].parse().ok().filter(|p| *p <= 100)
}

/// Downloads `url` to `out`, continuing a partial file, and logs "Downloading `label`: n%". The caller checks the
/// SHA-256. On an error the partial file stays, so a later call goes on from there.
pub fn file(url: &str, out: &Path, label: &str, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    file_with(url, out, label, STALL_SECONDS, std::time::Duration::from_secs(3), log)
}

fn file_with(url: &str, out: &Path, label: &str, stall: u32, pause: std::time::Duration, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    let size = || std::fs::metadata(out).map_or(0, |m| m.len());
    let mut useless = 0;
    loop {
        let before = size();
        let mut c = Command::new(curl());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c.args(["--fail", "--location", "--connect-timeout", "30", "--continue-at", "-"])
            .args(["--speed-limit", &STALL_BYTES.to_string(), "--speed-time", &stall.to_string()])
            .args(["--user-agent", concat!("MKDSrust/", env!("CARGO_PKG_VERSION"))])
            .arg("--output")
            .arg(out)
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| BuildError(format!("Cannot run curl: {e}")))?;
        let (mut line, mut shown, mut problem) = (Vec::new(), None, String::new());
        for byte in std::io::BufReader::new(child.stderr.take().unwrap()).bytes().map_while(Result::ok) {
            if byte != b'\r' && byte != b'\n' {
                line.push(byte);
                continue;
            }
            let text = String::from_utf8_lossy(&line).trim().to_string();
            line.clear();
            if let Some(p) = meter_percent(&text) {
                if shown != Some(p) {
                    shown = Some(p);
                    log(format!("Downloading {label}: {p}%"));
                }
            } else if text.starts_with("curl:") {
                problem = text;
            }
        }
        let status = child.wait()?;
        if status.success() {
            return Ok(());
        }
        // The server refuses this range (33/36, or the same HTTP error, 22, twice): only a fresh start can help.
        if before > 0 && (matches!(status.code(), Some(33 | 36)) || status.code() == Some(22) && useless > 0) {
            let _ = std::fs::remove_file(out);
        }
        useless = if size() > before { 0 } else { useless + 1 };
        if useless >= TRIES {
            return Err(BuildError(format!("Download failed: {url} ({problem}). Check the internet connection and try again; it resumes.")));
        }
        log(format!("The download of {label} stopped ({problem}); going on from {:.1} MB.", size() as f64 / 1e6));
        std::thread::sleep(pause);
    }
}

/// The SHA-256 published at `url`.sha256, in lower case.
pub fn published_sha256(url: &str) -> Result<String, BuildError> {
    let mut c = Command::new(curl());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    let out = c
        .args(["--fail", "--location", "--silent", "--show-error", "--retry", "3", "--connect-timeout", "30", "--max-time", "60"])
        .args(["--user-agent", concat!("MKDSrust/", env!("CARGO_PKG_VERSION"))])
        .arg(format!("{url}.sha256"))
        .output()
        .map_err(|e| BuildError(format!("Cannot run curl: {e}")))?;
    let sum = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if !out.status.success() || sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(BuildError(format!("no SHA-256 at {url}.sha256 ({})", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn the_meter_gives_a_percentage() {
        assert_eq!(meter_percent(" 45 98.5M   45 44.3M    0     0  5120k      0  0:00:19  0:00:08  0:00:11 5200k"), Some(45));
        assert_eq!(meter_percent("  % Total    % Received % Xferd  Average Speed   Time    Time     Time  Current"), None);
        assert_eq!(meter_percent("Compiling serde v1.0"), None);
    }

    /// Issue #26: a server that sends a part and then goes quiet, every time. The download still finishes.
    #[test]
    fn a_stalled_download_resumes() {
        let data: Vec<u8> = (0..30_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", server.local_addr().unwrap());
        let served = data.clone();
        std::thread::spawn(move || {
            let mut quiet = Vec::new();
            for s in server.incoming() {
                let mut s = s.unwrap();
                let (mut head, mut b) = (Vec::new(), [0u8; 1]);
                while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
                let from: usize = head.split("range: bytes=").nth(1).map_or(0, |r| r.split('-').next().unwrap().parse().unwrap());
                let rest = &served[from..];
                let status = if from == 0 { "200 OK".into() } else { format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{}", served.len() - 1, served.len()) };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", rest.len());
                let _ = s.write_all(&rest[..rest.len().min(12_000)]);
                quiet.push(s); // stays open, says nothing more
            }
        });
        let out = std::env::temp_dir().join(format!("mkds-stall-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let mut log = Vec::new();
        file_with(&url, &out, "a test", 2, std::time::Duration::ZERO, &mut |l| log.push(l)).unwrap();
        assert!(std::fs::read(&out).unwrap() == data);
        assert_eq!(log.iter().filter(|l| l.contains("stopped")).count(), 2, "{log:?}");
        let _ = std::fs::remove_file(&out);
    }
}
