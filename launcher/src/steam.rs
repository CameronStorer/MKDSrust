//! "Add to Steam" (Linux, Steam Deck): adds the game to Steam's library as a non-Steam shortcut that starts it
//! with `--play --wait`, so Gaming Mode lists it, gives it Steam Input and knows when it closes.
//!
//! Ported from vbinot100's MKDSrust-Couch installer (`couch/installer/steam_shortcut.py`, GPL-3.0): Steam keeps
//! shortcuts in each account's `userdata/<id>/config/shortcuts.vdf`, a binary key-value file. The record is added only
//! while Steam is closed (Steam rewrites the file when it exits) and only when exactly one account is on this PC;
//! every existing record is kept, a backup is made first and the new file replaces the old in one step.
use std::path::{Path, PathBuf};

const HEADER: &[u8] = b"\x00shortcuts\x00";
pub const NAME: &str = "Mario Kart DS (MKDSrust)";

/// One key of a binary VDF object: its type byte, key and raw value (nested objects parsed).
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Object(Vec<(Vec<u8>, Value)>),
    Str(Vec<u8>),
    /// Types 2, 3, 4, 6 (4 bytes) and 7, 10 (8 bytes), kept as they are.
    Raw(u8, Vec<u8>),
}

fn cstring(raw: &[u8], p: &mut usize) -> Result<Vec<u8>, String> {
    let end = raw[*p..].iter().position(|&b| b == 0).ok_or("truncated VDF")? + *p;
    let s = raw[*p..end].to_vec();
    *p = end + 1;
    Ok(s)
}

fn object(raw: &[u8], p: &mut usize, depth: u32) -> Result<Vec<(Vec<u8>, Value)>, String> {
    if depth > 64 {
        return Err("VDF nesting too deep".into());
    }
    let mut out = Vec::new();
    loop {
        let kind = *raw.get(*p).ok_or("truncated VDF")?;
        *p += 1;
        if kind == 8 {
            return Ok(out);
        }
        let key = cstring(raw, p)?;
        let value = match kind {
            0 => Value::Object(object(raw, p, depth + 1)?),
            1 => Value::Str(cstring(raw, p)?),
            2 | 3 | 4 | 6 | 7 | 10 => {
                let n = if matches!(kind, 7 | 10) { 8 } else { 4 };
                let v = raw.get(*p..*p + n).ok_or("truncated VDF")?.to_vec();
                *p += n;
                Value::Raw(kind, v)
            }
            k => return Err(format!("unknown VDF field type {k}; nothing was changed")),
        };
        out.push((key, value));
    }
}

fn parse(raw: &[u8]) -> Result<Vec<(Vec<u8>, Value)>, String> {
    if !raw.starts_with(HEADER) {
        return Err("shortcuts.vdf has an unexpected header; nothing was changed".into());
    }
    let mut p = HEADER.len();
    let entries = object(raw, &mut p, 0)?;
    if !matches!(&raw[p..], [] | [8]) {
        return Err("shortcuts.vdf has unexpected data at its end; nothing was changed".into());
    }
    if entries.iter().any(|(k, v)| !matches!(v, Value::Object(_)) || k.is_empty() || !k.iter().all(u8::is_ascii_digit)) {
        return Err("shortcuts.vdf has unexpected entries; nothing was changed".into());
    }
    Ok(entries)
}

fn encode(entries: &[(Vec<u8>, Value)], out: &mut Vec<u8>) {
    for (k, v) in entries {
        match v {
            Value::Object(o) => {
                out.push(0);
                out.extend(k);
                out.push(0);
                encode(o, out);
                out.push(8);
            }
            Value::Str(s) => {
                out.push(1);
                out.extend(k);
                out.push(0);
                out.extend(s);
                out.push(0);
            }
            Value::Raw(t, b) => {
                out.push(*t);
                out.extend(k);
                out.push(0);
                out.extend(b);
            }
        }
    }
}

fn get<'a>(o: &'a [(Vec<u8>, Value)], key: &str) -> Option<&'a Value> {
    o.iter().find(|(k, _)| k.eq_ignore_ascii_case(key.as_bytes())).map(|(_, v)| v)
}

/// Steam's id for a non-Steam shortcut: CRC-32 of the quoted program and the name, top bit set.
fn app_id(exe: &str) -> u32 {
    crc32(format!("{exe}{NAME}").as_bytes()) | 0x8000_0000
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// `raw` with the shortcut added (`None`: it is there already).
fn add(raw: &[u8], launcher: &Path, icon: Option<&Path>) -> Result<Option<Vec<u8>>, String> {
    let mut entries = parse(raw)?;
    let path = launcher.to_str().ok_or("the launcher's path is not valid text")?;
    if path.contains(['"', '\n', '\r', '\0']) {
        return Err("the launcher's path has characters Steam shortcuts cannot hold".into());
    }
    let exe = format!("\"{path}\"");
    let id = app_id(&exe);
    for (_, e) in &entries {
        let Value::Object(fields) = e else { continue };
        if let Some(Value::Str(s)) = get(fields, "exe") {
            if s.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")).unwrap_or(s) == path.as_bytes() {
                return Ok(None);
            }
        }
        if get(fields, "appid") == Some(&Value::Raw(2, id.to_le_bytes().to_vec())) {
            return Err("another Steam shortcut has the same id; add the game with Steam's \"Add a Non-Steam Game\"".into());
        }
    }
    let index = entries.iter().filter_map(|(k, _)| std::str::from_utf8(k).ok()?.parse::<u64>().ok()).max().map_or(0, |m| m + 1);
    let s = |k: &str, v: &str| (k.as_bytes().to_vec(), Value::Str(v.as_bytes().to_vec()));
    let n = |k: &str, v: u32| (k.as_bytes().to_vec(), Value::Raw(2, v.to_le_bytes().to_vec()));
    let dir = launcher.parent().and_then(Path::to_str).unwrap_or("");
    let record = vec![
        n("appid", id),
        s("AppName", NAME),
        s("Exe", &exe),
        s("StartDir", &format!("\"{dir}\"")),
        s("icon", icon.and_then(Path::to_str).unwrap_or("")),
        s("ShortcutPath", ""),
        s("LaunchOptions", "--play --wait"),
        n("IsHidden", 0),
        n("AllowDesktopConfig", 1),
        n("AllowOverlay", 1),
        n("OpenVR", 0),
        n("Devkit", 0),
        s("DevkitGameID", ""),
        n("DevkitOverrideAppID", 0),
        n("LastPlayTime", 0),
        s("FlatpakAppID", ""),
        (b"tags".to_vec(), Value::Object(Vec::new())),
    ];
    entries.push((index.to_string().into_bytes(), Value::Object(record)));
    let mut out = HEADER.to_vec();
    encode(&entries, &mut out);
    out.extend([8, 8]);
    if parse(&out)?.len() != entries.len() {
        return Err("the new shortcuts.vdf did not check out; nothing was changed".into());
    }
    Ok(Some(out))
}

