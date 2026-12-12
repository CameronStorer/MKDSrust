//! Windows inbox tools only: no Rust installation, VS, shell installer or global PATH edits. On Linux the official
//! Rust parts go into the same data folder (install-toolchain.sh); the C compiler and headers come from the system.
use mkds_builder::build::Toolchain;
use std::{
    io::BufReader,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
pub const VERSION: &str = "1.96.0";
#[cfg(windows)]
pub const TARGET: &str = mkds_builder::build::PORTABLE_GNU_TARGET;
#[cfg(all(not(windows), not(target_os = "macos")))]
pub const TARGET: &str = "x86_64-unknown-linux-gnu";
/// macOS (untested): the official Rust parts for this Mac's processor; Apple's command line tools link.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub const TARGET: &str = "aarch64-apple-darwin";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
pub const TARGET: &str = "x86_64-apple-darwin";
/// llvm-mingw (github.com/mstorsjo/llvm-mingw) supplies the dlltool for raw-dylib imports and the C/C++ compiler
/// (clang, headers, x86_64 sysroot) for crates whose build scripts compile C. Pinned release and the SHA-256 GitHub
/// publishes for `llvm-mingw-<release>-ucrt-x86_64.zip`.
#[cfg(windows)]
pub const LLVM_MINGW: &str = "20261020";
#[cfg(windows)]
pub const LLVM_MINGW_SHA256: &str = "fd5462b7f5d93b2ff981fcd3f9c7e427e47f3203c64ea91c27bcc444eebd74cd";
pub fn root(data: &Path) -> PathBuf {
    data.join("toolchain").join(format!("{VERSION}-{TARGET}"))
}
#[cfg(windows)]
fn llvm_mingw(dir: &Path) -> PathBuf {
    dir.join("llvm-mingw")
}
/// Written by install-toolchain.ps1 once every probe passed. Older markers (no " cc": llvm-mingw `bin/` only, no C
/// compiler) make `install` run again, which reuses the installed Rust and the cached llvm-mingw archive.
#[cfg(windows)]
fn marker() -> String {
    format!("{VERSION} llvm-mingw-{LLVM_MINGW} cc")
}
/// Written by install-toolchain.sh once rustc and cargo ran.
#[cfg(not(windows))]
fn marker() -> String {
    format!("{VERSION} {}", if cfg!(target_os = "macos") { "macos" } else { "linux" })
}
#[cfg(not(windows))]
pub fn ready(data: &Path) -> bool {
    let complete = std::fs::read_to_string(root(data).join("complete")).unwrap_or_default();
    complete.trim() == marker()
        && ["bin/rustc".to_string(), "bin/cargo".into(), format!("lib/rustlib/{TARGET}/lib")].iter().all(|p| root(data).join(p).exists())
}
#[cfg(windows)]
pub fn ready(data: &Path) -> bool {
    let complete = std::fs::read_to_string(root(data).join("complete")).unwrap_or_default();
    complete.trim() == marker()
        && [
            "bin/rustc.exe",
            "bin/cargo.exe",
            "lib/rustlib/x86_64-pc-windows-gnu/lib",
            "lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe",
            "llvm-mingw/bin/x86_64-w64-mingw32-dlltool.exe",
            "llvm-mingw/bin/x86_64-w64-mingw32-clang.exe",
            "llvm-mingw/bin/llvm-ar.exe",
            "llvm-mingw/include/assert.h",
            "llvm-mingw/x86_64-w64-mingw32/lib",
        ]
        .iter()
        .all(|p| root(data).join(p).exists())
}
fn forward(reader: impl std::io::Read, tx: std::sync::mpsc::Sender<String>) {
    use std::io::Read;
    let mut pending = Vec::new();
    for byte in BufReader::new(reader).bytes().map_while(Result::ok) {
        if byte == b'\r' || byte == b'\n' {
            if !pending.is_empty() {
                let _ = tx.send(String::from_utf8_lossy(&pending).into_owned());
                pending.clear();
            }
        } else {
            pending.push(byte);
        }
    }
    if !pending.is_empty() {
        let _ = tx.send(String::from_utf8_lossy(&pending).into_owned());
    }
}
fn run(command: &mut Command, log: &mut dyn FnMut(String)) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let out = tx.clone();
    let stdout = child.stdout.take().unwrap();
    let a = std::thread::spawn(move || forward(stdout, out));
    let b = std::thread::spawn(move || forward(stderr, tx));
    for s in rx {
        log(s);
    }
    let _ = a.join();
    let _ = b.join();
    if child.wait().map_err(|e| e.to_string())?.success() {
        Ok(())
    } else {
        Err("Download or extraction failed. Check internet access and available disk space, then retry. Verified downloads are retained.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
        }
        out
    }
    #[test]
    fn embedded_source_is_complete_and_has_no_game_payload() {
        let data = tempfile::tempdir().unwrap();
        let dir = source(data.path(), &mut |_| {}).unwrap();
        for file in [
            "build_tool/Cargo.toml",
            "native_game/Cargo.lock",
            "native_game/native/Cargo.lock",
            "dictionary/FUNCTION_BOUNDARIES.csv",
            "dictionary/direct_baseline.csv",
            "dictionary/source_files.csv",
            "native_game/native/src/lib.rs",
        ] {
            assert!(dir.join(file).is_file(), "{file}");
        }
        // Only the project's own icons (game window, game exe) may come from assets/, never game assets.
        assert!(dir.join("assets/branding/icon.png").is_file());
        let mut assets: Vec<_> = walk(&dir.join("assets"));
        assets.sort();
        assert_eq!(assets, vec![dir.join("assets/branding/icon.ico"), dir.join("assets/branding/icon.png")]);
        assert!(!dir.join("native_game/target").exists());
        assert_eq!(
            dir,
            source(data.path(), &mut |_| panic!("must reuse extracted source")).unwrap()
        );
    }
    #[cfg(windows)]
    #[test]
    fn portable_toolchain_uses_llvm_mingw_and_lld() {
        let data = tempfile::tempdir().unwrap();
        let dir = root(data.path());
        let t = toolchain(&dir);
        assert_eq!(t.cargo, dir.join("bin/cargo.exe"));
        let flags = t.rustflags.join(" ");
        assert!(flags.contains("llvm-mingw") && flags.contains("dlltool.exe"));
        assert!(flags.contains("rust-lld.exe") && !flags.contains("--target"));
        assert!(t.path.contains(&dir.join("llvm-mingw/bin")));
        assert!(!ready(data.path()));
        for p in [
            "bin/rustc.exe",
            "bin/cargo.exe",
            "lib/rustlib/x86_64-pc-windows-gnu/lib/x",
            "lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe",
            "llvm-mingw/bin/x86_64-w64-mingw32-dlltool.exe",
            "llvm-mingw/bin/x86_64-w64-mingw32-clang.exe",
            "llvm-mingw/bin/llvm-ar.exe",
            "llvm-mingw/include/assert.h",
            "llvm-mingw/x86_64-w64-mingw32/lib/x",
        ] {
            std::fs::create_dir_all(dir.join(p).parent().unwrap()).unwrap();
            std::fs::write(dir.join(p), "").unwrap();
        }
        // An older install (Rust only) is completed again with llvm-mingw.
        std::fs::write(dir.join("complete"), VERSION).unwrap();
        assert!(!ready(data.path()));
        // v0.2.0 installs (llvm-mingw bin/ only, no C compiler) are repaired too.
        std::fs::write(dir.join("complete"), format!("{VERSION} llvm-mingw-{LLVM_MINGW}\r\n")).unwrap();
        assert!(!ready(data.path()));
        std::fs::write(dir.join("complete"), format!("{VERSION} llvm-mingw-{LLVM_MINGW} cc\r\n")).unwrap();
        assert!(ready(data.path()));
        std::fs::remove_file(dir.join("llvm-mingw/include/assert.h")).unwrap();
        assert!(!ready(data.path()));
        let cc: std::collections::HashMap<_, _> = t.env.iter().cloned().collect();
        assert!(cc["CC_x86_64_pc_windows_gnu"].ends_with("llvm-mingw/bin/x86_64-w64-mingw32-clang.exe"));
        assert!(cc["CXX"].ends_with("llvm-mingw/bin/x86_64-w64-mingw32-clang++.exe"));
        assert!(cc["AR"].ends_with("llvm-mingw/bin/llvm-ar.exe"));
        assert_eq!(LLVM_MINGW_SHA256.len(), 64);
    }
    #[test]
    fn progress_splits_carriage_returns_and_newlines() {
        let (tx, rx) = std::sync::mpsc::channel();
        forward(&b"10%\r20%\r\nverified\ncomplete"[..], tx);
        assert_eq!(
            rx.into_iter().collect::<Vec<_>>(),
            ["10%", "20%", "verified", "complete"]
        );
    }
}
pub fn source(data: &Path, log: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/source.tar.gz"));
    let id = mkds_builder::rom::hex(&Sha256::digest(bytes));
    let dir = data.join("src").join(&id[..16]);
    if dir.join("complete").is_file() {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let archive = dir.join("source.tar.gz");
    std::fs::write(&archive, bytes).map_err(|e| e.to_string())?;
    log("Preparing embedded project source (no game code or ROM included).".into());
    run(
        Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&dir),
        log,
    )?;
    std::fs::write(dir.join("complete"), id).map_err(|e| e.to_string())?;
    Ok(dir)
}
/// `precompiled`: a precompiled runtime is ready, so the build needs no C compiler or system packages (links with
/// Rust's own lld), and the script does not ask for them (Steam Deck).
#[cfg(not(windows))]
pub fn install(data: &Path, precompiled: bool, log: &mut dyn FnMut(String)) -> Result<Toolchain, String> {
    let dir = root(data);
    if !ready(data) {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let script = dir.join("install.sh");
        std::fs::write(&script, include_str!("../install-toolchain.sh")).map_err(|e| e.to_string())?;
        let mut c = Command::new("sh");
        c.arg(script).arg(&dir).arg(VERSION).arg(TARGET);
        if precompiled {
            c.env("MKDS_PRECOMPILED_RUNTIME", "1");
        }
        run(&mut c, log).map_err(|_| {
            "Toolchain setup stopped. The activity log says why: missing system packages are listed with the \
             command that installs them; downloads resume on retry."
                .to_string()
        })?;
    }
    drop_downloads(&dir);
    Ok(toolchain(&dir))
}
/// The system's `cc` links (Rust's default on Linux); only rustc and cargo come from the data folder.
#[cfg(not(windows))]
fn toolchain(dir: &Path) -> Toolchain {
    Toolchain {
        cargo: dir.join("bin/cargo"),
        rustc: dir.join("bin/rustc"),
        rustflags: Vec::new(),
        path: vec![dir.join("bin")],
        env: Vec::new(),
    }
}
#[cfg(windows)]
pub fn install(data: &Path, _precompiled: bool, log: &mut dyn FnMut(String)) -> Result<Toolchain, String> {
    let dir = root(data);
    if !ready(data) {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let script = dir.join("install.ps1");
        std::fs::write(&script, include_str!("../install-toolchain.ps1"))
            .map_err(|e| e.to_string())?;
        run(
            windows_powershell()
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(script)
                .arg("-Destination")
                .arg(&dir)
                .arg("-Version")
                .arg(VERSION)
                .arg("-LlvmMingw")
                .arg(LLVM_MINGW)
                .arg("-LlvmMingwSha256")
                .arg(LLVM_MINGW_SHA256),
            log,
        )?;
    }
    drop_downloads(&dir);
    Ok(toolchain(&dir))
}
/// The verified installer archives (about 120 MB on Linux, 320 MB on Windows) are only needed while installing: once
/// the toolchain checks out they are removed. A later repair downloads them again.
fn drop_downloads(dir: &Path) {
    if ready_at(dir) {
        let _ = std::fs::remove_dir_all(dir.join("downloads"));
    }
}
/// [`ready`] for a toolchain folder.
fn ready_at(dir: &Path) -> bool {
    dir.parent().and_then(Path::parent).is_some_and(|data| root(data) == dir && ready(data))
}
/// GNU build: llvm-mingw's dlltool, rust-lld as the linker (GNU ld mislinks raw-dylib imports and the game
/// crashes at start-up), no `--target`; see `Toolchain::portable_gnu`.
#[cfg(windows)]
fn toolchain(dir: &Path) -> Toolchain {
    Toolchain::portable_gnu(dir, &llvm_mingw(dir))
}


