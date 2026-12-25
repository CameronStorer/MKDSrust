//! Locked Cargo build and bundle staging (port of `build` in 5_tools/rom_builder.py).
use mkds_builder::rom::{BuildError, RomInfo, err, sha256_file};
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn AllocConsole() -> i32;
    fn FreeConsole() -> i32;
    fn GetConsoleWindow() -> *mut std::ffi::c_void;
}
#[cfg(windows)]
struct GameConsole(bool);
#[cfg(windows)]
impl GameConsole {
    fn new(verbose: bool) -> Self {
        Self(verbose && unsafe { GetConsoleWindow().is_null() && AllocConsole() != 0 })
    }
}
#[cfg(windows)]
impl Drop for GameConsole {
    fn drop(&mut self) { if self.0 { unsafe { FreeConsole(); } } }
}

/// The game's file name in a Windows build folder.
pub const GAME_EXE: &str = "Mario Kart DS.exe";

/// Moves the finished `bundle` to `output`. An earlier build there is replaced in place: whatever the new build does
/// not make (saves in `data/`, `logs/`, installed `mods/`, the player's own files) is carried over, the rest of the
/// old build goes to `previous` (deleted with the staging folder). If the swap fails the old build is put back.
fn replace_bundle(bundle: &Path, output: &Path, previous: &Path) -> Result<(), BuildError> {
    // Made by earlier builds only: a launcher copy (before 0.9) and generated source of a build that kept it.
    const STALE: [&str; 4] = ["play.exe", "play", "source", "game.exe"];
    if output.exists() && std::fs::read_dir(output)?.next().is_none() {
        std::fs::remove_dir(output)?; // only an empty directory is ever removed
    }
    if !output.exists() {
        std::fs::rename(bundle, output)?;
        return Ok(());
    }
    if !output.join("manifest.json").is_file() {
        return err(format!("{} is not an earlier build; choose an empty folder.", output.display()));
    }
    std::fs::rename(output, previous).map_err(|e| {
        BuildError(format!("Cannot replace {} (is the game still running?): {e}", output.display()))
    })?;
    if let Err(e) = std::fs::rename(bundle, output) {
        std::fs::rename(previous, output)?;
        return Err(e.into());
    }
    for entry in std::fs::read_dir(previous)? {
        let name = entry?.file_name();
        if STALE.iter().any(|s| name == *s) || output.join(&name).exists() {
            continue;
        }
        std::fs::rename(previous.join(&name), output.join(&name))?;
    }
    Ok(())
}

/// Finds a checkout containing the recompiler or reference game, searching upward from `start`.
pub fn find_source(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|d| {
            d.join("native_game/Cargo.toml").is_file()
                || d.join("3_hand_port/game/Cargo.toml").is_file()
        })
        .map(Path::to_path_buf)
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn cargo_path() -> Result<PathBuf, BuildError> {
    let exe = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    let on_path = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(exe))
            .find(|c| c.is_file())
    });
    if let Some(p) = on_path {
        return Ok(p);
    }
    let fallback = home().join(".cargo/bin").join(exe);
    if fallback.is_file() {
        return Ok(fallback);
    }
    err("Cargo is missing. Install Rust (https://rustup.rs) and reopen your terminal.")
}

pub fn default_output(info: &RomInfo) -> PathBuf {
    if std::env::var_os("MKDS_PORTABLE").is_some() { if let Some(data) = mkds_builder::paths::data_dir() { return data.parent().unwrap_or(&data).join(mkds_builder::paths::GAME); } }
    home().join("MKDS Builds").join(&info.sha256[..16])
}

pub struct Options {
    pub source: PathBuf,
    pub output: PathBuf,
    pub allow_unverified: bool,
    pub offline: bool,
}

/// Options for the ROM -> generated Rust -> native game build.
pub struct RecompileOptions {
    pub source: PathBuf,
    pub output: PathBuf,
    pub allow_unverified: bool,
    pub offline: bool,
    /// Proceed (diagnostics only) when some metadata entries are rejected or absent.
    pub allow_incomplete: bool,
    /// Keep the generated Rust workspace in the bundle as `source/` (viewable, rebuildable).
    pub keep_source: bool,
    /// Also build the acceptance executable: the adaptive race driver (native_game/native/src/bin/race_check.rs)
    /// running on this build's generated table. Verification only; not part of a normal bundle.
    pub with_acceptance: bool,
    /// Parallel compiler jobs for the generated workspace (`None`: half the logical CPUs, 2..=8).
    pub jobs: Option<usize>,
    /// Persistent build cache (`None`: fresh build in a temporary directory, as for acceptance runs).
    pub cache_dir: Option<PathBuf>,
    /// Diagnostics only: compile the reference interpreter into the game (`--arm7-interpreted`). Shipped
    /// builds leave it out, so code without a lifted block is an error naming the pc, never interpreted.
    pub with_interpreter: bool,
    /// Mods to compile in (ids from the checkout's `Mods/` folder, see [`mkds_builder::mods_repo`]).
    pub mods: Vec<String>,
    /// A ready-built `mkds_gen` from exactly this source (the release launcher carries one): step 2 then skips
    /// compiling the generator. `None`: build it.
    pub generator: Option<PathBuf>,
    /// Source and assets only (no compiler): rip, generate, and stage `source/` (always kept), `assets/` and the
    /// reports with a `generated_source` manifest; skips compiling and the executables. Cargo is never run when
    /// `generator` is given; without one, Cargo builds the generator or the build stops with a clear message.
    pub source_only: bool,
    /// The readable-source export (`MKDSrust --readable-source`): the game's functions stay in one crate, laid out
    /// like the original source. Every other build splits them into crates that compile in parallel (`--split-direct`).
    pub readable_layout: bool,
    /// A precompiled runtime folder (`runtime_pack::export`): only the generated code is compiled when it fits.
    pub runtime_pack: Option<PathBuf>,
}

/// `artifact_kind` of a source-and-assets-only folder (no executable yet); a playable build is
/// `generated_native_game`.
pub const SOURCE_ONLY_KIND: &str = "generated_source";

/// Whether the folder holds a source-and-assets-only build (the launcher then offers "Build playable game").
#[allow(dead_code)] // used by the launcher, not by the builder binary
pub fn is_source_only(bundle: &Path) -> bool {
    std::fs::read(bundle.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|m| m["artifact_kind"] == SOURCE_ONLY_KIND)
}

/// Which generator a build runs: the given ready-built one, or one Cargo builds first.
#[derive(Debug, PartialEq)]
enum GeneratorPlan {
    Given(PathBuf),
    Build(PathBuf),
}

/// Decided before anything is ripped, so a source-only build without a generator or a toolchain stops at once.
fn generator_plan(
    given: Option<&Path>,
    cargo: &Result<PathBuf, BuildError>,
    source_only: bool,
) -> Result<GeneratorPlan, BuildError> {
    if let Some(g) = given.filter(|g| g.is_file()) {
        return Ok(GeneratorPlan::Given(g.to_path_buf()));
    }
    match cargo {
        Ok(c) => Ok(GeneratorPlan::Build(c.clone())),
        Err(_) if source_only => err(
            "Source and assets need the generator that comes with the release launcher (or --generator <mkds_gen>); \
             without it, a Rust toolchain is needed to build the generator, and none was found. Use the release \
             launcher, or install Rust (https://rustup.rs).",
        ),
        Err(e) => Err(BuildError(e.0.clone())),
    }
}

/// Every generated crate's `recomp` dependency without default features. Cargo unifies features across
/// the workspace, so one crate with defaults would compile the interpreter into the whole game.
fn recomp_without_defaults(ws: &Path, with_interpreter: bool) -> Result<usize, BuildError> {
    let mut changed = 0;
    for entry in std::fs::read_dir(ws)? {
        let toml = entry?.path().join("Cargo.toml");
        if !toml.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&toml)?;
        let mut out = String::with_capacity(text.len());
        for line in text.lines() {
            let t = line.trim_start();
            if (t.starts_with("recomp = {") || t.starts_with("mkds_native = {"))
                && !t.contains("default-features")
            {
                let extra = if with_interpreter {
                    ", features = [\"interpreter\"]"
                } else {
                    ""
                };
                let close = line.rfind('}').ok_or_else(|| {
                    BuildError(format!("Unexpected dependency line in {}", toml.display()))
                })?;
                out.push_str(&line[..close].trim_end());
                out.push_str(&format!(", default-features = false{extra} }}"));
                changed += 1;
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        if out != text {
            std::fs::write(&toml, out)?;
        }
    }
    Ok(changed)
}

/// Default cache: LocalAppData on Windows, Library/Caches on macOS, XDG cache on Linux.
pub fn default_cache_dir() -> PathBuf {
    if std::env::var_os("MKDS_PORTABLE").is_some() { if let Some(data) = mkds_builder::paths::data_dir() { return data.join("cache"); } }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        Some(home().join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
    };
    base.unwrap_or_else(|| home().join(".cache"))
        .join("MKDSrust").join("cache")
}

/// The build cache of the install this program belongs to: `System/cache` in a portable install (also when the game
/// was started by double-clicking, without the launcher's environment), else the per-user cache.
pub fn install_cache_dir() -> PathBuf {
    match mkds_builder::paths::data_dir() {
        Some(data) if data.file_name().is_some_and(|n| n == mkds_builder::paths::SYSTEM) => data.join("cache"),
        _ => default_cache_dir(),
    }
}

/// What the build cache keeps that is a download rather than build output: the Android NDK and Cargo's own files.
/// `tmp` may be in use by a running program and holds nothing large.
const CACHE_KEEP: &[&str] = &["cargo", "tmp", "build.lock"];
/// About how much generated Rust goes in each crate of the game's functions (see `--split-direct`).
const DIRECT_CRATE_BYTES: usize = 3_000_000;

/// The size in bytes of what [`clear_build_cache`] would remove.
pub fn build_cache_size(dir: &Path) -> u64 {
    cache_removable(dir).iter().map(|p| build_cache_size_of(p)).sum()
}

fn cache_removable(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let name = e.file_name();
        if CACHE_KEEP.iter().any(|k| name == *k) {
            continue;
        }
        if name == "android" {
            // the downloaded NDK stays; the APK build folders go
            if let Ok(inner) = std::fs::read_dir(e.path()) {
                out.extend(inner.flatten().filter(|i| i.file_name() != "ndk").map(|i| i.path()));
            }
            continue;
        }
        out.push(e.path());
    }
    out
}

/// Frees the build cache: compiled game code and build folders (the next build compiles everything again, as long as
/// the very first one). Downloads are kept (the toolchain is not in the cache at all; the Android NDK is). Refused
/// while a build holds the cache. Returns the bytes freed.
pub fn clear_build_cache(dir: &Path) -> Result<u64, BuildError> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let _lock = lock_cache(dir)?;
    let mut freed = 0;
    let mut failed = None;
    for p in cache_removable(dir) {
        let bytes = build_cache_size_of(&p);
        let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        match r {
            Ok(()) => freed += bytes,
            Err(e) => failed = Some(format!("{}: {e}", p.display())),
        }
    }
    match failed {
        Some(f) => err(format!("Freed {} MB, but could not remove {f}", freed / 1_000_000)),
        None => Ok(freed),
    }
}

fn build_cache_size_of(p: &Path) -> u64 {
    fn size(p: &Path) -> u64 {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => std::fs::read_dir(p).map(|d| d.flatten().map(|e| size(&e.path())).sum()).unwrap_or(0),
            Ok(m) => m.len(),
            Err(_) => 0,
        }
    }
    size(p)
}

/// Makes `dst` hold exactly the files of `src` (a `target` directory is never touched), rewriting
/// only files whose bytes differ. Unchanged generated crates keep their timestamps, so Cargo's own
/// fingerprints skip them. Returns (written, unchanged, removed).
pub(crate) fn sync_tree(src: &Path, dst: &Path) -> Result<(usize, usize, usize), BuildError> {
    fn walk(src: &Path, dst: &Path, n: &mut (usize, usize, usize)) -> Result<(), BuildError> {
        std::fs::create_dir_all(dst)?;
        let mut keep = std::collections::HashSet::new();
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "target" {
                continue;
            }
            keep.insert(name.clone());
            let (s, d) = (entry.path(), dst.join(&name));
            if entry.file_type()?.is_dir() {
                if d.is_file() {
                    std::fs::remove_file(&d)?;
                }
                walk(&s, &d, n)?;
            } else {
                let data = std::fs::read(&s)?;
                if d.is_dir() {
                    std::fs::remove_dir_all(&d)?;
                }
                if std::fs::read(&d).ok().as_deref() == Some(&data[..]) {
                    n.1 += 1;
                } else {
                    std::fs::write(&d, &data)?;
                    n.0 += 1;
                }
            }
        }
        for entry in std::fs::read_dir(dst)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "target" || keep.contains(&name) {
                continue;
            }
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
            n.2 += 1;
        }
        Ok(())
    }
    let mut n = (0, 0, 0);
    walk(src, dst, &mut n)?;
    Ok(n)
}

