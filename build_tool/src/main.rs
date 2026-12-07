//! MKDSrust builder: validates a user-supplied ROM, builds the port with locked
//! dependencies, and writes a launcher bundle. Also acts as the bundle's launcher (`play`).
use mkds_builder::{android, build};

mod tui;

use clap::Parser;
use mkds_builder::extract;
use mkds_builder::rom::{self, BuildError, RomInfo, err};
use std::io::IsTerminal;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "MKDSrust: build and launch a native game from your own Mario Kart DS ROM")]
struct Args {
    /// Write a hashes-only retail file index from your ROM
    #[arg(long, value_name = "OUT.json")]
    retail_index: Option<PathBuf>,
    /// Create a bsdiff4 patch from a locally extracted original and a modified file
    #[arg(long, num_args = 3, value_names = ["ORIGINAL", "MODIFIED", "OUT.bsdiff"])]
    make_patch: Option<Vec<PathBuf>>,
    /// Package a manifest directory (patch-only) into a sibling .zip
    #[arg(long, value_name = "DIR")]
    pack_mod: Option<PathBuf>,
    /// Path to your own .nds file
    rom: Option<PathBuf>,
    /// Validate the ROM without building
    #[arg(long, conflicts_with_all = ["build", "run"])]
    inspect: bool,
    /// Compile a mod from the checkout's Mods/ folder into the game (repeatable), e.g. --mod widescreen
    #[arg(long = "mod", value_name = "ID")]
    mods: Vec<String>,
    /// List the checkout's mods, or with --write rewrite Mods/index.json, then exit
    #[arg(long)]
    mods_index: bool,
    /// With --mods-index: write Mods/index.json instead of printing the list
    #[arg(long, requires = "mods_index")]
    write: bool,
    /// Rip the ROM's files into <out>/assets (loose files + manifest.json), then exit
    #[arg(long, conflicts_with_all = ["inspect", "build", "run", "reference_port", "emit_tables"])]
    rip: bool,
    /// Generate Rust from your ROM, compile it, and stage a native game bundle
    #[arg(long, conflicts_with_all = ["run", "reference_port"])]
    build: bool,
    /// Build the native bundle, then launch it
    #[arg(long, conflicts_with = "reference_port")]
    run: bool,
    /// Legacy development action: build the frozen hand-written reference port instead (not ROM-driven code)
    #[arg(long, conflicts_with_all = ["inspect", "emit_tables"])]
    reference_port: bool,
    /// Empty output directory (default: ~/MKDS Builds/<hash prefix>)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Open the menu at the "your ROM" step (what double-clicking build.bat does)
    #[arg(long, conflicts_with = "rom")]
    pick_rom: bool,
    /// Source checkout (default: search upward from cwd and the executable)
    #[arg(long)]
    source: Option<PathBuf>,
    /// Allow experimental builds from modified AMCE revision 0 ROMs
    #[arg(long)]
    allow_unverified: bool,
    /// Diagnostics only: continue although some function entries were rejected
    #[arg(long)]
    allow_incomplete: bool,
    /// Do not keep the generated Rust source tree in the bundle (it is kept by default)
    #[arg(long)]
    no_source: bool,
    /// With --build: stage the readable source and assets only, without compiling the game (no Rust toolchain
    /// needed when --generator is given)
    #[arg(long, requires = "build", conflicts_with_all = ["run", "no_source", "with_acceptance"])]
    source_only: bool,
    /// Compile only the generated code, against this precompiled runtime folder (see --export-runtime)
    #[arg(long, value_name = "DIR")]
    runtime_pack: Option<PathBuf>,
    /// Compile the runtime and its dependencies into a new precompiled runtime folder, then exit
    #[arg(long, value_name = "DIR")]
    export_runtime: Option<PathBuf>,
    /// Verification only: also build the acceptance executable (adaptive race driver on generated code)
    #[arg(long)]
    with_acceptance: bool,
    /// Parallel compile jobs for the generated code (default: one per 2 GB of memory, at most one per CPU thread)
    #[arg(long, value_name = "N")]
    jobs: Option<usize>,
    /// Fresh build in a temporary directory instead of the persistent build cache
    #[arg(long, conflicts_with = "cache_dir")]
    no_cache: bool,
    /// Build cache location (default: LocalAppData on Windows, ~/Library/Caches on macOS, XDG cache on Linux)
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,
    /// Delete the build cache, then exit
    #[arg(long)]
    clear_cache: bool,
    /// Diagnostics only: compile the reference interpreter into the game (enables --arm7-interpreted)
    #[arg(long)]
    with_interpreter: bool,
    /// Use this ready-built mkds_gen (made from the same --source) instead of compiling the generator
    #[arg(long, value_name = "EXE")]
    generator: Option<PathBuf>,
    /// Instruction timing (default: native; MKDS_TIMING also supported)
    #[arg(long, value_parser = ["native", "exact"])]
    timing: Option<String>,
    /// Prevent Cargo network access
    #[arg(long)]
    offline: bool,
    /// Build with the launcher's portable GNU toolchain at DIR (Rust x86_64-pc-windows-gnu plus DIR/llvm-mingw)
    #[arg(long, value_name = "DIR", conflicts_with = "reference_port")]
    portable_gnu: Option<PathBuf>,
    /// Course archive name to start in (omit for the game menu)
    #[arg(long)]
    course: Option<String>,
    /// Write ROM-derived Rust tables (generated source) to this file, then exit
    #[arg(long, value_name = "FILE")]
    emit_tables: Option<PathBuf>,
    /// Print machine-readable ROM info as JSON (with --inspect)
    #[arg(long)]
    json: bool,
}

