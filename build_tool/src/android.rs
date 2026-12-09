//! `mkds_builder android <GAME>`: turns a built game folder (its `source/` and `assets/`) into an Android APK for
//! your own phone or tablet. The generated code is compiled for arm64 with the Android NDK as `libmain.so`, a
//! NativeActivity (no Java code) starts it, and the APK carries the ripped assets, which the game copies to its
//! private storage on the first start. Everything stays on your machine: the APK holds code and data from your
//! ROM, so it is for your own devices only.
//!
//! Needs only the Android NDK (its clang links the game and builds Luau's C++): the APK is written and signed in
//! Rust (`apk`), so neither the SDK's build-tools nor Java are needed. adb (platform-tools) is optional, for
//! installing over USB.
use crate::build;

mod apk;
pub mod ndk;
pub mod share;
use mkds_builder::rom::{self, BuildError, err};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The processor the APK is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    /// arm64: every current Android phone and tablet (the default).
    Arm64,
    /// x86_64: the Android emulator on a PC, and some Chromebooks (testing).
    X86_64,
}

impl Abi {
    pub fn parse(name: &str) -> Option<Abi> {
        match name.to_ascii_lowercase().as_str() {
            "arm64" | "arm64-v8a" | "aarch64" => Some(Abi::Arm64),
            "x86_64" | "x64" => Some(Abi::X86_64),
            _ => None,
        }
    }
    /// The Rust and NDK target.
    fn target(self) -> &'static str {
        match self { Abi::Arm64 => "aarch64-linux-android", Abi::X86_64 => "x86_64-linux-android" }
    }
    /// The APK's `lib/<abi>/` folder.
    fn apk_dir(self) -> &'static str {
        match self { Abi::Arm64 => "arm64-v8a", Abi::X86_64 => "x86_64" }
    }
}
/// Android 8.0: AAudio (sound) and Vulkan are there on every device from this version.
const MIN_SDK: u32 = 26;
const TARGET_SDK: u32 = 35;
const PACKAGE: &str = "com.mkdsrust.game";

pub struct AndroidOptions {
    /// The built game folder (manifest.json, assets/, source/).
    pub game: PathBuf,
    /// The APK to write.
    pub out: PathBuf,
    /// The MKDSrust checkout whose runtime the game is compiled against.
    pub source: PathBuf,
    pub jobs: Option<usize>,
    pub offline: bool,
    /// Install it on the connected device afterwards (`adb install`).
    pub install: bool,
    pub abi: Abi,
    /// The launcher's portable Rust (its host toolchain; Rust's Android standard library is downloaded into it).
    /// `None`: the Rust on PATH (rustup adds the Android target).
    pub toolchain: Option<build::Toolchain>,
    /// The NDK to use (the launcher downloads one); `None`: find it (ANDROID_NDK_HOME, the Android SDK's `ndk/`).
    pub ndk: Option<PathBuf>,
    /// The player agreed to the Android SDK License: download the NDK ([`ndk::install`]) when none is found.
    pub download_ndk: bool,
}

/// The Android tools this needs, found in the usual places.
struct Tools {
    target: &'static str,
    ndk_bin: PathBuf,
    ndk_sysroot_lib: PathBuf,
    /// adb, when the Android SDK's platform-tools (or one on PATH) is there: only `--install` needs it.
    adb: Option<PathBuf>,
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// A `.cmd`/`.bat` wrapper on Windows, the plain script elsewhere.
fn script(name: &str, windows_ext: &str) -> String {
    if cfg!(windows) { format!("{name}.{windows_ext}") } else { name.to_string() }
}

/// The highest-versioned subfolder of `dir` (version folders such as `36.1.0` or `android-35`).
fn newest(dir: &Path, keep: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| keep(p)).collect();
    let key = |p: &PathBuf| -> Vec<u64> {
        p.file_name().unwrap_or_default().to_string_lossy().split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
    };
    found.sort_by_key(key);
    found.pop()
}

/// The Android SDK folder, when Android Studio (or the command-line tools) installed one.
fn android_sdk() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    [
        env("ANDROID_HOME"),
        env("ANDROID_SDK_ROOT"),
        env("LOCALAPPDATA").map(|d| d.join("Android/Sdk")),
        Some(home.join("Android/Sdk")),
        Some(home.join("Library/Android/sdk")),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.is_dir())
}

/// adb, from the Android SDK's platform-tools or PATH, when installed (only installing over USB needs it).
pub fn adb() -> Option<PathBuf> {
    android_sdk()
        .map(|s| s.join("platform-tools").join(exe("adb")))
        .into_iter()
        .chain(std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).map(|d| d.join(exe("adb"))).collect::<Vec<_>>()))
        .find(|p| p.is_file())
}