/// Exclusive use of a cache directory for the lifetime of one build.
#[derive(Debug)]
struct CacheLock(PathBuf);

impl Drop for CacheLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether a process with this id is running (a build that was stopped leaves its lock file behind).
fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .creation_flags(0x08000000)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(true)
    }
}

fn lock_cache(dir: &Path) -> Result<CacheLock, BuildError> {
    std::fs::create_dir_all(dir)?;
    let lock = dir.join("build.lock");
    // A lock left by a build that is no longer running (stopped, crashed, or the launcher quit) is taken over.
    let stale = std::fs::read_to_string(&lock)
        .ok()
        .and_then(|t| t.trim().strip_prefix("pid ").and_then(|p| p.trim().parse::<u32>().ok()))
        .is_some_and(|pid| pid != std::process::id() && !process_alive(pid));
    if stale {
        let _ = std::fs::remove_file(&lock);
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
    {
        Ok(mut f) => {
            use std::io::Write;
            let _ = writeln!(f, "pid {}", std::process::id());
            Ok(CacheLock(lock))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => err(format!(
            "Another build is using the cache {} (if none is running, delete {}), or build with --no-cache.",
            dir.display(),
            lock.display()
        )),
        Err(e) => Err(e.into()),
    }
}

/// Default compile parallelism. `MKDS_JOBS=<n>` chooses it. Otherwise each generated crate needs up to ~2 GB while
/// compiling, so one job per 2 GB of the memory that is free when the build starts (what Windows and open programs
/// use is not available to the compiler), at most one per 2 GB installed and one per hardware thread, at least one.
/// Unknown memory: half the threads, from 2 to 8.
pub fn default_jobs() -> usize {
    if let Some(n) = std::env::var("MKDS_JOBS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|&n| n > 0) {
        return n;
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    match memory_mb() {
        Some((total, free)) => (free / 2048).min(total / 2048).clamp(1, threads.max(1)),
        None => (threads / 2).clamp(2, 8),
    }
}

/// The line a build logs about its parallelism: how many compilers run at once, and why.
pub fn jobs_note(jobs: usize, chosen: bool) -> String {
    let why = if chosen || std::env::var_os("MKDS_JOBS").is_some() {
        "as chosen".to_string()
    } else {
        match memory_mb() {
            Some((total, free)) => format!("{:.1} of {:.1} GB of memory free", free as f64 / 1024.0, total as f64 / 1024.0),
            None => "memory unknown".to_string(),
        }
    };
    format!("Compiling up to {jobs} crate{} at once ({why}; set MKDS_JOBS=<n> to choose).", if jobs == 1 { "" } else { "s" })
}

/// Installed and currently free physical memory, in MB.
fn memory_mb() -> Option<(usize, usize)> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page: u64,
            avail_page: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended: u64,
        }
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
        }
        let mut s = MemoryStatusEx { length: std::mem::size_of::<MemoryStatusEx>() as u32, load: 0, total_phys: 0,
            avail_phys: 0, total_page: 0, avail_page: 0, total_virtual: 0, avail_virtual: 0, avail_extended: 0 };
        (unsafe { GlobalMemoryStatusEx(&mut s) } != 0).then(|| ((s.total_phys >> 20) as usize, (s.avail_phys >> 20) as usize))
    }
    #[cfg(not(windows))]
    {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = |key: &str| -> Option<u64> { info.lines().find(|l| l.starts_with(key))?.split_whitespace().nth(1)?.parse().ok() };
        let total = kb("MemTotal:")?;
        Some(((total >> 10) as usize, (kb("MemAvailable:").unwrap_or(total) >> 10) as usize))
    }
}

/// Runs Cargo, forwarding diagnostics to `log`, and returns every executable Cargo reports, by
/// target name (never a guessed path).
fn run_cargo(
    command: Command,
    log: &mut dyn FnMut(String),
) -> Result<std::collections::HashMap<String, PathBuf>, BuildError> {
    run_cargo_output(command, log, true)
}

pub(crate) fn run_cargo_output(
    mut command: Command,
    log: &mut dyn FnMut(String),
    json_messages: bool,
) -> Result<std::collections::HashMap<String, PathBuf>, BuildError> {
    if json_messages {
        command.arg("--message-format=json-render-diagnostics");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    // Drain stderr on its own thread so a full pipe can never stall Cargo.
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let stdout_tx = tx.clone();
    let stdout = child.stdout.take().unwrap();
    let stdout_reader = std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = stdout_tx.send(l);
        }
    });
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(l);
        }
    });
    let mut executables = std::collections::HashMap::new();
    for line in rx.iter() {
        match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(ev) => match ev["reason"].as_str() {
                Some("compiler-artifact") if ev["executable"].is_string() => {
                    if let (Some(name), Some(exe)) =
                        (ev["target"]["name"].as_str(), ev["executable"].as_str())
                    {
                        executables.insert(name.to_string(), PathBuf::from(exe));
                    }
                }
                Some("compiler-message") => {
                    if let Some(r) = ev["message"]["rendered"].as_str() {
                        log(r.trim_end().to_string());
                    }
                }
                _ => {}
            },
            Err(_) => log(line),
        }
    }
    let _ = reader.join();
    let _ = stdout_reader.join();
    while let Ok(l) = rx.try_recv() {
        log(l);
    }
    if !child.wait()?.success() {
        return err(
            "Cargo failed: the lines above say why. If a download failed, check your internet connection and retry (the first build needs crates.io); otherwise please report the issue with the saved build log.",
        );
    }
    executables.retain(|_, e: &mut PathBuf| e.is_file());
    Ok(executables)
}