/// The generator that came with this launcher (release builds), unpacked once per embedded source next to the build
/// cache; `None` when the launcher carries none (development builds), and the builder compiles it.
pub fn generator(data: &Path, source: &Path) -> Option<PathBuf> {
    let bytes: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mkds_gen.bin"));
    if bytes.is_empty() {
        return None;
    }
    let id = source.file_name()?;
    let exe = data.join("cache/generator").join(id).join(if cfg!(windows) { "mkds_gen.exe" } else { "mkds_gen" });
    if std::fs::metadata(&exe).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
        std::fs::create_dir_all(exe.parent()?).ok()?;
        let part = exe.with_extension("part");
        std::fs::write(&part, bytes).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).ok()?;
        }
        std::fs::rename(&part, &exe).ok()?;
    }
    Some(exe)
}

/// The per-user data folder older launchers used (and non-portable installs still use).
pub fn legacy_dir() -> Option<PathBuf> {
    // Linux: the XDG data folder (~/.local/share/MKDSrust) when the launcher's own folder is not writable.
    let base = if cfg!(windows) { std::env::var_os("APPDATA").map(PathBuf::from) } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.map(|b| b.join("MKDSrust"))
}

/// Where the remembered game folder `output` belongs now, if it changed: the default game of a pre-0.9 install
/// (`games/MKDSrust`) moves to `Game/` (and an emptied `games/` goes); a folder that no longer exists (the install
/// was moved) is looked for in this install.
fn relocate_game(install: &Path, output: &Path) -> Option<PathBuf> {
    let game = install.join(mkds_builder::paths::GAME);
    let old_default = install.join("games").join("MKDSrust");
    if output == old_default && output.is_dir() && !game.exists() && std::fs::rename(output, &game).is_ok() {
        let _ = std::fs::remove_dir(install.join("games")); // only when empty
        return Some(game);
    }
    if output.is_absolute() && !output.exists() {
        let name = output.file_name().unwrap_or_default();
        return Some(if game.is_dir() { game } else { install.join("games").join(name) });
    }
    None
}