fn describe(i: &RomInfo) {
    println!(
        "\nROM: {}\nGame: {} revision {}\nCompatibility: {}\nSHA-256: {}\nFiles: {}; course archives: {}",
        i.path,
        i.game_code,
        i.revision,
        i.compatibility,
        i.sha256,
        i.file_count,
        i.courses.len()
    );
}

fn find_source(explicit: Option<PathBuf>) -> Result<PathBuf, BuildError> {
    if let Some(s) = explicit {
        return Ok(s);
    }
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|d| build::find_source(&d));
    let exe = std::env::current_exe()
        .ok()
        .and_then(|e| build::find_source(&e));
    cwd.or(exe).map_or_else(
        || err("No checkout found (needs native_game/Cargo.toml). Run from inside the repository or pass --source."),
        Ok,
    )
}

/// `mkds_builder mod ...`: mod projects (see `mkds_builder::modding`).
#[derive(Parser)]
#[command(name = "mkds_builder mod", about = "Make MKDSrust mods from your own ROM")]
struct ModCli {
    #[command(subcommand)]
    command: ModCommand,
}
#[derive(clap::Subcommand)]
enum ModCommand {
    /// Create a mod project folder holding your ROM's files (romfs/), a draft manifest.json and a README
    Create {
        /// Your .nds file
        #[arg(long)]
        rom: PathBuf,
        /// Mod name, e.g. "Faster Karts"
        #[arg(long)]
        name: String,
        #[arg(long)]
        author: String,
        /// character, kart, track, battle, music, texture, gameplay or other
        #[arg(long = "type", default_value = "other")]
        kind: String,
        /// Mod id (default: author.name)
        #[arg(long)]
        id: Option<String>,
        /// Extract .carc/.narc archives into <name>.unpacked/ folders (re-packed automatically)
        #[arg(long)]
        extract: bool,
        /// Folder that holds your mod projects
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Pack a mod project into a ready-to-upload zip (patches against the ROM, screened like an upload)
    Pack {
        dir: PathBuf,
        /// Your .nds file (default: the one the project was made from)
        #[arg(long)]
        rom: Option<PathBuf>,
        /// Output zip (default: <projects>/packages/<id>-<version>.zip)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check a mod zip against your ROM and install it into a built game (enabled, last in the load order)
    Install {
        zip: PathBuf,
        /// The built game folder (the one holding manifest.json)
        #[arg(long)]
        game: PathBuf,
        /// Your .nds file
        #[arg(long)]
        rom: PathBuf,
    },
}

#[derive(Parser)]
#[command(
    name = "mkds_builder android",
    about = "Make the game for your own Android phone from your ROM (or from a built game folder), then install it"
)]
struct AndroidCli {
    /// Your Mario Kart DS ROM (.nds), or a built game folder with its source (default: asks for the ROM)
    input: Option<PathBuf>,
    /// Where the Android build goes when starting from a ROM (default: builds/mkds-android in the checkout)
    #[arg(long, value_name = "DIR")]
    game_out: Option<PathBuf>,
    /// The APK to write (default: <game folder>/MKDSrust-android.apk)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Source checkout whose runtime the game is compiled against (default: search upward)
    #[arg(long)]
    source: Option<PathBuf>,
    /// Parallel compile jobs (default: one per 2 GB of memory)
    #[arg(long, value_name = "N")]
    jobs: Option<usize>,
    /// Prevent Cargo network access
    #[arg(long)]
    offline: bool,
    /// Install over USB on the connected phone afterwards (adb; the default when one is connected)
    #[arg(long)]
    install: bool,
    /// Only write the APK: no USB install and no QR code
    #[arg(long, conflicts_with = "install")]
    no_install: bool,
    /// Processor: arm64 (phones and tablets, the default) or x86_64 (the Android emulator on a PC)
    #[arg(long, default_value = "arm64")]
    abi: String,
    /// The launcher's portable Rust folder (System/toolchain/<version>-<target>) instead of the Rust on PATH
    #[arg(long, value_name = "DIR")]
    portable_rust: Option<PathBuf>,
    /// The Android NDK folder (default: the one this downloaded, ANDROID_NDK_HOME, or the Android SDK's ndk/)
    #[arg(long, value_name = "DIR")]
    ndk: Option<PathBuf>,
    /// Download Google's Android NDK when none is found (once, about 750 MB) without asking. You agree to the
    /// Android SDK License Agreement: https://developer.android.com/studio/terms
    #[arg(long)]
    accept_android_sdk_license: bool,
}

