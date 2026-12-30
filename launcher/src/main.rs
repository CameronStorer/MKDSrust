#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! MKDSrust: the one program players start. The first time, it asks for their Mario Kart DS (USA) ROM, builds the
//! game from it and starts it; from then on it starts the game directly. It keeps a copy of the ROM, so later builds
//! (after an update) never ask for it again. Everything else is in the game's F10 menu.
//!
//! - `MKDSrust` (or `--play`): play; build first when needed.
//! - `MKDSrust --prepare [--rom=<file>]`: RecompLauncher's setup step (no window, `progress` lines).
//! - `MKDSrust --readable-source <folder> [--rom=<file>]`: the readable Rust source and the game's assets, for
//!   reading and modding the code. Separate from the game's build.
//! - `MKDSrust --export-runtime <folder>`: the precompiled runtime (release CI).
//! - `--jobs=<n>` (or `"build_jobs": n` in launcher.json): compile n crates at once; default: by free memory.
//! - `MKDSrust --android [--rom=<file>]`: the game as an APK for your own Android phone, made on this computer from
//!   your ROM (in a terminal: `build-android.bat` / `build-android.sh` open one), then installed over USB or Wi-Fi.
mod portable;
mod setup;
use mkds_builder::{build, rom};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `launcher.json` in the data folder: the built game and what it was built from. Keys this version does not use
/// (from older launchers) are kept as they are.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    rom: PathBuf,
    output: PathBuf,
    /// The MKDSrust source the game was built from (see [`fingerprint`]): another version rebuilds it.
    fingerprint: String,
    setup_done: bool,
    last_build: String,
    /// How many crates the build compiles at once, when the player chose it (`"build_jobs": 2`, or `--jobs=2`).
    /// Unset: chosen from the memory free when the build starts (see `build::default_jobs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    build_jobs: Option<usize>,
    /// ROM hacks built so far, by patch file name.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    hacks: std::collections::BTreeMap<String, HackBuild>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// A ROM hack's built game: where, from which patch (its SHA-256) and by which MKDSrust.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct HackBuild {
    output: PathBuf,
    patch_sha256: String,
    fingerprint: String,
}

/// A ROM hack to play (F10 > System > ROM hacks): its patch file's name and path.
#[derive(Clone)]
pub struct Hack {
    pub name: String,
    pub patch: PathBuf,
}

/// The ROM hack chosen in the game's settings, when its patch file is there.
fn chosen_hack() -> Option<Hack> {
    let path = mkds_builder::settings::default_path()?;
    let settings = mkds_builder::settings::Settings::parse(&std::fs::read_to_string(&path).ok()?).ok()?;
    let name = settings.rom_hack?;
    let patch = mkds_builder::settings::romhacks_dir(path.parent()?).join(&name);
    patch.is_file().then_some(Hack { name, patch })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    rom::hex(&Sha256::digest(bytes))
}

/// Where a hack's game is built: `Hacks/<name>/` beside the game in a portable install, else beside the default
/// builds.
fn hack_output(dir: &Path, info: &rom::RomInfo, name: &str) -> PathBuf {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
    match dir.parent().filter(|_| dir.file_name().is_some_and(|n| n == mkds_builder::paths::SYSTEM)) {
        Some(install) => install.join("Hacks").join(safe.trim()),
        None => build::default_output(info).with_file_name(format!("hack-{}", &info.sha256[..16])),
    }
}

/// The built game for `hack`, when this version built it from this patch.
fn built_hack(dir: &Path, hack: &Hack) -> Option<PathBuf> {
    let built = State::load(dir).hacks.get(&hack.name)?.clone();
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(built.output.join("manifest.json")).ok()?).ok()?;
    let exe = built.output.join(manifest["executable"].as_str()?);
    let patch = std::fs::read(&hack.patch).ok()?;
    (exe.is_file() && built.fingerprint == fingerprint() && built.patch_sha256 == sha256_hex(&patch)).then_some(built.output)
}

