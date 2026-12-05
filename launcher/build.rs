use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
#[path = "../1_build_tool/src/winres.rs"]
mod resources;

// Strict allowlist: never embed a ROM, generated workspace, target tree or game assets.
fn files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if e.file_type().unwrap().is_dir() {
            if !matches!(
                e.file_name().to_str(),
                Some("target" | ".git" | "assets" | "source")
            ) {
                files(root, &p, out);
            }
        } else if matches!(
            p.extension().and_then(|e| e.to_str()),
            Some("rs" | "toml" | "lock" | "csv" | "wgsl" | "md" | "json")
        ) {
            println!("cargo:rerun-if-changed={}", p.display());
            out.push(p.strip_prefix(root).unwrap().to_owned());
        }
    }
}
fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .parent()
        .unwrap()
        .to_owned();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let res = out.join("branding.res");
        resources::write(
            &root.join("assets/branding/icon.ico"),
            &res,
            &env::var("CARGO_PKG_VERSION").unwrap(),
        );
        println!("cargo:rustc-link-arg={}", res.display());
    }
    let mut paths = Vec::new();
    for name in ["1_build_tool", "2_native_game", "dictionary", "Mods"] {
        files(&root, &root.join(name), &mut paths);
    }
    // Project branding (not game assets): the game window embeds the icon.
    paths.push(PathBuf::from("assets/branding/icon.png"));
    // ...and every built game's exe carries the MKDSrust icon.
    paths.push(PathBuf::from("assets/branding/icon.ico"));
    paths.sort();
    fs::write(
        out.join("source-files.txt"),
        paths
            .iter()
            .map(|p| p.to_str().unwrap().replace('\\', "/"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let status = Command::new("tar")
        .current_dir(&root)
        .arg("-czf")
        .arg(out.join("source.tar.gz"))
        .arg("-T")
        .arg(out.join("source-files.txt"))
        .status()
        .expect("tar is required to package source");
    assert!(status.success(), "source packaging failed");
    println!("cargo:rerun-if-changed=../assets/branding");
    embed_generator(&root, &out);
}

/// Release builds (`MKDS_EMBED_GENERATOR=1`) carry `mkds_gen` compiled from exactly the source embedded above, so a
/// player's first build skips compiling it (about 40 s and 400 MB of cache). Otherwise the file stays empty and the
/// builder compiles the generator as before.
fn embed_generator(root: &Path, out: &Path) {
    println!("cargo:rerun-if-env-changed=MKDS_EMBED_GENERATOR");
    let dest = out.join("mkds_gen.bin");
    if env::var("MKDS_EMBED_GENERATOR").as_deref() != Ok("1") {
        fs::write(&dest, []).unwrap();
        return;
    }
    let target = out.join("gen-target");
    let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    // the outer build's settings (target dir, flags for the launcher) must not reach the nested one
    for (key, _) in env::vars_os() {
        let k = key.to_string_lossy();
        if (k.starts_with("CARGO_") && k != "CARGO_HOME") || k == "RUSTFLAGS" || k == "RUSTC_WRAPPER" {
            cargo.env_remove(&key);
        }
    }
    let status = cargo
        .args(["build", "--release", "--locked", "--features", "gen", "--bin", "mkds_gen", "--manifest-path"])
        .arg(root.join("2_native_game/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .expect("cargo builds the embedded generator");
    assert!(status.success(), "building the embedded generator failed");
    let exe = target.join("release").join(if cfg!(windows) { "mkds_gen.exe" } else { "mkds_gen" });
    fs::copy(exe, dest).unwrap();
}
