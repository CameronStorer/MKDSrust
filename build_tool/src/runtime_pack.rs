//! Precompiled runtime ("runtime pack"): the game's runtime crates (`recomp`, `mkds_builder`, `mkds_native`) and
//! every dependency they pull in, compiled once (by CI, per platform and release) with the same toolchain and flags a
//! player's build uses. A first build then compiles only the code generated from the player's ROM against it,
//! calling rustc directly with the flags Cargo would pass, instead of compiling about 400 crates again.
//!
//! The pack holds no game data: only open-source crates, compiled. Generated code is identical either way; only who
//! compiled the dependencies differs. A pack made by another compiler version is refused and Cargo builds as before.
use crate::build::{apply_toolchain, Toolchain};
use crate::rom::BuildError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Pack layout version.
pub const FORMAT: u64 = 1;
/// The crates generated games link against, built with `default-features = false` as the game workspace asks.
pub const RUNTIME_CRATES: [(&str, &str); 3] =
    [("recomp", "native_game"), ("mkds_builder", "build_tool"), ("mkds_native", "native_game/native")];

fn err<T>(m: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError(m.into()))
}

/// A hash of the runtime's source (`build_tool`, `native_game` and the branding the game embeds): a pack fits only
/// the exact source it was compiled from.
pub fn source_hash(source: &Path) -> Result<String, BuildError> {
    use sha2::Digest;
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let p = e.path();
            let name = e.file_name();
            if e.file_type()?.is_dir() {
                if !matches!(name.to_str(), Some("target" | ".git" | "tests")) {
                    walk(root, &p, out)?;
                }
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x, "rs" | "toml" | "lock" | "wgsl" | "csv" | "tsv" | "json" | "png" | "ico")) {
                out.push(p.strip_prefix(root).unwrap().to_path_buf());
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    for d in ["build_tool", "native_game", "assets/branding"] {
        walk(source, &source.join(d), &mut files)?;
    }
    files.sort();
    let mut h = sha2::Sha256::new();
    for f in files {
        h.update(f.to_string_lossy().replace('\\', "/").as_bytes());
        h.update([0]);
        // Line endings differ between checkouts; the compiler doesn't care.
        let bytes = std::fs::read(source.join(&f))?;
        let text_like = !matches!(f.extension().and_then(|x| x.to_str()), Some("png" | "ico"));
        if text_like {
            h.update(String::from_utf8_lossy(&bytes).replace("\r\n", "\n").as_bytes());
        } else {
            h.update(&bytes);
        }
        h.update([0]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `rustc -vV` of the toolchain (or the rustc on PATH): the pack and the build must agree on it.
pub fn rustc_version(toolchain: Option<&Toolchain>) -> Result<String, BuildError> {
    let rustc = toolchain.map(|t| t.rustc.clone()).unwrap_or_else(|| PathBuf::from("rustc"));
    let mut c = Command::new(rustc);
    apply_toolchain(&mut c, toolchain);
    let out = c.arg("-vV").output()?;
    if !out.status.success() {
        return err("rustc -vV failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().replace("\r\n", "\n"))
}

/// Compiles the runtime with Cargo into `out` (a new folder): `deps/` (rlibs, rmetas, proc-macro libraries),
/// `native/<n>/` (native libraries build scripts made, such as Luau) and `manifest.json`.
pub fn export(source: &Path, out: &Path, toolchain: Option<&Toolchain>, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    let ws = out.join("workspace");
    let crate_dir = ws.join("runtime_pack");
    std::fs::create_dir_all(crate_dir.join("src"))?;
    let path = |rel: &str| {
        let p = source.join(rel);
        let p = p.canonicalize().unwrap_or(p);
        format!("{:?}", p.to_string_lossy().trim_start_matches(r"\\?\"))
    };
    // The same profile as the generated workspace (see build::recompile), so every dependency compiles the same way.
    std::fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"runtime_pack\"]\n\n[profile.release]\ncodegen-units = 16\ndebug = false\n",
    )?;
    let mut deps = String::new();
    for (name, rel) in RUNTIME_CRATES {
        deps.push_str(&format!("{name} = {{ path = {}, default-features = false }}\n", path(rel)));
    }
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        format!("[package]\nname = \"runtime_pack\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{deps}"),
    )?;
    std::fs::write(crate_dir.join("src/lib.rs"), "//! Only here to compile the runtime crates.\n")?;
    // Linux: a program linking every runtime crate, as a game does, shows which system libraries a game links.
    #[cfg(target_os = "linux")]
    std::fs::write(
        crate_dir.join("src/main.rs"),
        "extern crate recomp;\nextern crate mkds_builder;\nextern crate mkds_native;\nfn main() {}\n",
    )?;
    // Seeded from the native host's reviewed lock, as game workspaces are.
    std::fs::copy(source.join("native_game/native/Cargo.lock"), ws.join("Cargo.lock"))?;
    let cargo = toolchain.map(|t| t.cargo.clone()).unwrap_or_else(|| PathBuf::from("cargo"));
    let mut update = Command::new(&cargo);
    update.args(["update", "--workspace", "--manifest-path"]).arg(ws.join("Cargo.toml"));
    apply_toolchain(&mut update, toolchain);
    if !update.status()?.success() {
        return err("cargo update failed for the runtime pack");
    }
    log("Compiling the runtime and its dependencies.".into());
    let target = out.join("target");
    let mut build = Command::new(&cargo);
    build
        .args(["build", "--release", "--locked", "--message-format=json-render-diagnostics", "--manifest-path"])
        .arg(ws.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .stdout(Stdio::piped());
    apply_toolchain(&mut build, toolchain);
    let mut child = build.spawn()?;
    let mut libs: Vec<PathBuf> = Vec::new();
    let mut native: Vec<PathBuf> = Vec::new();
    let mut externs: BTreeMap<String, String> = BTreeMap::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(v) = serde_json::from_str::<Value>(&line?) else { continue };
        match v["reason"].as_str() {
            Some("compiler-artifact") => {
                let kinds: Vec<&str> = v["target"]["kind"].as_array().into_iter().flatten().filter_map(|k| k.as_str()).collect();
                if kinds.iter().any(|k| *k == "custom-build" || *k == "bin") {
                    continue;
                }
                let name = v["target"]["name"].as_str().unwrap_or_default().replace('-', "_");
                for f in v["filenames"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
                    let f = PathBuf::from(f);
                    if f.extension().is_some_and(|e| e == "rlib") && RUNTIME_CRATES.iter().any(|(n, _)| *n == name) {
                        externs.insert(name.clone(), f.file_name().unwrap().to_string_lossy().into_owned());
                    }
                    libs.push(f);
                }
            }
            Some("build-script-executed") => {
                for p in v["linked_paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str()) {
                    let dir = p.split_once('=').map_or(p, |(_, d)| d);
                    native.push(PathBuf::from(dir));
                }
            }
            _ => {}
        }
    }
    if !child.wait()?.success() {
        return err("Compiling the runtime pack failed.");
    }
    if externs.len() != RUNTIME_CRATES.len() {
        return err(format!("The runtime pack is missing a runtime crate (found {:?}).", externs.keys()));
    }
    let deps_dir = out.join("deps");
    std::fs::create_dir_all(&deps_dir)?;
    let mut copied = HashSet::new();
    for f in &libs {
        // Every rlib and proc-macro library of the build. An rlib carries its crate's metadata too, so the separate
        // .rmeta files (as large again) stay out of the pack.
        if f.extension().is_some_and(|e| e == "rmeta") && f.with_extension("rlib").is_file() {
            continue;
        }
        if let Some(name) = f.file_name() {
            if copied.insert(name.to_owned()) && f.is_file() {
                std::fs::copy(f, deps_dir.join(name))?;
            }
        }
    }
    let mut native_dirs = Vec::new();
    for (i, dir) in native.iter().enumerate() {
        if !dir.is_dir() {
            continue; // e.g. a system folder named by pkg-config
        }
        let dest = out.join("native").join(i.to_string());
        // Libraries the build made, and those crates bring along (winapi's import libraries, in Cargo's registry):
        // copied so the pack stands alone. A system folder named by pkg-config (/usr/lib/...) is not copied; the
        // Linux link kit carries what the game links from there.
        let bundled = dir.components().any(|c| c.as_os_str() == "registry");
        if dir.starts_with(&target) || bundled {
            copy_dir(dir, &dest)?;
            native_dirs.push(format!("native/{i}"));
        }
    }
    // Linux: what linking needs besides the Rust libraries, so players need no C compiler (SteamOS has none).
    #[cfg(target_os = "linux")]
    let linkkit = {
        log("Collecting the link kit (C runtime start files and library stubs).".into());
        link_kit::export(&ws, &target, &cargo, toolchain, &out.join("linkkit"), &out.join("native"))?;
        Some("linkkit")
    };
    #[cfg(not(target_os = "linux"))]
    let linkkit: Option<&str> = None;
    let manifest = json!({
        "format": FORMAT,
        "rustc": rustc_version(toolchain)?,
        "source": source_hash(source)?,
        "externs": externs,
        "native": native_dirs,
        "linkkit": linkkit,
    });
    std::fs::write(out.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap() + "\n")?;
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&target);
    log(format!("Runtime pack ready: {} libraries, {} native folders.", copied.len(), native_dirs.len()));
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), BuildError> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        // Links are followed; anything that is neither a file nor a folder (or a broken link) is left out.
        let Ok(meta) = std::fs::metadata(entry.path()) else { continue };
        if meta.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if meta.is_file() {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// A pack usable with this toolchain: its manifest, or why not.
pub fn check(pack: &Path, source: &Path, toolchain: Option<&Toolchain>) -> Result<Value, String> {
    let bytes = std::fs::read(pack.join("manifest.json")).map_err(|e| format!("no runtime pack manifest: {e}"))?;
    let m: Value = serde_json::from_slice(&bytes).map_err(|e| format!("unreadable runtime pack manifest: {e}"))?;
    if m["format"].as_u64() != Some(FORMAT) {
        return Err("runtime pack format differs".into());
    }
    if m["source"].as_str() != Some(source_hash(source).map_err(|e| e.to_string())?.as_str()) {
        return Err("runtime pack was made from other runtime source".into());
    }
    let ours = rustc_version(toolchain).map_err(|e| e.to_string())?;
    if m["rustc"].as_str() != Some(ours.as_str()) {
        return Err("runtime pack was made by another compiler version".into());
    }
    Ok(m)
}

/// One crate of the generated workspace: its name, source file, whether it is the game binary, and its dependencies.
struct Unit {
    name: String,
    src: PathBuf,
    /// The package folder (a binary's `game.res` sits there).
    dir: PathBuf,
    bin: bool,
    deps: Vec<String>,
}

/// The workspace's members (as the builder writes them: `members = [...]`, `name = { path = ... }` dependencies).
fn units(ws: &Path) -> Result<Vec<Unit>, BuildError> {
    let root = std::fs::read_to_string(ws.join("Cargo.toml"))?;
    let list = root.split_once("members = [").and_then(|(_, r)| r.split_once(']')).map(|(m, _)| m).ok_or_else(|| BuildError("no workspace members".into()))?;
    let mut out = Vec::new();
    for member in list.split(',').map(|m| m.trim().trim_matches('"')).filter(|m| !m.is_empty()) {
        let dir = ws.join(member);
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))?;
        let name = manifest
            .lines()
            .find_map(|l| l.trim().strip_prefix("name = \"").and_then(|r| r.strip_suffix('"')))
            .unwrap_or(member)
            .to_string();
        let deps_section = manifest.split_once("[dependencies]").map(|(_, d)| d).unwrap_or("");
        let deps: Vec<String> = deps_section
            .lines()
            .take_while(|l| !l.trim_start().starts_with('['))
            .filter_map(|l| l.split_once('=').map(|(k, _)| k.trim().to_string()))
            .filter(|k| !k.is_empty() && !k.starts_with('#'))
            .collect();
        let bin = dir.join("src/main.rs").is_file();
        // Extra binaries (src/bin/*.rs, e.g. the acceptance driver) link the same dependencies as the package.
        if let Ok(entries) = std::fs::read_dir(dir.join("src/bin")) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "rs") {
                    let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
                    out.push(Unit { name: stem, src: p, dir: dir.clone(), bin: true, deps: deps.clone() });
                }
            }
        }
        let src = if bin { dir.join("src/main.rs") } else { dir.join("src/lib.rs") };
        out.push(Unit { name, src, dir, bin, deps });
    }
    Ok(out)
}