/// The player's choice of compile parallelism: `--jobs=<n>`, else `build_jobs` in launcher.json.
fn chosen_jobs(dir: &Path) -> Option<usize> {
    std::env::args()
        .find_map(|a| a.strip_prefix("--jobs=").and_then(|n| n.parse().ok()))
        .or(State::load(dir).build_jobs)
        .filter(|&n: &usize| n > 0)
}

impl State {
    fn load(dir: &Path) -> Self {
        std::fs::read(dir.join("launcher.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn save(&self, dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("launcher.json"), bytes);
        }
    }
}

/// This program's own MKDSrust source: a game built from other source needs a new build.
fn fingerprint() -> String {
    use sha2::{Digest, Sha256};
    rom::hex(&Sha256::digest(include_bytes!(concat!(env!("OUT_DIR"), "/source.tar.gz"))))
}

/// The data folder (`System/` of a portable install, or RecompLauncher's `{data}/System`).
fn data_dir() -> PathBuf {
    mkds_builder::paths::data_dir()
        .or_else(|| mkds_builder::controls::default_path().and_then(|p| p.parent().map(Path::to_path_buf)))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn kept_rom(dir: &Path) -> PathBuf {
    dir.join("rom").join("game.nds")
}

/// Copies the verified ROM to [`kept_rom`] once, so later builds never need the original again.
fn keep_rom(dir: &Path, rom: &Path) -> std::io::Result<()> {
    let kept = kept_rom(dir);
    if kept.is_file() || rom == kept {
        return Ok(());
    }
    std::fs::create_dir_all(kept.parent().unwrap())?;
    let partial = kept.with_extension("partial");
    std::fs::copy(rom, &partial)?;
    std::fs::rename(&partial, &kept)
}

/// A `.zip` holding the ROM (the usual way DS dumps are kept) is unpacked into the cache first; any other file is
/// used as it is.
fn nds_file(dir: &Path, path: &Path) -> Result<PathBuf, String> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return Ok(path.to_path_buf());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("This .zip cannot be read ({e})."))?;
    let index = (0..zip.len())
        .find(|&i| zip.by_index(i).is_ok_and(|f| f.is_file() && f.name().is_ok_and(|n| n.to_ascii_lowercase().ends_with(".nds"))))
        .ok_or("This .zip has no .nds file in it. Choose your Mario Kart DS (USA or Europe) .nds, or a .zip with it.")?;
    let out = dir.join("cache").join("unzipped.nds");
    std::fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
    let mut entry = zip.by_index(index).map_err(|e| e.to_string())?;
    let mut target = std::fs::File::create(&out).map_err(|e| e.to_string())?;
    std::io::copy(&mut entry, &mut target).map_err(|e| format!("Cannot unpack the ROM: {e}"))?;
    Ok(out)
}

fn is_rom_file(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nds") || e.eq_ignore_ascii_case("zip"))
}

/// A ROM to build from without asking: one given on the command line (or dropped on the program), the kept copy, or
/// a `.nds` beside the program.
fn known_rom(dir: &Path) -> Option<PathBuf> {
    let given = std::env::args().skip(1).find_map(|a| {
        let p = PathBuf::from(a.strip_prefix("--rom=").unwrap_or(&a));
        is_rom_file(&p).then_some(p)
    });
    given.or_else(|| Some(kept_rom(dir)).filter(|p| p.is_file())).or_else(|| {
        std::env::current_exe().ok()?.parent()?.read_dir().ok()?.flatten().map(|e| e.path()).find(|p| is_rom_file(p))
    })
}

/// The built game, when it is there and was built by this version.
fn built_game(dir: &Path) -> Option<PathBuf> {
    let state = State::load(dir);
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(state.output.join("manifest.json")).ok()?).ok()?;
    let exe = state.output.join(manifest["executable"].as_str()?);
    (exe.is_file() && state.fingerprint == fingerprint()).then_some(state.output)
}

/// The game's exit code when the player asked to restart into another ROM hack (F10 > System > ROM hacks).
pub const RESTART: i32 = mkds_builder::settings::RESTART_EXIT_CODE;