/// The serials of phones connected over USB that allow debugging (`adb devices`; emulators left out).
pub fn usb_devices(adb: &Path) -> Vec<String> {
    let Ok(out) = Command::new(adb).arg("devices").output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let (serial, state) = (parts.next()?, parts.next()?);
            (state == "device" && !serial.starts_with("emulator-")).then(|| serial.to_string())
        })
        .collect()
}

/// Installs (or updates) the APK on one device with adb.
pub fn adb_install(adb: &Path, serial: &str, apk: &Path, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    let mut cmd = Command::new(adb);
    cmd.args(["-s", serial, "install", "-r"]).arg(apk);
    run(cmd, "adb install", log)
}

/// Whether an NDK is there already (`ndk`, the downloaded one, ANDROID_NDK_HOME or the Android SDK's).
pub fn ndk_present(ndk: Option<&Path>) -> bool {
    Tools::find(Abi::Arm64, ndk.map(Path::to_path_buf).or_else(ndk::installed).as_deref()).is_ok()
}

impl Tools {
    fn find(abi: Abi, ndk: Option<&Path>) -> Result<Tools, BuildError> {
        let target = abi.target();
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let sdk = android_sdk();
        let ndk = ndk
            .map(Path::to_path_buf)
            .or_else(|| env("ANDROID_NDK_HOME"))
            .or_else(|| env("ANDROID_NDK_ROOT"))
            .or_else(|| sdk.as_ref().and_then(|s| newest(&s.join("ndk"), |p| p.join("toolchains").is_dir())))
            .ok_or_else(|| BuildError(
                "No Android NDK found. The launcher downloads it for you (Make Android APK); from the command line, \
                 add --accept-android-sdk-license to download it from Google, or pass --ndk <folder>."
                    .into(),
            ))?;
        let host = if cfg!(windows) { "windows-x86_64" } else if cfg!(target_os = "macos") { "darwin-x86_64" } else { "linux-x86_64" };
        let prebuilt = ndk.join("toolchains/llvm/prebuilt").join(host);
        if !prebuilt.join("bin").is_dir() {
            return err(format!("{} is not an Android NDK for this computer (no toolchains/llvm/prebuilt/{host}).", ndk.display()));
        }
        let adb = adb();
        Ok(Tools { ndk_bin: prebuilt.join("bin"), target, ndk_sysroot_lib: prebuilt.join("sysroot/usr/lib").join(target), adb })
    }

    fn clang(&self, cpp: bool) -> PathBuf {
        self.ndk_bin.join(script(&format!("{}{MIN_SDK}-clang{}", self.target, if cpp { "++" } else { "" }), "cmd"))
    }

    /// Cargo for Android: the NDK's clang links, and builds the C/C++ parts (Luau).
    fn cargo_env(&self, cmd: &mut Command) {
        let t = self.target.replace('-', "_");
        cmd.env(format!("CARGO_TARGET_{}_LINKER", t.to_ascii_uppercase()), self.clang(false))
            .env(format!("CC_{t}"), self.clang(false))
            .env(format!("CXX_{t}"), self.clang(true))
            .env(format!("AR_{t}"), self.ndk_bin.join(exe("llvm-ar")));
    }
}

fn run(mut cmd: Command, what: &str, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().map_err(|e| BuildError(format!("Cannot run {what}: {e}")))?;
    for l in String::from_utf8_lossy(&out.stdout).lines().chain(String::from_utf8_lossy(&out.stderr).lines()) {
        log(l.to_string());
    }
    if !out.status.success() {
        return err(format!("{what} failed (the lines above say why)."));
    }
    Ok(())
}