#[cfg(test)]
#[test]
fn old_default_game_moves_to_game_folder() {
    let t = tempfile::tempdir().unwrap();
    let old = t.path().join("games").join("MKDSrust");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("manifest.json"), "{}").unwrap();
    assert_eq!(relocate_game(t.path(), &old), Some(t.path().join("Game")));
    assert!(t.path().join("Game/manifest.json").is_file() && !t.path().join("games").exists());
    assert_eq!(relocate_game(t.path(), &t.path().join("Game")), None, "already in place");
    let moved_away = t.path().join("old install").join("games").join("MKDSrust"); // absolute, no longer there
    assert_eq!(relocate_game(t.path(), &moved_away), Some(t.path().join("Game")));
}

/// Select storage before any cached shared path is read. A new portable install starts with an empty data folder:
/// data in the per-user folder is never copied or changed (saves come in through Home > Saves > Import save).
pub fn initialize() {
    let Some(exe) = std::env::current_exe().ok() else { return };
    let legacy = legacy_dir().unwrap_or_else(|| PathBuf::from(".").join("MKDSrust"));
    let disabled = std::env::var_os("MKDSRUST_NOT_PORTABLE").is_some()
        || legacy.join("MKDSRUST_NOT_PORTABLE").exists();
    let (data, portable) = mkds_builder::paths::select(&exe, &legacy, disabled);
    if portable {
        let prefs = data.join("launcher.json");
        if let Ok(bytes) = std::fs::read(&prefs) {
            if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(moved) = value["output"].as_str().and_then(|o| relocate_game(data.parent().unwrap_or(&data), Path::new(o))) {
                    value["output"] = serde_json::Value::String(moved.to_string_lossy().into_owned());
                    if let Ok(bytes) = serde_json::to_vec_pretty(&value) { let _ = std::fs::write(&prefs, bytes); }
                }
            }
        }
    }
    // Initialization runs before worker threads or egui start.
    unsafe {
        std::env::set_var("MKDS_DATA_DIR", &data);
        if portable {
            std::env::set_var("MKDS_PORTABLE", "1");
            std::env::set_var("CARGO_HOME", data.join("cache/cargo"));
            let temp = data.join("cache/tmp");
            if std::fs::create_dir_all(&temp).is_ok() {
                std::env::set_var("TEMP", &temp);
                std::env::set_var("TMP", &temp);
                std::env::set_var("TMPDIR", &temp);
            }
        }
        else { std::env::remove_var("MKDS_PORTABLE"); }
    }
}

/// Windows PowerShell (5.1), without an inherited `PSModulePath`. Started from PowerShell 7 (or a program it started),
/// it inherits 7's module folders, cannot load its own `Microsoft.PowerShell.Utility`, and then lacks `Get-FileHash`
/// and `Invoke-WebRequest`: the toolchain setup failed at once. Without the variable it uses its own folders.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_powershell() -> Command {
    let mut c = Command::new("powershell.exe");
    c.env_remove("PSModulePath");
    c
}
