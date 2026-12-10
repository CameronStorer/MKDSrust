//! `mkds_builder portmaster <GAME>`: the game for Linux handhelds through PortMaster (TrimUI Smart Pro and other
//! aarch64 handhelds). The generated code is cross-compiled for aarch64 Linux with the `sdl` window (see
//! `native_game/native/src/sdl.rs`) and packaged as a PortMaster port: `ports/Mario Kart DS.sh` and `ports/mkdsrust/`,
//! to copy into the handheld's ports folder. Everything stays on your machine: the port holds code and data from
//! your ROM, so it is for your own devices only.
//!
//! Needs an aarch64 Linux C toolchain (it links the game and builds Luau's C++): `aarch64-linux-gnu-gcc` on PATH, or
//! the one `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER` names. `portmaster/build.sh` runs all of this in a Docker
//! image that has it (`portmaster/docker/Dockerfile`), with an old enough glibc for every PortMaster firmware.
use crate::build::{self, mirror, use_checkout_runtime};
use mkds_builder::controls::{self, Controls};
use mkds_builder::rom::{BuildError, err};
use mkds_builder::settings::{Layout, Settings};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Rust target: 64-bit ARM Linux with glibc, what PortMaster calls `aarch64`.
pub const TARGET: &str = "aarch64-unknown-linux-gnu";
/// The port's folder in `ports/`.
const PORT_DIR: &str = "mkdsrust";
/// The launch script PortMaster lists (its name is the title shown in the Ports menu).
const SCRIPT: &str = "Mario Kart DS.sh";
const LAUNCH_SCRIPT: &str = include_str!("../../portmaster/Mario Kart DS.sh");
const PORT_JSON: &str = include_str!("../../portmaster/port.json");
const GAMEINFO_XML: &str = include_str!("../../portmaster/gameinfo.xml");
const README: &str = include_str!("../../portmaster/README.md");
/// Shared libraries the game may need that some firmwares lack, bundled into `libs.aarch64/` when the build system
/// has them (Debian/Ubuntu multiarch paths, as in the Docker image).
const BUNDLED_LIBS: &[(&str, &str)] = &[("libudev.so.1", "/usr/lib/aarch64-linux-gnu/libudev.so.1")];

pub struct Options {
    /// The built game folder (manifest.json, assets/, source/); `--build --source-only` makes one without compiling
    /// a PC game.
    pub game: PathBuf,
    /// Where `ports/` is written.
    pub out: PathBuf,
    /// The MKDSrust checkout whose runtime the game is compiled against.
    pub source: PathBuf,
    pub jobs: Option<usize>,
    pub offline: bool,
}

/// The game crate's manifest with the `sdl` window switched on in mkds_native.
fn with_sdl_window(toml: &str) -> Result<String, BuildError> {
    let mut out = Vec::new();
    let mut found = false;
    for line in toml.lines() {
        if line.trim_start().starts_with("mkds_native = {") && !line.contains("features = [") {
            let end = line.rfind('}').ok_or_else(|| BuildError("Unexpected game/Cargo.toml (mkds_native)".into()))?;
            out.push(format!("{}, features = [\"sdl\"] }}", line[..end].trim_end()));
            found = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !found {
        return err("game/Cargo.toml has no mkds_native dependency; rebuild the game with this checkout first.");
    }
    Ok(out.join("\n") + "\n")
}

/// The C compiler for aarch64 Linux: the linker Cargo is already told about, else `aarch64-linux-gnu-gcc` on PATH.
fn cross_gcc() -> Result<PathBuf, BuildError> {
    let configured = std::env::var_os("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER").filter(|v| !v.is_empty());
    if let Some(linker) = configured {
        return Ok(PathBuf::from(linker));
    }
    let name = "aarch64-linux-gnu-gcc";
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| BuildError(format!(
            "No aarch64 Linux C compiler ({name}). Run portmaster/build.sh (Docker), install gcc-aarch64-linux-gnu and \
             g++-aarch64-linux-gnu, or set CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER."
        )))
}

/// First-start settings for a handheld (copied to `System/` by the launch script only when there are none yet):
/// full screen with both DS screens side by side, as on a Steam Deck.
pub fn handheld_settings() -> Settings {
    let mut s = Settings::first_time();
    s.fullscreen = true;
    // Menus need both screens (their buttons are on the touch screen): side by side. Races fill the display with
    // the top screen, and the bottom screen's map is laid over it.
    s.layout = Layout::SideBySide;
    s.single_screen = true;
    s.single_screen_races = true;
    // The DS's own resolution: handheld graphics chips draw far fewer frames at the sharper scales Auto picks
    // (a PowerVR GE8300 keeps a race at 58-60 frames a second at 1).
    s.scale = Some(1);
    s.map_overlay = true;
    s.map_overlay_size = 30; // clear of the kart
    // Handheld displays are 16:9 or close: the Widescreen mod fills them in races (more of the track at the sides).
    s.mods = Some(vec!["widescreen".into()]);
    s.widescreen = mkds_builder::settings::Widescreen::W16x9;
    s
}

/// First-start controls for a handheld: the defaults, with the pause menu also on the Menu/Guide button (not every
/// handheld's right stick clicks).
pub fn handheld_controls() -> Controls {
    let mut c = Controls::default();
    if let Some(guide) = controls::pad_index("Guide") {
        if !c.pad[controls::QUIT].contains(&guide) {
            c.pad[controls::QUIT].push(guide);
        }
    }
    c
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), BuildError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes).map_err(|e| BuildError(format!("Cannot write {}: {e}", path.display())))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), BuildError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}
#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<(), BuildError> { Ok(()) }