/// SHA-256 over every `Cargo.toml`, `src/lib.rs` and `src/main.rs` of the generated workspace
/// (sorted paths), so the manifest identifies the exact generated source the executable came from.
/// Also returns the number of entries in the generated lift table.
fn hash_generated(ws: &Path) -> Result<(String, usize), BuildError> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    for entry in std::fs::read_dir(ws)? {
        let dir = entry?.path();
        if dir.is_dir() && dir.file_name().is_some_and(|n| n != "target") {
            for rel in ["Cargo.toml", "src/lib.rs", "src/main.rs"] {
                if dir.join(rel).is_file() {
                    files.push(dir.join(rel));
                }
            }
        }
    }
    files.sort();
    let mut h = Sha256::new();
    let mut functions = 0;
    for f in &files {
        let data = std::fs::read(f)?;
        if f.ends_with("lifted/src/lib.rs") {
            functions = String::from_utf8_lossy(&data)
                .matches("recomp::mem::Lifted {")
                .count();
        }
        h.update(f.strip_prefix(ws).unwrap().to_string_lossy().as_bytes());
        h.update(&data);
    }
    Ok((mkds_builder::rom::hex(&h.finalize()), functions))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), BuildError> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            if entry.file_name() != "target" {
                copy_tree(&entry.path(), &dest)?;
            }
        } else {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// Makes a staged `source/` folder self-contained: copies the runtime crates it builds against (`build_tool`,
/// `native_game`) into `source/runtime/` and rewrites every absolute path into the checkout as a relative one,
/// so the folder can be moved and rebuilt anywhere with `cargo build --release`.
pub(crate) fn vendor_runtime(checkout: &Path, source: &Path) -> Result<(), BuildError> {
    fn copy_crate(from: &Path, to: &Path) -> Result<(), BuildError> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            let dest = to.join(&name);
            if entry.file_type()?.is_dir() {
                if !["target", ".git"].contains(&name.to_string_lossy().as_ref()) {
                    copy_crate(&entry.path(), &dest)?;
                }
            } else {
                std::fs::copy(entry.path(), dest)?;
            }
        }
        Ok(())
    }
    let runtime = source.join("runtime");
    // Path dependencies inside a workspace folder become members; keep the runtime out so its own tools,
    // tests and dev-dependencies don't join the game's build and lock file.
    let manifest = source.join("Cargo.toml");
    if manifest.is_file() {
        let text = std::fs::read_to_string(&manifest)?;
        if !text.contains("exclude = ") {
            std::fs::write(&manifest, text.replacen("[workspace]
", "[workspace]
exclude = [\"runtime\"]
", 1))?;
        }
    }
    // The crates plus what they embed from outside themselves (the window icon).
    for name in ["build_tool", "native_game", "assets/branding"] {
        if checkout.join(name).is_dir() {
            copy_crate(&checkout.join(name), &runtime.join(name))?;
        }
    }
    if checkout.join("LICENSE").is_file() {
        std::fs::copy(checkout.join("LICENSE"), runtime.join("LICENSE"))?;
    }
    let clean = |p: &Path| -> String {
        let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let s = p.to_string_lossy().replace('\\', "/");
        s.trim_start_matches("//?/")
            .trim_end_matches('/')
            .to_string()
    };
    let root = clean(checkout);
    // Member crates sit one level below `source/`: a Cargo.toml reaches the copy through `../runtime`, a
    // `#[path]` in `<crate>/src/bin/` through `../../../runtime` (it resolves from the file's own folder).
    let relative = |quoted: &str, up: &str| -> Option<String> {
        let path = quoted.replace("\\\\", "/").replace('\\', "/");
        let path = path.trim_start_matches("//?/");
        let rest = path.strip_prefix(&root)?;
        Some(format!("{up}runtime{rest}"))
    };
    let rewrite = |file: &Path, up: &str| -> Result<(), BuildError> {
        let text = std::fs::read_to_string(file)?;
        let mut out = String::with_capacity(text.len());
        let mut changed = false;
        let mut rest = text.as_str();
        while let Some(start) = rest.find('"') {
            let Some(len) = rest[start + 1..].find('"') else {
                break;
            };
            let quoted = &rest[start + 1..start + 1 + len];
            out.push_str(&rest[..=start]);
            match relative(quoted, up) {
                Some(r) => {
                    out.push_str(&r);
                    changed = true;
                }
                None => out.push_str(quoted),
            }
            out.push('"');
            rest = &rest[start + 2 + len..];
        }
        out.push_str(rest);
        if changed {
            std::fs::write(file, out)?;
        }
        Ok(())
    };
    for entry in std::fs::read_dir(source)? {
        let dir = entry?.path();
        if dir.is_dir() && dir.file_name().is_some_and(|n| n != "runtime") {
            for (file, up) in [
                (dir.join("Cargo.toml"), "../"),
                (dir.join("src/bin/acceptance.rs"), "../../../"),
            ] {
                if file.is_file() {
                    rewrite(&file, up)?;
                }
            }
        }
    }
    Ok(())
}

/// ROM -> generated Rust workspace -> compiled native executable -> staged bundle.
/// Every stage receives the selected ROM and metadata explicitly. Nothing is staged on failure.
pub fn recompile(
    info: &RomInfo,
    opts: &RecompileOptions,
    log: &mut dyn FnMut(String),
) -> Result<PathBuf, BuildError> {
    recompile_with_toolchain(info, opts, None, log)
}

/// Explicit per-build compiler selection; never changes the parent process environment.
#[derive(Clone, Debug)]
pub struct Toolchain {
    pub cargo: PathBuf,
    pub rustc: PathBuf,
    /// Passed to every rustc (build scripts and proc-macros too) as `CARGO_ENCODED_RUSTFLAGS`.
    pub rustflags: Vec<String>,
    /// Prepended to the child PATH (linker helpers and the DLLs they load).
    pub path: Vec<PathBuf>,
    /// Extra child environment (the C/C++ compiler and archiver for `cc` build scripts).
    pub env: Vec<(&'static str, PathBuf)>,
}

/// Host triple of the portable toolchain. It is the host, so Cargo gets no `--target`: the flags below then
/// reach build scripts and proc-macros as well.
pub const PORTABLE_GNU_TARGET: &str = "x86_64-pc-windows-gnu";

impl Toolchain {
    /// The portable Rust `x86_64-pc-windows-gnu` toolchain at `root` (rustc, cargo, rust-std, rust-mingw) plus an
    /// extracted llvm-mingw at `llvm_mingw`.
    /// - `-Cdlltool`: raw-dylib imports (windows-link) need a dlltool; Rust's bundled one needs `as.exe`,
    ///   which isn't shipped, so llvm-mingw's llvm-dlltool makes the import libraries.
    /// - `rust-lld`: GNU ld (Rust's self-contained `ld.exe`) mislinks those llvm-dlltool import libraries.
    ///   Some imports (e.g. kernel32 `GetCurrentThreadId`) end up in the IAT without an import descriptor, so
    ///   the loader never binds them and the first call (winit's start-up initializer) jumps to a hint/name RVA
    ///   and crashes before `main`. lld builds the import table itself and links them correctly.
    /// - `-Clink-self-contained=yes`: rust-mingw's CRT objects and import libraries (no system MinGW needed).
    /// - `CC`/`CXX`/`AR` (plain and `_x86_64_pc_windows_gnu`): llvm-mingw's clang and llvm-ar for build scripts
    ///   that compile C (cc-rs); otherwise cc-rs picks whatever `gcc`/`cc` is first on PATH.
    /// - C++ (Luau, for mod scripts): llvm-mingw's libc++, linked statically so the game needs no extra DLL.
    ///   `CXXSTDLIB=static:-bundle=c++` makes cc-rs ask for libc++ (not GNU's libstdc++, which this toolchain
    ///   doesn't have) as a static library resolved at the final link; the linker searches llvm-mingw's
    ///   library folder and also gets `libc++abi` and `libunwind`.
    pub fn portable_gnu(root: &Path, llvm_mingw: &Path) -> Toolchain {
        let rustlib = root.join("lib/rustlib").join(PORTABLE_GNU_TARGET).join("bin");
        let flag = |name: &str, p: PathBuf| format!("-C{name}={}", p.display());
        let bin = llvm_mingw.join("bin");
        let (cc, cxx, ar) = (
            bin.join("x86_64-w64-mingw32-clang.exe"),
            bin.join("x86_64-w64-mingw32-clang++.exe"),
            bin.join("llvm-ar.exe"),
        );
        Toolchain {
            cargo: root.join("bin/cargo.exe"),
            rustc: root.join("bin/rustc.exe"),
            rustflags: vec![
                flag("dlltool", llvm_mingw.join("bin/x86_64-w64-mingw32-dlltool.exe")),
                flag("linker", rustlib.join("rust-lld.exe")),
                "-Clinker-flavor=ld.lld".into(),
                "-Clink-self-contained=yes".into(),
                format!("-Clink-arg=-L{}", llvm_mingw.join("x86_64-w64-mingw32/lib").display()),
                format!("-Clink-arg={}", llvm_mingw.join("x86_64-w64-mingw32/lib/libc++abi.a").display()),
                format!("-Clink-arg={}", llvm_mingw.join("x86_64-w64-mingw32/lib/libunwind.a").display()),
            ],
            path: vec![
                root.join("bin"),
                rustlib.clone(),
                rustlib.join("self-contained"),
                llvm_mingw.join("bin"),
            ],
            env: vec![
                // Its own crate cache and config, never the user's ~/.cargo (see `user_build_setting`).
                ("CARGO_HOME", root.join("cargo-home")),
                ("CC", cc.clone()),
                ("CC_x86_64_pc_windows_gnu", cc),
                ("CXX", cxx.clone()),
                ("CXX_x86_64_pc_windows_gnu", cxx),
                ("AR", ar.clone()),
                ("AR_x86_64_pc_windows_gnu", ar),
                ("CXXSTDLIB", PathBuf::from("static:-bundle=c++")),
                ("CXXSTDLIB_x86_64_pc_windows_gnu", PathBuf::from("static:-bundle=c++")),
            ],
        }
    }
}

impl Toolchain {
    /// A Cargo command's environment for this toolchain, except the rustflags: its rustc and rustdoc, its PATH
    /// helpers and C compiler, a private CARGO_HOME, and none of the developer's own Rust settings.
    pub fn configure(&self, c: &mut Command) {
        c.env("RUSTC", &self.rustc)
            .env("RUSTDOC", self.rustc.with_file_name(if cfg!(windows) { "rustdoc.exe" } else { "rustdoc" }))
            .env_remove("RUSTFLAGS");
        // A developer's own Rust setup must not leak into the portable build (issue #2: an sccache
        // `rustc-wrapper` made every launcher build fail). The private CARGO_HOME (in `env`) hides their
        // `~/.cargo/config.toml`; these variables would override it.
        for (key, _) in std::env::vars_os() {
            if key.to_str().is_some_and(user_build_setting) {
                c.env_remove(key);
            }
        }
        // The first build downloads a few hundred crates; ride out brief connection resets.
        if std::env::var_os("CARGO_NET_RETRY").is_none() {
            c.env("CARGO_NET_RETRY", "10");
        }
        // Only child PATH: DLLs and linker tools need to be discoverable.
        let mut paths = self.path.clone();
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        if let Ok(path) = std::env::join_paths(paths) {
            c.env("PATH", path);
        }
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
    }
}

/// Environment variables from the user's own Rust setup that change how the portable toolchain builds
/// (wrappers, targets, linkers, profiles, flags). Network and proxy settings (`CARGO_HTTP_*`, `CARGO_NET_*`,
/// `HTTPS_PROXY`) are kept so downloads still work behind a proxy.
/// The portable toolchain's environment for a child Cargo or rustc: its compiler, flags, PATH and private CARGO_HOME,
/// with a developer's own build settings removed. Nothing changes without a toolchain.
pub(crate) fn apply_toolchain(c: &mut Command, toolchain: Option<&Toolchain>) {
    if let Some(t) = toolchain {
        c.env("RUSTC", &t.rustc)
            .env("RUSTDOC", t.rustc.with_file_name(if cfg!(windows) { "rustdoc.exe" } else { "rustdoc" }));
        // No `--target`/CARGO_BUILD_TARGET: the toolchain's host is its target, so the flags apply to
        // build scripts and proc-macros too. The encoded form keeps paths with spaces intact.
        c.env_remove("RUSTFLAGS")
            .env("CARGO_ENCODED_RUSTFLAGS", t.rustflags.join("\u{1f}"));
        // A developer's own Rust setup must not leak into the portable build (issue #2: an sccache
        // `rustc-wrapper` made every launcher build fail). The private CARGO_HOME (in `t.env`) hides their
        // `~/.cargo/config.toml`; these variables would override it.
        for (key, _) in std::env::vars_os() {
            if key.to_str().is_some_and(user_build_setting) {
                c.env_remove(key);
            }
        }
        // The first build downloads a few hundred crates; ride out brief connection resets.
        if std::env::var_os("CARGO_NET_RETRY").is_none() {
            c.env("CARGO_NET_RETRY", "10");
        }
        // Only child PATH: DLLs and linker tools need to be discoverable.
        let mut paths = t.path.clone();
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        if let Ok(path) = std::env::join_paths(paths) {
            c.env("PATH", path);
        }
        c.envs(t.env.iter().map(|(k, v)| (k, v)));
    }
}

fn user_build_setting(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    matches!(
        key.as_str(),
        "CARGO_HOME"
            | "RUSTC_WRAPPER"
            | "RUSTC_WORKSPACE_WRAPPER"
            | "RUSTDOCFLAGS"
            | "CARGO_ENCODED_RUSTDOCFLAGS"
            | "CARGO_INCREMENTAL"
            | "CARGO_TARGET_DIR"
            | "RUSTUP_TOOLCHAIN"
    ) || ["CARGO_BUILD_", "CARGO_TARGET_", "CARGO_PROFILE_", "CARGO_UNSTABLE_"]
        .iter()
        .any(|p| key.starts_with(p))
}

pub fn recompile_with_toolchain(
    info: &RomInfo,
    opts: &RecompileOptions,
    toolchain: Option<&Toolchain>,
    log: &mut dyn FnMut(String),
) -> Result<PathBuf, BuildError> {
    if opts.source_only && opts.with_acceptance {
        return err("The acceptance tool is an executable: it cannot be built with source and assets only.");
    }
    if !info.reference_match && !opts.allow_unverified {
        return err(
            "This ROM differs from the reference. For an experimental modified-ROM build, allow unverified ROMs.",
        );
    }
    if sha256_file(Path::new(&info.path))? != info.sha256 {
        return err("ROM changed after inspection; inspect it again.");
    }
    let output = if opts.output.is_absolute() {
        opts.output.clone()
    } else {
        std::env::current_dir()?.join(&opts.output)
    };
    // An earlier build is replaced in place (see `replace_bundle`); any other folder must be empty.
    if output.exists() && std::fs::read_dir(&output)?.next().is_some() && !output.join("manifest.json").is_file() {
        return err(format!(
            "Output must be empty or an earlier build; choose a new directory: {}",
            output.display()
        ));
    }
    let recomp_manifest = opts.source.join("native_game/Cargo.toml");
    let seed_lock = opts.source.join("native_game/Cargo.lock");
    let metadata = opts.source.join("dictionary/FUNCTION_BOUNDARIES.csv");
    if !recomp_manifest.is_file() || !seed_lock.is_file() || !metadata.is_file() {
        return err(
            "Source checkout needs native_game/Cargo.toml, native_game/Cargo.lock, and address-only dictionary/FUNCTION_BOUNDARIES.csv.",
        );
    }
    // Resolved lazily: a source-only build with a ready generator never needs (or runs) Cargo.
    let cargo = match toolchain {
        Some(t) => Ok(t.cargo.clone()),
        None => cargo_path(),
    };
    let plan = generator_plan(opts.generator.as_deref(), &cargo, opts.source_only)?;
    let keep_source = opts.keep_source || opts.source_only;
    let steps = if opts.source_only { 4 } else { 5 };
    let parent = output
        .parent()
        .ok_or_else(|| BuildError("Output has no parent directory.".into()))?;
    std::fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix("mkds-native-")
        .tempdir_in(parent)?;
    let ws = stage.path().join("workspace");
    let bundle = stage.path().join("bundle");
    std::fs::create_dir(&bundle)?;
    // The European version's dictionary: the same tables with its addresses (see `region_dictionary`).
    let dict_source = if info.game_code == "AMCP" {
        let d = stage.path().join("europe");
        mkds_builder::region_dictionary::write_eur(&opts.source, &d.join("dictionary"))?;
        d
    } else {
        opts.source.clone()
    };
    let metadata = dict_source.join("dictionary/FUNCTION_BOUNDARIES.csv");
    // Persistent cache: generator binary shared, one workspace + target dir per ROM.
    let _cache_lock = opts.cache_dir.as_deref().map(lock_cache).transpose()?;
    let rom_cache = opts.cache_dir.as_ref().map(|c| c.join(&info.sha256[..16]));
    // Cargo's cache is tied to the folder it was made in: after a move it compiles everything again. Say so.
    if let Some(c) = &rom_cache {
        let stamp = c.join("location.txt");
        let here = c.display().to_string();
        match std::fs::read_to_string(&stamp) {
            Ok(was) if was.trim() != here => log(format!(
                "This install was moved since the last build (from {}), so the compiler starts over this time: the \
                 first build after a move takes as long as the very first one.",
                was.trim()
            )),
            _ => {}
        }
        std::fs::create_dir_all(c)?;
        std::fs::write(&stamp, &here)?;
    }
    let gen_target = match &opts.cache_dir {
        Some(c) => c.join("gen-target"),
        None => stage.path().join("gen-target"),
    };
    let offline = |c: &mut Command| {
        apply_toolchain(c, toolchain);
        if opts.offline {
            c.arg("--offline");
        }
    };

    // 1. Rip the ROM's files into the bundle's assets/ (spec: https://github.com/CameronStorer/MKDSrust-Docs).
    log(format!("[1/{steps}] Ripping the ROM's files into assets/."));
    let rom_bytes = std::fs::read(&info.path)?;
    if mkds_builder::rom::hex(&<sha2::Sha256 as sha2::Digest>::digest(&rom_bytes)) != info.sha256 {
        return err("ROM changed after inspection; inspect it again.");
    }
    let ripped = mkds_builder::rip::rip(&rom_bytes, &info.sha256, &stage.path().join("rip"), log)?;
    drop(rom_bytes);
    std::fs::rename(stage.path().join("rip/assets"), bundle.join("assets"))?;

    // 2. Build and run the production generator with explicit inputs (no implicit ROM/metadata).
    let generator = match plan {
        GeneratorPlan::Given(g) => {
            log(format!("[2/{steps}] Using the generator that comes with the launcher."));
            g
        }
        GeneratorPlan::Build(cargo) => {
            log(format!("[2/{steps}] Building the generator."));
            let mut gen_build = Command::new(&cargo);
            gen_build
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "--features",
                    "gen",
                    "--bin",
                    "mkds_gen",
                ])
                .arg("--manifest-path")
                .arg(&recomp_manifest)
                .arg("--target-dir")
                .arg(&gen_target)
                .current_dir(&opts.source)
                .env_remove("MKDS_ROM")
                .env_remove("MKDS_FUNCTIONS")
                .env_remove("MKDS_LIFT_CAP");
            offline(&mut gen_build);
            run_cargo(gen_build, log)?
                .remove("mkds_gen")
                .ok_or_else(|| BuildError("Cargo did not report the mkds_gen executable.".into()))?
        }
    };
    log(format!("[3/{steps}] Generating Rust from the ROM's machine code (every metadata entry)."));
    let mut gen_cmd = Command::new(&generator);
    gen_cmd
        .arg("--rom")
        .arg(&info.path)
        .arg("--metadata")
        .arg(&metadata)
        .arg("--out")
        .arg(&ws)
        .arg("--recomp")
        .arg(opts.source.join("native_game"))
        .arg("--no-game") // the builder writes the game crate: it must link the native host
        .arg("--allow-incomplete") // coverage is judged below so rejects can be reported
        .current_dir(&opts.source);
    // A build compiles the game's functions as several smaller crates: as one crate they need about 6 GB of compiler
    // memory and one core for minutes (issue #6). Source-only builds are compiled elsewhere (PortMaster, Android), so
    // they are split too; only the readable-source export keeps one crate, laid out like the original source.
    // `MKDS_SPLIT_DIRECT=<bytes>` sets the crate size (0: one crate).
    let split = std::env::var("MKDS_SPLIT_DIRECT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(DIRECT_CRATE_BYTES);
    if !opts.readable_layout && split > 0 {
        gen_cmd.arg("--split-direct").arg(split.to_string());
    }
    // comments only: readable function names, signatures and notes in source/ from the function
    // dictionary (`dictionary/functions.csv`, then the hand-made tables that refine it)
    for names in dictionary_tables(&dict_source) {
        gen_cmd.arg("--names").arg(&names);
    }
    // Block 5.4 (native by default, `MKDS_TIMING=exact` to opt out): ARM9 code without the instruction budget. Such a
    // build needs the native hardware services, so its executables turn them on (see NATIVE_TIMING_MAIN).
    let timing_native = std::env::var("MKDS_TIMING").as_deref() != Ok("exact");
    if timing_native {
        gen_cmd.arg("--timing").arg("native");
        log("Timing: native (Block 5.4): ARM9 code without the instruction budget; MKDS_HW_*=native at run time.".into());
    }
    // A ROM hack may load code of its own while it runs: its game may interpret what was not generated.
    let with_timing = |main: String| {
        let main = if info.reference_match { main } else { main.replacen("fn main() {\n", &format!("fn main() {{\n{HACK_MAIN}"), 1) };
        if timing_native {
            main.replacen(
                "fn main() {\n",
                &format!("fn main() {{\n{NATIVE_TIMING_MAIN}"),
                1,
            )
        } else {
            main.replacen("fn main() {\n", "fn main() {\n    unsafe { std::env::set_var(\"MKDS_NO_MODS\", \"1\") };\n", 1)
        }
    };
    // the launcher has no console: without this flag Windows opens one for the generator
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        gen_cmd.creation_flags(0x08000000);
    }
    let out = gen_cmd.output()?;
    for l in String::from_utf8_lossy(&out.stderr)
        .lines()
        .chain(String::from_utf8_lossy(&out.stdout).lines())
    {
        log(l.to_string());
    }
    if !out.status.success() || !ws.join("generation.json").is_file() {
        return err("Generation failed; nothing was staged.");
    }
    let generation: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ws.join("generation.json"))?)
            .map_err(|e| BuildError(format!("Unreadable generation.json: {e}")))?;
    let unaccounted = generation["rejected_or_absent_entries"]
        .as_u64()
        .unwrap_or(u64::MAX);
    if unaccounted != 0 && !opts.allow_incomplete {
        let sample: Vec<String> = generation["rejected"]
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .map(|r| format!("{} {} ({})", r["segment"], r["entry"], r["reason"]))
            .collect();
        return err(format!(
            "Generation is incomplete: {unaccounted} metadata entries were rejected or absent (e.g. {}). See coverage.csv; use --allow-incomplete only for diagnostics.",
            sample.join("; ")
        ));
    }

    let mods = mkds_builder::mods_repo::resolve(&opts.source, &opts.mods)?;
    if !mods.is_empty() {
        log(format!(
            "Mods: {}",
            mods.iter().map(|m| format!("{} {}", m.name, m.version)).collect::<Vec<_>>().join(", ")
        ));
    }
    // 3. Game crate linking the generated table to the native host, then lock + compile.
    let native = opts.source.join("native_game/native");
    let native_lock = native.join("Cargo.lock");
    if !native.join("Cargo.toml").is_file() || !native_lock.is_file() {
        return err("Source checkout needs native_game/native (Cargo.toml and Cargo.lock).");
    }
    let toml_path = |p: &Path| {
        let s = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        format!("{:?}", s.to_string_lossy().trim_start_matches(r"\\?\"))
    };
    let gdir = ws.join("game");
    std::fs::create_dir_all(gdir.join("src"))?;
    // Windows: the game's exe carries the MKDSrust icon (Explorer, shortcuts, the taskbar before the window sets the
    // cartridge's icon). The project's own branding, not game data.
    std::fs::write(
        gdir.join("game.res"),
        mkds_builder::winres::res(
            include_bytes!("../../assets/branding/icon.ico"),
            env!("CARGO_PKG_VERSION"),
            "Mario Kart DS (built by MKDSrust)",
            GAME_EXE,
        ),
    )?;
    std::fs::write(gdir.join("build.rs"), GAME_BUILD_RS)?;
    std::fs::write(
        gdir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nrecomp = {{ path = {} }}\nlifted = {{ path = \"../lifted\" }}\nmkds_builder = {{ path = {}, default-features = false }}\nmkds_native = {{ path = {} }}\n",
            toml_path(&opts.source.join("native_game")),
            toml_path(&opts.source.join("build_tool")),
            toml_path(&native),
        ),
    )?;
    let has_arm7 =
        std::fs::read_to_string(ws.join("lifted/src/lib.rs"))?.contains("pub static LIFTED7");
    if !has_arm7 && !opts.with_interpreter {
        return err(
            "The generator produced no lifted ARM7 code (LIFTED7); without it the ARM7 can only be interpreted. Update the checkout, or build with --with-interpreter for diagnostics.",
        );
    }
    let arm7_entry = if has_arm7 {
        "mkds_native::run_from_assets_dual(&assets, lifted::ROM_SHA256, ASSETS_SHA256, lifted::LIFTED, lifted::SEGMENT_SIGS, lifted::LIFTED7, options)?"
    } else {
        // Older generators: no ARM7 table, so the ARM7 can only be interpreted. Say so at every start.
        "{ eprintln!(\"This build has no lifted ARM7 code; the ARM7 is interpreted.\"); mkds_native::run_from_assets(&assets, lifted::ROM_SHA256, ASSETS_SHA256, lifted::LIFTED, lifted::SEGMENT_SIGS, options)? }"
    };
    let assets_sha = ripped.manifest["assets_sha256"]
        .as_str()
        .ok_or_else(|| BuildError("Rip manifest lacks assets_sha256.".into()))?;
    std::fs::write(
        gdir.join("src/main.rs"),
        with_timing(
            GAME_MAIN
                .replace("@MODS@", &mods.iter().map(|m| format!("{:?}.into()", m.id)).collect::<Vec<_>>().join(", "))
                .replace("@ASSETS_SHA256@", assets_sha)
                .replace("@ARM7@", arm7_entry)
                .replace(
                    "@INTERPRETED@",
                    if opts.with_interpreter {
                        INTERPRETED_ARM7
                    } else {
                        NO_INTERPRETER
                    },
                ),
        ),
    )?;
    let deps = recomp_without_defaults(&ws, opts.with_interpreter)?;
    log(format!(
        "Interpreter {}: {deps} generated dependencies set to default-features = false.",
        if opts.with_interpreter {
            "compiled in (diagnostics build)"
        } else {
            "not compiled in"
        }
    ));
    if opts.with_acceptance {
        let driver = opts
            .source
            .join("native_game/native/src/bin/race_check.rs");
        if !driver.is_file() {
            return err(
                "--with-acceptance needs native_game/native/src/bin/race_check.rs in the checkout.",
            );
        }
        let driver = driver.canonicalize()?;
        let driver = driver.to_string_lossy();
        std::fs::create_dir_all(gdir.join("src/bin"))?;
        std::fs::write(
            gdir.join("src/bin/acceptance.rs"),
            // Acceptance shares this build's generated timing. Budget-free code must
            // enable the matching runtime before Session reads its cached switches.
            // Exact builds leave the oracle's startup and hardware defaults alone.
            with_timing(format!(
                "//! Acceptance driver on this build's generated code (verification only).\n\
                 //! `acceptance <rom.nds> <route.csv> <new-output-dir> [max-frames]`\n\
                 #[path = {:?}]\n#[allow(dead_code)]\nmod race_check;\n\n\
                 fn main() {{\n    let args: Vec<String> = std::env::args().skip(1).collect();\n    \
                 if let Err(e) = race_check::run_with_tables(&args, lifted::LIFTED, lifted::SEGMENT_SIGS, {}) {{\n        \
                 eprintln!(\"{{e}}\");\n        std::process::exit(1);\n    }}\n}}\n",
                driver.trim_start_matches(r"\\?\"),
                if has_arm7 { "lifted::LIFTED7" } else { "&[]" }
            )),
        )?;
    }
    let ws_toml = std::fs::read_to_string(ws.join("Cargo.toml"))?;
    if !ws_toml.contains("members = [") {
        return err("Unexpected generated workspace manifest.");
    }
    std::fs::write(
        ws.join("Cargo.toml"),
        ws_toml.replacen("members = [", "members = [\"game\", ", 1),
    )?;
    // Seeded from the native host's reviewed lock; only the generated crates are added.
    std::fs::copy(&native_lock, ws.join("Cargo.lock"))?;
    // 4. Compile (playable builds only). Source and assets stop before anything that runs Cargo: the seeded lock
    // stays as it is, and the first `cargo build` adds the generated crates (path crates, nothing downloaded).
    let mut ws = ws;
    let mut compiled = None;
    // A precompiled runtime (see `runtime_pack`) skips compiling the runtime and its dependencies; anything it can't
    // do (acceptance tools, another compiler version) is built with Cargo as before.
    // Interpreter builds switch the runtime's features on, so they need Cargo.
    let usable_pack = match (&opts.runtime_pack, opts.source_only || opts.with_interpreter) {
        (Some(p), false) => match mkds_builder::runtime_pack::check(p, &opts.source, toolchain) {
            Ok(m) => Some((p.clone(), m)),
            Err(e) => {
                log(format!("Precompiled runtime not used ({e}); compiling it too."));
                None
            }
        },
        _ => None,
    };
    if opts.source_only {
        log("Source and assets only: the game is not compiled (the first build completes Cargo.lock).".into());
    } else if let Some((pack, manifest)) = usable_pack {
        log("[4/5] Compiling the code generated from your ROM (the runtime comes precompiled).".into());
        let target_dir = match &rom_cache {
            Some(c) => c.join("pack-target"),
            None => stage.path().join("pack-target"),
        };
        let jobs = opts.jobs.unwrap_or_else(default_jobs).max(1);
        log(jobs_note(jobs, opts.jobs.is_some()));
        let mut bins = mkds_builder::runtime_pack::compile(&pack, &manifest, &ws, &target_dir, toolchain, jobs, log)?;
        let exe = bins.remove("game").ok_or_else(|| BuildError("the game executable was not built".into()))?;
        let acceptance = if opts.with_acceptance {
            Some(bins.remove("acceptance").ok_or_else(|| BuildError("the acceptance executable was not built".into()))?)
        } else {
            None
        };
        compiled = Some((exe, acceptance));
    } else {
        let cargo = cargo?;
        let mut update = Command::new(&cargo);
        update
            .args(["update", "--workspace", "--manifest-path"])
            .arg(ws.join("Cargo.toml"));
        offline(&mut update);
        run_cargo_output(update, log, false)?;
        let target_dir = match &rom_cache {
            Some(c) => {
                let cached = c.join("workspace");
                let (written, unchanged, removed) = sync_tree(&ws, &cached)?;
                log(format!(
                    "Build cache {}: {written} files changed, {unchanged} unchanged, {removed} removed.",
                    c.display()
                ));
                ws = cached;
                c.join("target")
            }
            None => stage.path().join("target"),
        };

        log("[4/5] Compiling the generated workspace (this takes a while).".into());
        let jobs = opts.jobs.unwrap_or_else(default_jobs).max(1);
        log(jobs_note(jobs, opts.jobs.is_some()));
        let mut build_cmd = Command::new(&cargo);
        build_cmd
            .args(["build", "--release", "--locked", "-j"])
            .arg(jobs.to_string())
            .arg("--manifest-path")
            .arg(ws.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .current_dir(stage.path());
        offline(&mut build_cmd);
        let mut built = run_cargo(build_cmd, log)?;
        let exe = built
            .remove("game")
            .ok_or_else(|| BuildError("Cargo did not report a built game executable.".into()))?;
        let acceptance =
            if opts.with_acceptance {
                Some(built.remove("acceptance").ok_or_else(|| {
                    BuildError("Cargo did not report the acceptance executable.".into())
                })?)
            } else {
                None
            };
        compiled = Some((exe, acceptance));
    }

    log(format!(
        "[{steps}/{steps}] Staging the {}.",
        if opts.source_only { "source and assets" } else { "bundle" }
    ));
    let (generated_sha, _) = hash_generated(&ws)?;
    std::fs::copy(ws.join("generation.json"), bundle.join("generation.json"))?;
    std::fs::copy(ws.join("coverage.csv"), bundle.join("coverage.csv"))?;
    if keep_source {
        copy_tree(&ws, &bundle.join("source"))?;
        vendor_runtime(&opts.source, &bundle.join("source"))?;
        std::fs::write(bundle.join("source/README.txt"), source_readme(opts.source_only))?;
    }
    let functions = generation["lifted_functions"].as_u64().unwrap_or(0);
    let mut manifest_data = json!({
        "format_version": 4,
        "artifact_kind": if opts.source_only { SOURCE_ONLY_KIND } else { "generated_native_game" },
        "uses_reference_port": false,
        "rom": info,
        "runtime_reads_rom": false,
        "arm7": if has_arm7 { "lifted" } else { "interpreted (generator produced no LIFTED7)" },
        "interpreter_compiled_in": opts.with_interpreter,
        "readable_names": !dictionary_tables(&opts.source).is_empty(),
        "metadata_sha256": sha256_file(&metadata)?,
        "cargo_lock_sha256": sha256_file(&ws.join("Cargo.lock"))?,
        "generation_status": generation["status"],
        "generator_id": generation["generator_id"],
        "generated_function_count": functions,
        "metadata_entries": generation["metadata"]["entries"],
        "rejected_or_absent_entries": unaccounted,
        "undecoded_sites_left_to_interpreter": generation["undecoded_sites_left_to_interpreter"],
        "generation_report": "generation.json",
        "coverage_report": "coverage.csv",
        "coverage_sha256": sha256_file(&bundle.join("coverage.csv"))?,
        "generated_source_sha256": generated_sha,
        "generated_source": if keep_source { json!("source") } else { json!(null) },
        "mods": mods.iter().map(|m| json!({ "id": m.id, "version": m.version })).collect::<Vec<_>>(),
        "assets": {
            "path": "assets",
            "format_version": mkds_builder::rip::FORMAT_VERSION,
            "files": ripped.file_count,
            "assets_sha256": ripped.manifest["assets_sha256"],
            "manifest_sha256": sha256_file(&bundle.join("assets/manifest.json"))?,
        },
    });
    let fields = manifest_data.as_object_mut().unwrap();
    match &compiled {
        None => {
            // No executable: launchers offer "Build playable game" instead of Play.
            fields.insert("playable".into(), json!(false));
            fields.insert(
                "cargo_lock".into(),
                json!("seeded from native_game/native; the first build adds the generated crates"),
            );
        }
        Some((exe, acceptance)) => {
            // Windows: a name players recognise (and a fresh one: Windows caches an exe's name and icon by its path,
            // and `game.exe` was cached by earlier builds without an icon).
            let exe_name = if cfg!(windows) { GAME_EXE.to_string() } else { exe.file_name().unwrap().to_string_lossy().into_owned() };
            std::fs::copy(exe, bundle.join(&exe_name))?;
            // Saves and settings live in the install's Saves/ and System/ (see `paths`). A game folder copied on its own
            // keeps them beside it once a `data/` folder is created there.
            let acceptance_name = match acceptance {
                Some(a) => {
                    let name = a.file_name().unwrap().to_string_lossy().into_owned();
                    std::fs::copy(a, bundle.join(&name))?;
                    Some(name)
                }
                None => None,
            };
            // No launcher copy in the game folder: the game starts on its own (double-click), and the launcher that
            // built it plays it. (A copy named play.exe used to start a second, empty install inside the game.)
            fields.insert("playable".into(), json!(true));
            fields.insert("executable".into(), json!(exe_name));
            fields.insert("launch_args".into(), json!(["--assets", "{assets}"]));
            fields.insert("executable_sha256".into(), json!(sha256_file(exe)?));
            fields.insert("build_profile".into(), json!("release"));
            fields.insert("acceptance_tool".into(), json!(acceptance_name));
        }
    }
    std::fs::write(
        bundle.join("manifest.json"),
        serde_json::to_string_pretty(&manifest_data).unwrap() + "\n",
    )?;
    replace_bundle(&bundle, &output, &stage.path().join("previous"))?;
    log(format!(
        "{}: {} ({functions} generated functions, status {})",
        if opts.source_only { "Source and assets" } else { "Native build" },
        output.display(),
        generation["status"].as_str().unwrap_or("unknown")
    ));
    Ok(output)
}

/// `source/README.txt`: what is where, then how to build it. A source-only folder's Cargo.lock does not list the
/// generated crates yet, so its first build cannot be `--locked`.
fn source_readme(source_only: bool) -> String {
    let build = if source_only {
        "Build the playable game (from this folder; it can be moved anywhere first; needs Rust, https://rustup.rs):
    cargo build --release
          The first build adds the generated crates (local folders) to Cargo.lock; every other dependency stays
          at the version locked there. Later builds can add --locked --offline.
          Or let the MKDSrust launcher do it: choose \"Playable PC game\" on Home and build.
"
    } else {
        "Rebuild (from this folder; it can be moved anywhere first):
    cargo build --release --locked --offline     (drop --offline on a machine without cached dependencies)
"
    };
    format!("{SOURCE_README}{build}{SOURCE_README_TAIL}")
}

/// Placed in the bundle's `source/`: how to read and rebuild the generated code.
const SOURCE_README: &str = "This is the Rust generated on your machine from your own ROM by mkds_builder.

code_<area>/  the game's code by area (code_kart, code_item, code_menu_1, code_sys_gfx, code_misc, ...; an
          area too big for one crate is split into _1, _2, ...), one Rust function per ROM function, in two versions:
          - the readable version (named after the function, e.g. `os_sleep_thread`, or `sub_<segment>_<address>`):
            registers as local variables, if/loop/match control flow, calls commented with the names the
            project's research found, and known struct fields read through named accessors
            (`kart::racer_index(m, r4)`). This is the version that runs at each function's entry.
          - the exact translation `f_<segment>_<address>` (a loop over the ARM blocks): the readable version
            continues there when control does something unusual (a thread switch, a computed jump).
          Both behave identically; each charges the same instruction budget at every original block.
layout/   the research structs: each a module with its field offsets and the accessors the code uses
          (each accessor is exactly the memory access it replaces)
lifted/   the table of all functions (both versions) and the ROM/metadata hashes they came from
game/     the program: checks your files, then runs the code on the native host
tiers.csv  every function: address, tier (T1 readable / T0 exact only), Rust name, crate, reason
coverage.csv / generation.json  every function the generator was given and what happened to it

How to read it: open tiers.csv, find a function by name, then its crate code_<area>/src/lib.rs.
`budget!(..)` lines keep the console's timing; `spill!()`/`reload!()` keep the CPU registers exact around
calls; `R::ld32`/`R::st32` etc. are the game's memory accesses (DS addresses).

runtime/  the MKDSrust runtime this code builds against (recomp, mkds_native, mkds_builder; GPL-3.0-or-later),
          copied here so the folder is self-contained.

";
const SOURCE_README_TAIL: &str = "Environment switches when running: MKDS_T1=off (exact translations only), MKDS_FLAT=1 (no fibers).
This code is derived from copyrighted game data: keep it for your own use and do not distribute it.
";

/// `main.rs` of the generated `game` crate: runs the generated code from the ripped assets only (the
/// ROM is never opened). `@ASSETS_SHA256@` is the rip's `assets_sha256`, `@ARM7@` the ARM7 entry path.
/// The game crate's build script: links `game.res` (icon, version) into the Windows executable.
const GAME_BUILD_RS: &str = r#"fn main() {
    println!("cargo:rerun-if-changed=game.res");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let res = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("game.res");
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
"#;

/// The generated game's `main.rs` before its placeholders are filled (tests).
#[cfg(test)]
pub(crate) fn game_main_template() -> String {
    GAME_MAIN.to_string()
}

const GAME_MAIN: &str = r#"//! Generated by the ROM builder: runs the game code generated from your ROM, reading the game's files
//! from the ripped assets folder (the ROM itself is not opened).
//! Double-click it to play (the assets folder beside it is used), or:
//! `game --assets <folder> [--arm7-interpreted] [--headless --instructions N] [--frames N] [--mute] [--capture DIR] [--input-script CSV]`
//! `[--race course=<id|name>,character=N,kart=N,racers=N] [--list-courses]` (start a race directly, for mod testing)
//! The ARM7 (sound/system CPU) runs from generated code; `--arm7-interpreted` is a diagnostics fallback only.
/// The ripped assets this game was built with (`assets_sha256` of the rip manifest).
pub const ASSETS_SHA256: &str = "@ASSETS_SHA256@";

fn run() -> Result<(), String> {
    run_args(std::env::args().skip(1).collect())
}

/// The game with these command-line arguments (Android passes `--assets <folder>` itself).
pub fn run_args(args: Vec<String>) -> Result<(), String> {
    let (mut assets, mut arm7_interpreted, mut rest) = (None, false, Vec::new());
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--assets" => assets = Some(std::path::PathBuf::from(args.next().ok_or("--assets needs a folder")?)),
            "--arm7-interpreted" => arm7_interpreted = true,
            "--arm7-lifted" => {} // the default; accepted for older launch scripts
            _ => rest.push(a),
        }
    }
    // Double-clicked: the assets folder beside the game.
    let assets = match assets {
        Some(a) => a,
        None => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let assets = exe.with_file_name("assets");
            #[cfg(windows)]
            if std::env::var_os("MKDS_VERBOSE").is_none_or(|v| v != "1") {
                // Start again without a console window, logging to logs/game.log as the launcher does.
                use std::os::windows::process::CommandExt;
                let logs = exe.with_file_name("logs");
                std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
                let log = std::fs::File::create(logs.join("game.log")).map_err(|e| e.to_string())?;
                std::process::Command::new(&exe)
                    .arg("--assets")
                    .arg(&assets)
                    .args(std::env::args().skip(1))
                    .creation_flags(0x08000000)
                    .stdout(log.try_clone().map_err(|e| e.to_string())?)
                    .stderr(log)
                    .spawn()
                    .map_err(|e| e.to_string())?;
                return Ok(());
            }
            assets
        }
    };
    if !assets.join("manifest.json").is_file() {
        return Err(format!("No game assets in {}: usage: game [--assets <folder>] [--arm7-interpreted] [runtime options]", assets.display()));
    }
    let mut options = mkds_native::Options::from_args(rest)?;
    options.mods = vec![@MODS@];
    let report = if arm7_interpreted {
        @INTERPRETED@
    } else {
        @ARM7@
    };
    eprintln!("{report:?}");
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
"#;

/// Start of `main` in a `MKDS_TIMING=native` build (Block 5.4): the ARM9 code has no instruction budget, so
/// time may only come from the native services; they are switched on unless the caller chose otherwise.
const HACK_MAIN: &str = "    // Built from a ROM hack: code it loads from its own files runs on the interpreter.
    recomp::dispatch::interpret_unlifted();
";

const NATIVE_TIMING_MAIN: &str = "    // Block 5.4: built with --timing native
    unsafe { std::env::set_var(\"MKDS_TIMING\", \"native\") };
    for k in [\"MKDS_HW_TIME\", \"MKDS_HW_ARM7\", \"MKDS_HW_FS\", \"MKDS_HW_SND\"] {
        if std::env::var_os(k).is_none() {
            unsafe { std::env::set_var(k, \"native\") };
        }
    }
";

/// `--arm7-interpreted` in a diagnostics build (`--with-interpreter`).
const INTERPRETED_ARM7: &str = "eprintln!(\"Diagnostics: ARM7 interpreted (not the shipped configuration).\");\n        mkds_native::run_from_assets(&assets, lifted::ROM_SHA256, ASSETS_SHA256, lifted::LIFTED, lifted::SEGMENT_SIGS, options)?";
/// `--arm7-interpreted` in a shipped build: there is no interpreter to fall back to.
const NO_INTERPRETER: &str = "return Err(\"This game was built without the interpreter; rebuild with --with-interpreter for diagnostics.\".into())";

/// LEGACY/REFERENCE ONLY: builds the frozen hand-written port (`3_hand_port/game/`). Not ROM-driven code;
/// reachable only through the explicit `--reference-port` option.
pub fn build(
    info: &RomInfo,
    opts: &Options,
    log: &mut dyn FnMut(String),
) -> Result<PathBuf, BuildError> {
    if !info.reference_match && !opts.allow_unverified {
        return err(
            "This ROM differs from the reference. For an experimental modified-ROM build, allow unverified ROMs.",
        );
    }
    if sha256_file(Path::new(&info.path))? != info.sha256 {
        return err("ROM changed after inspection; inspect it again.");
    }
    let output = if opts.output.is_absolute() {
        opts.output.clone()
    } else {
        std::env::current_dir()?.join(&opts.output)
    };
    if output.exists() && std::fs::read_dir(&output)?.next().is_some() {
        return err(format!(
            "Output must be empty; choose a new directory: {}",
            output.display()
        ));
    }
    let manifest = opts.source.join("3_hand_port/game/Cargo.toml");
    let lock = opts.source.join("3_hand_port/game/Cargo.lock");
    if !manifest.is_file() || !lock.is_file() {
        return err(
            "Source checkout must contain 3_hand_port/game/Cargo.toml and 3_hand_port/game/Cargo.lock.",
        );
    }
    let cargo = cargo_path()?;
    let mut args: Vec<String> = ["build", "--release", "--locked", "--manifest-path"]
        .map(String::from)
        .into();
    args.push(manifest.to_string_lossy().into_owned());
    args.push("--message-format=json-render-diagnostics".into());
    if opts.offline {
        args.push("--offline".into());
    }
    log("Building the Rust port; Cargo may download locked dependencies.".into());
    let mut command = Command::new(&cargo);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .args(&args)
        .current_dir(&opts.source)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Drain stderr on its own thread so a full pipe can never stall Cargo.
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let stdout_tx = tx.clone();
    let stdout = child.stdout.take().unwrap();
    let stdout_reader = std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = stdout_tx.send(l);
        }
    });
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(l);
        }
    });
    let mut executable: Option<PathBuf> = None;
    for line in BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
    {
        while let Ok(l) = rx.try_recv() {
            log(l);
        }
        match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(ev) => match ev["reason"].as_str() {
                Some("compiler-artifact")
                    if ev["target"]["name"] == "mkds_game" && ev["executable"].is_string() =>
                {
                    executable = ev["executable"].as_str().map(PathBuf::from);
                }
                Some("compiler-message") => {
                    if let Some(r) = ev["message"]["rendered"].as_str() {
                        log(r.trim_end().to_string());
                    }
                }
                _ => {}
            },
            Err(_) => log(line),
        }
    }
    let _ = reader.join();
    let _ = stdout_reader.join();
    while let Ok(l) = rx.try_recv() {
        log(l);
    }
    if !child.wait()?.success() {
        return err(
            "Cargo build failed; no bundle was produced. If Windows reports access denied on mkds_game.exe, close the running game and retry.",
        );
    }
    let Some(executable) = executable.filter(|e| e.is_file()) else {
        return err("Cargo did not report a built mkds_game executable.");
    };
    // Stage beside the destination, then rename into place.
    let parent = output
        .parent()
        .ok_or_else(|| BuildError("Output has no parent directory.".into()))?;
    std::fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix("mkds-stage-")
        .tempdir_in(parent)?;
    let bundle = stage.path().join("bundle");
    std::fs::create_dir(&bundle)?;
    let exe_name = executable
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    std::fs::copy(&executable, bundle.join(&exe_name))?;
    // The builder doubles as the launcher: copy ourselves next to the game.
    let launcher_name = if cfg!(windows) { "play.exe" } else { "play" };
    std::fs::copy(std::env::current_exe()?, bundle.join(launcher_name))?;
    let provenance = json!({
        "format_version": 1, "rom": info, "executable": exe_name, "launcher": launcher_name,
        "executable_sha256": sha256_file(&executable)?, "cargo_lock_sha256": sha256_file(&lock)?,
        "build_command": args, "assets": "read directly from external ROM; no extraction",
    });
    std::fs::write(
        bundle.join("manifest.json"),
        serde_json::to_string_pretty(&provenance).unwrap() + "\n",
    )?;
    if output.exists() {
        std::fs::remove_dir(&output)?; // only an empty directory is ever removed
    }
    std::fs::rename(&bundle, &output)?;
    log(format!("Built: {}", output.display()));
    Ok(output)
}