/// Rust's Android standard library for `target`, added when it is missing: with rustup when this Rust has it,
/// otherwise (the launcher's portable Rust) downloaded from static.rust-lang.org for the exact rustc version and
/// checked against its published SHA-256.
fn ensure_rust_target(rustc: &Path, target: &str, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    let sysroot = Command::new(rustc).args(["--print", "sysroot"]).output().ok()
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|s| !s.as_os_str().is_empty())
        .ok_or_else(|| BuildError(format!("Cannot run {}", rustc.display())))?;
    if sysroot.join("lib/rustlib").join(target).join("lib").is_dir() {
        return Ok(());
    }
    let rustup = rustc.with_file_name(exe("rustup"));
    if rustup.is_file() {
        log(format!("Adding Rust's {target} standard library (once)."));
        let mut cmd = Command::new(rustup);
        cmd.args(["target", "add", target]);
        return run(cmd, "rustup target add", log);
    }
    let version = Command::new(rustc).arg("-V").output().ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().nth(1).map(str::to_string))
        .ok_or_else(|| BuildError("Cannot read the Rust version".into()))?;
    let name = format!("rust-std-{version}-{target}");
    // .tar.gz, not .tar.xz: the tar.exe of some Windows 10 versions cannot read xz (issue #5)
    let url = format!("https://static.rust-lang.org/dist/{name}.tar.gz");
    log(format!("Downloading Rust {version}'s {target} standard library (once): {url}"));
    let downloads = sysroot.join("downloads");
    std::fs::create_dir_all(&downloads)?;
    let archive = downloads.join(format!("{name}.tar.gz"));
    let curl = system_tool("curl");
    let fetch = |url: &str, out: &Path| -> Result<(), BuildError> {
        let st = Command::new(&curl).args(["--fail", "--location", "--retry", "3", "--silent", "--show-error", "--output"]).arg(out).arg(url).status()
            .map_err(|e| BuildError(format!("Cannot run curl: {e}")))?;
        if st.success() { Ok(()) } else { err(format!("Download failed: {url}. Check the internet connection and try again.")) }
    };
    let sum_file = downloads.join(format!("{name}.tar.gz.sha256"));
    fetch(&format!("{url}.sha256"), &sum_file)?;
    let expected = std::fs::read_to_string(&sum_file)?.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    fetch(&url, &archive)?;
    let actual = mkds_builder::rom::hex(&<sha2::Sha256 as sha2::Digest>::digest(&std::fs::read(&archive)?));
    if expected.len() != 64 || actual != expected {
        let _ = std::fs::remove_file(&archive);
        return err(format!("{name}.tar.gz does not match its published SHA-256; try again."));
    }
    // The archive holds <name>/rust-std-<target>/lib/rustlib/<target>/…: that `lib` goes into the sysroot.
    let tar = system_tool("tar");
    let mut cmd = Command::new(tar);
    cmd.arg("-xf").arg(&archive).arg("-C").arg(&sysroot).args(["--strip-components", "2"])
        .arg(format!("{name}/rust-std-{target}/lib"));
    run(cmd, "tar", log)?;
    let _ = std::fs::remove_file(&archive);
    if !sysroot.join("lib/rustlib").join(target).join("lib").is_dir() {
        return err(format!("{name} did not unpack into {}", sysroot.display()));
    }
    Ok(())
}

/// A TOML basic string (for `cargo --config`).
fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// curl and tar: Windows 10 and later ship both in System32 (used by full path, so no other copy on PATH is
/// picked up); elsewhere the system's own.
fn system_tool(name: &str) -> PathBuf {
    match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => PathBuf::from(root).join("System32").join(format!("{name}.exe")),
        _ => PathBuf::from(name),
    }
}

/// The Android entry added to the game crate: does what the desktop `main` does before running (timing switches),
/// copies the assets out of the APK, then runs the game. `main_rs` is the generated `game/src/main.rs`.
fn android_entry(main_rs: &str) -> Result<String, BuildError> {
    let body = main_rs.find("fn main() {\n").map(|i| &main_rs[i + "fn main() {\n".len()..]);
    let setup = body.and_then(|b| b.find("    if let Err(e) = run()").map(|end| &b[..end]))
        .ok_or_else(|| BuildError("Unexpected game/src/main.rs (no `fn main`); rebuild the game with this checkout first.".into()))?;
    Ok(format!(
        "//! Android entry, written by `mkds_builder android`: the NativeActivity calls `android_main`.\n\
         #[path = \"main.rs\"]\n#[allow(dead_code)]\nmod desktop;\n\n\
         #[unsafe(no_mangle)]\nfn android_main(app: mkds_native::android::AndroidApp) {{\n{setup}\
         \x20   let assets = match mkds_native::android::start(app, desktop::ASSETS_SHA256) {{\n\
         \x20       Ok(a) => a,\n\
         \x20       Err(e) => {{ eprintln!(\"{{e}}\"); mkds_native::android::finish(1) }}\n\
         \x20   }};\n\
         \x20   let result = desktop::run_args(vec![\"--assets\".into(), assets.to_string_lossy().into_owned()]);\n\
         \x20   if let Err(e) = &result {{\n\
         \x20       eprintln!(\"{{e}}\");\n\
         \x20   }}\n\
         \x20   mkds_native::android::finish(i32::from(result.is_err()))\n}}\n"
    ))
}