/// Reads one answer from the terminal (a path dragged into the window arrives quoted: the quotes are removed).
fn ask(prompt: &str) -> Result<String, BuildError> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return err("No answer (the input was closed).");
    }
    Ok(line.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string())
}

fn android_command(cli: AndroidCli) -> Result<i32, BuildError> {
    let interactive = std::io::stdin().is_terminal();
    let source = find_source(cli.source)?;
    let toolchain = cli.portable_rust.map(|dir| {
        if cfg!(windows) {
            build::Toolchain::portable_gnu(&dir, &dir.join("llvm-mingw"))
        } else {
            build::Toolchain { cargo: dir.join("bin/cargo"), rustc: dir.join("bin/rustc"), rustflags: Vec::new(), path: vec![dir.join("bin")], env: Vec::new() }
        }
    });
    let abi = android::Abi::parse(&cli.abi).ok_or_else(|| BuildError("--abi must be arm64 or x86_64".into()))?;

    // 1. What to build from: a built game folder, or your ROM (asked for when not given).
    let input = match cli.input {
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
        let out = cli.game_out.unwrap_or_else(|| source.join("builds").join("mkds-android"));
        eprintln!("Generating the game's code from your ROM (the Android build compiles it next).");
        build::recompile_with_toolchain(
            &info,
            &build::RecompileOptions {
                source: source.clone(),
                output: out,
                allow_unverified: false,
                offline: cli.offline,
                allow_incomplete: false,
                keep_source: true,
                mods: Vec::new(),
                with_acceptance: false,
                jobs: cli.jobs,
                with_interpreter: false,
                generator: None,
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
    let mut download_ndk = cli.accept_android_sdk_license;
    if !download_ndk && !android::ndk_present(cli.ndk.as_deref()) {
        if !interactive {
            return err("No Android NDK found: add --accept-android-sdk-license to download it from Google, or pass --ndk <folder>.");
        }
        println!(
            "\nThis needs Google's Android NDK (the compiler for Android, about {} MB), downloaded once.\n\
             By downloading it you agree to Google's Android SDK License Agreement:\n  {}\n",
            android::ndk::download_mb().unwrap_or(750),
            android::ndk::LICENSE_URL
        );
        if !ask("Type yes to agree and download it: ")?.eq_ignore_ascii_case("yes") {
            println!("Stopped: nothing was downloaded.");
            return Ok(1);
        }
        download_ndk = true;
    }

    // 3. Compile and package.
    let opts = android::AndroidOptions {
        out: cli.out.unwrap_or_else(|| game.join("MKDSrust-android.apk")),
        source,
        game,
        jobs: cli.jobs,
        offline: cli.offline,
        install: false,
        abi,
        toolchain,
        ndk: cli.ndk,
        download_ndk,
    };
    let apk = android::package(&opts, &mut |l| eprintln!("{l}"))?;
    if cli.no_install {
        return Ok(0);
    }

    // 4. Onto the phone: over USB when one is connected with USB debugging, otherwise over Wi-Fi with a QR code.
    let devices = android::adb().map(|adb| (android::usb_devices(&adb), adb));
    match devices {
        Some((serials, adb)) if !serials.is_empty() => {
            for serial in &serials {
                android::adb_install(&adb, serial, &apk, &mut |l| eprintln!("{l}"))?;
                println!("Installed on {serial}: start \"Mario Kart DS\" on the phone.");
            }
            Ok(0)
        }
        _ if cli.install => err("--install: no phone connected over USB with USB debugging on (adb devices)."),
        _ if !interactive => Ok(0),
        _ => {
            let share = android::share::start(apk.clone()).map_err(BuildError)?;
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

fn mod_command(cli: ModCli) -> Result<i32, BuildError> {
    use mkds_builder::modding;
    let e = |e: Box<dyn std::error::Error + Send + Sync>| BuildError(e.to_string());
    let read_rom = |rom: &PathBuf| -> Result<Vec<u8>, BuildError> {
        if !rom::inspect_rom(rom)?.reference_match {
            return err("Mod projects need the supported Mario Kart DS (USA, rev 0) ROM");
        }
        Ok(std::fs::read(rom)?)
    };
    match cli.command {
        ModCommand::Create { rom, name, author, kind, id, extract, root } => {
            let id = id.unwrap_or_else(|| modding::suggest_id(&author, &name));
            let draft = modding::Draft::new(&id, &name, &kind, &author);
            let rom_abs = std::fs::canonicalize(&rom).unwrap_or(rom.clone());
            let dir = modding::create(&root, &draft, &rom_abs, &read_rom(&rom)?, extract).map_err(e)?;
            println!("Created {}\nEdit files under romfs/, then: mkds_builder mod pack \"{}\"", dir.display(), dir.display());
        }
        ModCommand::Pack { dir, rom, out } => {
            let ws = modding::Workspace::open(&dir).map_err(e)?;
            let rom = rom.or_else(|| ws.rom()).ok_or_else(|| BuildError("Pass --rom <your .nds>".into()))?;
            let report = modding::pack(&ws, &read_rom(&rom)?, out.as_deref()).map_err(e)?;
            print!("{}", report.summary());
        }
        ModCommand::Install { zip, game, rom } => {
            println!("{}", modding::install_zip(&game, &read_rom(&rom)?, &zip).map_err(e)?);
        }
    }
    Ok(0)
}

fn run() -> Result<i32, BuildError> {
    // Launcher mode: a copy of this binary named play(.exe) beside manifest.json.
    if let Ok(exe) = std::env::current_exe() {
        let dir = exe.parent().map(PathBuf::from).unwrap_or_default();
        let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem == "play" && dir.join("manifest.json").is_file() {
            let extra: Vec<String> = std::env::args().skip(1).collect();
            return build::launch(&dir, &extra);
        }
    }
    if std::env::args().nth(1).as_deref() == Some("android") {
        return android_command(AndroidCli::parse_from(std::env::args().skip(1)));
    }
    if std::env::args().nth(1).as_deref() == Some("mod") {
        return mod_command(ModCli::parse_from(std::env::args().skip(1)));
    }
    let args = Args::parse();
    let mod_error = |e: Box<dyn std::error::Error + Send + Sync>| BuildError(e.to_string());
    if let Some(out) = &args.export_runtime {
        let source = find_source(args.source.clone())?;
        let toolchain = args.portable_gnu.as_deref().map(|d| build::Toolchain::portable_gnu(d, &d.join("llvm-mingw")));
        if out.exists() && std::fs::read_dir(out)?.next().is_some() {
            return err("--export-runtime needs a new or empty folder");
        }
        mkds_builder::runtime_pack::export(&source, out, toolchain.as_ref(), &mut |l| eprintln!("{l}"))?;
        println!("Runtime pack: {}", out.display());
        return Ok(0);
    }
    if let Some(paths) = &args.make_patch {
        mkds_builder::modpkg::make_patch(&paths[0], &paths[1], &paths[2]).map_err(mod_error)?;
        return Ok(0);
    }
    if let Some(dir) = &args.pack_mod {
        println!("{}", mkds_builder::modpkg::pack(dir).map_err(mod_error)?.display());
        return Ok(0);
    }
    if let Some(out) = &args.retail_index {
        let rom = args.rom.as_ref().ok_or_else(|| BuildError("--retail-index needs your ROM".into()))?;
        if !rom::inspect_rom(rom)?.reference_match { return err("Retail indexing requires the supported AMCE rev 0 dump"); }
        let index = mkds_builder::modpkg::RetailIndex::from_rom(&std::fs::read(rom)?).map_err(mod_error)?;
        std::fs::write(out, serde_json::to_vec_pretty(&index).map_err(|e| BuildError(e.to_string()))?)?;
        return Ok(0);
    }
    if args.mods_index {
        let source = find_source(args.source.clone())?;
        if args.write {
            std::fs::write(mkds_builder::mods_repo::index_path(&source), mkds_builder::mods_repo::index_json(&source)?)?;
            println!("Wrote {}", mkds_builder::mods_repo::index_path(&source).display());
        } else {
            for m in mkds_builder::mods_repo::list(&source)? {
                println!("{:<24} {:<8} {:<10} {}", m.id, m.version, m.tier, m.summary);
            }
        }
        return Ok(0);
    }
    if let Some(timing) = &args.timing { unsafe { std::env::set_var("MKDS_TIMING", timing); } }
    if args.clear_cache {
        let dir = args.cache_dir.clone().unwrap_or_else(build::default_cache_dir);
        if dir.join("build.lock").exists() {
            return err(format!("A build is using the cache {}; try again when it finishes.", dir.display()));
        }
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        println!("Build cache cleared: {}", dir.display());
        return Ok(0);
    }
    let automated =
        args.inspect || args.rip || args.build || args.run || args.reference_port || args.emit_tables.is_some();
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if args.rom.is_none() && automated {
        return err("Provide the path to your .nds file.");
    }
    if !automated {
        if !interactive {
            return err(
                "Use --inspect, --rip, --build or --run in a noninteractive terminal.",
            );
        }
        let source = find_source(args.source)?;
        tui::run(tui::Config {
            output: args.out.unwrap_or_else(|| source.join("builds").join("mkds")),
            source,
            offline: args.offline,
            allow_unverified: args.allow_unverified,
            initial_rom: args.rom,
            pick_rom: args.pick_rom,
        })?;
        return Ok(0);
    }
    let info = rom::inspect_rom(&args.rom.unwrap())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&info).unwrap());
    } else {
        describe(&info);
    }
    if let Some(out) = &args.emit_tables {
        let rom = std::fs::read(&info.path)?;
        std::fs::write(out, extract::generate(&rom, &info.sha256)?)?;
        println!("Wrote {}", out.display());
        return Ok(0);
    }
    if args.inspect {
        return Ok(0);
    }
    if args.rip {
        let Some(out) = &args.out else {
            return err("--rip needs --out <empty folder>.");
        };
        let rom = std::fs::read(&info.path)?;
        if mkds_builder::rom::hex(&<sha2::Sha256 as sha2::Digest>::digest(&rom)) != info.sha256 {
            return err("ROM changed after inspection; inspect it again.");
        }
        let ripped = mkds_builder::rip::rip(&rom, &info.sha256, out, &mut |l| eprintln!("{l}"))?;
        println!(
            "Ripped {} files ({:.1} MB) to {}",
            ripped.file_count,
            ripped.bytes as f64 / 1e6,
            out.join("assets").display()
        );
        return Ok(0);
    }
    if let Some(c) = &args.course {
        if !info.courses.contains(c) {
            return err(format!("Course archive not found: {c}"));
        }
    }
    let out = args.out.unwrap_or_else(|| build::default_output(&info));
    let source = find_source(args.source)?;
    let bundle = if args.reference_port {
        eprintln!("NOTE: --reference-port builds the frozen hand-written port, not your ROM's code.");
        build::build(
            &info,
            &build::Options {
                source,
                output: out,
                allow_unverified: args.allow_unverified,
                offline: args.offline,
            },
            &mut |l| eprintln!("{l}"),
        )?
    } else {
        if args.course.is_some() {
            return err("--course is not supported by the native build yet.");
        }
        let toolchain = args
            .portable_gnu
            .as_deref()
            .map(|d| build::Toolchain::portable_gnu(d, &d.join("llvm-mingw")));
        build::recompile_with_toolchain(
            &info,
            &build::RecompileOptions {
                source,
                output: out,
                allow_unverified: args.allow_unverified,
                offline: args.offline,
                allow_incomplete: args.allow_incomplete,
                keep_source: !args.no_source,
                mods: args.mods.clone(),
                with_acceptance: args.with_acceptance,
                jobs: args.jobs,
                with_interpreter: args.with_interpreter,
                generator: args.generator.clone(),
                source_only: args.source_only,
                runtime_pack: args.runtime_pack.clone(),
                cache_dir: if args.no_cache {
                    None
                } else {
                    Some(args.cache_dir.clone().unwrap_or_else(build::default_cache_dir))
                },
            },
            toolchain.as_ref(),
            &mut |l| eprintln!("{l}"),
        )?
    };
    if args.run {
        return build::launch(&bundle, &args.course.into_iter().collect::<Vec<_>>());
    }
    if args.source_only {
        println!("Source: {}\nAssets: {}", bundle.join("source").display(), bundle.join("assets").display());
        return Ok(0);
    }
    // ROM builds start by double-clicking the game itself; the legacy hand-port bundle still has a play launcher.
    let launcher = bundle.join(if cfg!(windows) { "play.exe" } else { "play" });
    let game = bundle.join(if cfg!(windows) { build::GAME_EXE } else { "game" });
    println!("Launch: {}", if launcher.is_file() { launcher } else { game }.display());
    Ok(0)
}

fn main() {
    // Linux: rustc runs this program as the linker of a game built against a runtime pack.
    if let Some(code) = mkds_builder::runtime_pack::link_shim() {
        std::process::exit(code);
    }
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod defaults_tests {
    use super::*;
    #[test]
    fn timing_cli_accepts_only_supported_modes() {
        assert!(Args::try_parse_from(["builder", "--timing", "exact"]).is_ok());
        assert!(Args::try_parse_from(["builder", "--timing", "native"]).is_ok());
        assert!(Args::try_parse_from(["builder", "--timing", "invalid"]).is_err());
    }

    #[test]
    fn source_only_is_a_build_mode_without_executables() {
        assert!(Args::try_parse_from(["builder", "x.nds", "--build", "--source-only"]).is_ok());
        assert!(Args::try_parse_from(["builder", "x.nds", "--source-only"]).is_err(), "needs --build");
        for extra in ["--run", "--no-source", "--with-acceptance"] {
            assert!(Args::try_parse_from(["builder", "x.nds", "--build", "--source-only", extra]).is_err(), "{extra}");
        }
    }
}