/// Launcher mode: verify the ROM hash recorded in the bundle, then run the game.
pub fn launch(bundle: &Path, extra: &[String]) -> Result<i32, BuildError> {
    launch_with_env(bundle, extra, &[])
}

/// Launch with child-only environment overrides; None removes an inherited variable.
pub fn launch_with_env(
    bundle: &Path,
    extra: &[String],
    env: &[(&str, Option<&str>)],
) -> Result<i32, BuildError> {
    launch_impl(bundle, extra, env, true).map(|code| code.unwrap_or(0))
}

/// Starts the game (verified like [`launch_with_env`], logging to `logs/game.log`, no console) and returns at once:
/// for desktop shortcuts, where the starter exits while the game runs.
#[allow(dead_code)] // used by the launcher (desktop shortcut), not by this binary
pub fn launch_detached(bundle: &Path, extra: &[String], env: &[(&str, Option<&str>)]) -> Result<(), BuildError> {
    let env: Vec<_> = env.iter().filter(|(k, _)| *k != "MKDS_VERBOSE").copied().chain([("MKDS_VERBOSE", Some("0"))]).collect();
    launch_impl(bundle, extra, &env, false).map(|_| ())
}

fn launch_impl(
    bundle: &Path,
    extra: &[String],
    env: &[(&str, Option<&str>)],
    wait: bool,
) -> Result<Option<i32>, BuildError> {
    let m: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bundle.join("manifest.json"))?)
            .map_err(|e| BuildError(format!("Bad manifest: {e}")))?;
    if m["artifact_kind"] == SOURCE_ONLY_KIND {
        return err("This folder holds the game's source and assets only. Build the playable PC game to play.");
    }
    let rom = m["rom"]["path"]
        .as_str()
        .ok_or_else(|| BuildError("Manifest lacks ROM path.".into()))?;
    if let Some(recorded) = m["assets"]["assets_sha256"].as_str() {
        let got = mkds_builder::rip::verify(
            &bundle.join(m["assets"]["path"].as_str().unwrap_or("assets")),
        )?;
        if got != recorded {
            return err(
                "Assets differ from the ones this game was built with. Rebuild from your ROM.",
            );
        }
    }
    // Bundles whose game reads the ROM (`{rom}` in launch_args, or legacy without launch_args) need it
    // unchanged; ROM-free bundles rely on the verified assets instead.
    let needs_rom = match m["launch_args"].as_array() {
        Some(a) => a.iter().any(|v| v == "{rom}"),
        None => true,
    };
    if needs_rom {
        let want = m["rom"]["sha256"].as_str().unwrap_or_default();
        if !Path::new(rom).is_file() {
            return err(format!(
                "The ROM this bundle was built from is missing: {rom}"
            ));
        }
        if sha256_file(Path::new(rom))? != want {
            return err("ROM changed since build; run the ROM builder again.");
        }
    }
    let exe = m["executable"]
        .as_str()
        .ok_or_else(|| BuildError("Manifest lacks executable.".into()))?;
    if exe.contains(['/', '\\']) {
        return err("Manifest executable must be a plain file name.");
    }
    let mut command = launch_command(bundle, &m, exe, rom, extra);
    for (key, value) in env {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    let verbose = env.iter().rev().find(|(k, _)| *k == "MKDS_VERBOSE")
        .map(|(_, v)| *v == Some("1"))
        .unwrap_or_else(|| std::env::var("MKDS_VERBOSE").as_deref() == Ok("1"));
    #[cfg(windows)]
    let _console = GameConsole::new(verbose);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(if verbose { 0 } else { 0x08000000 });
    }
    let logs = bundle.join("logs");
    std::fs::create_dir_all(&logs)?;
    if logs.join("game.log.3").exists() { std::fs::remove_file(logs.join("game.log.3"))?; }
    for (from, to) in [("game.log.2", "game.log.3"), ("game.log.1", "game.log.2"), ("game.log", "game.log.1")] {
        if logs.join(from).exists() { std::fs::rename(logs.join(from), logs.join(to))?; }
    }
    let file = std::fs::File::create(logs.join("game.log"))?;
    if !verbose {
        // The game writes its log itself: it keeps running normally if whoever started it (the launcher) closes.
        command.stdout(Stdio::from(file.try_clone()?)).stderr(Stdio::from(file));
        let mut child = command.spawn()?;
        if !wait {
            return Ok(None);
        }
        return Ok(Some(child.wait()?.code().unwrap_or(1)));
    }
    // Verbose: also echo to a console window, which needs this process to copy the output.
    let log = std::sync::Arc::new(std::sync::Mutex::new(file));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    fn drain<R: std::io::Read + Send + 'static>(mut reader: R, log: std::sync::Arc<std::sync::Mutex<std::fs::File>>, verbose: bool, stderr: bool) -> std::thread::JoinHandle<std::io::Result<()>> {
        std::thread::spawn(move || {
            use std::io::Write;
            let mut buffer = [0; 8192];
            loop {
                let n = reader.read(&mut buffer)?;
                if n == 0 { return Ok(()); }
                log.lock().unwrap().write_all(&buffer[..n])?;
                if verbose {
                    // CONOUT$ also works when the parent is the GUI launcher.
                    #[cfg(windows)]
                    if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") { let _ = console.write_all(&buffer[..n]); }
                    #[cfg(not(windows))]
                    if stderr { let _ = std::io::stderr().write_all(&buffer[..n]); }
                    else { let _ = std::io::stdout().write_all(&buffer[..n]); }
                    let _ = stderr;
                }
            }
        })
    }
    let stdout = drain(child.stdout.take().unwrap(), log.clone(), verbose, false);
    let stderr = drain(child.stderr.take().unwrap(), log, verbose, true);
    let status = child.wait()?;
    for worker in [stdout, stderr] { worker.join().map_err(|_| BuildError("Game log worker panicked".into()))??; }
    Ok(Some(status.code().unwrap_or(1)))
}