/// Games built before Android support read their arguments only from the command line: give them `run_args`.
fn android_ready_main(main_rs: &str) -> Result<String, BuildError> {
    if main_rs.contains("pub fn run_args(") {
        return Ok(main_rs.to_string());
    }
    let old = "fn run() -> Result<(), String> {\n    let (mut assets, mut arm7_interpreted, mut rest) = (None, false, Vec::new());\n    let mut args = std::env::args().skip(1);";
    if !main_rs.contains(old) {
        return err("Unexpected game/src/main.rs; rebuild the game with this checkout first.");
    }
    Ok(main_rs
        .replacen("const ASSETS_SHA256", "pub const ASSETS_SHA256", usize::from(!main_rs.contains("pub const ASSETS_SHA256")))
        .replacen(old, "fn run() -> Result<(), String> {\n    run_args(std::env::args().skip(1).collect())\n}\n\npub fn run_args(args: Vec<String>) -> Result<(), String> {\n    let (mut assets, mut arm7_interpreted, mut rest) = (None, false, Vec::new());\n    let mut args = args.into_iter();", 1))
}

/// Points a generated crate's manifest at this checkout's runtime instead of the copy vendored into
/// `source/runtime/` (that copy may predate Android support). Paths are absolute: the workspace lives in the cache.
fn use_checkout_runtime(toml: &str, root: &str) -> String {
    let mut new = toml.to_string();
    for (vendored, crate_dir) in [
        ("../runtime/1_build_tool", "build_tool"),
        ("../runtime/2_native_game", "native_game"),
        ("../runtime/build_tool", "build_tool"),
        ("../runtime/native_game", "native_game"),
    ] {
        new = new.replace(&format!("\"{vendored}"), &format!("\"{root}/{crate_dir}"));
    }
    new
}

/// The game crate also builds as `libmain.so` (the NativeActivity loads it), entered at `android_main`.
fn with_android_lib(toml: &str) -> String {
    if toml.contains("[lib]") {
        return toml.to_string();
    }
    let lib = "
[lib]
name = \"main\"
path = \"src/android_main.rs\"
crate-type = [\"cdylib\"]
";
    match toml.find("
[dependencies]") {
        Some(i) => format!("{}{lib}{}", &toml[..i], &toml[i..]),
        None => toml.to_string() + lib,
    }
}

/// Makes `dst` hold `src`'s files as `edit` changes them, plus `extra` files, writing only files whose final bytes
/// differ (so Cargo rebuilds only what really changed). `target/` is left alone. Returns (written, unchanged, removed).
fn mirror(src: &Path, dst: &Path, edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>, extra: &[(&str, &[u8])]) -> Result<(usize, usize, usize), BuildError> {
    fn put(path: &Path, bytes: &[u8], n: &mut (usize, usize, usize)) -> std::io::Result<()> {
        if std::fs::read(path).ok().as_deref() == Some(bytes) {
            n.1 += 1;
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)?;
        n.0 += 1;
        Ok(())
    }
    fn walk(src: &Path, dst: &Path, rel: &str, edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>, extra: &[(&str, &[u8])], n: &mut (usize, usize, usize)) -> std::io::Result<()> {
        std::fs::create_dir_all(dst)?;
        let mut keep = std::collections::HashSet::new();
        for e in std::fs::read_dir(src)? {
            let e = e?;
            let name = e.file_name();
            if rel.is_empty() && name == "target" {
                continue;
            }
            keep.insert(name.clone());
            let r = format!("{rel}{}", name.to_string_lossy());
            let d = dst.join(&name);
            if e.file_type()?.is_dir() {
                if d.is_file() { std::fs::remove_file(&d)?; }
                walk(&e.path(), &d, &format!("{r}/"), edit, extra, n)?;
            } else {
                if d.is_dir() { std::fs::remove_dir_all(&d)?; }
                put(&d, &edit(&r, std::fs::read(e.path())?), n)?;
            }
        }
        for (x, _) in extra {
            if let Some(name) = x.strip_prefix(rel).filter(|x| !x.contains('/')) {
                keep.insert(name.into());
            }
        }
        for e in std::fs::read_dir(dst)? {
            let e = e?;
            if keep.contains(&e.file_name()) || (rel.is_empty() && e.file_name() == "target") {
                continue;
            }
            if e.file_type()?.is_dir() { std::fs::remove_dir_all(e.path())?; } else { std::fs::remove_file(e.path())?; }
            n.2 += 1;
        }
        Ok(())
    }
    let mut n = (0, 0, 0);
    walk(src, dst, "", edit, extra, &mut n)?;
    for (rel, bytes) in extra {
        put(&dst.join(rel), bytes, &mut n)?;
    }
    Ok(n)
}

/// Whether the ELF file `so` names `lib` as a needed shared library (the dynamic section's strings are enough).
fn needs(so: &[u8], lib: &str) -> bool {
    so.windows(lib.len() + 1).any(|w| &w[..lib.len()] == lib.as_bytes() && w[lib.len()] == 0)
}

/// Where your APK signing key is kept: with your settings, so every APK you make installs over the last one.
fn key_path() -> PathBuf {
    mkds_builder::controls::default_path()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir)
        .join("android")
        .join("mkdsrust-signing-key.txt")
}