/// Compiles the generated workspace `ws` against the runtime `pack` into `out` (a folder) and returns the game
/// executables by name. Same flags as Cargo's release profile here (opt-level 3, 16 codegen units, no debug info); a crate
/// starts as soon as the metadata of the crates it needs is written, as Cargo pipelines.
pub fn compile(
    pack: &Path,
    manifest: &Value,
    ws: &Path,
    out: &Path,
    toolchain: Option<&Toolchain>,
    jobs: usize,
    log: &mut dyn FnMut(String),
) -> Result<HashMap<String, PathBuf>, BuildError> {
    std::fs::create_dir_all(out)?;
    let units = units(ws)?;
    let generated: HashSet<&str> = units.iter().map(|u| u.name.as_str()).collect();
    let externs: HashMap<String, PathBuf> = manifest["externs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| v.as_str().map(|f| (k.clone(), pack.join("deps").join(f))))
        .collect();
    for u in &units {
        for d in &u.deps {
            if !generated.contains(d.as_str()) && !externs.contains_key(d) {
                return err(format!("{} needs {d}, which is not in the runtime pack", u.name));
            }
        }
    }
    let rustc = toolchain.map(|t| t.rustc.clone()).unwrap_or_else(|| PathBuf::from("rustc"));
    // Linux: link with Rust's own lld through this program (see `link_shim`) and the pack's link kit, not the
    // system's C compiler.
    let linkkit = match manifest["linkkit"].as_str() {
        Some(k) => {
            let mut c = Command::new(&rustc);
            apply_toolchain(&mut c, toolchain);
            let out = c.args(["--print", "sysroot"]).output()?;
            let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            let lld = sysroot.join("lib/rustlib").join(HOST_TARGET).join("bin/rust-lld");
            if !lld.is_file() {
                return err(format!("the Rust toolchain has no linker at {}", lld.display()));
            }
            Some((pack.join(k), lld, std::env::current_exe()?))
        }
        None => None,
    };
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    // A short, stable per-crate hash for -C metadata / extra-filename (the build's own, not Cargo's).
    let tag = |name: &str| {
        use sha2::Digest;
        let h = sha2::Sha256::digest(format!("mkdsrust-pack:{name}").as_bytes());
        h[..8].iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let mut meta_ready: HashSet<String> = HashSet::new();
    let mut done: HashSet<String> = HashSet::new();
    let mut started: HashSet<String> = HashSet::new();
    let (tx, rx) = std::sync::mpsc::channel::<(String, Event)>();
    enum Event {
        Metadata,
        Finished(Result<(), String>),
        Line(String),
    }
    let mut running = 0usize;
    let total = units.len();
    // The token pool: each rustc beyond the first holds one while it runs, and rustc's own code generation threads
    // take the rest, exactly as under Cargo. Without it 12 compilers x 16 threads swamp the CPU.
    let client = jobserver::Client::new(jobs.max(1)).map_err(|e| BuildError(format!("jobserver: {e}")))?;
    let tokens: std::sync::Arc<std::sync::Mutex<HashMap<String, jobserver::Acquired>>> = Default::default();
    let mut failure: Option<String> = None;
    while done.len() < total {
        // Start every crate whose dependencies are ready (metadata for libraries, finished crates for the binary).
        if failure.is_none() {
            for u in &units {
                if running >= jobs.max(1) {
                    break;
                }
                if started.contains(&u.name) {
                    continue;
                }
                // A library needs its dependencies' metadata; the binary links every generated library, so it waits
                // until all of them are written (also the ones it reaches only through `lifted`).
                let ready = if u.bin {
                    units.iter().filter(|o| !o.bin).all(|o| done.contains(&o.name))
                } else {
                    u.deps.iter().filter(|d| generated.contains(d.as_str())).all(|d| meta_ready.contains(d))
                };
                if !ready {
                    continue;
                }
                // Every compiler after the first waits for a token (the first uses the implicit one).
                if running > 0 {
                    match client.try_acquire() {
                        Ok(Some(t)) => {
                            tokens.lock().unwrap().insert(u.name.clone(), t);
                        }
                        _ => break,
                    }
                }
                started.insert(u.name.clone());
                running += 1;
                let mut c = Command::new(&rustc);
                client.configure(&mut c);
                apply_toolchain(&mut c, toolchain);
                let t = tag(&u.name);
                c.arg("--crate-name").arg(&u.name).arg("--edition=2024").arg(&u.src)
                    .args(["--error-format=json", "--json=artifacts", "--cap-lints", "allow"])
                    .args(["--crate-type", if u.bin { "bin" } else { "lib" }])
                    .arg(if u.bin { "--emit=link" } else { "--emit=metadata,link" })
                    .args(["-C", "opt-level=3", "-C", "embed-bitcode=no", "-C", "codegen-units=16", "-C", "strip=debuginfo"])
                    .arg("-C").arg(format!("metadata={t}"))
                    .arg("-C").arg(format!("extra-filename=-{t}"))
                    .arg("--out-dir").arg(out)
                    .arg("-L").arg(format!("dependency={}", out.display()))
                    .arg("-L").arg(format!("dependency={}", pack.join("deps").display()));
                for d in &u.deps {
                    let file = if generated.contains(d.as_str()) {
                        let ext = if u.bin { "rlib" } else { "rmeta" };
                        out.join(format!("lib{d}-{}.{ext}", tag(d)))
                    } else {
                        externs[d].clone()
                    };
                    c.arg("--extern").arg(format!("{d}={}", file.display()));
                }
                if u.bin {
                    // Windows: the icon and file description the game crate's build script links in under Cargo.
                    if cfg!(windows) && u.dir.join("game.res").is_file() {
                        c.arg("-C").arg(format!("link-arg={}", u.dir.join("game.res").display()));
                    }
                    if let Some((kit, lld, me)) = &linkkit {
                        c.arg("-C").arg(format!("linker={}", me.display())).args(["-C", "linker-flavor=ld.lld"]);
                        c.env(SHIM_KIT, kit).env(SHIM_LLD, lld);
                    }
                    for n in manifest["native"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
                        c.arg("-L").arg(format!("native={}", pack.join(n).display()));
                    }
                }
                // The toolchain's flags (linker and its helpers) go to every crate, as Cargo passes them.
                if let Some(t) = toolchain {
                    c.args(&t.rustflags);
                }
                c.env_remove("CARGO_ENCODED_RUSTFLAGS").env_remove("RUSTFLAGS").stdout(Stdio::null()).stderr(Stdio::piped());
                let mut child = c.spawn()?;
                let stderr = child.stderr.take().unwrap();
                let (tx, name) = (tx.clone(), u.name.clone());
                std::thread::spawn(move || {
                    let mut errors = Vec::new();
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        match serde_json::from_str::<Value>(&line) {
                            Ok(v) if v["emit"] == "metadata" => {
                                let _ = tx.send((name.clone(), Event::Metadata));
                            }
                            Ok(v) if v["level"] == "error" => {
                                errors.push(v["rendered"].as_str().unwrap_or("error").to_string());
                            }
                            Ok(_) => {}
                            Err(_) => {
                                let _ = tx.send((name.clone(), Event::Line(line)));
                            }
                        }
                    }
                    let status = child.wait().map(|s| s.success()).unwrap_or(false);
                    let result = if status { Ok(()) } else { Err(if errors.is_empty() { "rustc failed".into() } else { errors.join("\n") }) };
                    let _ = tx.send((name, Event::Finished(result)));
                });
            }
        }
        if running == 0 {
            if let Some(f) = failure {
                return err(f);
            }
            return err("runtime pack build: no crate can start (a dependency cycle?)");
        }
        let (name, event) = rx.recv().map_err(|_| BuildError("rustc workers stopped".into()))?;
        match event {
            Event::Metadata => {
                meta_ready.insert(name);
            }
            Event::Line(l) => log(l),
            Event::Finished(r) => {
                running -= 1;
                tokens.lock().unwrap().remove(&name); // gives its token back
                meta_ready.insert(name.clone());
                done.insert(name.clone());
                log(format!("   Compiled {name} ({}/{total})", done.len()));
                if let Err(e) = r {
                    failure.get_or_insert(format!("{name}: {e}"));
                    done.insert(name);
                }
            }
        }
        if failure.is_some() && running == 0 {
            return err(failure.unwrap());
        }
    }
    let mut bins = HashMap::new();
    for b in units.iter().filter(|u| u.bin) {
        let exe = out.join(format!("{}-{}{exe_suffix}", b.name, tag(&b.name)));
        let plain = out.join(format!("{}{exe_suffix}", b.name));
        if exe.is_file() {
            if plain.exists() {
                std::fs::remove_file(&plain)?;
            }
            std::fs::rename(&exe, &plain)?;
        }
        if !plain.is_file() {
            return err(format!("{} was not written", b.name));
        }
        bins.insert(b.name.clone(), plain);
    }
    Ok(bins)
}

/// The host's target triple (where the pack's rust-lld lives in the toolchain).
#[cfg(target_os = "linux")]
const HOST_TARGET: &str = "x86_64-unknown-linux-gnu";
#[cfg(not(target_os = "linux"))]
const HOST_TARGET: &str = "x86_64-pc-windows-gnu";
/// Set on the rustc that links a game against a Linux pack: the link kit folder, and Rust's own lld.
pub const SHIM_KIT: &str = "MKDS_LINK_KIT";
pub const SHIM_LLD: &str = "MKDS_LINK_LLD";
/// The C runtime's start files around a program's own objects, in the order a C compiler places them.
pub const KIT_BEFORE: [&str; 3] = ["Scrt1.o", "crti.o", "crtbeginS.o"];
pub const KIT_AFTER: [&str; 2] = ["crtendS.o", "crtn.o"];

/// Linux games link through the launcher (or builder) itself, run by rustc as the "linker": it calls Rust's own lld
/// with the pack's link kit, adding the start files a C compiler would add, so no C compiler is needed. Call first in
/// `main`: `Some(exit code)` when this run is such a link, `None` otherwise.
pub fn link_shim() -> Option<i32> {
    let kit = PathBuf::from(std::env::var_os(SHIM_KIT)?);
    let lld = std::env::var_os(SHIM_LLD)?;
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // rustc names the lld flavour first when it believes it calls lld directly; it is given again below.
    if args.first().is_some_and(|a| a == "-flavor") {
        args.drain(..2.min(args.len()));
    }
    let mut c = Command::new(lld);
    c.args(["-flavor", "gnu", "--hash-style=gnu", "--build-id", "--eh-frame-hdr", "--allow-shlib-undefined"])
        .args(["-dynamic-linker", "/lib64/ld-linux-x86-64.so.2"])
        .arg("-L")
        .arg(&kit);
    for o in KIT_BEFORE {
        c.arg(kit.join(o));
    }
    c.args(args);
    for o in KIT_AFTER {
        c.arg(kit.join(o));
    }
    c.env_remove(SHIM_KIT).env_remove(SHIM_LLD);
    Some(match c.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("Could not start Rust's linker (rust-lld): {e}");
            1
        }
    })
}