/// The game command for a verified bundle: `launch_args` from the manifest with `{rom}` (the verified
/// ROM) and `{assets}` (the bundle's ripped assets) substituted, then the user's extra arguments.
/// Bundles without `launch_args` (the legacy reference port) get `extra --rom <rom>`.
fn launch_command(
    bundle: &Path,
    m: &serde_json::Value,
    exe: &str,
    rom: &str,
    extra: &[String],
) -> Command {
    let mut command = Command::new(bundle.join(exe));
    if let Some(data) = mkds_builder::paths::data_dir() { command.env("MKDS_DATA_DIR", data); }
    match m["launch_args"].as_array() {
        Some(template) => {
            let assets = bundle.join(m["assets"]["path"].as_str().unwrap_or("assets"));
            for a in template.iter().filter_map(|a| a.as_str()) {
                match a {
                    "{rom}" => command.arg(rom),
                    "{assets}" => command.arg(&assets),
                    other => command.arg(other),
                };
            }
            command.args(extra);
        }
        None => {
            command.args(extra).arg("--rom").arg(rom);
        }
    }
    for key in ["MKDS_HW_FS", "MKDS_HW_ARM7", "MKDS_HW_TIME", "MKDS_HW_SND"] {
        if std::env::var_os(key).is_none() {
            command.env(key, "native");
        }
    }
    command.current_dir(bundle);
    command
}