/// Starts the built game and waits for it (RecompLauncher and Steam time the session, and Steam's Gaming Mode goes
/// back to its library when the program it started ends). Returns the game's exit code.
fn play(game: &Path) -> i32 {
    // An inherited MKDS_SAVE never reaches the game: the save is chosen in its F10 menu.
    // Diagnostics the game understands, passed on from the launcher's own command line (Steam launch options).
    let pass: Vec<String> = std::env::args().filter(|a| a == "--log-controllers").collect();
    build::launch_with_env(game, &pass, &[("MKDS_SAVE", None)]).unwrap_or_else(|e| {
        eprintln!("{e}");
        1
    })
}

/// Why a build did not happen.
pub enum Failure {
    /// The file is not the cartridge MKDSrust needs.
    WrongRom(String),
    /// The build stopped (download, disk space, compiler): try again.
    Stopped(String),
    /// A ROM hack could not be applied or built: the game itself still plays.
    Hack(String),
}

/// Checks `rom_path` and builds the game into the install's `Game/` folder. Build steps go to `say` (0-1 and a
/// text), everything else the build prints to `log`. Keeps a copy of the ROM and records the build in
/// `launcher.json`. Returns the game's folder.
pub fn build_game(
    dir: &Path,
    rom_path: &Path,
    hack: Option<&Hack>,
    say: &mut dyn FnMut(f32, &str),
    log: &mut dyn FnMut(String),
) -> Result<PathBuf, Failure> {
    let say = std::cell::RefCell::new(say);
    let step = |p: f32, t: &str| (say.borrow_mut())(p, t);
    step(0.01, "Checking your copy of the game");
    let given = rom_path;
    let rom_path = &nds_file(dir, given).map_err(Failure::WrongRom)?;
    let info = match rom::inspect_rom(rom_path) {
        Ok(i) if i.reference_match => i,
        Ok(i) => {
            return Err(Failure::WrongRom(format!(
                "This is not the cartridge MKDSrust needs ({}). Choose a clean dump of Mario Kart DS (USA or Europe), revision 0, game code AMCE or AMCP. To play a ROM hack, build the original game first, then add the hack's patch file in F10 > System > ROM hacks.",
                i.compatibility
            )))
        }
        Err(e) => return Err(Failure::WrongRom(format!("This file is not a Nintendo DS ROM ({e}). Choose your Mario Kart DS (USA or Europe) .nds."))),
    };
    // A ROM hack: the patch applied to the player's own (verified) ROM, built like it.
    let original = rom_path.clone();
    let mut patch_sha = String::new();
    let (rom_path, info, output) = match hack {
        None => (rom_path.clone(), info.clone(), build::default_output(&info)),
        Some(h) => {
            step(0.02, &format!("Applying {}", h.name));
            let patch = std::fs::read(&h.patch).map_err(|e| Failure::Stopped(format!("Cannot read {}: {e}", h.patch.display())))?;
            patch_sha = sha256_hex(&patch);
            let source = std::fs::read(&original).map_err(|e| Failure::Stopped(format!("Cannot read your ROM: {e}")))?;
            let patched = mkds_builder::patch::apply(&source, &patch)
                .map_err(|e| Failure::Hack(format!("{} cannot be applied to your ROM: {e}.", h.name)))?;
            let file = dir.join("cache").join("romhack.nds");
            std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| Failure::Stopped(e.to_string()))?;
            std::fs::write(&file, &patched).map_err(|e| Failure::Stopped(format!("Cannot write the patched ROM: {e}")))?;
            let hinfo = rom::inspect_rom(&file).map_err(|e| Failure::Hack(format!("{} does not make a Mario Kart DS ROM MKDSrust can build ({e}).", h.name)))?;
            let output = hack_output(dir, &hinfo, &h.name);
            (file, hinfo, output)
        }
    };
    let rom_path = &rom_path;
    // Compile progress inside step 4 (0.63-0.79): exact with a precompiled runtime ("Compiled x (k/n)"), else
    // Cargo's "Compiling x" lines against a typical first build (about 470 crates).
    let mut cargo_crates = 0u32;
    // What is downloading, and the last percentage shown: a slow download must not look like a hang (issue #26).
    let (mut download, mut percent) = (String::new(), None);
    let mut lines = |line: String| {
        let t = line.trim_start();
        // The installer script: "Downloading rustc 1.96.0. Progress below: ...", then curl's own meter.
        if let Some((name, _)) = t.strip_prefix("Downloading ").and_then(|r| r.split_once(". Progress below")) {
            download = name.to_string();
            percent = None;
        } else if let Some(p) = mkds_builder::download::meter_percent(t) {
            if percent != Some(p) {
                percent = Some(p);
                step(0.08, &format!("Getting the Rust compiler (first time only): {download}, {p}%"));
            }
            return;
        } else if t.starts_with("Downloading the precompiled runtime: ") {
            step(0.05, t);
            return;
        }
        if let Some(rest) = t.strip_prefix("Compiled ") {
            if let Some((name, count)) = rest.rsplit_once(" (") {
                if let Some((k, n)) = count.trim_end_matches(')').split_once('/') {
                    if let (Ok(k), Ok(n)) = (k.parse::<f32>(), n.parse::<f32>()) {
                        step(0.63 + 0.16 * (k / n.max(1.0)).min(1.0), &format!("Compiling {name} ({} of {})", k as u32, n as u32));
                        return;
                    }
                }
            }
        }
        if let Some(rest) = t.strip_prefix("Compiling ") {
            cargo_crates += 1;
            let name = rest.split_whitespace().next().unwrap_or(rest);
            step(0.63 + 0.16 * (cargo_crates as f32 / 470.0).min(0.99), &format!("Compiling {name} ({cargo_crates} crates so far)"));
            return;
        }
        // The build's own steps "[n/5] ..." move the bar; everything else goes to the log.
        if let Some(rest) = line.strip_prefix('[') {
            if let Some((nums, text)) = rest.split_once("] ") {
                if let Some((n, total)) = nums.split_once('/') {
                    if let (Ok(n), Ok(total)) = (n.parse::<f32>(), total.parse::<f32>()) {
                        step(0.15 + 0.8 * (n - 1.0) / total.max(1.0), text);
                        return;
                    }
                }
            }
        }
        log(line);
    };
    step(0.03, "Unpacking MKDSrust");
    let source = portable::source(dir, &mut lines).map_err(|e| Failure::Stopped(format!("Could not unpack MKDSrust: {e}")))?;
    step(0.05, "Getting the precompiled runtime (first time for each version: about 250 MB)");
    let pack = runtime_pack(dir, &source, &mut lines);
    step(0.08, "Getting the Rust compiler (first time only: a few hundred MB)");
    let toolchain = portable::install(dir, pack.is_some(), &mut lines)
        .map_err(|e| Failure::Stopped(format!("Could not set up the Rust compiler: {e}")))?;
    let generator = portable::generator(dir, &source);
    let opts = build::RecompileOptions {
        source,
        output: output.clone(),
        allow_unverified: hack.is_some(),
        offline: false,
        // a hack may put data where the original game has a function: only the code that is there is needed
        allow_incomplete: hack.is_some(),
        keep_source: false,
        mods: Vec::new(),
        with_acceptance: false,
        jobs: chosen_jobs(dir),
        cache_dir: Some(build::default_cache_dir()),
        with_interpreter: false,
        generator,
        source_only: false,
        readable_layout: false,
        runtime_pack: pack,
    };
    // The record of a finished build goes first, so a build cut short never looks finished.
    step(0.12, "Building the game from your cartridge (the first build takes several minutes)");
    let mut state = State::load(dir);
    if let Some(h) = hack {
        state.hacks.remove(&h.name);
        state.save(dir);
        let built = build::recompile_with_toolchain(&info, &opts, Some(&toolchain), &mut lines);
        let _ = std::fs::remove_file(rom_path); // made again from the kept ROM whenever it is needed
        built.map_err(|e| Failure::Hack(format!("{} could not be built: {e}", h.name)))?;
        let mut state = State::load(dir);
        state.hacks.insert(h.name.clone(), HackBuild { output: output.clone(), patch_sha256: patch_sha, fingerprint: fingerprint() });
        state.save(dir);
        return Ok(output);
    }
    state.fingerprint.clear();
    state.save(dir);
    build::recompile_with_toolchain(&info, &opts, Some(&toolchain), &mut lines)
        .map_err(|e| Failure::Stopped(format!("The build stopped: {e}")))?;
    if let Err(e) = keep_rom(dir, rom_path) {
        log(format!("Could not keep a copy of your ROM for later builds: {e}"));
    }
    if rom_path != given {
        let _ = std::fs::remove_file(rom_path); // the unpacked .zip: the kept copy has it now
    }
    state.rom = given.to_path_buf();
    state.output = output.clone();
    state.fingerprint = fingerprint();
    state.setup_done = true;
    state.last_build = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();
    state.save(dir);
    Ok(output)
}