/// The strings of a `--print link-args` line (`"cc" "-m64" ...`, Rust's debug quoting).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn quoted_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        s.push(n);
                    }
                }
                '"' => break,
                c => s.push(c),
            }
        }
        out.push(s);
    }
    out
}

/// Linux link kit: the C runtime start files, glibc's and gcc's link stubs and the system libraries' link names
/// (`libasound.so`, ...) a game links, copied from the machine making the pack (CI: Ubuntu 20.04, so games run on
/// glibc 2.31 and newer). Linker scripts among them (`libc.so`) are rewritten to name the kit's own copies.
#[cfg(target_os = "linux")]
mod link_kit {
    use super::*;

    fn cc_file(name: &str) -> Option<PathBuf> {
        let out = Command::new("cc").arg(format!("-print-file-name={name}")).output().ok()?;
        let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        (p.is_absolute() && p.is_file()).then_some(p)
    }

    struct Kit<'a> {
        dir: &'a Path,
        done: HashSet<String>,
    }

    impl Kit<'_> {
        fn lib(&mut self, name: &str) -> Result<(), BuildError> {
            let found = match name.strip_prefix(':') {
                Some(file) => cc_file(file),
                None => cc_file(&format!("lib{name}.so")).or_else(|| cc_file(&format!("lib{name}.a"))),
            };
            match found {
                Some(p) => self.file(&p),
                None => err(format!("link kit: the library {name} was not found")),
            }
        }

        fn file(&mut self, path: &Path) -> Result<(), BuildError> {
            let base = path.file_name().unwrap().to_string_lossy().into_owned();
            if !self.done.insert(base.clone()) {
                return Ok(());
            }
            let bytes = std::fs::read(path)?;
            if bytes.starts_with(b"\x7fELF") || bytes.starts_with(b"!<arch>") {
                std::fs::write(self.dir.join(&base), bytes)?;
                return Ok(());
            }
            // A linker script: copy what it names and point it at the copies.
            let mut text = String::from_utf8_lossy(&bytes).into_owned();
            while let Some(start) = text.find("/*") {
                let end = text[start..].find("*/").map_or(text.len(), |e| start + e + 2);
                text.replace_range(start..end, "");
            }
            let tokens: Vec<String> = text
                .split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect();
            for t in tokens {
                if let Some(l) = t.strip_prefix("-l") {
                    self.lib(l)?;
                } else if t.starts_with('/') {
                    self.file(Path::new(&t))?;
                    let b = Path::new(&t).file_name().unwrap().to_string_lossy().into_owned();
                    text = text.replace(&t, &b);
                } else if t.contains(".so") || t.ends_with(".a") || t.ends_with(".o") {
                    let p = path.parent().map(|d| d.join(&t)).filter(|p| p.is_file()).or_else(|| cc_file(&t));
                    match p {
                        Some(p) => self.file(&p)?,
                        None => return err(format!("link kit: {t} (named by {}) was not found", path.display())),
                    }
                }
            }
            std::fs::write(self.dir.join(&base), text)?;
            Ok(())
        }
    }

    fn has_static(dir: &Path, file: &str) -> bool {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let p = e.path();
            if p.is_dir() { has_static(&p, file) } else { e.file_name().to_str() == Some(file) }
        })
    }

    pub fn export(
        ws: &Path,
        target: &Path,
        cargo: &Path,
        toolchain: Option<&Toolchain>,
        kit_dir: &Path,
        native_root: &Path,
    ) -> Result<(), BuildError> {
        std::fs::create_dir_all(kit_dir)?;
        let mut c = Command::new(cargo);
        c.args(["rustc", "--release", "--locked", "-p", "runtime_pack", "--bin", "runtime_pack", "--manifest-path"])
            .arg(ws.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(target)
            .args(["--", "--print", "link-args"]);
        apply_toolchain(&mut c, toolchain);
        let out = c.output()?;
        if !out.status.success() {
            return err(format!("linking the runtime probe failed:\n{}", String::from_utf8_lossy(&out.stderr)));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().find(|l| l.contains("\"-o\"")).ok_or_else(|| BuildError("no link line printed".into()))?;
        let mut kit = Kit { dir: kit_dir, done: HashSet::new() };
        for o in KIT_BEFORE.iter().chain(KIT_AFTER.iter()) {
            let p = cc_file(o).ok_or_else(|| BuildError(format!("link kit: {o} not found (is a C compiler installed?)")))?;
            kit.file(&p)?;
        }
        for a in quoted_args(line) {
            let Some(name) = a.strip_prefix("-l").filter(|n| !n.is_empty()) else { continue };
            // Static libraries the runtime's build scripts made are in the pack's native folders already.
            if has_static(native_root, &format!("lib{name}.a")) {
                continue;
            }
            kit.lib(name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_args_are_unquoted() {
        let line = r#"LC_ALL="C" "cc" "-m64" "/tmp/a b/x.o" "-lasound" "-Wl,-Bdynamic" "say \"hi\"""#;
        assert_eq!(quoted_args(line), ["C", "cc", "-m64", "/tmp/a b/x.o", "-lasound", "-Wl,-Bdynamic", "say \"hi\""]);
    }
}

/// The release asset name of this platform's pack.
pub fn asset_name() -> &'static str {
    if cfg!(windows) {
        "MKDSrust-runtime-windows-x64.pack"
    } else if cfg!(target_os = "macos") {
        // None is published yet: a Mac compiles everything on the first build.
        "MKDSrust-runtime-macos.pack"
    } else {
        "MKDSrust-runtime-linux-x64.pack"
    }
}

/// Downloads the pack at `url` (a zip, with its SHA-256 at `url.sha256`) into `dir` once, verified, and returns
/// `dir`. A download that stops resumes on the next try. Other packs beside `dir` (older versions) are removed.
pub fn fetch(url: &str, dir: &Path, log: &mut dyn FnMut(String)) -> Result<PathBuf, BuildError> {
    let parent = dir.parent().ok_or_else(|| BuildError("runtime pack folder has no parent".into()))?;
    std::fs::create_dir_all(parent)?;
    for e in std::fs::read_dir(parent)?.flatten() {
        let p = e.path();
        let keep = p == dir || p.file_name().zip(dir.file_name()).is_some_and(|(a, b)| a.to_string_lossy().starts_with(&*b.to_string_lossy()));
        if !keep {
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
    if dir.join("manifest.json").is_file() {
        return Ok(dir.to_path_buf());
    }
    let curl = |args: &[&str]| {
        let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c.args(["--fail", "--location", "--proto", "=https", "--proto-redir", "=https", "--retry", "3", "--connect-timeout", "30"])
            .args(["--user-agent", concat!("MKDSrust/", env!("CARGO_PKG_VERSION"))])
            .args(args);
        c
    };
    let sha_url = format!("{url}.sha256");
    let out = curl(&["--silent", "--show-error", &sha_url]).output()?;
    let expected = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if !out.status.success() || expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return err(format!("no precompiled runtime for this version ({})", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let part = parent.join(format!("{}.zip.part", dir.file_name().unwrap().to_string_lossy()));
    log("Downloading the precompiled runtime (first build of this version only, about 250 MB).".into());
    let mut c = curl(&["--silent", "--show-error", "--continue-at", "-", "--output"]);
    let status = c.arg(&part).arg(url).status()?;
    if !status.success() {
        // A server that refuses to resume: start over once.
        let _ = std::fs::remove_file(&part);
        let mut c = curl(&["--silent", "--show-error", "--output"]);
        if !c.arg(&part).arg(url).status()?.success() {
            return err("the precompiled runtime could not be downloaded");
        }
    }
    let actual = {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        let mut f = std::fs::File::open(&part)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = std::io::Read::read(&mut f, &mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    if actual != expected {
        let _ = std::fs::remove_file(&part);
        return err("the precompiled runtime download was damaged (SHA-256 mismatch); it will be downloaded again");
    }
    log("Unpacking the precompiled runtime.".into());
    let staging = parent.join(format!("{}.unpacking", dir.file_name().unwrap().to_string_lossy()));
    let _ = std::fs::remove_dir_all(&staging);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&part)?).map_err(|e| BuildError(format!("runtime pack: {e}")))?;
    zip.extract(&staging).map_err(|e| BuildError(format!("runtime pack: {e}")))?;
    if !staging.join("manifest.json").is_file() {
        return err("the precompiled runtime has no manifest");
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&staging, dir)?;
    let _ = std::fs::remove_file(&part);
    Ok(dir.to_path_buf())
}