/// The function dictionary's tables in `source`, in override order: `dictionary/functions.csv` (exported
/// from the mapping work), then the other `dictionary/*.csv` tables (hand-refined: SDK, game systems) by
/// name. Missing dictionary tables simply leave functions unnamed.
fn dictionary_tables(source: &Path) -> Vec<PathBuf> {
    let dir = source.join("dictionary");
    let base = dir.join("functions.csv");
    let mut refined: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        // name tables only: `sdk_*.csv` and `game_*.csv` (fields, field uses and globals are layout tables)
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            n.ends_with(".csv") && (n.starts_with("sdk_") || n.starts_with("game_"))
        })
        .collect();
    refined.sort();
    let tables: Vec<PathBuf> = [base]
        .into_iter()
        .filter(|p| p.is_file())
        .chain(refined)
        .collect();
    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_build_cache_keeps_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let c = dir.path();
        for f in ["0ea8a91a0ae3e9db/target/a.rlib", "gen-target/b", "android/83b793f8bd623c59/c", "android/ndk/android-ndk-r28c/complete", "cargo/registry/d", "tmp/e", "stray.txt"] {
            let p = c.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, [0u8; 10]).unwrap();
        }
        assert_eq!(build_cache_size(c), 40);
        assert_eq!(clear_build_cache(c).unwrap(), 40);
        for gone in ["0ea8a91a0ae3e9db", "gen-target", "android/83b793f8bd623c59", "stray.txt"] {
            assert!(!c.join(gone).exists(), "{gone}");
        }
        for kept in ["android/ndk/android-ndk-r28c/complete", "cargo/registry/d", "tmp/e"] {
            assert!(c.join(kept).exists(), "{kept}");
        }
        assert!(!c.join("build.lock").exists());
        assert_eq!(build_cache_size(c), 0);
        // a running build holds the cache
        let held = lock_cache(c).unwrap();
        assert!(clear_build_cache(c).is_err());
        drop(held);
        assert_eq!(clear_build_cache(dir.path().join("missing").as_path()).unwrap(), 0);
    }

    #[test]
    fn stale_build_lock_is_taken_over() {
        let d = tempfile::tempdir().unwrap();
        // A process id that is not running (ids are multiples of 4 on Windows; this one is far beyond any in use).
        std::fs::write(d.path().join("build.lock"), "pid 4294967292
").unwrap();
        let lock = lock_cache(d.path()).unwrap();
        assert!(lock_cache(d.path()).is_err(), "a live lock still blocks");
        drop(lock);
        assert!(!d.path().join("build.lock").exists());
    }

    #[test]
    fn staged_source_is_self_contained() {
        let d = tempfile::tempdir().unwrap();
        let checkout = d.path().join("checkout");
        for (file, text) in [
            (
                "build_tool/Cargo.toml",
                "[package]\nname = \"mkds_builder\"\n",
            ),
            ("build_tool/src/lib.rs", ""),
            ("build_tool/target/junk", "x"),
            ("native_game/Cargo.toml", "[package]\nname = \"recomp\"\n"),
            ("native_game/tests/t.rs", ""),
            (
                "native_game/native/Cargo.toml",
                "[package]\nname = \"mkds_native\"\n",
            ),
            ("native_game/native/src/bin/race_check.rs", ""),
            ("LICENSE", "GPL"),
            ("assets/branding/icon.png", "png"),
            ("assets/other/big.bin", "x"),
        ] {
            let path = checkout.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let canon = checkout.canonicalize().unwrap();
        let q = |rel: &str| {
            format!(
                "{:?}",
                canon
                    .join(rel)
                    .to_string_lossy()
                    .trim_start_matches(r"\?\")
                    .to_string()
            )
        };
        let source = d.path().join("bundle/source");
        std::fs::create_dir_all(source.join("game/src/bin")).unwrap();
        std::fs::create_dir_all(source.join("code_kart_1")).unwrap();
        std::fs::write(source.join("Cargo.toml"), "[workspace]
members = [\"game\", \"code_kart_1\"]
resolver = \"3\"
").unwrap();
        std::fs::write(
            source.join("game/Cargo.toml"),
            format!("[dependencies]\nrecomp = {{ path = {} }}\nlifted = {{ path = \"../lifted\" }}\nmkds_native = {{ path = {} }}\n", q("native_game"), q("native_game/native")),
        )
        .unwrap();
        std::fs::write(
            source.join("game/src/bin/acceptance.rs"),
            format!(
                "#[path = {}]\nmod race_check;\n",
                q("native_game/native/src/bin/race_check.rs")
            ),
        )
        .unwrap();
        std::fs::write(
            source.join("code_kart_1/Cargo.toml"),
            format!(
                "[dependencies]\nrecomp = {{ path = {} }}\n",
                q("native_game")
            ),
        )
        .unwrap();
        vendor_runtime(&checkout, &source).unwrap();
        let game = std::fs::read_to_string(source.join("game/Cargo.toml")).unwrap();
        assert!(
            game.contains("recomp = { path = \"../runtime/native_game\" }"),
            "{game}"
        );
        assert!(
            game.contains("mkds_native = { path = \"../runtime/native_game/native\" }"),
            "{game}"
        );
        assert!(game.contains("lifted = { path = \"../lifted\" }"));
        let acc = std::fs::read_to_string(source.join("game/src/bin/acceptance.rs")).unwrap();
        assert!(
            acc.contains(
                "#[path = \"../../../runtime/native_game/native/src/bin/race_check.rs\"]"
            ),
            "{acc}"
        );
        let kart = std::fs::read_to_string(source.join("code_kart_1/Cargo.toml")).unwrap();
        assert!(kart.contains("\"../runtime/native_game\""), "{kart}");
        assert!(
            source
                .join("runtime/native_game/native/src/bin/race_check.rs")
                .is_file()
        );
        assert!(source.join("runtime/LICENSE").is_file());
        assert!(source.join("runtime/assets/branding/icon.png").is_file());
        assert!(!source.join("runtime/assets/other").exists());
        let ws = std::fs::read_to_string(source.join("Cargo.toml")).unwrap();
        assert!(ws.starts_with("[workspace]
exclude = [\"runtime\"]
"), "{ws}");
        assert!(!source.join("runtime/build_tool/target").exists());
        assert!(source.join("runtime/native_game/tests/t.rs").is_file());
    }


    #[cfg(windows)]
    #[test]
    fn game_streams_are_logged_and_three_previous_runs_are_rotated() {
        let d = tempfile::tempdir().unwrap();
        let system = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(Path::new(&system).join("System32/cmd.exe"), d.path().join("probe.exe")).unwrap();
        let m = json!({"rom":{"path":"unused"},"executable":"probe.exe", "launch_args":["/C", "echo stdout-probe & echo stderr-probe 1>&2"]});
        std::fs::write(d.path().join("manifest.json"), m.to_string()).unwrap();
        for _ in 0..4 { assert_eq!(launch_with_env(d.path(), &[], &[("MKDS_VERBOSE", Some("0"))]).unwrap(), 0); }
        for name in ["game.log", "game.log.1", "game.log.2", "game.log.3"] {
            let log = std::fs::read_to_string(d.path().join("logs").join(name)).unwrap();
            assert!(log.contains("stdout-probe")); assert!(log.contains("stderr-probe"));
        }
        assert!(!d.path().join("logs/game.log.4").exists());
    }

    #[test]
    fn portable_gnu_links_with_lld_and_llvm_dlltool() {
        let t = Toolchain::portable_gnu(Path::new("C:/tc dir"), Path::new("C:/tc dir/llvm-mingw"));
        assert_eq!(t.rustc, Path::new("C:/tc dir/bin/rustc.exe"));
        let f = &t.rustflags;
        assert!(f.iter().all(|a| !a.contains("--target")));
        assert!(f[0].starts_with("-Cdlltool=C:/tc dir/llvm-mingw") && f[0].ends_with("x86_64-w64-mingw32-dlltool.exe"));
        assert!(f[1].starts_with("-Clinker=C:/tc dir") && f[1].contains("x86_64-pc-windows-gnu") && f[1].ends_with("rust-lld.exe"));
        assert_eq!(f[2..4], ["-Clinker-flavor=ld.lld", "-Clink-self-contained=yes"]);
        // C++ (Luau) links llvm-mingw's libc++ statically
        assert!(f[4].starts_with("-Clink-arg=-LC:/tc dir/llvm-mingw") && f[5].ends_with("libc++abi.a") && f[6].ends_with("libunwind.a"));
        assert!(t.env.iter().any(|(k, v)| *k == "CXXSTDLIB" && v.to_str() == Some("static:-bundle=c++")));
        assert!(t.env.iter().any(|(k, v)| *k == "CARGO_HOME" && v == Path::new("C:/tc dir/cargo-home")));
        for k in ["RUSTC_WRAPPER", "CARGO_BUILD_TARGET", "cargo_build_rustc_wrapper", "CARGO_HOME",
            "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER", "CARGO_PROFILE_RELEASE_LTO", "RUSTUP_TOOLCHAIN"] {
            assert!(user_build_setting(k), "{k}");
        }
        for k in ["PATH", "HTTPS_PROXY", "CARGO_HTTP_PROXY", "CARGO_NET_GIT_FETCH_WITH_CLI", "MKDS_ROM"] {
            assert!(!user_build_setting(k), "{k}");
        }
        assert!(t.path.iter().any(|p| p.ends_with("self-contained")));
        assert!(t.path.contains(&Path::new("C:/tc dir/llvm-mingw").join("bin")));
    }

    #[test]
    fn dictionary_tables_come_in_override_order() {
        let d = tempfile::tempdir().unwrap();
        assert!(dictionary_tables(d.path()).is_empty());
        let dict = d.path().join("dictionary");
        std::fs::create_dir(&dict).unwrap();
        for f in [
            "sdk_functions.csv",
            "functions.csv",
            "game_karts.csv",
            "structs.csv",
            "fields.csv",
            "globals.csv",
            "export.py",
        ] {
            std::fs::write(dict.join(f), "").unwrap();
        }
        let names: Vec<_> = dictionary_tables(d.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["functions.csv", "game_karts.csv", "sdk_functions.csv"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn staged_unix_executable_launches_with_spaced_paths_and_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let source = d.path().join("source files");
        let bundle = d.path().join("bundle with spaces");
        std::fs::create_dir(&source).unwrap();
        let game = source.join("game");
        std::fs::write(
            &game,
            "#!/bin/sh\n[ \"$1\" = '--label' ] && [ \"$2\" = 'two words' ] || exit 9\nexit 23\n",
        )
        .unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        copy_tree(&source, &bundle).unwrap();
        assert_ne!(
            std::fs::metadata(bundle.join("game"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        let m = json!({"rom": {"path": "absent.nds"}, "executable": "game", "launch_args": []});
        std::fs::write(bundle.join("manifest.json"), m.to_string()).unwrap();
        // Linux: while another test thread forks, a script just written can be briefly "busy" (ETXTBSY, os error
        // 26: the child holds the still-open write descriptor until it execs). That is the test harness, not the
        // launcher, so try again.
        let mut result = launch(&bundle, &["--label".into(), "two words".into()]);
        for _ in 0..50 {
            if !matches!(&result, Err(e) if e.0.contains("os error 26")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            result = launch(&bundle, &["--label".into(), "two words".into()]);
        }
        assert_eq!(result.unwrap(), 23);
    }

    #[test]
    fn launcher_rejects_path_like_executable_names() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let m = json!({"rom": {"path": rom, "sha256": sha256_file(&rom).unwrap()}, "executable": "sub/evil.exe"});
        std::fs::write(d.path().join("manifest.json"), m.to_string()).unwrap();
        assert!(launch(d.path(), &[]).is_err());
    }

    fn fake_info(rom: &Path, reference_match: bool) -> RomInfo {
        RomInfo {
            path: rom.to_string_lossy().into_owned(),
            size: 3,
            game_code: "AMCE".into(),
            revision: 0,
            sha256: sha256_file(rom).unwrap(),
            arm9_sha256: String::new(),
            compatibility: "test".into(),
            reference_match,
            file_count: 0,
            courses: vec![],
        }
    }

    fn options(source: &Path, output: &Path) -> RecompileOptions {
        RecompileOptions {
            mods: Vec::new(),
            source: source.to_path_buf(),
            output: output.to_path_buf(),
            allow_unverified: false,
            offline: true,
            allow_incomplete: false,
            keep_source: false,
            with_acceptance: false,
            jobs: None,
            cache_dir: None,
            with_interpreter: false,
            generator: None,
            source_only: false,
            readable_layout: false,
            runtime_pack: None,
        }
    }

    #[test]
    fn source_only_uses_the_given_generator_and_never_needs_cargo() {
        let d = tempfile::tempdir().unwrap();
        let generator = d.path().join("mkds_gen.exe");
        std::fs::write(&generator, b"").unwrap();
        let no_cargo = err::<PathBuf>("Cargo is missing.");
        assert_eq!(
            generator_plan(Some(&generator), &no_cargo, true).unwrap(),
            GeneratorPlan::Given(generator.clone())
        );
        // no generator and no toolchain: a clear message before anything is ripped
        let e = generator_plan(None, &no_cargo, true).unwrap_err().0;
        assert!(e.contains("generator that comes with the release launcher"), "{e}");
        let e = generator_plan(Some(&d.path().join("missing.exe")), &no_cargo, true).unwrap_err().0;
        assert!(e.contains("release launcher"), "{e}");
        // a playable build reports the missing toolchain itself
        assert_eq!(generator_plan(None, &no_cargo, false).unwrap_err().0, "Cargo is missing.");
        let cargo = Ok(PathBuf::from("cargo"));
        assert_eq!(generator_plan(None, &cargo, true).unwrap(), GeneratorPlan::Build("cargo".into()));
    }

    #[test]
    fn source_only_refuses_the_acceptance_tool() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let out = d.path().join("out");
        let mut opts = options(d.path(), &out);
        opts.source_only = true;
        opts.with_acceptance = true;
        let e = recompile(&fake_info(&rom, true), &opts, &mut |_| {}).unwrap_err().0;
        assert!(e.contains("acceptance"), "{e}");
        assert!(!out.exists());
    }

    #[test]
    fn source_only_folder_is_recognised_and_not_launched() {
        let d = tempfile::tempdir().unwrap();
        let m = json!({"artifact_kind": SOURCE_ONLY_KIND, "playable": false, "rom": {"path": "x.nds", "sha256": "00"}});
        std::fs::write(d.path().join("manifest.json"), m.to_string()).unwrap();
        assert!(is_source_only(d.path()));
        let e = launch(d.path(), &[]).unwrap_err().0;
        assert!(e.contains("source and assets only"), "{e}");
        let other = tempfile::tempdir().unwrap();
        assert!(!is_source_only(other.path()));
    }

    #[test]
    fn source_only_readme_does_not_promise_a_locked_first_build() {
        let only = source_readme(true);
        let playable = source_readme(false);
        assert!(only.starts_with(SOURCE_README) && playable.starts_with(SOURCE_README));
        assert!(!only.contains("--locked --offline     ("), "the seeded lock lacks the generated crates");
        assert!(only.contains("cargo build --release\n"));
        assert!(playable.contains("cargo build --release --locked --offline"));
        assert!(only.ends_with(SOURCE_README_TAIL) && playable.ends_with(SOURCE_README_TAIL));
    }

    #[test]
    fn native_build_refuses_unverified_rom_without_opt_in() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let out = d.path().join("out");
        let e = recompile(
            &fake_info(&rom, false),
            &options(d.path(), &out),
            &mut |_| {},
        );
        assert!(e.unwrap_err().0.contains("differs from the reference"));
        assert!(!out.exists());
    }

    #[test]
    fn native_build_detects_changed_rom_and_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let info = fake_info(&rom, true);
        std::fs::write(&rom, b"changed").unwrap();
        let out = d.path().join("out");
        let e = recompile(&info, &options(d.path(), &out), &mut |_| {});
        assert!(e.unwrap_err().0.contains("ROM changed"));
        assert!(!out.exists());
    }

    #[test]
    fn native_build_never_touches_a_nonempty_output() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let out = d.path().join("out");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(out.join("keep.txt"), b"mine").unwrap();
        let e = recompile(
            &fake_info(&rom, true),
            &options(d.path(), &out),
            &mut |_| {},
        );
        assert!(e.unwrap_err().0.contains("Output must be empty"));
        assert_eq!(std::fs::read(out.join("keep.txt")).unwrap(), b"mine");
    }

    #[test]
    fn native_build_needs_a_real_checkout() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        let out = d.path().join("out");
        let e = recompile(
            &fake_info(&rom, true),
            &options(d.path(), &out),
            &mut |_| {},
        );
        assert!(e.unwrap_err().0.contains("Source checkout needs"));
        assert!(!out.exists());
    }

    #[test]
    fn launcher_substitutes_verified_rom_into_manifest_args() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("x.nds");
        std::fs::write(&rom, b"abc").unwrap();
        // the "game" is the builder's own test harness exiting 0 regardless of arguments
        let m = json!({"rom": {"path": rom, "sha256": sha256_file(&rom).unwrap()},
                       "executable": "missing-game.exe", "launch_args": ["{rom}"]});
        std::fs::write(d.path().join("manifest.json"), m.to_string()).unwrap();
        // a missing executable is an error, not a silent success
        assert!(launch(d.path(), &[]).is_err());
    }

    #[test]
    fn launcher_reports_missing_rom_by_path() {
        let d = tempfile::tempdir().unwrap();
        let rom = d.path().join("gone.nds");
        let m = json!({"rom": {"path": rom, "sha256": "00"}, "executable": "game.exe"});
        std::fs::write(d.path().join("manifest.json"), m.to_string()).unwrap();
        assert!(launch(d.path(), &[]).unwrap_err().0.contains("missing"));
    }

    #[test]
    fn finds_source_upward() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("3_hand_port/game")).unwrap();
        std::fs::write(d.path().join("3_hand_port/game/Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        assert_eq!(
            find_source(&d.path().join("a/b")).as_deref(),
            Some(d.path())
        );
    }

    #[test]
    fn launch_args_substitute_rom_and_assets_then_user_arguments() {
        let bundle = Path::new("C:/bundle dir");
        let m =
            json!({"launch_args": ["--assets", "{assets}", "{rom}"], "assets": {"path": "assets"}});
        let c = launch_command(
            bundle,
            &m,
            "game.exe",
            "C:/roms/my game.nds",
            &["--mute".into()],
        );
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "--assets".to_string(),
                bundle.join("assets").to_string_lossy().into_owned(),
                "C:/roms/my game.nds".into(),
                "--mute".into()
            ]
        );
        let legacy = launch_command(bundle, &json!({}), "mkds_game.exe", "r.nds", &[]);
        let args: Vec<String> = legacy
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec!["--rom", "r.nds"]);
    }

    #[test]
    fn sync_rewrites_only_changed_files_and_removes_stale_ones() {
        let d = tempfile::tempdir().unwrap();
        let (src, dst) = (d.path().join("src"), d.path().join("dst"));
        std::fs::create_dir_all(src.join("part_00/src")).unwrap();
        std::fs::write(src.join("part_00/src/lib.rs"), "same").unwrap();
        std::fs::write(src.join("Cargo.toml"), "v1").unwrap();
        assert_eq!(sync_tree(&src, &dst).unwrap(), (2, 0, 0));
        let before = std::fs::metadata(dst.join("part_00/src/lib.rs"))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(src.join("Cargo.toml"), "v2").unwrap();
        std::fs::create_dir_all(dst.join("part_99")).unwrap();
        std::fs::create_dir_all(dst.join("target/keep")).unwrap();
        assert_eq!(sync_tree(&src, &dst).unwrap(), (1, 1, 1));
        let after = std::fs::metadata(dst.join("part_00/src/lib.rs"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after, "unchanged file keeps its timestamp");
        assert_eq!(
            std::fs::read_to_string(dst.join("Cargo.toml")).unwrap(),
            "v2"
        );
        assert!(!dst.join("part_99").exists() && dst.join("target/keep").exists());
    }

    #[test]
    fn rebuild_replaces_in_place_and_keeps_player_files() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("game"), t.path().join("bundle"));
        for (dir, exe) in [(&old, "old"), (&new, "new")] {
            std::fs::create_dir_all(dir.join("assets")).unwrap();
            std::fs::write(dir.join("manifest.json"), "{}").unwrap();
            std::fs::write(dir.join("game.exe"), exe).unwrap();
        }
        std::fs::create_dir_all(old.join("data/saves")).unwrap();
        std::fs::write(old.join("data/saves/a.sav"), "save").unwrap();
        std::fs::create_dir_all(old.join("mods")).unwrap();
        std::fs::write(old.join("play.exe"), "launcher copy").unwrap();
        std::fs::create_dir_all(old.join("source")).unwrap();
        replace_bundle(&new, &old, &t.path().join("previous")).unwrap();
        assert_eq!(std::fs::read_to_string(old.join("game.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old.join("data/saves/a.sav")).unwrap(), "save");
        assert!(old.join("mods").is_dir());
        assert!(!old.join("play.exe").exists() && !old.join("source").exists());
        // Into an empty or new folder: a plain move.
        let fresh = t.path().join("fresh");
        std::fs::create_dir_all(t.path().join("b2")).unwrap();
        replace_bundle(&t.path().join("b2"), &fresh, &t.path().join("p2")).unwrap();
        assert!(fresh.is_dir());
        // Never over a folder that is not a build.
        std::fs::create_dir_all(t.path().join("docs")).unwrap();
        std::fs::write(t.path().join("docs/x.txt"), "x").unwrap();
        std::fs::create_dir_all(t.path().join("b3")).unwrap();
        assert!(replace_bundle(&t.path().join("b3"), &t.path().join("docs"), &t.path().join("p3")).is_err());
    }

    #[test]
    fn cache_lock_is_exclusive_and_released() {
        let d = tempfile::tempdir().unwrap();
        let first = lock_cache(d.path()).unwrap();
        assert!(
            lock_cache(d.path())
                .unwrap_err()
                .0
                .contains("Another build is using the cache")
        );
        drop(first);
        assert!(lock_cache(d.path()).is_ok());
    }

    #[test]
    fn rom_free_bundle_launches_without_the_rom_but_still_checks_assets() {
        let d = tempfile::tempdir().unwrap();
        let ripped = mkds_builder::rip::rip(
            &sample_rom_for_launch(),
            "00",
            &d.path().join("b"),
            &mut |_| {},
        )
        .unwrap();
        let bundle = d.path().join("b");
        let m = json!({"rom": {"path": d.path().join("gone.nds"), "sha256": "00"},
                       "executable": "missing-game.exe", "launch_args": ["--assets", "{assets}"],
                       "assets": {"path": "assets", "assets_sha256": ripped.manifest["assets_sha256"]}});
        std::fs::write(bundle.join("manifest.json"), m.to_string()).unwrap();
        // ROM absent: the launcher gets past every check and fails only to start the (missing) game
        let e = launch(&bundle, &[]).unwrap_err().0;
        assert!(!e.contains("ROM"), "{e}");
        std::fs::write(bundle.join("assets/files/a"), b"edited").unwrap();
        assert!(
            launch(&bundle, &[])
                .unwrap_err()
                .0
                .contains("Asset changed")
        );
    }

    /// Minimal ROM image for the launcher tests: header + one named file "a".
    fn sample_rom_for_launch() -> Vec<u8> {
        let mut fnt = Vec::new();
        fnt.extend_from_slice(&8u32.to_le_bytes());
        fnt.extend_from_slice(&0u16.to_le_bytes());
        fnt.extend_from_slice(&1u16.to_le_bytes());
        fnt.extend_from_slice(&[1, b'a', 0]);
        let mut rom = vec![0u8; 0x200];
        let fnt_off = rom.len() as u32;
        rom.extend_from_slice(&fnt);
        let a = rom.len() as u32;
        rom.extend_from_slice(b"xy");
        let fat_off = rom.len() as u32;
        rom.extend_from_slice(&a.to_le_bytes());
        rom.extend_from_slice(&(a + 2).to_le_bytes());
        rom[0x40..0x44].copy_from_slice(&fnt_off.to_le_bytes());
        rom[0x44..0x48].copy_from_slice(&(fnt.len() as u32).to_le_bytes());
        rom[0x48..0x4C].copy_from_slice(&fat_off.to_le_bytes());
        rom[0x4C..0x50].copy_from_slice(&8u32.to_le_bytes());
        rom
    }

    #[test]
    fn generated_crates_drop_recomp_default_features_once() {
        let d = tempfile::tempdir().unwrap();
        for (name, deps) in [
            ("part_00", "recomp = { path = \"C:/x/recomp\" }\n"),
            (
                "game",
                "recomp = { path = \"C:/x/recomp\" }\nlifted = { path = \"../lifted\" }\nmkds_native = { path = \"C:/x/native\" }\n",
            ),
        ] {
            std::fs::create_dir_all(d.path().join(name)).unwrap();
            std::fs::write(
                d.path().join(name).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{deps}"),
            )
            .unwrap();
        }
        assert_eq!(recomp_without_defaults(d.path(), false).unwrap(), 3);
        let game = std::fs::read_to_string(d.path().join("game/Cargo.toml")).unwrap();
        assert!(
            game.contains("recomp = { path = \"C:/x/recomp\", default-features = false }"),
            "{game}"
        );
        assert!(
            game.contains("mkds_native = { path = \"C:/x/native\", default-features = false }")
        );
        assert!(game.contains("lifted = { path = \"../lifted\" }"));
        assert_eq!(
            recomp_without_defaults(d.path(), false).unwrap(),
            0,
            "idempotent"
        );
        let e = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(e.path().join("game")).unwrap();
        std::fs::write(
            e.path().join("game/Cargo.toml"),
            "[dependencies]\nrecomp = { path = \"r\" }\n",
        )
        .unwrap();
        recomp_without_defaults(e.path(), true).unwrap();
        assert!(
            std::fs::read_to_string(e.path().join("game/Cargo.toml"))
                .unwrap()
                .contains("default-features = false, features = [\"interpreter\"] }")
        );
    }
}

/// Points a generated crate's manifest at this checkout's runtime instead of the copy vendored into
/// `source/runtime/` (that copy may predate Android support). Paths are absolute: the workspace lives in the cache.
pub(crate) fn use_checkout_runtime(toml: &str, root: &str) -> String {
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

/// Makes `dst` hold `src`'s files as `edit` changes them, plus `extra` files, writing only files whose final bytes
/// differ (so Cargo rebuilds only what really changed). `target/` is left alone. Returns (written, unchanged, removed).
pub(crate) fn mirror(src: &Path, dst: &Path, edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>, extra: &[(&str, &[u8])]) -> Result<(usize, usize, usize), BuildError> {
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