/// RecompLauncher's setup step (`MKDSrust --prepare [--rom=<the player's .nds>]`): builds the game into the data
/// folder without a window, printing `progress <0-1> <text>` lines, and never asks anything. With no ROM given it
/// uses the copy it kept after an earlier build (`keeps_copy`). When the game is already built by this version from
/// the same ROM it prints `progress 1 Already built`.
fn recomp_prepare() -> i32 {
    use std::io::Write;
    fn say(progress: f32, text: &str) {
        println!("progress {progress:.2} {text}");
        let _ = std::io::stdout().flush();
    }
    let dir = data_dir();
    let given = std::env::args().find_map(|a| a.strip_prefix("--rom=").map(PathBuf::from)).filter(|p| !p.as_os_str().is_empty());
    let Some(rom_path) = given.or_else(|| Some(kept_rom(&dir)).filter(|p| p.is_file())) else {
        println!("wrong-input game No copy of the game. Choose your Mario Kart DS (USA or Europe) cartridge dump (.nds).");
        return 1;
    };
    if let Some(game) = built_game(&dir) {
        let built_from = std::fs::read(game.join("manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|m| m["rom"]["sha256"].as_str().map(String::from));
        if nds_file(&dir, &rom_path).and_then(|p| rom::inspect_rom(&p).map_err(|e| e.to_string())).is_ok_and(|i| built_from.as_deref() == Some(i.sha256.as_str())) {
            say(1.0, "Already built");
            return 0;
        }
    }
    let result = build_game(&dir, &rom_path, None, &mut |p, t| say(p, t), &mut |line| {
        println!("{line}");
        let _ = std::io::stdout().flush();
    });
    match result {
        Ok(_) => {
            say(1.0, "Ready to play");
            0
        }
        Err(Failure::WrongRom(why)) => {
            println!("wrong-input game {why}");
            1
        }
        Err(Failure::Stopped(why) | Failure::Hack(why)) => {
            println!("{why}");
            1
        }
    }
}

/// `MKDSrust --readable-source <folder> [--rom=<file>]`: the readable Rust and the game's assets, without a compiler.
fn readable_source(out: &Path) -> i32 {
    let dir = data_dir();
    let Some(rom_path) = known_rom(&dir) else {
        println!("No ROM: pass --rom=<your Mario Kart DS (USA or Europe) .nds>, or build the game once first.");
        return 1;
    };
    let mut log = |l: String| println!("{l}");
    let result = (|| -> Result<(), String> {
        let info = rom::inspect_rom(&nds_file(&dir, &rom_path)?).map_err(|e| e.to_string())?;
        if !info.reference_match {
            return Err(format!("This is not the cartridge MKDSrust needs ({}).", info.compatibility));
        }
        let source = portable::source(&dir, &mut log)?;
        let generator = portable::generator(&dir, &source);
        // A development build has no generator inside: then it is compiled, which needs the compiler.
        let toolchain = if generator.is_none() { Some(portable::install(&dir, false, &mut log)?) } else { None };
        let opts = build::RecompileOptions {
            source,
            output: out.to_path_buf(),
            allow_unverified: false,
            offline: false,
            allow_incomplete: false,
            keep_source: true,
            mods: Vec::new(),
            with_acceptance: false,
            jobs: None,
            cache_dir: Some(build::default_cache_dir()),
            with_interpreter: false,
            generator,
            source_only: true,
            readable_layout: true,
            runtime_pack: None,
        };
        build::recompile_with_toolchain(&info, &opts, toolchain.as_ref(), &mut log).map(|_| ()).map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => {
            println!("Readable source and assets: {}", out.display());
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

/// The precompiled runtime for this version, downloaded once (release builds only: a development build's source has
/// no published pack). `None` when there is none: then everything is compiled here. `MKDSRUST_RUNTIME_URL` points at
/// another pack (testing).
fn runtime_pack(data: &Path, source: &Path, log: &mut dyn FnMut(String)) -> Option<PathBuf> {
    let url = match std::env::var("MKDSRUST_RUNTIME_URL") {
        Ok(u) => u,
        Err(_) if portable::generator(data, source).is_some() => format!(
            "https://github.com/CameronStorer/MKDSrust/releases/download/v{}/{}",
            env!("CARGO_PKG_VERSION"),
            mkds_builder::runtime_pack::asset_name()
        ),
        Err(_) => return None,
    };
    let dir = data.join("cache/runtime").join(source.file_name()?);
    match mkds_builder::runtime_pack::fetch(&url, &dir, log) {
        Ok(d) => Some(d),
        Err(e) => {
            log(format!("Precompiled runtime not available ({e}); everything is compiled on this computer instead."));
            None
        }
    }
}

/// Windows: this program has no console of its own (it is a windowed program); `--android` talks in the terminal
/// that started it (`build-android.bat`).
#[cfg(windows)]
fn use_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn SetStdHandle(which: u32, handle: isize) -> i32;
        fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut u8, disposition: u32, flags: u32, template: isize) -> isize;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT: u32 = -10i32 as u32;
    const STD_OUTPUT: u32 = -11i32 as u32;
    const STD_ERROR: u32 = -12i32 as u32;
    let open = |name: &str| {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // GENERIC_READ | GENERIC_WRITE, shared, OPEN_EXISTING
        unsafe { CreateFileW(wide.as_ptr(), 0xC000_0000, 3, std::ptr::null_mut(), 3, 0, 0) }
    };
    // SAFETY: plain Win32 calls with valid arguments, before any other thread uses the standard handles.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return; // started some other way (e.g. a shortcut): nothing to talk to
        }
        let (input, output) = (open("CONIN$"), open("CONOUT$"));
        if input != -1 { SetStdHandle(STD_INPUT, input); }
        if output != -1 { SetStdHandle(STD_OUTPUT, output); SetStdHandle(STD_ERROR, output); }
    }
}

/// `MKDSrust --android`: the Android flow of the builder (your ROM, Google's NDK after you agree to its license, the
/// APK, then USB or a QR code), with this program's own source, Rust and generator: nothing else to install.
fn android() -> i32 {
    #[cfg(windows)]
    use_parent_console();
    let dir = data_dir();
    let mut log = |l: String| println!("{l}");
    let result = (|| -> Result<i32, String> {
        let rom = match known_rom(&dir) {
            Some(r) => Some(nds_file(&dir, &r)?),
            None => None, // asked for in the terminal
        };
        let source = portable::source(&dir, &mut log)?;
        let generator = portable::generator(&dir, &source);
        let toolchain = portable::install(&dir, false, &mut log)?;
        let here = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_else(|| dir.clone());
        mkds_builder::android::run_interactive(mkds_builder::android::Interactive {
            input: rom,
            game_out: Some(dir.join("android")),
            out: Some(here.join("MKDSrust-android.apk")),
            source,
            jobs: chosen_jobs(&dir),
            offline: false,
            install: false,
            no_install: false,
            // `--abi=x86_64`: for the Android emulator on a PC; phones and tablets are arm64.
            abi: std::env::args().find_map(|a| a.strip_prefix("--abi=").map(str::to_owned)).unwrap_or_else(|| "arm64".into()),
            toolchain: Some(toolchain),
            generator,
            ndk: None,
            accept_android_sdk_license: false,
            interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            for_release: false,
        })
        .map_err(|e| e.to_string())
    })();
    match result {
        Ok(code) => code,
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

/// `MKDSrust --export-runtime DIR` (release CI): compiles this program's own runtime source with its own toolchain
/// into a precompiled runtime folder, the pack players of this version download.
fn export_runtime(out: &Path) -> i32 {
    let dir = data_dir();
    let mut log = |l: String| println!("{l}");
    let result = (|| {
        let source = portable::source(&dir, &mut log)?;
        let toolchain = portable::install(&dir, false, &mut log)?;
        mkds_builder::runtime_pack::export(&source, out, Some(&toolchain), &mut log).map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("Export failed: {e}");
            1
        }
    }
}

/// Exit codes RecompLauncher explains (see recomplauncher.json `exit_codes`).
const NOT_BUILT: i32 = 3;

fn main() {
    // Linux: rustc runs this program as the linker of a game built against the precompiled runtime.
    if let Some(code) = mkds_builder::runtime_pack::link_shim() {
        std::process::exit(code);
    }
    portable::initialize();
    let arg_after = |flag: &str| std::env::args().skip_while(|a| a != flag).nth(1);
    if let Some(out) = arg_after("--export-runtime") {
        std::process::exit(export_runtime(Path::new(&out)));
    }
    if std::env::args().any(|a| a == "--prepare") {
        std::process::exit(recomp_prepare());
    }
    if let Some(out) = arg_after("--readable-source") {
        std::process::exit(readable_source(Path::new(&out)));
    }
    if std::env::args().any(|a| a == "--android") {
        std::process::exit(android());
    }
    let dir = data_dir();
    // Play, and after "Restart into it" in F10 > System > ROM hacks, play again: the ROM hack chosen there (its game
    // built once from the kept ROM), or the game itself.
    loop {
        let game = match chosen_hack() {
            Some(hack) => built_hack(&dir, &hack).or_else(|| setup::run_hack(dir.clone(), hack)),
            None => match built_game(&dir) {
                Some(game) => Some(game),
                // Under RecompLauncher, its own setup step builds (and rebuilds after updates).
                None if std::env::var("RECOMPLAUNCHER").as_deref() == Ok("1") => {
                    eprintln!("The game is not built yet: set it up again in RecompLauncher.");
                    std::process::exit(NOT_BUILT);
                }
                // First start, or the first after an update: build (asking for the ROM only when there is no
                // copy), then play.
                None => setup::run(dir.clone(), known_rom(&dir)),
            },
        };
        let Some(game) = game else { std::process::exit(0) };
        let code = play(&game);
        if code != RESTART {
            std::process::exit(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn state_keeps_keys_it_does_not_use() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("launcher.json"), r#"{"output":"G","profile":"Kid","accuracy":true}"#).unwrap();
        let mut s = State::load(dir.path());
        assert_eq!(s.output, PathBuf::from("G"));
        s.fingerprint = "x".into();
        s.save(dir.path());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("launcher.json")).unwrap()).unwrap();
        assert_eq!((v["profile"].as_str(), v["fingerprint"].as_str()), (Some("Kid"), Some("x")));
    }
    #[test]
    fn a_game_from_another_version_is_not_ready() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("manifest.json"), r#"{"executable":"game.exe"}"#).unwrap();
        std::fs::write(game.join("game.exe"), "").unwrap();
        let mut s = State { output: game.clone(), fingerprint: "older".into(), ..State::default() };
        s.save(dir.path());
        assert_eq!(built_game(dir.path()), None);
        s.fingerprint = fingerprint();
        s.save(dir.path());
        assert_eq!(built_game(dir.path()), Some(game));
    }
}