fn steam_running() -> bool {
    std::process::Command::new("pgrep")
        .args(["-x", "steam"])
        .stdout(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Every Steam account's `config` folder on this PC.
fn accounts(home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in [".local/share/Steam", ".steam/steam", ".steam/root"] {
        for e in std::fs::read_dir(home.join(root).join("userdata")).into_iter().flatten().flatten() {
            let config = e.path().join("config");
            let numeric = e.file_name().to_str().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if numeric && config.is_dir() {
                let real = config.canonicalize().unwrap_or(config);
                if !out.contains(&real) {
                    out.push(real);
                }
            }
        }
    }
    out
}

/// Adds the game to Steam (see the module notes); the message to show.
pub fn add_to_steam(launcher: &Path, icon: Option<&Path>) -> Result<String, String> {
    if steam_running() {
        return Err("Close Steam first (Steam menu > Exit; on a Steam Deck, do this in Desktop Mode), then press \
                    Add to Steam again."
            .into());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("no home folder")?;
    let configs = accounts(&home);
    let config = match configs.as_slice() {
        [one] => one,
        [] => return Err("No Steam account found on this computer. Start Steam once, sign in, close it, then retry.".into()),
        _ => return Err("Several Steam accounts use this computer; add the game with Steam's \"Add a Non-Steam Game\" \
                         (choose the MKDSrust launcher and give it the launch options --play --wait)."
            .into()),
    };
    let path = config.join("shortcuts.vdf");
    if path.is_symlink() {
        return Err("shortcuts.vdf is a link; nothing was changed".into());
    }
    let existed = path.exists();
    let original = if existed { std::fs::read(&path).map_err(|e| e.to_string())? } else { [HEADER, &[8, 8]].concat() };
    let Some(updated) = add(&original, launcher, icon)? else {
        return Ok(format!("{NAME} is already in your Steam library."));
    };
    let temp = config.join(".mkdsrust-shortcuts.vdf");
    std::fs::write(&temp, &updated).map_err(|e| e.to_string())?;
    if existed {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        std::fs::copy(&path, config.join(format!("shortcuts.vdf.mkdsrust-backup-{stamp}"))).map_err(|e| e.to_string())?;
    }
    if steam_running() {
        let _ = std::fs::remove_file(&temp);
        return Err("Steam started meanwhile; close it and retry.".into());
    }
    std::fs::rename(&temp, &path).map_err(|e| e.to_string())?;
    Ok(format!("Added {NAME} to your Steam library. Start Steam (or return to Gaming Mode) to find it."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Vec<u8> {
        [HEADER, &[8, 8]].concat()
    }

    #[test]
    fn crc_matches_zlib() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn adds_once_and_keeps_other_shortcuts() {
        let launcher = Path::new("/home/deck/MKDSrust/MKDSrust");
        let first = add(&empty(), launcher, None).unwrap().unwrap();
        let entries = parse(&first).unwrap();
        assert_eq!(entries.len(), 1);
        let Value::Object(f) = &entries[0].1 else { panic!() };
        assert_eq!(get(f, "exe"), Some(&Value::Str(b"\"/home/deck/MKDSrust/MKDSrust\"".to_vec())));
        assert_eq!(get(f, "LaunchOptions"), Some(&Value::Str(b"--play --wait".to_vec())));
        assert_eq!(add(&first, launcher, None).unwrap(), None, "a second add changes nothing");
        let other = add(&first, Path::new("/home/deck/Other/game"), None).unwrap().unwrap();
        let entries = parse(&other).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].0, b"1");
        // The first record is untouched, byte for byte.
        assert!(other.starts_with(&first[..first.len() - 2]));
    }

    #[test]
    fn keeps_unknown_value_types_and_refuses_damaged_files() {
        // An existing record with a 64-bit field (type 7) survives a round trip.
        let mut raw = HEADER.to_vec();
        raw.extend(b"\x000\x00\x07big\x00\x01\x02\x03\x04\x05\x06\x07\x08\x01AppName\x00X\x00\x08\x08\x08");
        let out = add(&raw, Path::new("/a/b"), None).unwrap().unwrap();
        assert!(out.starts_with(&raw[..raw.len() - 2]));
        assert!(add(b"not vdf", Path::new("/a/b"), None).is_err());
        assert!(add(&[HEADER, b"\x09x\x00".as_slice()].concat(), Path::new("/a/b"), None).is_err());
        assert!(add(&empty(), Path::new("/a/\"b"), None).is_err());
    }
}