/// Whether the ELF file `exe` names `lib` as a needed shared library.
fn needs(exe: &[u8], lib: &str) -> bool {
    exe.windows(lib.len() + 1).any(|w| &w[..lib.len()] == lib.as_bytes() && w[lib.len()] == 0)
}

/// Builds the port; returns the `ports/` folder.
pub fn package(opts: &Options, log: &mut dyn FnMut(String)) -> Result<PathBuf, BuildError> {
    let game = &opts.game;
    let manifest: Value = serde_json::from_slice(&std::fs::read(game.join("manifest.json")).map_err(|e| {
        BuildError(format!("{} is not a built game folder (no manifest.json: {e}).", game.display()))
    })?)
    .map_err(|e| BuildError(format!("Unreadable manifest.json: {e}")))?;
    let source = game.join(manifest["generated_source"].as_str().unwrap_or("source"));
    if !source.join("game/src/main.rs").is_file() {
        return err("This game folder has no generated source (source/). Build it with `--build --source-only` (or keep the source), then try again.");
    }
    let assets = game.join("assets");
    let assets_sha = manifest["assets"]["assets_sha256"].as_str()
        .ok_or_else(|| BuildError("manifest.json lacks assets.assets_sha256".into()))?;
    if !assets.join("manifest.json").is_file() {
        return err("This game folder has no assets/ folder.");
    }

    log("[1/3] Finding the aarch64 Linux tools.".into());
    let gcc = cross_gcc()?;
    log(format!("C compiler and linker: {}", gcc.display()));
    let gxx = std::env::var_os("CXX_aarch64_unknown_linux_gnu").map(PathBuf::from).unwrap_or_else(|| {
        let name = gcc.file_name().unwrap_or_default().to_string_lossy().replace("gcc", "g++");
        gcc.with_file_name(name)
    });

    log("[2/3] Compiling the game for aarch64 Linux (the first time takes as long as a PC build).".into());
    let work = build::default_cache_dir().join("portmaster").join(&assets_sha[..16]);
    let ws = work.join("source");
    let root = opts.source.canonicalize().unwrap_or_else(|_| opts.source.clone());
    let root = root.to_string_lossy().replace('\\', "/").trim_start_matches("//?/").to_string();
    let game_toml = with_sdl_window(&use_checkout_runtime(&std::fs::read_to_string(source.join("game/Cargo.toml"))?, &root))?;
    let edit = |rel: &str, bytes: Vec<u8>| -> Vec<u8> {
        match rel {
            "game/Cargo.toml" => game_toml.clone().into_bytes(),
            r if r.ends_with("Cargo.toml") => use_checkout_runtime(&String::from_utf8_lossy(&bytes), &root).into_bytes(),
            _ => bytes,
        }
    };
    let (written, unchanged, removed) = mirror(&source, &ws, &edit, &[])?;
    log(format!("Workspace {}: {written} files changed, {unchanged} unchanged, {removed} removed.", ws.display()));
    let target_dir = work.join("target");
    let cargo = build::cargo_path()?;
    let mut cmd = Command::new(&cargo);
    cmd.args(["build", "--release", "-p", "game", "--bins", "--target", TARGET, "-j"])
        .arg(opts.jobs.unwrap_or_else(build::default_jobs).max(1).to_string())
        .arg("--manifest-path").arg(ws.join("Cargo.toml"))
        .arg("--target-dir").arg(&target_dir)
        // Symbols only cost space on the SD card.
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .env("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER", &gcc)
        .env("CC_aarch64_unknown_linux_gnu", &gcc)
        .env("CXX_aarch64_unknown_linux_gnu", &gxx)
        .env("PKG_CONFIG_ALLOW_CROSS", "1")
        .current_dir(&work);
    // The generated `direct` crate (about 700,000 lines) is one codegen unit in the PC build, which takes more than
    // 8 GB to compile; split, it needs under 6 GB. MKDS_DIRECT_CODEGEN_UNITS=1 restores the PC build's setting.
    let units = std::env::var("MKDS_DIRECT_CODEGEN_UNITS").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(16).max(1);
    cmd.arg("--config").arg(format!("profile.release.package.direct.codegen-units={units}"));
    // The hardware side (`recomp`) and the host (`mkds_native`) are small next to the game code and hold the hottest
    // loops: one codegen unit each lets their own functions inline into one another. Tuned for the Cortex-A53/A55
    // class of core every PortMaster handheld has.
    for package in ["recomp", "mkds_native"] {
        cmd.arg("--config").arg(format!("profile.release.package.{package}.codegen-units=1"));
    }
    cmd.env("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "-Ctarget-cpu=cortex-a53");
    if opts.offline {
        cmd.arg("--offline");
    }
    build::run_cargo_output(cmd, log, true)?;
    let exe = target_dir.join(TARGET).join("release/game");
    if !exe.is_file() {
        return err(format!("Cargo did not produce {}", exe.display()));
    }

    log("[3/3] Writing the PortMaster port.".into());
    let ports = opts.out.join("ports");
    let dir = ports.join(PORT_DIR);
    std::fs::create_dir_all(&dir)?;
    let bin = dir.join("game");
    std::fs::copy(&exe, &bin)?;
    make_executable(&bin)?;
    let (written, unchanged, removed) = mirror(&assets, &dir.join("assets"), &|_, b| b, &[])?;
    log(format!("Assets: {written} files written, {unchanged} unchanged, {removed} removed."));
    let script = ports.join(SCRIPT);
    write_file(&script, LAUNCH_SCRIPT.as_bytes())?;
    make_executable(&script)?;
    write_file(&dir.join("port.json"), PORT_JSON.as_bytes())?;
    write_file(&dir.join("gameinfo.xml"), GAMEINFO_XML.as_bytes())?;
    write_file(&dir.join("README.md"), README.as_bytes())?;
    write_file(&dir.join("defaults/settings.txt"), handheld_settings().to_text().as_bytes())?;
    write_file(&dir.join("defaults/controls.txt"), handheld_controls().to_text().as_bytes())?;
    let exe_bytes = std::fs::read(&exe)?;
    for (lib, path) in BUNDLED_LIBS {
        if needs(&exe_bytes, lib) && Path::new(path).is_file() {
            write_file(&dir.join("libs.aarch64").join(lib), &std::fs::read(path)?)?;
            log(format!("Bundled {lib} (for firmwares without it)."));
        }
    }
    let size = std::fs::metadata(&bin).map_or(0, |m| m.len());
    log(format!(
        "Port: {} (game {} MB). Copy what is inside ports/ to the handheld's ports folder (e.g. Roms/PORTS on a \
         TrimUI). It holds code and data from your ROM: use it on your own devices only.",
        ports.display(), size / 1_000_000
    ));
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_crate_gets_the_sdl_window() {
        let toml = "[package]\nname = \"game\"\n\n[dependencies]\nlifted = { path = \"../lifted\" }\nmkds_native = { path = \"/x/native_game/native\", default-features = false }\n";
        let out = with_sdl_window(toml).unwrap();
        assert!(out.contains("mkds_native = { path = \"/x/native_game/native\", default-features = false, features = [\"sdl\"] }"), "{out}");
        assert!(out.contains("lifted = { path = \"../lifted\" }"));
        assert!(with_sdl_window("[dependencies]\nlifted = { path = \"../lifted\" }\n").is_err());
    }

    #[test]
    fn handheld_defaults_start_full_screen_on_one_screen_with_the_pause_menu_on_guide() {
        let s = Settings::parse(&handheld_settings().to_text()).unwrap();
        assert!(s.fullscreen && s.single_screen && s.single_screen_races && s.map_overlay);
        assert_eq!(s.layout, Layout::SideBySide);
        let c = Controls::parse(&handheld_controls().to_text()).unwrap();
        assert!(c.pad[controls::QUIT].contains(&controls::pad_index("Guide").unwrap()));
        assert!(c.pad[controls::QUIT].contains(&controls::pad_index("RightStick").unwrap()));
    }

    #[test]
    fn the_launch_script_runs_the_binary_this_writes() {
        assert!(LAUNCH_SCRIPT.contains(&format!("ports/{PORT_DIR}")));
        assert!(LAUNCH_SCRIPT.contains("./game"));
        let json: Value = serde_json::from_str(PORT_JSON).unwrap();
        let items: Vec<&str> = json["items"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(items.contains(&SCRIPT) && items.contains(&PORT_DIR), "{items:?}");
    }
}