pub fn package(opts: &AndroidOptions, log: &mut dyn FnMut(String)) -> Result<PathBuf, BuildError> {
    let game = &opts.game;
    let manifest: Value = serde_json::from_slice(&std::fs::read(game.join("manifest.json")).map_err(|e| {
        BuildError(format!("{} is not a built game folder (no manifest.json: {e}).", game.display()))
    })?)
    .map_err(|e| BuildError(format!("Unreadable manifest.json: {e}")))?;
    let source = game.join(manifest["generated_source"].as_str().unwrap_or("source"));
    if !source.join("game/src/main.rs").is_file() {
        return err("This game folder has no generated source (source/). Rebuild it with the source kept (the default), then try again.");
    }
    let assets = game.join("assets");
    let assets_sha = manifest["assets"]["assets_sha256"].as_str()
        .ok_or_else(|| BuildError("manifest.json lacks assets.assets_sha256".into()))?;
    if !assets.join("manifest.json").is_file() {
        return err("This game folder has no assets/ folder.");
    }

    log("[1/4] Finding the Android tools.".into());
    let ndk = opts.ndk.clone().or_else(ndk::installed);
    let tools = match Tools::find(opts.abi, ndk.as_deref()) {
        Err(_) if opts.ndk.is_none() && opts.download_ndk => Tools::find(opts.abi, Some(&ndk::install(log)?))?,
        found => found?,
    };
    log(format!("NDK: {}", tools.ndk_bin.display()));
    let cargo = match &opts.toolchain { Some(t) => t.cargo.clone(), None => build::cargo_path()? };
    let rustc = match &opts.toolchain { Some(t) => t.rustc.clone(), None => cargo.with_file_name(exe("rustc")) };
    ensure_rust_target(&rustc, tools.target, log)?;

    log("[2/4] Preparing the Android workspace.".into());
    let work = build::default_cache_dir().join("android").join(&assets_sha[..16]);
    let ws = work.join("source");
    let root = opts.source.canonicalize().unwrap_or_else(|_| opts.source.clone());
    let root = root.to_string_lossy().replace('\\', "/").trim_start_matches("//?/").to_string();
    let main_rs = android_ready_main(&std::fs::read_to_string(source.join("game/src/main.rs"))?)?;
    let entry = android_entry(&main_rs)?;
    let edit = |rel: &str, bytes: Vec<u8>| -> Vec<u8> {
        match rel {
            "game/src/main.rs" => main_rs.clone().into_bytes(),
            "game/Cargo.toml" => with_android_lib(&use_checkout_runtime(&String::from_utf8_lossy(&bytes), &root)).into_bytes(),
            r if r.ends_with("/Cargo.toml") => use_checkout_runtime(&String::from_utf8_lossy(&bytes), &root).into_bytes(),
            _ => bytes,
        }
    };
    let (written, unchanged, removed) = mirror(&source, &ws, &edit, &[("game/src/android_main.rs", entry.as_bytes())])?;
    log(format!("Workspace {}: {written} files changed, {unchanged} unchanged, {removed} removed.", ws.display()));

    log(format!("[3/4] Compiling the game for Android ({}; the first time takes as long as a PC build).", opts.abi.apk_dir()));
    let target_dir = work.join("target");
    let mut cmd = Command::new(&cargo);
    cmd.args(["build", "--release", "--lib", "-p", "game", "--target", tools.target, "-j"])
        .arg(opts.jobs.unwrap_or_else(build::default_jobs).max(1).to_string())
        .arg("--manifest-path").arg(ws.join("Cargo.toml"))
        .arg("--target-dir").arg(&target_dir)
        // Symbols only cost space on the phone; `android_main` stays exported.
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .current_dir(&work);
    if opts.offline {
        cmd.arg("--offline");
    }
    if let Some(t) = &opts.toolchain {
        t.configure(&mut cmd);
        // With `--target`, Cargo gives the toolchain's flags (rust-lld, llvm-mingw's dlltool, self-contained CRT)
        // only to the Android code, while build scripts and proc-macros run on Windows and need them too. Cargo's
        // `[host]` table passes them there; it is still marked unstable, so it is unlocked for this pinned
        // toolchain only (RUSTC_BOOTSTRAP: same compiler, the unstable switch just becomes usable).
        if !t.rustflags.is_empty() {
            let list = t.rustflags.iter().map(|f| toml_string(f)).collect::<Vec<_>>().join(", ");
            cmd.env("RUSTC_BOOTSTRAP", "1")
                .args(["-Zhost-config", "-Ztarget-applies-to-host", "--config", "target-applies-to-host=false", "--config"])
                .arg(format!("host.rustflags=[{list}]"));
        }
        // Its C++ library setting is for Windows (static libc++); Android uses the NDK's shared one.
        cmd.env(format!("CXXSTDLIB_{}", tools.target.replace('-', "_")), "c++_shared");
    }
    tools.cargo_env(&mut cmd);
    build::run_cargo_output(cmd, log, true)?;
    let so = target_dir.join(tools.target).join("release/libmain.so");
    if !so.is_file() {
        return err(format!("Cargo did not produce {}", so.display()));
    }
    let mut libs = vec![("libmain.so".to_string(), so.clone())];
    if needs(&std::fs::read(&so)?, "libc++_shared.so") {
        libs.push(("libc++_shared.so".into(), tools.ndk_sysroot_lib.join("libc++_shared.so")));
    }

    log("[4/4] Packaging the APK.".into());
    let apk_dir = work.join("apk");
    std::fs::create_dir_all(&apk_dir)?;
    let version_code = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_secs() / 60) as u32;
    let manifest = apk::encode_xml(&apk::manifest(&apk::ManifestInfo {
        package: PACKAGE,
        version_code,
        version_name: env!("CARGO_PKG_VERSION"),
        label: "Mario Kart DS",
        min_sdk: MIN_SDK,
        target_sdk: TARGET_SDK,
    }));
    // The assets go in as `assets/assets/<path>`, listed in `assets/files.txt` (Android cannot list asset folders
    // reliably).
    let mut files = Vec::new();
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let name = format!("{rel}{}", e.file_name().to_string_lossy());
            if e.file_type()?.is_dir() { walk(&e.path(), &format!("{name}/"), out)?; } else { out.push(name); }
        }
        Ok(())
    }
    walk(&assets, "", &mut files)?;
    files.sort();
    let mut entries: Vec<apk::Entry> = libs
        .iter()
        .map(|(name, path)| apk::Entry { name: format!("lib/{}/{name}", opts.abi.apk_dir()), source: apk::Source::File(path.clone()), stored: false })
        .collect();
    entries.push(apk::Entry { name: "assets/files.txt".into(), source: apk::Source::Bytes((files.join("\n") + "\n").into_bytes()), stored: false });
    entries.extend(files.iter().map(|f| apk::Entry { name: format!("assets/assets/{f}"), source: apk::Source::File(assets.join(f)), stored: false }));
    let unsigned = apk_dir.join("unsigned.apk");
    // The MKDSrust icon (the project's own branding, not game data).
    apk::write_unsigned(&unsigned, &manifest, include_bytes!("../../assets/branding/icon.png"), entries).map_err(BuildError)?;
    let key = apk::Key::load_or_create(&key_path(), log).map_err(BuildError)?;
    let signed = apk::sign_v2(&std::fs::read(&unsigned)?, &key).map_err(BuildError)?;
    let _ = std::fs::remove_file(&unsigned);
    if let Some(dir) = opts.out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&opts.out, signed)?;
    let size = std::fs::metadata(&opts.out).map_or(0, |m| m.len());
    log(format!("APK: {} ({} MB). It holds code and data from your ROM: install it on your own devices only.", opts.out.display(), size / 1_000_000));
    if opts.install {
        let adb = tools.adb.as_ref().ok_or_else(|| BuildError(
            "--install needs adb (Android SDK platform-tools). Without it, copy the APK to the device and open it.".into(),
        ))?;
        let mut cmd = Command::new(adb);
        cmd.args(["install", "-r"]).arg(&opts.out);
        run(cmd, "adb install", log)?;
        log("Installed. Start \"Mario Kart DS\" on the device.".into());
    }
    Ok(opts.out.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_MAIN: &str = "const ASSETS_SHA256: &str = \"ab\";\n\nfn run() -> Result<(), String> {\n    let (mut assets, mut arm7_interpreted, mut rest) = (None, false, Vec::new());\n    let mut args = std::env::args().skip(1);\n    Ok(())\n}\n\nfn main() {\n    // Block 5.4\n    unsafe { std::env::set_var(\"MKDS_TIMING\", \"native\") };\n    if let Err(e) = run() {\n        std::process::exit(1);\n    }\n}\n";

    #[test]
    fn toml_strings_keep_windows_paths() {
        assert_eq!(super::toml_string(r#"-Clinker=C:\a b\"x".exe"#), r#""-Clinker=C:\\a b\\\"x\".exe""#);
    }

    #[test]
    fn older_games_get_run_args_and_the_entry_repeats_main_setup() {
        let main = android_ready_main(OLD_MAIN).unwrap();
        assert!(main.contains("pub const ASSETS_SHA256") && main.contains("pub fn run_args(args: Vec<String>)"));
        assert!(main.contains("let mut args = args.into_iter();") && !main.contains("let mut args = std::env::args()"));
        assert_eq!(android_ready_main(&main).unwrap(), main, "already Android-ready");
        let entry = android_entry(&main).unwrap();
        assert!(entry.contains("fn android_main(app: mkds_native::android::AndroidApp)"));
        assert!(entry.contains("set_var(\"MKDS_TIMING\", \"native\")"), "{entry}");
        assert!(entry.contains("desktop::run_args(vec![\"--assets\".into()"));
        assert!(android_ready_main("fn main() {}").is_err());
    }

    #[test]
    fn the_current_game_template_is_android_ready() {
        let main = crate::build::game_main_template();
        assert!(main.contains("pub fn run_args(") && main.contains("pub const ASSETS_SHA256"));
        assert!(android_entry(&main).is_ok());
    }

    #[test]
    fn mirror_edits_and_rewrites_only_what_changed() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(src.path().join("game/src")).unwrap();
        std::fs::write(src.path().join("game/Cargo.toml"), "[package]

[dependencies]
x = { path = \"../runtime/native_game\" }
").unwrap();
        std::fs::write(src.path().join("game/src/main.rs"), "fn main() {}").unwrap();
        std::fs::create_dir_all(dst.path().join("stale")).unwrap();
        std::fs::create_dir_all(dst.path().join("target")).unwrap();
        let edit = |rel: &str, b: Vec<u8>| if rel == "game/Cargo.toml" { with_android_lib(&use_checkout_runtime(&String::from_utf8_lossy(&b), "C:/mk")).into_bytes() } else { b };
        let extra: &[(&str, &[u8])] = &[("game/src/android_main.rs", b"entry")];
        assert_eq!(mirror(src.path(), dst.path(), &edit, extra).unwrap(), (3, 0, 1));
        let toml = std::fs::read_to_string(dst.path().join("game/Cargo.toml")).unwrap();
        assert!(toml.contains("\"C:/mk/native_game\"") && toml.find("[lib]").unwrap() < toml.find("[dependencies]").unwrap(), "{toml}");
        assert!(dst.path().join("target").is_dir(), "target is kept");
        assert_eq!(mirror(src.path(), dst.path(), &edit, extra).unwrap(), (0, 3, 0), "a second run writes nothing");
    }

    #[test]
    fn needed_libraries_are_found_by_name() {
        assert!(needs(b"\0libc.so\0libc++_shared.so\0", "libc++_shared.so"));
        assert!(!needs(b"\0libc++_shared.so.1", "libc++_shared.so"));
    }

    #[test]
    fn versions_sort_numerically() {
        let dir = tempfile::tempdir().unwrap();
        for v in ["9.0.0", "35.0.0", "36.1.0", "36.0.0"] {
            std::fs::create_dir(dir.path().join(v)).unwrap();
        }
        assert_eq!(newest(dir.path(), |_| true).unwrap().file_name().unwrap(), "36.1.0");
    }
}

/// `mkds_builder android` and `MKDSrust --android`: what to make and how (the terminal flow in [`run_interactive`]).
pub struct Interactive {
    /// The ROM (.nds) or a built game folder; `None` asks for the ROM.
    pub input: Option<PathBuf>,
    pub game_out: Option<PathBuf>,
    pub out: Option<PathBuf>,
    /// The MKDSrust source the game is compiled against.
    pub source: PathBuf,
    pub jobs: Option<usize>,
    pub offline: bool,
    pub install: bool,
    pub no_install: bool,
    pub abi: String,
    pub toolchain: Option<build::Toolchain>,
    /// A prebuilt generator (the launcher's); `None` compiles it.
    pub generator: Option<PathBuf>,
    pub ndk: Option<PathBuf>,
    pub accept_android_sdk_license: bool,
    /// Someone at a terminal answers questions (otherwise missing answers are errors).
    pub interactive: bool,
}

/// Reads one answer from the terminal (a path dragged into the window arrives quoted: the quotes are removed).
pub fn ask(prompt: &str) -> Result<String, BuildError> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return Err(BuildError("No answer (the input was closed).".into()));
    }
    Ok(line.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string())
}

/// The whole Android flow at a terminal: your ROM (asked for), its code generated, Google's NDK (after you agree
/// to its license, once), the APK compiled and packaged, then onto the phone over USB or with a QR code on Wi-Fi.
pub fn run_interactive(o: Interactive) -> Result<i32, BuildError> {
    let interactive = o.interactive;
    let source = o.source.clone();
    let toolchain = o.toolchain.clone();
    let abi = Abi::parse(&o.abi).ok_or_else(|| BuildError("--abi must be arm64 or x86_64".into()))?;

    // 1. What to build from: a built game folder, or your ROM (asked for when not given).
    let input = match o.input {
        Some(p) => p,
        None if interactive => {
            println!("MKDSrust for Android: makes the game for your own phone from your own ROM, on this computer.\n");
            PathBuf::from(ask("Drag your Mario Kart DS ROM (.nds) into this window, or type its path, then press Enter:\n> ")?)
        }
        None => return err("Give your ROM (.nds) or a built game folder."),
    };
    let game = if input.join("manifest.json").is_file() {
        input
    } else if input.is_file() {
        let info = rom::inspect_rom(&input)?;
        let out = o.game_out.unwrap_or_else(|| source.join("builds").join("mkds-android"));
        eprintln!("Generating the game's code from your ROM (the Android build compiles it next).");
        build::recompile_with_toolchain(
            &info,
            &build::RecompileOptions {
                source: source.clone(),
                output: out,
                allow_unverified: false,
                offline: o.offline,
                allow_incomplete: false,
                keep_source: true,
                mods: Vec::new(),
                with_acceptance: false,
                jobs: o.jobs,
                with_interpreter: false,
                generator: o.generator.clone(),
                source_only: true,
                cache_dir: Some(build::default_cache_dir()),
                runtime_pack: None,
            },
            toolchain.as_ref(),
            &mut |l| eprintln!("{l}"),
        )?
    } else {
        return err(format!("Not found: {}", input.display()));
    };

    // 2. The Android NDK: downloaded from Google once, after you agree to its license.
    let mut download_ndk = o.accept_android_sdk_license;
    if !download_ndk && !ndk_present(o.ndk.as_deref()) {
        if !interactive {
            return err("No Android NDK found: add --accept-android-sdk-license to download it from Google, or pass --ndk <folder>.");
        }
        println!(
            "\nThis needs Google's Android NDK (the compiler for Android, about {} MB), downloaded once.\n\
             By downloading it you agree to Google's Android SDK License Agreement:\n  {}\n",
            ndk::download_mb().unwrap_or(750),
            ndk::LICENSE_URL
        );
        if !ask("Type yes to agree and download it: ")?.eq_ignore_ascii_case("yes") {
            println!("Stopped: nothing was downloaded.");
            return Ok(1);
        }
        download_ndk = true;
    }

    // 3. Compile and package.
    let opts = AndroidOptions {
        out: o.out.unwrap_or_else(|| game.join("MKDSrust-android.apk")),
        source,
        game,
        jobs: o.jobs,
        offline: o.offline,
        install: false,
        abi,
        toolchain,
        ndk: o.ndk,
        download_ndk,
    };
    let apk = package(&opts, &mut |l| eprintln!("{l}"))?;
    if o.no_install {
        return Ok(0);
    }

    // 4. Onto the phone: over USB when one is connected with USB debugging, otherwise over Wi-Fi with a QR code.
    let devices = adb().map(|adb| (usb_devices(&adb), adb));
    match devices {
        Some((serials, adb)) if !serials.is_empty() => {
            for serial in &serials {
                adb_install(&adb, serial, &apk, &mut |l| eprintln!("{l}"))?;
                println!("Installed on {serial}: start \"Mario Kart DS\" on the phone.");
            }
            Ok(0)
        }
        _ if o.install => err("--install: no phone connected over USB with USB debugging on (adb devices)."),
        _ if !interactive => Ok(0),
        _ => {
            let share = share::start(apk.clone()).map_err(BuildError)?;
            println!("\n{}", share.terminal_qr());
            println!("Install it on your phone:");
            println!("  1. Connect the phone to the same Wi-Fi as this computer.");
            println!("  2. Point the phone's camera at the code above and open the link");
            println!("     (or type it into the phone's browser: {}).", share.url);
            println!("  3. Open the downloaded MarioKartDS.apk. The first time, Android asks you to allow installs");
            println!("     from your browser: allow it, then tap Install. Later APKs install over it and keep your saves.");
            println!("  If the phone can't open the link, allow mkds_builder through the firewall for private networks.\n");
            let downloads = share.downloads.clone();
            std::thread::spawn(move || {
                let mut seen = 0;
                loop {
                    let n = downloads.load(std::sync::atomic::Ordering::SeqCst);
                    if n > seen {
                        seen = n;
                        println!("The phone is downloading the APK.");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
            });
            ask("Press Enter when you're done (this stops offering the APK).")?;
            Ok(0)
        }
    }
}
