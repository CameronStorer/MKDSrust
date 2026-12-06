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
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x, "rs" | "toml" | "lock" | "wgsl" | "csv" | "json" | "png" | "ico")) {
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
        // Every rlib/rmeta/proc-macro library of the build, also the ones Cargo kept from earlier runs.
        if let Some(name) = f.file_name() {
            if copied.insert(name.to_owned()) && f.is_file() {
                std::fs::copy(f, deps_dir.join(name))?;
            }
            // The rmeta beside an rlib, for pipelined compiles.
            let meta = f.with_extension("rmeta");
            if meta.is_file() && copied.insert(meta.file_name().unwrap().to_owned()) {
                std::fs::copy(&meta, deps_dir.join(meta.file_name().unwrap()))?;
            }
        }
    }
    let mut native_dirs = Vec::new();
    for (i, dir) in native.iter().enumerate() {
        if !dir.is_dir() {
            continue; // e.g. a system folder named by pkg-config
        }
        let dest = out.join("native").join(i.to_string());
        if dir.starts_with(&target) {
            copy_dir(dir, &dest)?;
            native_dirs.push(format!("native/{i}"));
        } else {
            // Outside the build (a crate's own bundled import libraries): copy too, so the pack stands alone.
            copy_dir(dir, &dest)?;
            native_dirs.push(format!("native/{i}"));
        }
    }
    let manifest = json!({
        "format": FORMAT,
        "rustc": rustc_version(toolchain)?,
        "source": source_hash(source)?,
        "rustflags": toolchain.map(|t| t.rustflags.clone()).unwrap_or_default(),
        "externs": externs,
        "native": native_dirs,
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
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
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
                    out.push(Unit { name: stem, src: p, bin: true, deps: deps.clone() });
                }
            }
        }
        let src = if bin { dir.join("src/main.rs") } else { dir.join("src/lib.rs") };
        out.push(Unit { name, src, bin, deps });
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
