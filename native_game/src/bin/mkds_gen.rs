//! Production generator: user's ROM + address-only function metadata -> a Cargo workspace of
//! lifted Rust (`code_<area>` crates + a `lifted` crate holding `lifted::LIFTED`), with a complete
//! account of every metadata entry. Contains no game data; everything comes from the supplied ROM.
//!
//! ```text
//! mkds_gen --rom <game.nds> --metadata dictionary/FUNCTION_BOUNDARIES.csv --out <dir>
//!          [--recomp <path to recomp crate>] [--lockfile <Cargo.lock>] [--part-bytes N]
//!          [--no-game] [--allow-incomplete]
//! ```
//!
//! Exit status: 0 = every entry was lifted (undecodable sites left to the interpreter are
//! counted in the report); 2 = output written but some entries were rejected or absent (a
//! blocker unless `--allow-incomplete`); 1 = bad arguments/input, nothing written.
//! Results: `<out>/generation.json` (machine readable) and `<out>/coverage.csv` (one row per
//! metadata entry). `generation.json` is written last, so its presence marks a finished output.
#![allow(dead_code)]
#[path = "../arm.rs"]
mod arm;
#[path = "../../build_support.rs"]
mod build_support;
#[path = "../ir.rs"]
mod ir;
#[path = "../lift.rs"]
mod lift;
#[path = "../raise.rs"]
mod raise;
#[path = "../raise_emit.rs"]
mod raise_emit;
#[path = "../rt.rs"]
mod rt;
#[path = "../signature.rs"]
mod signature;
#[path = "../thumb.rs"]
mod thumb;
#[path = "../mkds_gen_poll.rs"]
mod poll_flat;

use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_FUNCTION_INSTRUCTIONS: usize = 20_000;
const DEFAULT_PART_BYTES: usize = 3_000_000;
const MARKER: &str = "generation.json";
const OWNED: &str = ".mkds_gen_output";

struct Args {
    rom: PathBuf,
    metadata: PathBuf,
    out: PathBuf,
    recomp: PathBuf,
    lockfile: Option<PathBuf>,
    part_bytes: usize,
    /// `--split-direct <bytes>`: the direct functions compile as several crates of about this size (0: one crate,
    /// laid out like the original source; what `--readable-source` writes).
    split_direct: usize,
    game: bool,
    allow_incomplete: bool,
    /// Optional function names/meanings (the project's own analysis: the function dictionary
    /// `dictionary/*.csv`, or the older `name,segment,ea,...,meaning` table), written as comments above
    /// generated functions; ids and code are unchanged. Repeatable: later tables override earlier ones.
    names: Vec<PathBuf>,
    /// Write the argument / return analysis (`recomp::signature`) of every ARM9 function here (CSV), for
    /// the function dictionary.
    signatures: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let (mut rom, mut metadata, mut out, mut lockfile, mut names, mut signatures) = (None, None, None, None, Vec::new(), None);
    let mut recomp = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let (mut part_bytes, mut game, mut allow_incomplete, mut split_direct) = (DEFAULT_PART_BYTES, true, false, 0usize);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--rom" => rom = Some(PathBuf::from(value("--rom")?)),
            "--metadata" => metadata = Some(PathBuf::from(value("--metadata")?)),
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--recomp" => recomp = PathBuf::from(value("--recomp")?),
            "--lockfile" => lockfile = Some(PathBuf::from(value("--lockfile")?)),
            "--names" => names.push(PathBuf::from(value("--names")?)),
            "--signatures" => signatures = Some(PathBuf::from(value("--signatures")?)),
            "--part-bytes" => {
                part_bytes = value("--part-bytes")?.parse().map_err(|_| "--part-bytes must be a number")?;
                if part_bytes < 10_000 {
                    return Err("--part-bytes is too small".into());
                }
            }
            "--split-direct" => split_direct = value("--split-direct")?.parse().map_err(|_| "--split-direct must be a number of bytes")?,
            "--no-game" => game = false,
            "--allow-incomplete" => allow_incomplete = true,
            // Block 5.4: `native` emits ARM9 code without the per-block budget (see `recomp::lift::timing_native`)
            "--timing" => match value("--timing")?.as_str() {
                "native" => lift::set_timing_native(true, recomp::os_hle::SAFE_LOOPS),
                "exact" => lift::set_timing_native(false, &[]),
                t => return Err(format!("--timing must be exact or native, not {t}")),
            },
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        rom: rom.ok_or("--rom is required (no implicit ROM is used)")?,
        metadata: metadata.ok_or("--metadata is required (no implicit metadata is used)")?,
        out: out.ok_or("--out is required")?,
        recomp,
        lockfile,
        part_bytes,
        split_direct,
        game,
        allow_incomplete,
        names,
        signatures,
    })
}

/// Records of a CSV text (quoted fields may hold commas, doubled quotes and newlines).
fn csv_records(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// One function's dictionary facts, merged over the names tables.
#[derive(Default)]
struct Entry {
    name: String,
    args: String,
    returns: String,
    notes: Vec<String>,
}

/// Merges the names table `text` into `out` by `(segment, entry without the Thumb bit)`. Columns: `name`,
/// `segment`, `ea` or `address`, and (optional) `meaning` or `notes`, `args`, `returns` (the function
/// dictionary's format). A later table overrides only what it fills in: a name or signature replaces the
/// earlier one, its notes are added after the earlier ones.
fn merge_names(text: &str, out: &mut HashMap<(String, u32), Entry>) -> Result<(), String> {
    let rows = csv_records(text);
    let head = rows.first().ok_or("names table is empty")?;
    let col = |n: &str| head.iter().position(|h| h.trim() == n);
    let (Some(ci), Some(cs), Some(ce)) = (col("name"), col("segment"), col("ea").or(col("address"))) else {
        return Err("names table needs the columns name, segment, ea (or address)".into());
    };
    let cm = col("meaning").or(col("notes"));
    let (ca, cr) = (col("args"), col("returns"));
    for r in rows.iter().skip(1) {
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|v| v.trim()).unwrap_or("");
        let Ok(ea) = u32::from_str_radix(get(Some(ce)).trim_start_matches("0x").trim_start_matches("0X"), 16) else { continue };
        let e = out.entry((get(Some(cs)).to_string(), ea & !1)).or_default();
        let name = get(Some(ci));
        if !name.is_empty() && !name.eq_ignore_ascii_case(&format!("sub_{:X}", ea & !1)) {
            e.name = name.to_string();
        }
        if !get(ca).is_empty() || !get(cr).is_empty() {
            (e.args, e.returns) = (get(ca).to_string(), get(cr).to_string());
        }
        let notes: String = get(cm).split_whitespace().collect::<Vec<_>>().join(" ");
        if !notes.is_empty() && !e.notes.contains(&notes) {
            e.notes.push(notes);
        }
    }
    Ok(())
}

/// The comment line for one function, or `None` when nothing is known beyond its address.
fn comment_line(ea: u32, e: &Entry) -> Option<String> {
    if e.name.is_empty() && e.notes.is_empty() && e.args.is_empty() && e.returns.is_empty() {
        return None;
    }
    let mut name = if e.name.is_empty() { format!("sub_{ea:X}") } else { e.name.clone() };
    if !e.args.is_empty() || !e.returns.is_empty() {
        name = format!("{name}({})", e.args);
        if !e.returns.is_empty() && e.returns != "void" {
            name = format!("{name} -> {}", e.returns);
        }
    }
    let mut line = if e.notes.is_empty() { name } else { format!("{name}: {}", e.notes.join(" | ")) };
    if line.chars().count() > 300 {
        line = line.chars().take(297).collect::<String>() + "...";
    }
    Some(line)
}

/// `(segment, entry without the Thumb bit)` -> one comment line, from names tables applied in order.
fn function_names<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<HashMap<(String, u32), String>, String> {
    let mut merged = HashMap::new();
    for t in texts {
        merge_names(t, &mut merged)?;
    }
    Ok(merged.iter().filter_map(|(k, e)| Some((k.clone(), comment_line(k.1, e)?))).collect())
}

/// The dictionary's argument / return analysis over all ARM9 code: listed functions and the gap functions
/// discovery found (they make calls too). A call resolves to the caller's own overlay first, then the fixed
/// image. CSV `address,segment,args,returns,callers` (address without the Thumb bit).
fn write_signatures(
    path: &std::path::Path,
    pending: &[Pending],
    gap_funcs: &BTreeMap<u32, lift::Func>,
    ov_gap_funcs: &BTreeMap<String, BTreeMap<u32, lift::Func>>,
    fixed_seg: &dyn Fn(u32) -> Option<String>,
) -> Result<(), String> {
    let mut funcs: BTreeMap<(String, u32), &lift::Func> = BTreeMap::new();
    for p in pending {
        funcs.insert((p.segment.clone(), p.func.entry & !1), &p.func);
    }
    for (&e, f) in gap_funcs {
        if let Some(seg) = fixed_seg(e) {
            funcs.entry((seg, e & !1)).or_insert(f);
        }
    }
    for (ov, fs) in ov_gap_funcs {
        for (&e, f) in fs {
            funcs.entry((ov.clone(), e & !1)).or_insert(f);
        }
    }
    let resolve = |caller: &(String, u32), t: u32| -> Option<(String, u32)> {
        let own = (caller.0.clone(), t & !1);
        if caller.0.starts_with("ov9_") && funcs.contains_key(&own) {
            return Some(own);
        }
        let fixed = (fixed_seg(t)?, t & !1);
        funcs.contains_key(&fixed).then_some(fixed)
    };
    let sig = signature::analyse(&funcs, &resolve);
    let mut csv = String::from("address,segment,args,returns,callers
");
    for ((seg, entry), s) in &sig {
        let (a, r) = signature::describe(s);
        let _ = writeln!(csv, "{entry:#010X},{seg},\"{a}\",{r},{}", s.callers);
    }
    std::fs::write(path, csv).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    eprintln!("mkds_gen: argument/return analysis of {} functions written to {}", sig.len(), path.display());
    Ok(())
}

/// Block 4B passes that keep exact behaviour (proven by a bit-identical race): on by default;
/// `MKDS_EXACT=1` generates the plain translation.
fn raise() -> bool {
    std::env::var_os("MKDS_EXACT").is_none()
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Identity of the generator itself: a different decoder/lifter/runtime-interface source gives a
/// different id, so output from an older generator is recognisable.
fn generator_id() -> String {
    let mut h = Sha256::new();
    for src in [
        include_bytes!("../lift.rs").as_slice(),
        include_bytes!("../ir.rs"),
        include_bytes!("../raise.rs"),
        include_bytes!("../raise_emit.rs"),
        include_bytes!("../arm.rs"),
        include_bytes!("../thumb.rs"),
        include_bytes!("../rt.rs"),
        include_bytes!("../../build_support.rs"),
    ] {
        h.update((src.len() as u64).to_le_bytes());
        h.update(src);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes `text` unless the file already holds it (keeps Cargo's timestamps: no needless rebuilds).
fn put(path: impl AsRef<Path>, text: &str) -> Result<(), String> {
    let path = path.as_ref();
    if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
        std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn toml_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    format!("{:?}", s.strip_prefix(r"\\?\").unwrap_or(&s))
}

struct Row {
    status: &'static str,
    segment: String,
    entry: u32,
    thumb: bool,
    size: u32,
    insts: usize,
    blocks: usize,
    undecoded: Vec<(u32, u32)>,
    reason: String,
}

/// A listed ARM9 function between discovery and emission.
struct Pending {
    row: usize,
    segment: String,
    lo: u32,
    hi: u32,
    func: lift::Func,
    /// Block starts other code enters it at (cross-function discovery).
    extra: BTreeSet<u32>,
}

struct Lifted {
    /// ARM7 code (goes to `LIFTED7`) rather than ARM9 (`LIFTED`).
    arm7: bool,
    segment: String,
    entry: u32,
    id: String,
    code: String,
    /// The raised (T1) version, installed at the entry (block 4B), or why there is none.
    t1: Result<String, &'static str>,
    /// The raised version's Rust name (the dictionary name where there is one).
    t1_name: String,
    /// The field accessors the raised version calls (defined in the `layout` crate).
    fields: Vec<(ir::FieldRef, ir::Access)>,
    /// Block 5.5: a closed function's direct variant (goes to the `direct` crate).
    direct: Option<String>,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
    "super", "trait", "true", "type", "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "gen",
    "macro", "override", "priv", "try", "typeof", "unsized", "virtual", "yield",
];

/// Gives every raised function its dictionary name (else `sub_<segment>_<address>`), unique across the
/// generated code: a name used more than once gets the segment and address appended.
/// The game area a function's crate is named after, from the first word of its readable name.
/// Unknown or generic names go to `misc`; the ARM7 program has its own crate.
fn area_of(name: &str, arm7: bool) -> &'static str {
    if arm7 {
        return "arm7";
    }
    let head = name.split('_').next().unwrap_or("").to_ascii_lowercase();
    match head.as_str() {
        "kart" | "driver" | "drift" => "kart",
        "item" | "shell" | "banana" => "item",
        "race" | "lap" | "racer" | "rank" => "race",
        "course" | "kcl" | "map" | "nkm" | "path" => "course",
        "cpu" | "ai" => "cpu_racer",
        "battle" | "balloon" | "shine" => "battle",
        "mission" | "boss" => "mission",
        "results" | "award" | "trophy" => "results",
        "hud" => "hud",
        "camera" => "camera",
        "ghost" | "record" | "replay" => "ghost",
        "obj" | "object" | "npc" => "obj",
        "effect" | "particle" | "spl" => "effect",
        "menu" | "title" | "scene" | "flow" | "text" | "bmg" => "menu",
        "sound" | "snd" | "stream" | "mic" | "sseq" | "seq" => "sound",
        "net" | "wl" | "wm" | "wifi" | "mb" | "dwc" | "crypto" | "dgt" | "ssl" | "http" | "soc" | "wcm" => "net",
        "save" | "nvram" | "backup" => "save",
        "input" | "pad" | "tp" | "touch" | "key" => "input",
        "os" | "thread" | "irq" | "itcm" | "svc" | "crt0" | "init" => "sys_os",
        "fs" | "fsi" | "card" | "rom" | "file" | "archive" | "ctrdg" => "sys_fs",
        "gx" | "gxs" | "g2d" | "g3d" | "nns" | "g2" | "g3" | "display" | "draw" | "vram" | "oam" | "bg" | "tex" => "sys_gfx",
        "fx" | "mtx" | "vec" | "float" | "math" | "sin" | "cos" | "sqrt" | "div" | "rand" => "sys_math",
        "mem" | "memory" | "mi" | "libc" | "heap" | "alloc" | "str" | "list" => "sys_mem",
        "pm" | "rtc" | "spi" | "hw" | "power" | "pxi" => "sys_hw",
        _ => "misc",
    }
}

/// Where each function's readable Rust lives: one module per original source file of the game
/// (`dictionary/source_files.csv`, the address ranges of the files the game was built from), in a tree
/// like the original source: `sdk/<library>/<part>/<file>` for Nintendo's libraries, and
/// `game/<system>/<file>` for the game. Files without a known name are named after what they hold.
/// The layout depends only on the dictionary, never on which functions are direct, so files stay put.
fn source_tree(funcs: &[Lifted], csv: &str) -> HashMap<usize, String> {
    let mut units: HashMap<&str, Vec<(u32, u32, &str)>> = HashMap::new();
    for line in csv.lines().skip(1) {
        let mut p = line.split(',');
        let (Some(seg), Some(a), Some(b), Some(path)) = (p.next(), p.next(), p.next(), p.next()) else { continue };
        let hex = |s: &str| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
        if let (Some(a), Some(b)) = (hex(a), hex(b)) {
            units.entry(seg).or_default().push((a, b, path.trim()));
        }
    }
    for u in units.values_mut() {
        u.sort();
    }
    // members of each original file, in address order
    let mut members: BTreeMap<(String, u32), (String, Vec<usize>)> = BTreeMap::new();
    for (i, f) in funcs.iter().enumerate() {
        if f.arm7 {
            continue;
        }
        let Some(us) = units.get(f.segment.as_str()) else { continue };
        let a = f.entry & !1;
        let k = us.partition_point(|u| u.0 <= a);
        if k == 0 || a >= us[k - 1].1 {
            continue;
        }
        let u = us[k - 1];
        members.entry((f.segment.clone(), u.0)).or_insert_with(|| (u.2.to_string(), Vec::new())).1.push(i);
    }
    let name_of = |i: usize| -> String {
        let f = &funcs[i];
        CALL_NAMES.get().and_then(|n| n.get(&(f.segment.clone(), f.entry & !1))).cloned().unwrap_or_else(|| f.t1_name.clone())
    };
    let snake = |s: &str| -> String {
        let mut o = String::new();
        let cs: Vec<char> = s.chars().collect();
        for (k, &c) in cs.iter().enumerate() {
            if c.is_ascii_uppercase() {
                let prev_lower = k > 0 && (cs[k - 1].is_ascii_lowercase() || cs[k - 1].is_ascii_digit());
                let next_lower = cs.get(k + 1).is_some_and(|n| n.is_ascii_lowercase());
                if k > 0 && (prev_lower || next_lower && cs[k - 1].is_ascii_uppercase()) && !o.ends_with('_') {
                    o.push('_');
                }
                o.push(c.to_ascii_lowercase());
            } else if c.is_ascii_alphanumeric() {
                o.push(c);
            } else if !o.ends_with('_') {
                o.push('_');
            }
        }
        o.trim_matches('_').to_string()
    };
    // a word that says nothing about what a file is for
    let noise = |w: &str| {
        w.is_empty() || w.chars().all(|c| c.is_ascii_digit()) || matches!(w, "maybe" | "thunk" | "stub" | "alt" | "unk" | "unknown" | "helper" | "wrapper" | "getter" | "setter" | "return" | "sub" | "func")
            || w.len() >= 4 && w.chars().all(|c| c.is_ascii_hexdigit()) && w.chars().any(|c| c.is_ascii_digit())
    };
    let folder_of_area = |a: &str| -> String {
        match a {
            "obj" => "object".into(),
            "sys_os" => "system/os".into(),
            "sys_fs" => "system/file".into(),
            "sys_gfx" => "system/graphics".into(),
            "sys_math" => "system/math".into(),
            "sys_mem" => "system/memory".into(),
            "sys_hw" => "system/hardware".into(),
            other => other.into(),
        }
    };
    let mut taken: HashMap<String, usize> = HashMap::new();
    let mut out = HashMap::new();
    for ((seg, start), (path, idx)) in &members {
        let words: Vec<Vec<String>> = idx.iter().map(|&i| name_of(i).to_ascii_lowercase().split('_').filter(|w| !noise(w)).map(str::to_string).collect()).filter(|w: &Vec<String>| !w.is_empty()).collect();
        let parts: Vec<&str> = path.trim_end_matches(".c").trim_end_matches(".cpp").trim_end_matches(".s").split('/').collect();
        let file_known = !parts.last().is_some_and(|f| f.starts_with("code_"));
        let (folder, area_word) = if parts.first() == Some(&"libs") && parts.len() >= 3 {
            let lib = snake(parts[1]).replace("nitro_s_d_k", "nitro_sdk");
            let lib = if lib == "unknown" { "other".to_string() } else { lib };
            let mut f = format!("sdk/{lib}");
            if parts.len() >= 5 {
                f.push('/');
                f.push_str(&snake(parts[2]));
            }
            (f, String::new())
        } else {
            let mut votes: BTreeMap<&'static str, usize> = BTreeMap::new();
            for &i in idx {
                *votes.entry(area_of(&name_of(i), false)).or_default() += 1;
            }
            let area = votes.iter().filter(|(a, _)| **a != "misc").max_by_key(|(_, n)| **n).map_or("misc", |(a, _)| *a);
            (format!("game/{}", folder_of_area(area)), area.to_string())
        };
        // named after what it holds: the words its functions' names share most, leaving out verbs
        // (`obj_chain_chomp_init_path`, `obj_chain_chomp_reset_to_stake` -> `chain_chomp`), or for a
        // file with one function, that function's name
        let area_words: Vec<String> = std::iter::once(area_word.clone()).chain(area_word.split('_').map(str::to_string)).chain(["obj".to_string()].into_iter().filter(|_| area_word == "obj")).collect();
        let mut stem = if file_known {
            snake(parts.last().unwrap())
        } else if words.len() == 1 {
            let w: Vec<&str> = words[0].iter().map(String::as_str).skip_while(|w| area_words.iter().any(|a| a == w)).take(4).collect();
            if w.is_empty() { words[0].join("_") } else { w.join("_") }
        } else if words.is_empty() {
            String::new()
        } else {
            const VERBS: &[&str] = &["init", "update", "get", "set", "call", "handle", "draw", "clear", "create", "apply", "free", "alloc", "load", "check", "compute", "process", "run", "tick", "reset", "is", "has", "copy", "read", "write", "start", "stop", "begin", "end", "add", "remove", "find", "calc", "calculate", "dispatch", "register", "setup", "prepare", "build", "make", "do", "on", "store", "fill", "send", "recv", "receive", "parse", "select", "step", "wait", "advance", "convert", "sync", "release", "open", "close", "destroy", "delete", "enable", "disable", "toggle", "play", "render", "push", "pop", "lookup", "test", "try", "mark", "save", "use", "count", "return"];
            const FILLER: &[&str] = &["the", "of", "a", "an", "to", "from", "for", "with", "and", "or", "by", "in", "at", "all", "entry", "entries", "value", "values", "data", "state"];
            // (functions using the word, -first function, -position in it)
            let mut score: BTreeMap<&str, (usize, isize, isize)> = BTreeMap::new();
            for (k, ws) in words.iter().enumerate() {
                let mut seen = HashSet::new();
                for (j, w) in ws.iter().enumerate() {
                    if FILLER.contains(&w.as_str()) || area_words.contains(w) || !seen.insert(w.as_str()) {
                        continue;
                    }
                    let e = score.entry(w.as_str()).or_insert((0, -(k as isize), -(j as isize)));
                    e.0 += 1;
                }
            }
            let mut ranked: Vec<(&str, (usize, isize, isize))> = score.iter().filter(|(w, _)| !VERBS.contains(w)).map(|(w, s)| (*w, *s)).collect();
            if ranked.is_empty() {
                ranked = score.iter().map(|(w, s)| (*w, *s)).collect();
            }
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            match ranked.as_slice() {
                [] => String::new(),
                [top] => top.0.to_string(),
                [top, next, ..] => {
                    if next.1 .0 * 5 >= top.1 .0 * 3 && next.1 .0 >= 2 {
                        // in the order the names use them
                        let (a, b) = if (-next.1 .1, -next.1 .2) < (-top.1 .1, -top.1 .2) { (next, top) } else { (top, next) };
                        format!("{}_{}", a.0, b.0)
                    } else {
                        top.0.to_string()
                    }
                }
            }
        };
        if stem.is_empty() {
            stem = format!("unit_{start:08x}");
        }
        if stem.starts_with(|c: char| c.is_ascii_digit()) {
            stem = format!("n{stem}");
        }
        if RUST_KEYWORDS.contains(&stem.as_str()) {
            stem = format!("{stem}_");
        }
        let key = format!("{folder}/{stem}");
        let n = taken.entry(key.clone()).or_default();
        *n += 1;
        let module = if *n == 1 { key } else { format!("{key}_{n}") };
        let _ = seg;
        for &i in idx {
            out.insert(i, module.clone());
        }
    }
    out
}

/// The `direct` crate as a module tree: `src/lib.rs` declares the top folders and re-exports every
/// function at the crate root (generated code calls `direct::name`), each folder has a `mod.rs`, and
/// each original source file is one `.rs` file. Functions with no original file go to `src/other.rs`.
/// The names of the `pub fn`s in generated code.
fn pub_fn_names(code: &str) -> Vec<String> {
    code.lines().filter_map(|l| l.strip_prefix("pub fn ")).map(|r| r.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect()).collect()
}

/// The words of generated code, without comments and macro names (`exit!` is each function's own macro).
fn code_words(text: &str) -> BTreeSet<&str> {
    let mut idents: BTreeSet<&str> = BTreeSet::new();
    for line in text.lines() {
        let line = line.split_once("//").map_or(line, |(code, _)| code);
        let mut rest = line;
        while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
            let tail = &rest[start..];
            let len = tail.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(tail.len());
            let preceded = start > 0 && rest.as_bytes()[start - 1].is_ascii_digit() || rest[..start].ends_with("macro_rules! ");
            if !preceded && !tail[len..].starts_with('!') {
                idents.insert(&tail[..len]);
            }
            rest = &tail[len..];
        }
    }
    idents
}

/// The direct functions split into crates for compiling (`--split-direct <bytes>`): one crate holding the whole
/// game peaks at about 6 GB of compiler memory and keeps one core busy for minutes. The functions are ordered by
/// call depth (a function only calls deeper levels: the call graph is almost free of cycles, and a cycle stays in
/// one crate), consecutive levels fill a crate up to `target` bytes, and a large level is cut into several crates
/// that compile side by side. Each crate keeps the original file layout for its functions. Returns each crate's
/// files and the crates (by index) it calls.
fn split_direct(files: &BTreeMap<String, Vec<(String, String)>>, target: usize) -> Vec<(BTreeMap<String, Vec<(String, String)>>, BTreeSet<usize>)> {
    // one item per function: (module, position in its file)
    let items: Vec<(&String, usize)> = files.iter().flat_map(|(m, fns)| (0..fns.len()).map(move |k| (m, k))).collect();
    let code = |i: usize| -> &str { &files[items[i].0][items[i].1].1 };
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for i in 0..items.len() {
        for n in pub_fn_names(code(i)) {
            by_name.insert(n, i);
        }
    }
    let edges: Vec<Vec<usize>> = (0..items.len())
        .map(|i| code_words(code(i)).into_iter().filter_map(|w| by_name.get(w).copied()).filter(|&j| j != i).collect())
        .collect();
    // strongly connected components (Tarjan, iterative): emitted callees first
    let n = items.len();
    let (mut index, mut low, mut on) = (vec![usize::MAX; n], vec![0usize; n], vec![false; n]);
    let (mut stack, mut comps, mut counter): (Vec<usize>, Vec<Vec<usize>>, usize) = (Vec::new(), Vec::new(), 0);
    for s in 0..n {
        if index[s] != usize::MAX {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(s, 0)];
        index[s] = counter;
        low[s] = counter;
        counter += 1;
        stack.push(s);
        on[s] = true;
        while let Some(&mut (v, ref mut k)) = work.last_mut() {
            if let Some(&w) = edges[v].get(*k) {
                *k += 1;
                if index[w] == usize::MAX {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on[w] = true;
                    work.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                work.pop();
                if let Some(&(u, _)) = work.last() {
                    low[u] = low[u].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut c = Vec::new();
                    loop {
                        let w = stack.pop().unwrap();
                        on[w] = false;
                        c.push(w);
                        if w == v {
                            break;
                        }
                    }
                    comps.push(c);
                }
            }
        }
    }
    let mut comp_of = vec![0usize; n];
    for (c, members) in comps.iter().enumerate() {
        for &i in members {
            comp_of[i] = c;
        }
    }
    // call depth: 0 for a component that calls no other, else one more than its deepest callee
    let mut level = vec![0usize; comps.len()];
    for c in 0..comps.len() {
        level[c] = comps[c].iter().flat_map(|&i| edges[i].iter()).map(|&j| comp_of[j]).filter(|&d| d != c).map(|d| level[d] + 1).max().unwrap_or(0);
    }
    let bytes = |c: usize| -> usize { comps[c].iter().map(|&i| code(i).len()).sum() };
    let max_level = level.iter().copied().max().unwrap_or(0);
    let mut by_level: Vec<Vec<usize>> = vec![Vec::new(); max_level + 1];
    for c in 0..comps.len() {
        by_level[level[c]].push(c);
    }
    // crates, in dependency order
    let mut crate_of = vec![0usize; comps.len()];
    let mut count = 0usize;
    let mut open: Vec<usize> = Vec::new();
    let mut open_bytes = 0usize;
    let flush = |open: &mut Vec<usize>, open_bytes: &mut usize, count: &mut usize, crate_of: &mut Vec<usize>| {
        if !open.is_empty() {
            for &c in open.iter() {
                crate_of[c] = *count;
            }
            *count += 1;
            open.clear();
            *open_bytes = 0;
        }
    };
    for comps_here in by_level.iter_mut() {
        // (in file order, so a crate holds whole stretches of files)
        comps_here.sort_by_key(|&c| comps[c].iter().map(|&i| items[i]).min());
        let comps_here = &*comps_here;
        let here: usize = comps_here.iter().map(|&c| bytes(c)).sum();
        if here >= target {
            flush(&mut open, &mut open_bytes, &mut count, &mut crate_of);
            // functions of one level never call each other: cut it into crates of about `target` bytes
            let pieces = here.div_ceil(target);
            let share = here.div_ceil(pieces);
            let mut filled = 0usize;
            for &c in comps_here {
                if filled >= share {
                    count += 1;
                    filled = 0;
                }
                crate_of[c] = count;
                filled += bytes(c);
            }
            count += 1;
        } else {
            open.extend(comps_here.iter().copied());
            open_bytes += here;
            if open_bytes >= target {
                flush(&mut open, &mut open_bytes, &mut count, &mut crate_of);
            }
        }
    }
    flush(&mut open, &mut open_bytes, &mut count, &mut crate_of);
    let mut out: Vec<(BTreeMap<String, Vec<(String, String)>>, BTreeSet<usize>)> = (0..count).map(|_| (BTreeMap::new(), BTreeSet::new())).collect();
    for i in 0..n {
        let k = crate_of[comp_of[i]];
        let (m, pos) = items[i];
        out[k].0.entry(m.clone()).or_default().push(files[m][pos].clone());
        for &j in &edges[i] {
            let d = crate_of[comp_of[j]];
            if d != k {
                out[k].1.insert(d);
            }
        }
    }
    out
}

/// Writes one crate of direct functions. `extern_names`: the functions of the crates it calls, which `prelude` (at
/// the crate root) imports.
fn write_direct_tree(dir: &Path, header: &str, files: &BTreeMap<String, Vec<(String, String)>>, layout_names: &HashSet<String>, extern_names: &HashSet<String>, prelude: &str) -> Result<(), String> {
    let src = dir.join("src");
    let mut written: HashSet<PathBuf> = HashSet::new();
    let mut write = |path: PathBuf, text: &str| -> Result<(), String> {
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        put(&path, text)?;
        written.insert(path);
        Ok(())
    };
    let mut children: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // Each file imports the names it uses, not `crate::*` and `layout::*`: with 1,500 files each seeing every
    // name, the crate's metadata grew to 600 MB and its compilation to 9 GB of memory.
    let mut all_fns: HashSet<String> = files.values().flatten().flat_map(|(_, code)| pub_fn_names(code)).collect();
    all_fns.extend(extern_names.iter().cloned());
    // a `use` line wrapped the way rustfmt would
    let use_line = |path: &str, names: &BTreeSet<&str>| -> String {
        if names.is_empty() {
            return String::new();
        }
        let one = format!("use {path}::{{{}}};\n", names.iter().copied().collect::<Vec<_>>().join(", "));
        if one.len() <= 101 {
            return format!("#[allow(unused_imports)]\n{one}");
        }
        let mut s = format!("#[allow(unused_imports)]\nuse {path}::{{\n");
        let mut line = String::new();
        for n in names {
            if !line.is_empty() && line.len() + n.len() + 2 > 96 {
                let _ = writeln!(s, "    {}", line.trim_end());
                line.clear();
            }
            line.push_str(n);
            line.push_str(", ");
        }
        let _ = writeln!(s, "    {}", line.trim_end());
        s.push_str("};\n");
        s
    };
    // `budget!` marks where the dispatcher would count instructions; direct code does not
    let mut lib = format!("{header}macro_rules! budget {{ ($($x:tt)*) => {{}} }}\n{prelude}");
    for (module, fns) in files {
        let parts: Vec<&str> = module.split('/').collect();
        for k in 0..parts.len() {
            children.entry(parts[..k].join("/")).or_default().insert(parts[k].to_string());
        }
        let _ = writeln!(lib, "pub use {}::*;", parts.join("::"));
        let (origin, _) = &fns[0];
        let mut code_text = String::new();
        for (_, code) in fns {
            code_text.push('\n');
            code_text.push_str(code);
        }
        let own: HashSet<String> = fns.iter().flat_map(|(_, code)| pub_fn_names(code)).collect();
        let idents = code_words(&code_text);
        let from_crate: BTreeSet<&str> = idents.iter().copied().filter(|w| all_fns.contains(*w) && !own.contains(*w)).collect();
        // (a name both crates have comes through the crate root, which sees `layout::*`)
        let from_layout: BTreeSet<&str> = idents.iter().copied().filter(|w| layout_names.contains(*w) && !from_crate.contains(w) && !own.contains(*w)).collect();
        let mut body = format!(
            "//! {origin}\n#![allow(non_snake_case, non_upper_case_globals, unused, unreachable_code, unused_parens, unused_braces, unused_labels, clippy::all)]\n{}{}#[allow(unused_imports)]\nuse recomp::arm::interwork as iw;\n#[allow(unused_imports)]\nuse recomp::rt::{{self as R, Mem as _}};\n",
            use_line("crate", &from_crate), use_line("layout", &from_layout)
        );
        body.push_str(&code_text);
        write(src.join(format!("{module}.rs")), &drop_self_assignments(&body))?;
    }
    for (parent, kids) in &children {
        let decls: String = kids.iter().map(|k| format!("pub mod {k};\n")).collect();
        if parent.is_empty() {
            lib = format!("{lib}{decls}");
        } else {
            write(src.join(parent).join("mod.rs"), &decls)?;
        }
    }
    write(src.join("lib.rs"), &lib)?;
    // files of an earlier layout (unchanged files keep their time, so the next build compiles less)
    fn sweep(d: &Path, keep: &HashSet<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                sweep(&p, keep);
                let _ = std::fs::remove_dir(&p);
            } else if !keep.contains(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    sweep(&src, &written);
    Ok(())
}

/// The names a crate's `lib.rs` declares at its root (modules, types, functions, renamed re-exports).
fn root_names(src: &str) -> HashSet<String> {
    let ident = |r: &str| -> String { r.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect() };
    let mut out = HashSet::new();
    for l in src.lines() {
        for kw in ["pub mod ", "pub struct ", "pub enum ", "pub type ", "pub fn ", "pub const ", "pub static ", "pub trait "] {
            if let Some(r) = l.strip_prefix(kw) {
                out.insert(ident(r));
            }
        }
        if let Some(r) = l.strip_prefix("pub use ").and_then(|r| r.strip_suffix(';')).and_then(|r| r.rsplit_once(" as ")) {
            out.insert(ident(r.1));
        }
    }
    out.remove("");
    out
}

/// A function's research note as a short doc sentence, the way a developer would write it: the first
/// clear clause, `sub_XXXXXXX` replaced by that function's name, without guesses (`probably`, `guess:`)
/// or table residue. `None` when nothing readable is left.
fn doc_sentence(note: &str, by_addr: &HashMap<u32, String>) -> Option<String> {
    let mut t = note.trim().to_string();
    // `| a | b | text |` table rows: the last cell with words
    if t.contains('|') {
        t = t.split('|').map(str::trim).filter(|c| c.split_whitespace().count() >= 2 && !c.starts_with('`') && !c.starts_with("0x")).last()?.to_string();
    }
    for w in ["probably ", "Probably ", "guess: ", "Guess: ", "maybe ", "Maybe ", "likely ", "Likely ", "apparently "] {
        t = t.replace(w, "");
    }
    // name the functions it mentions; a mention of an unknown one is research residue
    let mut out = String::new();
    let mut rest = t.as_str();
    while let Some(p) = rest.find("sub_") {
        out.push_str(&rest[..p]);
        let hex: String = rest[p + 4..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        match u32::from_str_radix(&hex, 16).ok().and_then(|a| by_addr.get(&(a & !1))) {
            Some(n) if !hex.is_empty() => out.push_str(&format!("`{n}`")),
            _ => out.push_str("a helper"),
        }
        rest = &rest[p + 4 + hex.len()..];
    }
    out.push_str(rest);
    let t = out.replace("``", "`").replace("``", "`");
    // the first clause that does not need the reader to know addresses
    let clause_end = |s: &str| -> usize {
        let mut depth = 0i32;
        for (i, ch) in s.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ';' if depth <= 0 => return i,
                '.' if depth <= 0 && s[i + 1..].starts_with(' ') => return i,
                _ => {}
            }
        }
        s.len()
    };
    let mut s = t[..clause_end(&t)].trim().trim_end_matches(':').trim().to_string();
    // `x: y` where x is a short label (`Pokey tick: walk`) keeps both; a long tail after `: ` is cut
    if s.len() > 110 {
        if let Some(p) = s.find(": ").filter(|&p| p >= 12) {
            s.truncate(p);
        }
    }
    let shorthand = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '+');
        w.starts_with("off_") || w.starts_with("dword_") || w.starts_with("unk_") || w.starts_with("byte_") || w.starts_with("word_")
            || w.starts_with("loc_") || w.starts_with("a0") && w.len() == 2 || w.starts_with('+') && w.len() > 1 && w[1..].chars().all(|c| c.is_ascii_hexdigit() || c == 'x')
    };
    if s.split_whitespace().any(shorthand) || s.split_whitespace().count() < 2 || s.len() > 140 {
        return None;
    }
    let mut c = s.chars();
    let first = c.next()?;
    let s = format!("{}{}", first.to_uppercase(), c.as_str());
    Some(if s.ends_with(['.', '!', '?']) { s } else { format!("{s}.") })
}

/// The comments of one generated function, polished for reading (`MKDS_ASM_COMMENTS=1` keeps them all):
/// the doc line becomes [`doc_sentence`], the `Arguments:` line goes (the signature has the types), and
/// instruction echoes (`// push {r4, lr}`, `// full dispatcher boundary`, a call commented with its own
/// name) go.
fn polish_comments(code: &str, by_addr: &HashMap<u32, String>) -> String {
    if std::env::var("MKDS_ASM_COMMENTS").as_deref() == Ok("1") {
        return code.to_string();
    }
    // boilerplate every direct function repeats, declared once per file instead (see `write_direct_tree`):
    // the lint allowances, the runtime imports, and the macros that only guard against misuse
    const ONCE: &[&str] = &[
        "#[allow(non_snake_case, unused_variables, unused_assignments, unused_mut, unreachable_code, unused_parens, unused_braces, unused_macros, unused_labels, clippy::all)]",
        "#[allow(unused_imports)] use recomp::rt as R;",
        "#[allow(unused_imports)] use recomp::arm::interwork as iw;",
        "#[allow(unused_imports)] use recomp::rt::Mem as _;",
        "macro_rules! poll { ($($x:tt)*) => { compile_error!(\"poll in a direct function\") } }",
        "macro_rules! spill { ($($x:tt)*) => { compile_error!(\"spill in a direct function\") } }",
        "macro_rules! reload { ($($x:tt)*) => { compile_error!(\"reload in a direct function\") } }",
        "macro_rules! leave { ($($x:tt)*) => { compile_error!(\"leave in a direct function\") } }",
        "macro_rules! budget { ($($x:tt)*) => {} }",
    ];
    let mut out = String::with_capacity(code.len());
    for line in code.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim_start();
        if ONCE.contains(&trimmed) {
            continue;
        }
        // adding zero (`r3 = r4.wrapping_add(0u32)`, from `add r3, r4, #0`) is the value itself
        let owned;
        let (line, body, trimmed) = if body.contains(".wrapping_add(0u32)") {
            owned = line.replace(".wrapping_add(0u32)", "");
            let b = owned.trim_end_matches(['\n', '\r']);
            (owned.as_str(), b, b.trim_start())
        } else {
            (line, body, trimmed)
        };
        // `poll!(0x20A30E0, 5); // 0x20A30E0`: the address is already there
        if let Some(p) = body.rfind(" // 0x") {
            if body[..p].contains(&body[p + 4..]) {
                out.push_str(&body[..p]);
                out.push_str(&line[body.len()..]);
                continue;
            }
        }
        if let Some(doc) = trimmed.strip_prefix("/// ") {
            if doc.starts_with("Arguments: ") {
                continue;
            }
            // `name(args) -> ret: text` or `name: text`
            let head_end = doc.find("): ").map(|p| p + 3).or_else(|| doc.find(": ").filter(|&p| !doc[..p].contains(' ')).map(|p| p + 2));
            let is_bare_head = !doc.contains(": ") && doc.split_whitespace().count() <= 4 && (doc.ends_with(')') || !doc.contains(' '));
            if is_bare_head {
                continue;
            }
            let text = head_end.map_or(doc, |p| &doc[p..]);
            let text = text.trim_start_matches(|c: char| c == '-' || c == '>' || c == ' ' || c.is_ascii_alphanumeric() && false);
            if let Some(s) = doc_sentence(text, by_addr) {
                out.push_str(&body[..body.len() - trimmed.len()]);
                out.push_str("/// ");
                out.push_str(&s);
                out.push('\n');
            }
            continue;
        }
        if !trimmed.starts_with("//") {
            if let Some(p) = body.rfind(" // ") {
                let comment = &body[p + 4..];
                let code_part = &body[..p];
                let word = comment.split_whitespace().next().unwrap_or("");
                let echo = matches!(word, "push" | "pop" | "stm" | "ldm" | "stmdb" | "stmia" | "ldmia" | "ldmdb" | "stmib" | "ldmib" | "stmda" | "ldmda" | "vpush" | "vpop")
                    || comment.starts_with("full dispatcher boundary")
                    || !comment.contains(' ') && code_part.contains(&format!("{comment}(c,")) || !comment.contains(' ') && code_part.contains(&format!("{comment}(m,"));
                if echo {
                    out.push_str(code_part.trim_end());
                    out.push_str(&line[body.len()..]);
                    continue;
                }
                if comment.contains("_maybe") {
                    out.push_str(code_part);
                    out.push_str(" // ");
                    out.push_str(&comment.replace("_maybe", ""));
                    out.push_str(&line[body.len()..]);
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

fn name_t1(funcs: &mut [Lifted]) {
    let ident = |f: &Lifted| -> Option<String> {
        let n = CALL_NAMES.get()?.get(&(f.segment.clone(), f.entry & !1))?;
        let n: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
        let ok = n.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && !RUST_KEYWORDS.contains(&n.as_str()) && !n.starts_with("f_") && !n.starts_with("sub_");
        ok.then_some(n)
    };
    let mut count: HashMap<String, usize> = HashMap::new();
    for f in funcs.iter().filter(|f| f.t1.is_ok()) {
        if let Some(n) = ident(f) {
            *count.entry(n).or_default() += 1;
        }
    }
    for f in funcs.iter_mut() {
        let Ok(code) = &f.t1 else { continue };
        let name = match ident(f) {
            Some(n) if count[&n] == 1 => n,
            Some(n) => format!("{n}_{}", f.id.to_lowercase()),
            None => format!("sub_{}", f.id.to_lowercase()),
        };
        f.t1 = Ok(code.replacen(&format!("pub fn f_{}_t1(", f.id), &format!("pub fn {name}("), 1));
        f.t1_name = name;
    }
}

/// Dictionary names by (segment, address without the Thumb bit), for call comments in T1 code.
static CALL_NAMES: std::sync::OnceLock<HashMap<(String, u32), String>> = std::sync::OnceLock::new();

/// The dictionary name of the function a call from `segment` reaches at `target`: the caller's own
/// segment first (overlays share addresses), then any other segment with a function there.
fn call_name(segment: &str, target: u32) -> Option<String> {
    let names = CALL_NAMES.get()?;
    let a = target & !1;
    names.get(&(segment.to_string(), a)).or_else(|| names.iter().find(|((s, e), _)| *e == a && !s.starts_with("ov")).map(|(_, n)| n)).cloned()
}

/// Research layout for comments in raised code: field names by (struct, offset), the fields each
/// function uses (by entry, without the Thumb bit) and global names by address.
#[derive(Default)]
struct Layout {
    /// (struct, offset) -> (field name, type).
    fields: HashMap<(String, u32), (String, String)>,
    /// Struct -> its Rust module name.
    modules: BTreeMap<String, String>,
    uses: HashMap<u32, Vec<(String, u32)>>,
    globals: HashMap<u32, String>,
    /// Struct -> the struct it extends (its fields come first).
    parent: HashMap<String, String>,
    /// Global address -> the struct the pointer stored there points to.
    points_global: HashMap<u32, String>,
    /// Global address -> the struct stored there itself (`Foo` or the first of `Foo[8]`).
    is_global: HashMap<u32, String>,
    /// (struct, offset) -> the struct the pointer in that field points to.
    points_field: HashMap<(String, u32), String>,
    /// Offset -> the structs with a field there.
    by_offset: HashMap<u32, Vec<String>>,
    /// Struct -> share of its word slots (up to its last field) holding a known field.
    density: HashMap<String, f64>,
    /// Declared types (`declared_types.csv`, from the decompilation's prototypes): (function entry without the Thumb
    /// bit, argument register) -> the struct it points to.
    declared: HashMap<(u32, u8), String>,
    /// Function entry -> the struct its r0 result points to, as declared.
    declared_ret: HashMap<u32, String>,
    /// Overlay data (`overlay_globals.csv`): the overlays share addresses, so these are by (segment, address): its
    /// name, the struct a pointer stored there points to, the struct stored there itself.
    ov_globals: HashMap<(String, u32), String>,
    ov_points: HashMap<(String, u32), String>,
    ov_is: HashMap<(String, u32), String>,
    /// Global variables by (segment for overlay data, else none; address): their accessor name in the `globals`
    /// module (unique) and the access their type implies.
    global_vars: HashMap<(Option<String>, u32), (String, Option<ir::Access>)>,
    /// The online area's functions (`online_functions.csv`, by segment and address): outside the readable-source
    /// work, so never direct. `None` without the table (then the names decide, see [`area_of`]).
    online: Option<HashSet<(String, u32)>>,
}
static LAYOUT: std::sync::OnceLock<Layout> = std::sync::OnceLock::new();

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

/// Reads `fields.csv`, `field_uses.csv` and `globals.csv` from `dir` (any may be missing).
fn load_layout(dir: &Path) -> Layout {
    let mut l = Layout::default();
    let rows = |name: &str| -> Vec<Vec<String>> {
        std::fs::read_to_string(dir.join(name)).map(|t| csv_records(&t).into_iter().skip(1).collect()).unwrap_or_default()
    };
    // structs.csv: aliases (one struct under several research names), parents, global roots
    // (`*0x0217ACF8`) and pointer fields (`*(kart+0x514)`)
    let st_rows = rows("structs.csv");
    let mut canon: HashMap<String, String> = st_rows.iter().filter_map(|r| r.first()).map(|n| (n.clone(), n.clone())).collect();
    for r in &st_rows {
        let (Some(n), Some(aliases)) = (r.first(), r.get(1)) else { continue };
        for a in aliases.split(';').map(str::trim).filter(|a| !a.is_empty()) {
            canon.entry(a.to_string()).or_insert_with(|| n.clone());
        }
    }
    let canon = |s: &str| canon.get(s.trim()).cloned().unwrap_or_else(|| s.trim().to_string());
    let pointee = |ty: &str| -> Option<String> {
        let t = ty.trim().trim_matches('"').trim();
        let inner = t.strip_prefix("ptr<")?.strip_suffix('>')?.trim();
        Some(canon(inner))
    };
    let mut fields_at: Vec<(String, u32, String)> = Vec::new();
    for r in &st_rows {
        let Some(n) = r.first() else { continue };
        if let Some(p) = r.get(2).filter(|p| !p.trim().is_empty()) {
            l.parent.insert(n.clone(), canon(p));
        }
        if let Some(a) = r.get(3).and_then(|root| hex(root.trim().strip_prefix('*')?)) {
            l.points_global.insert(a, n.clone());
        }
        // `*(kart+0x514)`: the struct a field of another struct points to
        if let Some(rec) = r.get(5) {
            if let Some(inner) = rec.trim().strip_prefix("*(").and_then(|x| x.split(')').next()) {
                if let Some((base, off)) = inner.split_once('+') {
                    if let Some(off) = hex(off) {
                        fields_at.push((canon(base), off, n.clone()));
                    }
                }
            }
        }
    }
    let mut taken: HashSet<(String, String)> = HashSet::new();
    for r in rows("fields.csv") {
        if let (Some(st), Some(off), Some(n)) = (r.first(), r.get(1).and_then(|o| hex(o)), r.get(2)) {
            let st = canon(st);
            if l.fields.contains_key(&(st.clone(), off)) {
                continue; // an alias names the same field: the first name stays
            }
            // field names unique per struct, usable as Rust names
            let mut name = rust_ident(&snake_case(n));
            if !taken.insert((st.clone(), name.clone())) {
                name = format!("{name}_{off:x}");
                taken.insert((st.clone(), name.clone()));
            }
            let ty = r.get(3).cloned().unwrap_or_default();
            if let Some(p) = pointee(&ty) {
                l.points_field.insert((st.clone(), off), p);
            }
            l.fields.insert((st, off), (name, ty));
        }
    }
    for (base, off, st) in fields_at {
        l.points_field.entry((base, off)).or_insert(st);
    }
    // pointer seeds only to structs with known fields
    let known: HashSet<String> = l.fields.keys().map(|(st, _)| st.clone()).collect();
    l.points_global.retain(|_, st| known.contains(st));
    l.points_field.retain(|_, st| known.contains(st));
    for (st, off) in l.fields.keys() {
        l.by_offset.entry(*off).or_default().push(st.clone());
    }
    for v in l.by_offset.values_mut() {
        v.sort();
    }
    let mut slots: HashMap<String, (BTreeSet<u32>, u32)> = HashMap::new();
    for (st, off) in l.fields.keys() {
        let e = slots.entry(st.clone()).or_default();
        e.0.insert(off / 4);
        e.1 = e.1.max(off / 4 + 1);
    }
    l.density = slots.into_iter().map(|(st, (used, n))| (st, used.len() as f64 / n.max(1) as f64)).collect();
    let mut used: HashSet<String> = ["std", "core", "alloc", "recomp", "layout", "r", "iw", "m", "c"].iter().map(|s| s.to_string()).collect();
    let structs: BTreeSet<String> = l.fields.keys().map(|(st, _)| st.clone()).collect();
    for st in structs {
        let base = rust_ident(&snake_case(&st));
        let mut m = base.clone();
        let mut k = 2;
        while !used.insert(m.clone()) {
            m = format!("{base}_{k}");
            k += 1;
        }
        l.modules.insert(st, m);
    }
    for r in rows("field_uses.csv") {
        if let (Some(f), Some(st), Some(off)) = (r.first().and_then(|f| hex(f)), r.get(1), r.get(2).and_then(|o| hex(o))) {
            l.uses.entry(f & !1).or_default().push((canon(st), off));
        }
    }
    // declared types; an address two segments declare differently (overlays) is left out
    let mut conflict: HashSet<(u32, u8)> = HashSet::new();
    for r in rows("declared_types.csv") {
        let (Some(a), Some(reg), Some(st)) = (r.get(1).and_then(|a| hex(a)), r.get(2), r.get(3)) else { continue };
        let st = canon(st);
        if !known.contains(&st) { continue; }
        let key = match reg.trim() {
            "ret" => (a & !1, 15u8),
            x => match x.strip_prefix('r').and_then(|n| n.parse::<u8>().ok()) { Some(n) if n < 4 => (a & !1, n), _ => continue },
        };
        let slot = if key.1 == 15 { l.declared_ret.get(&key.0).cloned() } else { l.declared.get(&key).cloned() };
        match slot {
            Some(old) if old != st => { conflict.insert(key); }
            _ => if key.1 == 15 { l.declared_ret.insert(key.0, st); } else { l.declared.insert(key, st); },
        }
    }
    for k in conflict {
        if k.1 == 15 { l.declared_ret.remove(&k.0); } else { l.declared.remove(&k); }
    }
    for r in rows("globals.csv") {
        if let (Some(a), Some(n)) = (r.first().and_then(|a| hex(a)), r.get(1)) {
            if let Some(p) = r.get(2).and_then(|t| pointee(t)) {
                l.points_global.entry(a).or_insert(p);
            } else if let Some(t) = r.get(2) {
                // a struct instance: `Foo` or an array `Foo[8]` (its first element)
                let t = t.trim().trim_matches('"').trim();
                let base = canon(t.split('[').next().unwrap_or(""));
                if !base.is_empty() && known.contains(&base) {
                    l.is_global.insert(a, base);
                }
            }
            l.globals.insert(a, n.clone());
        }
    }
    for r in rows("overlay_globals.csv") {
        let (Some(seg), Some(a), Some(n)) = (r.first(), r.get(1).and_then(|a| hex(a)), r.get(2)) else { continue };
        let key = (seg.trim().to_string(), a);
        if let Some(p) = r.get(3).and_then(|t| pointee(t)).filter(|p| known.contains(p)) {
            l.ov_points.insert(key.clone(), p);
        } else if let Some(t) = r.get(3) {
            let base = canon(t.trim().trim_matches('"').split('[').next().unwrap_or(""));
            if known.contains(&base) {
                l.ov_is.insert(key.clone(), base);
            }
        }
        l.ov_globals.insert(key, n.clone());
    }
    let online: HashSet<(String, u32)> = rows("online_functions.csv").iter().filter_map(|r| Some((r.first()?.trim().to_string(), hex(r.get(1)?)? & !1))).collect();
    l.online = (!online.is_empty()).then_some(online);
    // accessor names: the variable's name in snake case; one taken by another variable gets the address
    let mut typed: BTreeMap<(Option<String>, u32), (String, String)> = BTreeMap::new();
    for r in rows("globals.csv") {
        if let (Some(a), Some(n)) = (r.first().and_then(|a| hex(a)), r.get(1)) {
            typed.insert((None, a), (n.clone(), r.get(2).cloned().unwrap_or_default()));
        }
    }
    for r in rows("overlay_globals.csv") {
        if let (Some(seg), Some(a), Some(n)) = (r.first(), r.get(1).and_then(|a| hex(a)), r.get(2)) {
            typed.insert((Some(seg.trim().to_string()), a), (n.clone(), r.get(3).cloned().unwrap_or_default()));
        }
    }
    let mut taken: HashMap<String, (u32, Option<ir::Access>)> = HashMap::new();
    for ((seg, a), (n, ty)) in typed {
        let primary = primary_access(&ty);
        let mut id = rust_ident(&snake_case(&n));
        if taken.get(&id).is_some_and(|&t| t != (a, primary)) {
            id = format!("{id}_{a:x}");
        }
        if taken.get(&id).is_some_and(|&t| t != (a, primary)) {
            continue;
        }
        taken.insert(id.clone(), (a, primary));
        l.global_vars.insert((seg, a), (id, primary));
    }
    l
}

/// The overlays whose data the code of `segment` addresses: its own, and overlay 0's for overlay 3, which runs beside
/// it (the decompilation's relocations: overlay 3 points into overlay 0, overlays 0 and 1 only into themselves and the
/// static image). The static image reaches several overlays at the same addresses, so none.
fn overlays_seen(segment: &str) -> &'static [&'static str] {
    match segment {
        "ov9_000" => &["ov9_000"],
        "ov9_001" => &["ov9_001"],
        "ov9_003" => &["ov9_003", "ov9_000"],
        _ => &[],
    }
}

/// A fact about the global at `a` as the code of `segment` sees it: the static image's, else an overlay's.
fn global_fact(segment: &str, a: u32, stat: impl Fn(&Layout) -> Option<&String>, ov: impl Fn(&Layout) -> &HashMap<(String, u32), String>) -> Option<String> {
    let l = LAYOUT.get()?;
    if let Some(v) = stat(l) {
        return Some(v.clone());
    }
    overlays_seen(segment).iter().find_map(|s| ov(l).get(&(s.to_string(), a)).cloned())
}

/// The field if the function at `entry` is known to access exactly one named field at `off`.
fn field_name(entry: u32, off: u32) -> Option<ir::FieldRef> {
    let l = LAYOUT.get()?;
    let mut hits = l.uses.get(&(entry & !1))?.iter().filter(|(_, o)| *o == off);
    let (st, o) = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    let (name, ty) = l.fields.get(&(st.clone(), *o))?;
    Some(ir::FieldRef { strukt: st.clone(), module: l.modules.get(st)?.clone(), name: name.clone(), off: *o, primary: primary_access(ty), fx: is_fx32(ty) })
}

/// Fields without a scalar type take the access the code uses most as their plain accessor
/// (`kart::bounce(m, p)` instead of `kart::bounce_u32(m, p)`): the raised text and the recorded
/// uses are renamed to match.
fn untyped_field_widths(funcs: &mut [Lifted]) {
    let mut count: HashMap<(String, u32), BTreeMap<ir::Access, usize>> = HashMap::new();
    for f in funcs.iter() {
        for (r, a) in &f.fields {
            if r.primary.is_none() && !a.is_store() {
                *count.entry((r.strukt.clone(), r.off)).or_default().entry(*a).or_default() += 1;
            }
        }
    }
    // most used load; ties go to the first kind
    let pick: HashMap<(String, u32), ir::Access> = count.into_iter().map(|(k, m)| {
        let best = m.iter().max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0))).map(|(a, _)| *a).unwrap();
        (k, best)
    }).collect();
    for f in funcs.iter_mut() {
        if f.fields.is_empty() {
            continue;
        }
        let mut renames: BTreeMap<String, String> = BTreeMap::new();
        for (r, a) in f.fields.iter_mut() {
            if r.primary.is_some() {
                continue;
            }
            if let Some(&p) = pick.get(&(r.strukt.clone(), r.off)) {
                let old_acc = r.accessor(*a);
                let old = format!("{}::{}(", r.module, old_acc);
                r.primary = Some(p);
                renames.insert(old, format!("{}::{}(", r.module, r.accessor(*a)));
                // the typed-pointer method form (`kart.old\u{1}kart\u{2}(m`) carries its struct's module as a tag
                renames.insert(format!(".{old_acc}\u{1}{}\u{2}(", r.module), format!(".{}\u{1}{}\u{2}(", r.accessor(*a), r.module));
            }
        }
        // longest first, so `x_u32(` is not hit by a shorter name's pattern
        let mut v: Vec<_> = renames.into_iter().filter(|(a, b)| a != b).collect();
        v.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
        // method patterns start with `.` (after the pointer variable): the struct tag makes them exact
        let rep = |t: &str, a: &str, b: &str| if a.starts_with('.') { t.replace(a, b) } else { replace_word(t, a, b) };
        if let Ok(t) = &mut f.t1 {
            for (a, b) in &v {
                *t = rep(t, a, b);
            }
        }
        if let Some(t) = &mut f.direct {
            for (a, b) in &v {
                *t = rep(t, a, b);
            }
        }
    }
    // drop the struct tags of the method form
    for f in funcs.iter_mut() {
        if let Some(t) = &mut f.direct {
            if t.contains('\u{1}') {
                let mut out = String::with_capacity(t.len());
                let mut skip = false;
                for ch in t.chars() {
                    match ch {
                        '\u{1}' => skip = true,
                        '\u{2}' => skip = false,
                        _ if !skip => out.push(ch),
                        _ => {}
                    }
                }
                *t = out;
            }
        }
    }
}

/// `text` with `from` replaced where it starts a word (not preceded by an identifier character).
fn replace_word(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let prev = if i > 0 { rest[..i].chars().last() } else { out.chars().last() };
        out.push_str(&rest[..i]);
        if prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

/// The structs the function at `entry` is known to use a field of at `off`.
fn structs_at(entry: u32, off: u32) -> Vec<String> {
    let Some(l) = LAYOUT.get() else { return Vec::new() };
    let mut v: Vec<String> = l.uses.get(&(entry & !1)).into_iter().flatten().filter(|(_, o)| *o == off).map(|(st, _)| st.clone()).collect();
    v.sort();
    v.dedup();
    v
}

/// Struct `st`'s field at `off` (or the field of the struct it extends).
fn field_in(st: &str, off: u32) -> Option<ir::FieldRef> {
    let l = LAYOUT.get()?;
    let mut st = st.to_string();
    for _ in 0..8 {
        if let Some((name, ty)) = l.fields.get(&(st.clone(), off)) {
            return Some(ir::FieldRef { strukt: st.clone(), module: l.modules.get(&st)?.clone(), name: name.clone(), off, primary: primary_access(ty), fx: is_fx32(ty) });
        }
        st = l.parent.get(&st)?.clone();
    }
    None
}

/// Whether a field type is the 4-byte fixed point `fx32`.
fn is_fx32(ty: &str) -> bool {
    ty.trim().trim_matches('"').trim().eq_ignore_ascii_case("fx32")
}

/// The access a field type implies: scalars of 1, 2 or 4 bytes (`fx12`/`fx32` are 4-byte fixed
/// point, `fx16` 2-byte); none for vectors, arrays and unknown types.
fn primary_access(ty: &str) -> Option<ir::Access> {
    use ir::Access::*;
    let t = ty.trim().trim_matches('"').trim().to_ascii_lowercase();
    match t.as_str() {
        "u8" | "bool" => Some(U8),
        "s8" | "i8" => Some(I8),
        "u16" => Some(U16),
        "s16" | "i16" | "fx16" => Some(I16),
        "u32" | "s32" | "i32" | "fx12" | "fx32" | "fnptr" => Some(U32),
        _ if t.starts_with("ptr") => Some(U32),
        _ => None,
    }
}

/// `CamelCase` / `mixed_Case` -> `snake_case`.
fn snake_case(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for ch in s.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower = false;
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else {
            if !out.ends_with('_') {
                out.push('_');
            }
            prev_lower = false;
        }
    }
    out.trim_matches('_').to_string()
}

/// `s` as a usable Rust identifier: never empty, never starting with a digit, never a keyword.
fn rust_ident(s: &str) -> String {
    const KW: &[&str] = &["as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen", "union"];
    let s = if s.is_empty() { "field".to_string() } else { s.to_string() };
    let s = if s.starts_with(|c: char| c.is_ascii_digit()) { format!("f_{s}") } else { s };
    if KW.contains(&s.as_str()) { format!("{s}_") } else { s }
}

/// Zero-cost typed views of the layout: `Ptr<Kart>` is a `u32` address that knows its struct (its field
/// methods are the same memory accesses as the free accessors), `Fx32` a fixed-point value.
const TYPED_VIEWS: &str = r#"
/// A pointer to a `T` in simulated memory: the address as a `u32`, and nothing else.
#[repr(transparent)]
pub struct Ptr<T>(pub u32, core::marker::PhantomData<fn() -> T>);
impl<T> Clone for Ptr<T> { #[inline(always)] fn clone(&self) -> Self { *self } }
impl<T> Copy for Ptr<T> {}
impl<T> PartialEq for Ptr<T> { #[inline(always)] fn eq(&self, o: &Self) -> bool { self.0 == o.0 } }
impl<T> core::fmt::Debug for Ptr<T> { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { write!(f, "Ptr({:#X})", self.0) } }
impl<T> Ptr<T> {
    #[inline(always)] pub const fn new(addr: u32) -> Self { Ptr(addr, core::marker::PhantomData) }
}

/// A 20.12 fixed-point number (`fx32`): the raw 32-bit value, read as signed.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Fx32(pub i32);
impl Fx32 {
    pub const ONE: Fx32 = Fx32(0x1000);
    #[inline(always)] pub const fn from_bits(b: u32) -> Self { Fx32(b as i32) }
    #[inline(always)] pub const fn bits(self) -> u32 { self.0 as u32 }
}
"#;

/// The `layout` crate: every research struct as a module with its field offsets (`pub const`) and
/// the accessors the raised code calls, each the exact helper call it replaces.
fn layout_crate(used: &BTreeSet<(ir::FieldRef, ir::Access)>) -> String {
    let mut s = String::from(
        "//! Struct layouts from our research: field offsets, and the accessors the raised code uses\n\
         //! (`kart::racer_index(m, p)` reads the field of the struct at `p`). Each accessor is exactly\n\
         //! the memory access it names. Generated; the names come from the dictionary.\n\
         #![allow(non_snake_case, dead_code, clippy::all)]\n",
    );
    s.push_str(TYPED_VIEWS);
    let Some(l) = LAYOUT.get() else { return s };
    let mut by_struct: BTreeMap<&str, Vec<(u32, &str, &str)>> = BTreeMap::new();
    for ((st, off), (n, ty)) in &l.fields {
        by_struct.entry(st).or_default().push((*off, n, ty));
    }
    let seen_structs: BTreeSet<&str> = by_struct.keys().copied().collect();
    for (st, mut fields) in by_struct {
        fields.sort();
        let module = &l.modules[st];
        let _ = writeln!(s, "\n/// `{st}`.\npub mod {module} {{\n    #[allow(unused_imports)] use recomp::rt as R;\n    #[allow(unused_imports)] use recomp::rt::Mem;\n    /// Marker type of `Ptr<{st}>`.\n    pub struct T;");
        for (off, n, ty) in &fields {
            let ty = if ty.is_empty() { String::new() } else { format!(": `{}`", ty.replace(['\n', '\r', '`'], " ")) };
            let _ = writeln!(s, "    /// `{n}`{ty}\n    pub const {}: u32 = {off:#X};", n.to_ascii_uppercase());
        }
        for (f, a) in used.iter().filter(|(f, _)| f.strukt == st) {
            let off = f.off;
            let at = if off == 0 { "p".to_string() } else { format!("p.wrapping_add({off:#X})") };
            if a.is_store() {
                let _ = writeln!(s, "    #[inline(always)] pub fn {}<M: Mem + ?Sized>(m: &mut M, p: u32, v: u32) {{ R::{}(m, {at}, v) }}", f.accessor(*a), a.helper());
            } else {
                let _ = writeln!(s, "    #[inline(always)] pub fn {}<M: Mem + ?Sized>(m: &mut M, p: u32) -> u32 {{ R::{}(m, {at}) }}", f.accessor(*a), a.helper());
            }
        }
        // the same accesses as methods of `Ptr<..>`: `kart.bounce_height(m)`
        let mut methods = String::new();
        for (f, a) in used.iter().filter(|(f, _)| f.strukt == st) {
            let n = f.accessor(*a);
            if n == "new" { continue }
            if a.is_store() {
                let _ = writeln!(methods, "        #[inline(always)] pub fn {n}<M: Mem + ?Sized>(self, m: &mut M, v: u32) {{ {n}(m, self.0, v) }}");
            } else {
                let _ = writeln!(methods, "        #[inline(always)] pub fn {n}<M: Mem + ?Sized>(self, m: &mut M) -> u32 {{ {n}(m, self.0) }}");
            }
        }
        if !methods.is_empty() {
            let _ = write!(s, "    impl super::Ptr<T> {{\n{methods}    }}\n");
        }
        s.push_str("}\n");
    }
    // global variables: their addresses, and the reads and writes the raised code uses (`globals::g_race(m)`)
    let globals: Vec<&(ir::FieldRef, ir::Access)> = used.iter().filter(|(f, _)| f.strukt == ir::GLOBALS).collect();
    s.push_str("\n/// The game's global variables (names from the dictionary): each accessor reads or writes the variable at its\n/// fixed address.\npub mod globals {\n    #[allow(unused_imports)] use recomp::rt as R;\n    #[allow(unused_imports)] use recomp::rt::Mem;\n");
    let mut consts = BTreeSet::new();
    for (f, _) in &globals {
        if consts.insert((f.name.clone(), f.off)) {
            let _ = writeln!(s, "    pub const {}: u32 = {:#X};", f.name.to_ascii_uppercase(), f.off);
        }
    }
    for (f, a) in &globals {
        let at = f.name.to_ascii_uppercase();
        if a.is_store() {
            let _ = writeln!(s, "    #[inline(always)] pub fn {}<M: Mem + ?Sized>(m: &mut M, v: u32) {{ R::{}(m, {at}, v) }}", f.accessor(*a), a.helper());
        } else {
            let _ = writeln!(s, "    #[inline(always)] pub fn {}<M: Mem + ?Sized>(m: &mut M) -> u32 {{ R::{}(m, {at}) }}", f.accessor(*a), a.helper());
        }
    }
    s.push_str("}\n");
    // root aliases of the marker types: `Ptr<Kart>` for `Ptr<kart::T>`
    for st in &seen_structs {
        if let Some(a) = raise_emit::marker_alias(st) {
            let _ = writeln!(s, "pub use {}::T as {a};", l.modules[*st]);
        }
    }
    s
}

/// Rounds of whole-program type propagation (each passes argument types one call level further).
const TYPE_ROUNDS: usize = 5;

/// Argument types from the callers: (function entry without the Thumb bit, register) -> struct.
static ARG_HINTS: std::sync::RwLock<Option<HashMap<(u32, u8), String>>> = std::sync::RwLock::new(None);

fn arg_hint(entry: u32, r: u8) -> Option<String> {
    ARG_HINTS.read().unwrap().as_ref()?.get(&(entry & !1, r)).cloned()
}

/// Return types: function entry without the Thumb bit -> the struct its r0 result points to.
static RET_HINTS: std::sync::RwLock<Option<HashMap<u32, String>>> = std::sync::RwLock::new(None);

fn ret_hint(entry: u32) -> Option<String> {
    RET_HINTS.read().unwrap().as_ref()?.get(&(entry & !1)).cloned()
}

/// What untyped pointer fields point to, as the code agrees (see the type rounds): (struct, offset) -> struct.
static FIELD_HINTS: std::sync::RwLock<Option<HashMap<(String, u32), String>>> = std::sync::RwLock::new(None);

fn field_hint(st: &str, off: u32) -> Option<String> {
    FIELD_HINTS.read().unwrap().as_ref()?.get(&(st.to_string(), off)).cloned()
}

/// The agreed argument types (see the type rounds), for the callers: what they pass.
static PARAM_HINTS: std::sync::RwLock<Option<HashMap<(u32, u8), String>>> = std::sync::RwLock::new(None);

fn param_hint(entry: u32, r: u8) -> Option<String> {
    PARAM_HINTS.read().unwrap().as_ref()?.get(&(entry & !1, r)).cloned()
}

/// Runs `k` with the comment and type sources for the raised version of the ARM9 function at `entry`.
fn with_notes9<T>(segment: &str, entry: u32, k: impl FnOnce(&raise_emit::Notes) -> T) -> T {
    k(&raise_emit::Notes {
        call: &|t| call_name(segment, t),
        field: &|off| field_name(entry, off),
        fields_of: &|off| structs_at(entry, off),
        field_in: &field_in,
        module_of: &|st| LAYOUT.get()?.modules.get(st).cloned(),
        arg_hint: &|r| arg_hint(entry, r),
        declared: &|r| {
            let st = LAYOUT.get()?.declared.get(&(entry & !1, r))?;
            (param_hint(entry, r).as_deref() == Some(st.as_str())).then(|| st.clone())
        },
        param_of: &param_hint,
        ret_of: &ret_hint,
        global_points: &|a| global_fact(segment, a, |l| l.points_global.get(&a), |l| &l.ov_points),
        field_points: &|st, off| LAYOUT.get()?.points_field.get(&(st.to_string(), off)).cloned().or_else(|| field_hint(st, off)),
        structs_with: &|off| LAYOUT.get().and_then(|l| l.by_offset.get(&off).cloned()).unwrap_or_default(),
        density: &|st| LAYOUT.get().and_then(|l| l.density.get(st).copied()).unwrap_or(1.0),
        global: &|a| global_fact(segment, a, |l| l.globals.get(&a), |l| &l.ov_globals),
        global_is: &|a| global_fact(segment, a, |l| l.is_global.get(&a), |l| &l.ov_is),
        global_var: &|a| {
            let l = LAYOUT.get()?;
            l.global_vars.get(&(None, a)).or_else(|| overlays_seen(segment).iter().find_map(|s| l.global_vars.get(&(Some(s.to_string()), a)))).cloned()
        },
    })
}

/// Layout facts from struct inference (`MKDS_TYPE_DUMP=<file>`), gathered over the final pass.
static TYPE_DUMP: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Block 5.5: entries a direct call must not bypass the dispatcher for (they stay `m.call`): natives
/// (installed by the dispatcher), the OS hooks at dispatch (IRQ safe entries, the tick pin's
/// `OS_GetTick`), and the thread-context code, which must see the true registers in `c.r` (AMCE revision
/// 0: `OS_Rescheduler` 0x0200DE50, `OS_SaveContext` 0x0200E6EC, `OS_LoadContext` 0x0200E738).
fn direct_excluded() -> HashSet<u32> {
    // Adding a trial must not change the default native call graph (and safe-point timing).
    // Opt in at generation as well as execution; exact generation has no direct variants.
    direct_excluded_with(
        matches!(std::env::var("MKDS_NATIVES").as_deref(), Ok("math" | "all")),
        recomp::native::gameplay::enabled(),
    )
}

/// The native functions active in this generation (Rust code in place of the guest function).
fn direct_natives() -> HashSet<u32> {
    let math_on = matches!(std::env::var("MKDS_NATIVES").as_deref(), Ok("math" | "all"));
    let mut x: HashSet<u32> = recomp::native::NATIVE.iter()
        .filter(|n| math_on || !recomp::native::math::is_new_entry(n.entry))
        .chain(recomp::native::fs::NATIVES).map(|n| n.entry & !1).collect();
    if recomp::native::gameplay::enabled() { x.extend(recomp::native::gameplay::NATIVES.iter().map(|n| n.entry & !1)); }
    x
}

/// [`direct_excluded`] with explicit trial selection for comparison against the default call graph.
fn direct_excluded_with(math_on: bool, gameplay_on: bool) -> HashSet<u32> {
    let mut x: HashSet<u32> = recomp::native::NATIVE.iter()
        .filter(|n| math_on || !recomp::native::math::is_new_entry(n.entry))
        .chain(recomp::native::fs::NATIVES).map(|n| n.entry & !1).collect();
    if gameplay_on { x.extend(recomp::native::gameplay::NATIVES.iter().map(|n| n.entry & !1)); }
    x.extend(recomp::os_hle::SAFE_ENTRIES.iter().map(|e| e.0 & !1));
    x.extend(recomp::native::EVENT_ENTRIES.iter().map(|e| e & !1));
    x.extend([recomp::os_hle::OS_GET_TICK, 0x0200_DE50, 0x0200_E6EC, 0x0200_E738]);
    if raise_emit::poll_direct_enabled() { x.insert(0x01FF_8058); }
    // the overlay-load hooks run at dispatch (the session re-checks overlay residency after them): with full
    // boundary calls their callers become direct, and a direct call would pass them by
    if raise_emit::full_boundary_enabled() { x.extend([recomp::os_hle::FS_AFTER_LOAD_OVERLAY, recomp::os_hle::FS_OVERLAY_CODE_READY]); }
    x
}

/// Context transfers can leave by a different return, even if a wrapper saves
/// every callee-saved register. Preservation alone must never certify that wrapper.
/// Unknown indirect transfers are conservative context roots too.
fn poll_context_paths(jobs: &[(String, &lift::Func, String, Option<String>)], facts: &[Option<raise_emit::Facts>]) -> HashSet<(String, u32)> {
    let roots = [0x01FF8058, 0x0200DE50, 0x0200E6EC, 0x0200E738];
    let mut rows: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, (_, f, _, _)) in jobs.iter().enumerate() { rows.entry(f.entry).or_default().push(i); }
    let mut bad: HashSet<_> = jobs.iter().enumerate().filter(|(i, (_, f, _, _))| {
        roots.contains(&(f.entry & !1)) || facts[*i].as_ref().is_none_or(|x| x.escape.is_some())
    }).map(|(_, (s, f, _, _))| (s.clone(), f.entry)).collect();
    loop {
        let mut next = bad.clone();
        for (j, (seg, f, _, _)) in jobs.iter().enumerate() {
            // Use raised targets: constant veneers may turn an indirect guest
            // jump into a known call, including a context-transfer entry.
            for &target in facts[j].iter().flat_map(|x| &x.calls) {
                let callee = rows.get(&target).and_then(|r| r.iter().copied().find(|&i| jobs[i].0 == *seg)
                    .or_else(|| r.iter().copied().find(|&i| !jobs[i].0.starts_with("ov9_"))));
                if callee.is_none_or(|i| bad.contains(&(jobs[i].0.clone(), jobs[i].1.entry))) {
                    next.insert((seg.clone(), f.entry));
                }
            }
        }
        if next == bad { break; }
        bad = next;
    }
    if std::env::var_os("MKDS_CONTEXT_REPORT").is_some() {
        // diagnostics: what seeds the set, and how large it is from the context code alone
        let mut seeds: BTreeMap<&str, usize> = BTreeMap::new();
        for (i, (_, f, _, _)) in jobs.iter().enumerate() {
            let why = if roots.contains(&(f.entry & !1)) { "context root" } else { match &facts[i] { None => "not raised", Some(x) => x.escape.unwrap_or("") } };
            if !why.is_empty() { *seeds.entry(why).or_default() += 1; }
        }
        let mut core: HashSet<(String, u32)> = jobs.iter().filter(|(_, f, _, _)| roots.contains(&(f.entry & !1))).map(|(s, f, _, _)| (s.clone(), f.entry)).collect();
        loop {
            let mut next = core.clone();
            for (j, (seg, f, _, _)) in jobs.iter().enumerate() {
                for &target in facts[j].iter().flat_map(|x| &x.calls) {
                    let callee = rows.get(&target).and_then(|r| r.iter().copied().find(|&i| jobs[i].0 == *seg)
                        .or_else(|| r.iter().copied().find(|&i| !jobs[i].0.starts_with("ov9_"))));
                    if callee.is_some_and(|i| core.contains(&(jobs[i].0.clone(), jobs[i].1.entry))) {
                        next.insert((seg.clone(), f.entry));
                    }
                }
            }
            if next == core { break; }
            core = next;
        }
        eprintln!("mkds_gen: context report: {} functions on context paths; seeds {seeds:?}; reaching a context root by known calls: {}", bad.len(), core.len());
    }
    bad
}

/// A direct variant needs the bus when its body uses it or it can reach a direct
/// callee that needs it. Starting at the uses also handles mutually recursive variants.
fn propagate_bus_requirements(
    signatures: &mut BTreeMap<usize, raise_emit::DirectSig>,
    sites: impl IntoIterator<Item = (usize, bool, Vec<u32>)>,
    direct_target: impl Fn(usize, u32) -> Option<usize>,
) {
    let mut callers = HashMap::<usize, Vec<usize>>::new();
    let mut pending = Vec::new();
    for (caller, uses_bus, targets) in sites {
        if uses_bus { pending.push(caller); }
        for callee in targets.into_iter().filter_map(|target| direct_target(caller, target)) {
            callers.entry(callee).or_default().push(caller);
        }
    }
    while let Some(i) = pending.pop() {
        let signature = signatures.get_mut(&i).expect("direct bus requirement for a direct variant");
        if signature.bus { continue; }
        signature.bus = true;
        pending.extend(callers.get(&i).into_iter().flatten().copied());
    }
}

/// `f(0..n)` on every core, results in index order. Each worker starts with a copy of the calling thread's
/// emitter tables ([`raise_emit::emit_state`]) and emissions only read shared state, so the output is the same
/// as a loop on one thread. `MKDS_GEN_THREADS=N` caps the workers (1 = the plain loop).
fn par_map<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let cores = std::thread::available_parallelism().map_or(1, |p| p.get());
    let cap = std::env::var("MKDS_GEN_THREADS").ok().and_then(|v| v.parse::<usize>().ok()).filter(|&v| v > 0);
    let workers = cap.unwrap_or(cores).min(n);
    if workers <= 1 {
        return (0..n).map(f).collect();
    }
    let state = raise_emit::emit_state();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(64 << 20)
                    .spawn_scoped(s, || {
                        raise_emit::set_emit_state(&state);
                        let mut done = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= n {
                                break done;
                            }
                            done.push((i, f(i)));
                        }
                    })
                    .expect("spawn a generator worker")
            })
            .collect();
        for h in handles {
            for (i, v) in h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)) {
                out[i] = Some(v);
            }
        }
    });
    out.into_iter().map(|v| v.expect("every index ran")).collect()
}

/// An ARM9 function: its translation and, when the exact passes are on, its raised version.
fn lifted9(segment: String, f: &lift::Func, id: String, img: &lift::Image) -> Lifted {
    let code = lift::emit_full(f, &id, Some(img), None, raise());
    let t1 = if !raise() {
        Err("exact generation (MKDS_EXACT)")
    } else if std::env::var_os("MKDS_NO_T1").is_some() {
        Err("T1 off (MKDS_NO_T1)")
    } else {
        let _ = raise_emit::take_dump();
        with_notes9(&segment, f.entry, |n| raise_emit::emit_t1_annotated(f, &id, Some(img), n))
    };
    let fields = if t1.is_ok() { ir::take_field_uses() } else { Vec::new() };
    let direct = raise_emit::take_direct();
    let _ = raise_emit::take_facts();
    let t1_name = format!("f_{id}_t1");
    Lifted { arm7: false, segment, entry: f.entry, code, t1, t1_name, id, fields, direct }
}

fn run() -> Result<ExitCode, String> {
    let args = parse_args()?;
    let info = mkds_builder::rom::inspect_rom(&args.rom).map_err(|e| e.0)?;
    let rom = std::fs::read(&args.rom).map_err(|e| format!("cannot read ROM: {e}"))?;
    let metadata_bytes = std::fs::read(&args.metadata)
        .map_err(|e| format!("cannot read metadata {}: {e}", args.metadata.display()))?;
    let csv = String::from_utf8(metadata_bytes.clone()).map_err(|_| "metadata is not UTF-8")?;
    if csv.trim_start_matches('\u{feff}').starts_with("name,") {
        return Err("private legacy inventory is not accepted; supply address-only metadata (segment,entry,size,mode)".into());
    }
    let entries = build_support::boundaries(&csv).map_err(|e| format!("invalid metadata: {e}"))?;
    if args.recomp.join("Cargo.toml").is_file() {
    } else {
        return Err(format!("--recomp {} is not the recomp crate", args.recomp.display()));
    }
    let recomp_path = args.recomp.canonicalize().map_err(|e| e.to_string())?;

    // exact segment identities: ARM9 main, autoload sections, ov9_NNN overlays
    let mut images: HashMap<String, (u32, Vec<u8>)> = HashMap::new();
    for s in mkds_builder::extract::arm9_sections(&rom).map_err(|e| e.0)? {
        images.insert(s.name, (s.ram_address, s.data));
    }
    for o in mkds_builder::extract::arm9_overlays(&rom).map_err(|e| e.0)? {
        images.insert(format!("ov9_{:03}", o.id), (o.ram_address, o.data));
    }

    // lift every entry; each gets exactly one row
    let mut rows = Vec::new();
    // dictionary names for call comments in raised code (the comment lines come later)
    {
        let mut merged = HashMap::new();
        for p in &args.names {
            let text = std::fs::read_to_string(p).map_err(|e| format!("cannot read names table {}: {e}", p.display()))?;
            merge_names(&text, &mut merged)?;
        }
        let _ = CALL_NAMES.set(merged.into_iter().filter(|(_, e)| !e.name.is_empty()).map(|(k, e)| (k, e.name)).collect());
        // layout tables live next to the name tables (the dictionary folder)
        if let Some(dir) = args.names.first().and_then(|p| p.parent()) {
            let _ = LAYOUT.set(load_layout(dir));
        }
    }
    let mut funcs = Vec::new();
    let mut spans: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    let mut pending: Vec<Pending> = Vec::new();
    for b in &entries {
        let mut row = Row {
            status: "rejected",
            segment: b.segment.clone(),
            entry: b.entry,
            thumb: b.thumb,
            size: b.size,
            insts: 0,
            blocks: 0,
            undecoded: Vec::new(),
            reason: String::new(),
        };
        let Some((base, data)) = images.get(&b.segment) else {
            row.status = "segment_absent";
            row.reason = "segment not present in this ROM".into();
            rows.push(row);
            continue;
        };
        if b.entry.checked_sub(*base).and_then(|o| (o as usize).checked_add(b.size as usize)).is_none_or(|end| end > data.len()) {
            row.reason = "boundary outside the selected segment image".into();
            rows.push(row);
            continue;
        }
        let img = lift::Image::new(*base, data);
        let entry = b.entry | b.thumb as u32;
        match lift::discover(&img, entry, Some((b.entry, b.entry + b.size)), MAX_FUNCTION_INSTRUCTIONS) {
            Ok(func) => {
                spans.entry(b.segment.clone()).or_default().push((b.entry, b.entry + b.size));
                row.status = if func.undecoded.is_empty() { "lifted" } else { "lifted_with_fallback" };
                pending.push(Pending { row: rows.len(), segment: b.segment.clone(), lo: b.entry, hi: b.entry + b.size, func, extra: BTreeSet::new() });
            }
            Err(e) => row.reason = e,
        }
        rows.push(row);
    }
    assert_eq!(rows.len(), entries.len(), "every metadata entry must be accounted for");

    // ARM9 code the metadata misses. (1) Cross-function entries: a call, tail call, code pointer or
    // computed-jump target landing inside another listed function at a pc that is not one of its
    // block starts becomes an extra block start there (metadata boundaries can split one routine;
    // without this the dispatcher meets an unknown pc and interprets). (2) Gaps: code in the main
    // image / autoload sections outside every listed function, found by whole-program discovery from
    // the references into gaps plus every data word pointing into a gap. Repeated to a fixpoint.
    let fixed_names: Vec<String> = images.keys().filter(|k| !k.starts_with("ov9_")).cloned().collect();
    let img9 = lift::Image { segs: fixed_names.iter().map(|k| (images[k].0, images[k].1.as_slice())).collect() };
    let fixed_seg = |a: u32| fixed_names.iter().find(|k| { let (b, d) = &images[*k]; (a & !1) >= *b && ((a & !1) - b) < d.len() as u32 }).cloned();
    let mut by_seg: HashMap<String, Vec<(u32, u32, usize)>> = HashMap::new();
    for (i, p) in pending.iter().enumerate() {
        by_seg.entry(p.segment.clone()).or_default().push((p.lo, p.hi, i));
    }
    for v in by_seg.values_mut() {
        v.sort();
    }
    let listed = |seg: &str, a: u32| -> Option<usize> {
        let v = by_seg.get(seg)?;
        let a = a & !1;
        let i = v.partition_point(|r| r.0 <= a);
        (i > 0 && a < v[i - 1].1).then(|| v[i - 1].2)
    };
    let in_gap = |a: u32| fixed_seg(a).is_some_and(|s| listed(&s, a).is_none());
    // a section the original game does not have (see `extract::arm9_sections`)
    let added_section = |a: u32| fixed_seg(a).is_some_and(|s| s != "arm9_main" && s != "arm9_autoload1_itcm" && s != "arm9_autoload2_dtcm");
    // overlays: the same discovery inside each overlay's own image (its gaps hold code only while
    // it is resident, so its discovered functions belong to it and dispatch only with it)
    let mut ov_names: Vec<String> = images.keys().filter(|k| k.starts_with("ov9_")).cloned().collect();
    ov_names.sort();
    let in_ov_gap = |ov: &str, a: u32| {
        let (b, d) = &images[ov];
        let x = a & !1;
        x >= *b && x - b < d.len() as u32 && listed(ov, a).is_none()
    };
    let ov_data_ptrs: HashMap<String, Vec<u32>> = ov_names
        .iter()
        .map(|ov| {
            let w: Vec<u32> = images[ov].1.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .filter(|&w| (if w & 1 != 0 { true } else { w & 3 == 0 }) && in_ov_gap(ov, w))
                .collect();
            (ov.clone(), w)
        })
        .collect();
    let mut ov_gap_funcs: BTreeMap<String, BTreeMap<u32, lift::Func>> = BTreeMap::new();
    let data_ptrs: Vec<u32> = fixed_names
        .iter()
        .flat_map(|k| images[k].1.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())))
        .filter(|&w| (if w & 1 != 0 { true } else { w & 3 == 0 }) && in_gap(w))
        .collect();
    let mut gap_funcs: BTreeMap<u32, lift::Func> = BTreeMap::new();
    for round in 0..8 {
        // (gap seeds, strong gap pointer candidates, weak ones)
        let mut gaps: (BTreeSet<u32>, BTreeSet<u32>, BTreeSet<u32>) = Default::default();
        let mut changed: BTreeSet<usize> = BTreeSet::new();
        let mut ov_gaps: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        // `trusted`: the referrer is listed code (its non-pointer references are real); code found by
        // discovery may be data that lifted cleanly, so its references only count at known instructions
        let note = |p_seg: Option<&str>, trusted: bool, fall: bool, refs: Vec<(u32, bool)>, pending: &mut Vec<Pending>, changed: &mut BTreeSet<usize>, gaps: &mut (BTreeSet<u32>, BTreeSet<u32>, BTreeSet<u32>), ov_gaps: &mut BTreeMap<String, BTreeSet<u32>>| {
            for (t, ptr) in refs {
                if let Some(ov) = p_seg.filter(|s| s.starts_with("ov9_")) {
                    if in_ov_gap(ov, t) {
                        ov_gaps.entry(ov.to_string()).or_default().insert(t);
                        continue;
                    }
                }
                // an overlay refers to its own overlay or to the fixed image; fixed code only to fixed code
                let hit = p_seg.filter(|s| s.starts_with("ov9_")).and_then(|s| listed(s, t)).or_else(|| fixed_seg(t).and_then(|s| listed(&s, t)));
                match hit {
                    Some(j) => {
                        let q = &mut pending[j];
                        let known = q.func.blocks.contains(&t) || q.extra.contains(&t) || t == q.func.entry;
                        // a pointer must hit a decoded instruction boundary (else it may be data)
                        // a trusted pointer to code the function's own discovery never reached is kept
                        // if that code lifts cleanly on its own (else it is data inside the range)
                        let clean = |q: &Pending| {
                            let (base, data) = &images[&q.segment];
                            let (lo, hi) = (q.lo, q.hi);
                            lift::discover(&lift::Image::new(*base, data), t, Some((lo, hi)), MAX_FUNCTION_INSTRUCTIONS)
                                .is_ok_and(|f| !f.insts.is_empty() && f.undecoded.is_empty())
                        };
                        // an entry the function's discovery did not reach must lift cleanly on its own,
                        // whoever refers to it (a mis-bounded table can point into an instruction)
                        let ok = q.func.insts.contains_key(&t) || (trusted && clean(q));
                        let _ = ptr;
                        if !known && ok && q.func.entry & 1 == t & 1 {
                            q.extra.insert(t);
                            changed.insert(j);
                        }
                    }
                    None if in_gap(t) => {
                        // every gap candidate must lift with no undecodable site: literals often point at
                        // read-only data in gaps, fall-throughs can be literal pools, and a few listed
                        // "functions" are data themselves (e.g. in the crt0 header area)
                        let _ = fall;
                        // but what listed code calls in a section a ROM hack added is code, even where a part of it
                        // does not decode (`bkpt`, or data after a call that never returns)
                        if trusted && !ptr && added_section(t) {
                            gaps.0.insert(t);
                        }
                        gaps.2.insert(t);
                    }
                    None => {}
                }
            }
        };
        for i in 0..pending.len() {
            let (seg, refs, falls) = {
                let p = &pending[i];
                let (base, data) = &images[&p.segment];
                (p.segment.clone(), lift::references(&p.func, &lift::Image::new(*base, data)), lift::fall_exits(&p.func))
            };
            note(Some(&seg), true, false, refs, &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
            note(Some(&seg), true, true, falls.into_iter().map(|t| (t, true)).collect(), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
        }
        // where a function (and its literal pool) ends, the next function usually starts: try each
        // gap start as a pointer candidate in the mode of the code before it
        let after = |f: &lift::Func, hi: u32| -> u32 {
            let end = f.insts.iter().last().map(|(&a, d)| (a & !1) + d.size).unwrap_or(hi).max(hi);
            let lits: BTreeSet<u32> = lift::literal_addresses(f).into_iter().collect();
            let mut q = (end + 3) & !3;
            while lits.contains(&q) {
                q += 4;
            }
            q | (f.entry & 1)
        };
        for p in pending.iter() {
            let q = after(&p.func, p.hi);
            if p.segment.starts_with("ov9_") {
                if in_ov_gap(&p.segment, q) {
                    ov_gaps.entry(p.segment.clone()).or_default().insert(q);
                }
            } else if in_gap(q) {
                gaps.2.insert(q);
            }
        }
        for (ov, fs) in &ov_gap_funcs {
            for f in fs.values() {
                let q = after(f, 0);
                if in_ov_gap(ov, q) {
                    ov_gaps.entry(ov.clone()).or_default().insert(q);
                }
            }
        }
        for f in gap_funcs.values() {
            let q = after(f, 0);
            if in_gap(q) {
                gaps.2.insert(q);
            }
        }
        let gap_count = gap_funcs.len();
        let weak: Vec<u32> = gaps.2.iter().copied().chain(data_ptrs.iter().copied()).collect();
        let strong: Vec<u32> = gaps.1.iter().copied().collect();
        let seeds: Vec<u32> = gaps.0.iter().copied().collect();
        gap_funcs = lift::discover_program_with(&img9, &seeds, &strong, &weak, &in_gap, MAX_FUNCTION_INSTRUCTIONS);
        // A ROM hack hooks a listed function by branching to its own code, which branches back behind the hook: into
        // instructions the function's discovery no longer reaches. Discovered code that listed code leads to is
        // code for certain, so there its references count like a listed function's. (The original game has no such
        // hooks; its output does not depend on this.)
        let reached = if info.reference_match { BTreeSet::new() } else { reached_functions(&pending, &gap_funcs, &img9, &|p| images[&p.segment].clone()) };
        if !info.reference_match {
            let skips = skipped_returns(pending.iter().map(|p| &p.func).chain(gap_funcs.values()));
            note(None, true, false, skips.into_iter().map(|t| (t, false)).collect(), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
        }
        for (e, f) in &gap_funcs {
            note(None, reached.contains(e), false, lift::references(f, &img9), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
            note(None, false, true, lift::fall_exits(f).into_iter().map(|t| (t, true)).collect(), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
        }
        let ov_count: usize = ov_gap_funcs.values().map(|m| m.len()).sum();
        for ov in &ov_names {
            let (base, data) = &images[ov];
            let img = lift::Image::new(*base, data);
            let weak: Vec<u32> = ov_gaps.get(ov).into_iter().flatten().copied().chain(ov_data_ptrs[ov].iter().copied()).collect();
            let found = lift::discover_program_with(&img, &[], &[], &weak, &|a| in_ov_gap(ov, a), MAX_FUNCTION_INSTRUCTIONS);
            for f in found.values() {
                note(Some(ov), false, false, lift::references(f, &img), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
                note(Some(ov), false, true, lift::fall_exits(f).into_iter().map(|t| (t, true)).collect(), &mut pending, &mut changed, &mut gaps, &mut ov_gaps);
            }
            ov_gap_funcs.insert(ov.clone(), found);
        }
        let ov_now: usize = ov_gap_funcs.values().map(|m| m.len()).sum();
        if changed.is_empty() && gap_funcs.len() == gap_count && ov_now == ov_count {
            break;
        }
        for &j in &changed {
            let p = &mut pending[j];
            let (base, data) = &images[&p.segment];
            let img = lift::Image::new(*base, data);
            let extra: Vec<u32> = p.extra.iter().copied().collect();
            let (lo, hi) = (p.lo, p.hi);
            if let Ok(f) = lift::discover_seeded(&img, p.func.entry, &extra, &|a| (a & !1) >= lo && (a & !1) < hi, MAX_FUNCTION_INSTRUCTIONS) {
                p.func = f;
            }
        }
        eprintln!("mkds_gen: ARM9 discovery round {round}: {} functions gained entry points, {} gap functions, {ov_now} overlay gap functions", changed.len(), gap_funcs.len());
    }
    if !info.reference_match {
        // what is left: branches and calls of a hack's code that nothing generated answers (the game would stop there)
        let starts: HashSet<u32> = pending.iter().map(|p| &p.func).chain(gap_funcs.values()).chain(ov_gap_funcs.values().flat_map(|m| m.values())).flat_map(|f| f.blocks.iter().copied()).collect();
        let reached = reached_functions(&pending, &gap_funcs, &img9, &|p| images[&p.segment].clone());
        let mut open = BTreeSet::new();
        for f in pending.iter().filter(|p| !p.segment.starts_with("ov9_")).map(|p| &p.func).chain(reached.iter().map(|e| &gap_funcs[e])) {
            open.extend(lift::references(f, &img9).into_iter().filter(|(t, ptr)| !ptr && !starts.contains(t) && fixed_seg(*t).is_some()).map(|(t, _)| (f.entry, t)));
        }
        for (from, to) in &open {
            eprintln!("mkds_gen: no code for {to:#010X}, which {from:#010X} branches to");
        }
    }
    // ARM9 functions to raise: (segment, function, id, image segment; None = the fixed sections)
    let mut jobs: Vec<(String, &lift::Func, String, Option<String>)> = Vec::new();
    for p in &pending {
        let id = format!("{}_{:08X}", p.segment, p.func.entry);
        let row = &mut rows[p.row];
        row.insts = p.func.insts.len();
        row.blocks = p.func.blocks.len();
        row.undecoded = p.func.undecoded.clone();
        if !p.extra.is_empty() {
            row.reason = format!("{} entry points added by cross-function discovery", p.extra.len());
        }
        jobs.push((p.segment.clone(), &p.func, id, Some(p.segment.clone())));
    }

    if let Some(path) = &args.signatures {
        write_signatures(path, &pending, &gap_funcs, &ov_gap_funcs, &|a| fixed_seg(a))?;
    }

    // A ROM hack may rewrite any function in memory while it runs (the original game never does): the main program's
    // code signatures have one range per function, code found by the generator included, to tell which one.
    if !info.reference_match {
        spans.retain(|seg, _| seg.starts_with("ov9_"));
        let found = gap_funcs.iter().filter_map(|(&e, f)| Some((fixed_seg(e)?, f)));
        for (seg, f) in pending.iter().filter(|p| !p.segment.starts_with("ov9_")).map(|p| (p.segment.clone(), &p.func)).chain(found) {
            let words = f.insts.iter().map(|(&a, d)| (a & !1, (a & !1) + d.size)).chain(lift::literal_addresses(f).into_iter().map(|a| (a, a + 4)));
            let (base, data) = &images[&seg];
            let (lo, hi) = words.filter(|w| w.0 >= *base && w.1 <= base + data.len() as u32).fold((u32::MAX, 0), |r, w| (r.0.min(w.0), r.1.max(w.1)));
            if lo < hi {
                spans.entry(seg).or_default().push((lo, hi));
            }
        }
    }

    // code with no metadata, found by the generator: our own IRQ vector stubs (rt.rs) and the
    // whole ARM7 program (lift::discover_program over its run-time sections)
    let mut extra: Vec<Row> = Vec::new();
    let stub9: Vec<u8> = rt::ARM9_IRQ_STUB.iter().flat_map(|w| w.to_le_bytes()).collect();
    let stub7: Vec<u8> = rt::ARM7_IRQ_STUB.iter().flat_map(|w| w.to_le_bytes()).collect();
    let stub9_img = lift::Image::new(0xFFFF_0018, &stub9);
    let stub9_f = lift::discover(&stub9_img, 0xFFFF_0018, Some((0xFFFF_0018, 0xFFFF_0018 + stub9.len() as u32)), 100)?;
    extra.push(discovered_row("bios9", &stub9_f));
    jobs.push(("bios9".into(), &stub9_f, "bios9_FFFF0018".into(), Some("bios9".into())));
    for (&entry, f) in &gap_funcs {
        let seg = fixed_seg(entry).expect("gap function inside a fixed segment");
        let id = format!("{seg}_{entry:08X}");
        extra.push(discovered_row(&seg, f));
        jobs.push((seg, f, id, None));
    }
    for (ov, fs) in &ov_gap_funcs {
        for (&entry, f) in fs {
            let id = format!("{ov}_{entry:08X}");
            extra.push(discovered_row(ov, f));
            jobs.push((ov.clone(), f, id, Some(ov.clone())));
        }
    }
    // whole-program struct types: rounds of inference pass argument types from callers to
    // callees; the last round's hints go into the generated code
    let image = |seg: &Option<String>| -> lift::Image {
        match seg.as_deref() {
            None => lift::Image { segs: img9.segs.clone() },
            Some("bios9") => lift::Image::new(0xFFFF_0018, &stub9),
            Some(k) => lift::Image::new(images[k].0, &images[k].1),
        }
    };
    // whole-program flag facts: calls and returns keep only the flags the other side reads
    // (least fixed point: start from "nothing read" and grow until stable)
    if raise() && std::env::var_os("MKDS_CALL_FLAGS_OFF").is_none() {
        let entries: HashSet<u32> = jobs.iter().map(|j| j.1.entry & !1).collect();
        // the functions each code address belongs to (jumps into the middle of a function)
        let mut owner: HashMap<u32, Vec<u32>> = HashMap::new();
        for j in &jobs {
            for &b in &j.1.blocks {
                owner.entry(b & !1).or_default().push(j.1.entry & !1);
            }
        }
        // address-taken functions: an aligned word anywhere in the ARM9 program's images, or a
        // constant in its code, equal to the entry (Thumb bit either way)
        let mut taken: HashSet<u32> = HashSet::new();
        // the values as stored (with the Thumb bit): which instruction set a pointer selects
        let mut taken_exact: HashSet<u32> = HashSet::new();
        let mut words = |data: &[u8]| {
            for w in data.chunks_exact(4) {
                let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                if entries.contains(&(v & !1)) {
                    taken.insert(v & !1);
                    taken_exact.insert(v);
                }
            }
        };
        for (_, data) in images.values() {
            words(data);
        }
        for (_, f, _, src) in &jobs {
            let img = image(src);
            for v in raise::code_constants(f, Some(&img)) {
                if entries.contains(&(v & !1)) {
                    taken.insert(v & !1);
                    taken_exact.insert(v);
                }
            }
        }
        let zero = || raise::FlagContext {
            entry: jobs.iter().flat_map(|j| j.1.blocks.iter().copied()).map(|b| (b, 0)).collect(),
            ret: entries.iter().map(|&e| (e, 0)).collect(),
            taken: taken.clone(),
            any_entry: 0,
            any_ret: 0,
            restored: 0,
            kills: HashMap::new(),
            entered: HashSet::new(),
        };
        let mut ctx = zero();
        // code other functions call or jump into below a function entry
        raise::set_flag_context(Some(ctx.clone()));
        // (each analysis below runs on every core; the results are combined in job order, as one loop would)
        let all_facts = || par_map(jobs.len(), |i| { let (_, f, _, src) = &jobs[i]; raise::flag_facts(f, Some(&image(src))) });
        for (_, calls, tails, _) in all_facts() {
            for t in calls.into_iter().filter_map(|c| c.0).chain(tails) {
                let t = t & !1;
                if !entries.contains(&t) && owner.contains_key(&t) {
                    ctx.entered.insert(t);
                }
            }
        }
        // what each function writes before every return: greatest fixed point from "all four"
        ctx.kills = entries.iter().map(|&e| (e, raise::NZCV)).collect();
        for _ in 0..32 {
            raise::set_flag_context(Some(ctx.clone()));
            let mut next = ctx.kills.clone();
            let found = par_map(jobs.len(), |i| { let (_, f, _, src) = &jobs[i]; raise::flag_kills(f, Some(&image(src))) });
            for ((_, f, _, _), k) in jobs.iter().zip(found) {
                let e = next.get_mut(&(f.entry & !1)).unwrap();
                *e &= k;
            }
            if next == ctx.kills {
                break;
            }
            ctx.kills = next;
        }
        let kills = ctx.kills.clone();
        eprintln!("mkds_gen: {} of {} functions write all four flags before returning", kills.values().filter(|&&k| k == raise::NZCV).count(), kills.len());
        // address-taken "functions" whose first instruction is conditional are data or code
        // fragments read as functions (zero words decode as `andeq`): compiled code never starts a
        // function by testing its caller's flags, and no computed call reaches them
        let fragments: HashSet<u32> = jobs
            .iter()
            .filter(|(_, f, _, src)| {
                // the ARM9 can't fetch instructions from DTCM
                if (0x027E_0000..0x0280_0000).contains(&(f.entry & !1)) {
                    return true;
                }
                let img = image(src);
                // zero words (padding) decode as `andeq r0, r0, r0` / `movs r0, r0`
                let a = f.entry & !1;
                let zero = if f.entry & 1 != 0 { img.read16(a) == Some(0) } else { img.read32(a) == Some(0) };
                zero || ir::lower_block(f, f.entry, Some(&img)).first().is_some_and(|i| i.cond != 14)
            })
            .map(|(_, f, _, _)| f.entry)
            .collect();
        // an entry a computed call can reach: address-taken, not a fragment, and in the
        // instruction set a stored pointer selects when both decodes of the address are entries
        let exact_entries: HashSet<u32> = jobs.iter().map(|j| j.1.entry).collect();
        let callable = |e: u32| {
            exact_entries.contains(&e) && taken.contains(&(e & !1)) && !fragments.contains(&e) && (!exact_entries.contains(&(e ^ 1)) || taken_exact.contains(&e))
        };
        eprintln!("mkds_gen: {} functions are data, padding or fragments (start with a conditional instruction or a zero word): not call targets", fragments.len());
        let mut rounds = 0;
        loop {
            raise::set_flag_context(Some(ctx.clone()));
            let mut next = zero();
            next.kills = kills.clone();
            next.entered = ctx.entered.clone();
            for ((_, f, _, _), (starts, calls, tails, restored)) in jobs.iter().zip(all_facts()) {
                next.restored |= restored;
                let me = f.entry & !1;
                // keyed by the exact address: a stray decode of the same bytes in the other
                // instruction set is another block
                for (b, v) in starts {
                    *next.entry.entry(b).or_insert(0) |= v;
                }
                // returns of the code a call or jump reaches must keep `live`
                // (a fixed address outside all known code can't return through our functions)
                let needs = |t: Option<u32>, live: u8, next: &mut raise::FlagContext| match t {
                    Some(t) => owner.get(&(t & !1)).into_iter().flatten().for_each(|g| *next.ret.get_mut(g).unwrap() |= live),
                    None => next.any_ret |= live,
                };
                for (t, live) in calls {
                    if let Some(tt) = t {
                        if live != 0 && std::env::var_os("MKDS_RET_DEBUG").is_some() && ctx.any_ret == 0 && ctx.ret.values().all(|v| *v == 0) {
                            eprintln!("ret_seed: round {rounds} {:#X} calls {tt:#X} leaving {live:#X} live", f.entry);
                        }
                    }
                    if t.is_none() && live != 0 && ctx.any_ret == 0 && std::env::var_os("MKDS_ANYRET_DEBUG").is_some() {
                        eprintln!("any_ret: round {rounds} {:#X} computed call leaves {live:#X} live (ret {:#X} restored {:#X} any_entry {:#X})", f.entry, ctx.ret[&me], ctx.restored, ctx.any_entry);
                    }
                    needs(t, live, &mut next);
                }
                // a tail jump returns to this function's callers
                let mine = ctx.ret[&me] | if ctx.taken.contains(&me) { ctx.any_ret } else { 0 };
                for t in tails {
                    needs(Some(t), mine, &mut next);
                }
            }
            next.any_entry = next.entry.iter().filter(|(e, _)| callable(**e)).fold(ctx.any_entry, |a, (_, b)| a | b);
            next.any_ret |= ctx.any_ret;
            next.restored |= ctx.restored;
            for (k, v) in next.entry.iter_mut() {
                *v |= ctx.entry.get(k).copied().unwrap_or(0);
            }
            for (k, v) in next.ret.iter_mut() {
                *v |= ctx.ret[k];
            }
            if std::env::var_os("MKDS_ANYRET_DEBUG").is_some() {
                for (e, v) in &next.entry {
                    if *v != 0 && callable(*e) && ctx.entry.get(e).copied().unwrap_or(0) == 0 {
                        eprintln!("entry_reads: round {rounds} {e:#X} {v:#X}");
                    }
                }
            }
            rounds += 1;
            if next == ctx {
                break;
            }
            ctx = next;
        }
        raise::set_flag_context(Some(ctx.clone()));
        let free = ctx.ret.iter().filter(|(e, v)| (**v | if taken.contains(*e) { ctx.any_ret } else { 0 }) == 0).count();
        eprintln!("mkds_gen: flag facts in {rounds} rounds: {free}/{} functions return without live flags ({} address-taken; after computed calls {:#X}, after CPSR restores {:#X})", ctx.ret.len(), taken.len(), ctx.any_ret, ctx.restored);
        if let Ok(a) = std::env::var("MKDS_FN_DEBUG") {
            let a = u32::from_str_radix(a.trim_start_matches("0x"), 16).unwrap();
            raise::set_flag_context(Some(ctx.clone()));
            for &b in jobs.iter().filter(|j| j.1.entry & !1 == a).flat_map(|j| j.1.blocks.iter()) { eprintln!("entry fact {b:#X} = {:#X}", ctx.entry.get(&b).copied().unwrap_or(99)); }
            for (_, f, _, src) in jobs.iter().filter(|j| j.1.entry & !1 == a) {
                let img = image(src);
                let sf = raise::flag_effects(f, Some(&img));
                for &b in &f.blocks {
                    for ins in ir::lower_block(f, b, Some(&img)) {
                        eprintln!("{:#X} cond {}", ins.addr, ins.cond);
                        for s in &ins.stmts {
                            eprintln!("    {:?} -> {:?}", s, sf(s, ins.addr));
                            if let ir::S::Call { target: ir::E::Const(t), .. } = s { eprintln!("      callee entry fact {:#X}", ctx.entry.get(t).copied().unwrap_or(99)); }
                        }
                    }
                }
            }
        }
    }
    if raise() && std::env::var_os("MKDS_NO_T1").is_none() && LAYOUT.get().is_some() {
        for round in 0..TYPE_ROUNDS {
            let mut rets: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
            // what each function's own code says its arguments point to
            let mut own: BTreeMap<(u32, u8), BTreeSet<String>> = BTreeMap::new();
            // what the callers pass: (target, register) -> struct -> distinct callers passing it
            let mut passed: BTreeMap<(u32, u8), BTreeMap<String, BTreeSet<u32>>> = BTreeMap::new();
            // distinct callers of each function (direct calls)
            let mut fan_in: HashMap<u32, usize> = HashMap::new();
            let found = par_map(jobs.len(), |i| {
                let (seg, f, id, src) = &jobs[i];
                let img = image(src);
                let _ = with_notes9(seg, f.entry, |n| raise_emit::emit_t1_annotated(f, id, Some(&img), n));
                let _ = ir::take_field_uses();
                let _ = raise_emit::take_dump();
                raise_emit::take_types()
            });
            let mut field_seen: HashMap<(String, u32), HashMap<String, BTreeSet<u32>>> = HashMap::new();
            for ((_, f, _, _), raise_emit::Types { calls, own_args, own_ret, callees, field_ptrs, .. }) in jobs.iter().zip(found) {
                for (w, off, t) in field_ptrs {
                    field_seen.entry((w, off)).or_default().entry(t).or_default().insert(f.entry & !1);
                }
                if let Some(st) = own_ret {
                    rets.entry(f.entry & !1).or_default().insert(st);
                }
                for (r, st) in own_args {
                    own.entry((f.entry & !1, r)).or_default().insert(st);
                }
                for t in callees {
                    *fan_in.entry(t).or_default() += 1;
                }
                for (t, r, st) in calls {
                    passed.entry((t & !1, r)).or_default().entry(st).or_default().insert(f.entry & !1);
                }
            }
            // an argument's type: what the function's own code says (unless a caller passes something
            // else), or else what at least half of its callers pass, with no caller passing another
            // type. One caller passing a struct to a shared helper (a copy, a lock) types nothing.
            let mut keys: BTreeSet<(u32, u8)> = own.keys().copied().collect();
            keys.extend(passed.keys().copied());
            let mut hints: HashMap<(u32, u8), String> = HashMap::new();
            for k in keys {
                let by_callers = passed.get(&k);
                let callers_agree = by_callers.is_none_or(|m| m.len() <= 1);
                let chosen = match own.get(&k) {
                    Some(o) if o.len() == 1 => {
                        let st = o.iter().next().unwrap();
                        (callers_agree && by_callers.is_none_or(|m| m.contains_key(st))).then(|| st.clone())
                    }
                    Some(_) => None,
                    None => by_callers.filter(|m| m.len() == 1).and_then(|m| {
                        let (st, who) = m.iter().next().unwrap();
                        (who.len() * 2 >= fan_in.get(&k.0).copied().unwrap_or(0)).then(|| st.clone())
                    }),
                };
                if let Some(st) = chosen {
                    hints.insert(k, st);
                }
            }
            let mut ret_hints: HashMap<u32, String> = rets.into_iter().filter(|(_, v)| v.len() == 1).map(|(k, v)| (k, v.into_iter().next().unwrap())).collect();
            // declared types (the decompilation's prototypes) where the code says nothing else: none found, the same
            // struct, or a struct the declared one extends (a `MapObj` that is a `Balloon`)
            if let Some(l) = LAYOUT.get() {
                let extends = |child: &str, base: &str| {
                    let mut st = child.to_string();
                    for _ in 0..8 {
                        if st == base { return true; }
                        match l.parent.get(&st) { Some(p) => st = p.clone(), None => return false }
                    }
                    false
                };
                let entries: HashSet<u32> = jobs.iter().map(|j| j.1.entry & !1).collect();
                let (mut used, mut kept) = (0usize, 0usize);
                for (k, st) in &l.declared {
                    if !entries.contains(&k.0) { continue; }
                    match hints.get(k) {
                        Some(cur) if !extends(st, cur) => kept += 1,
                        _ => { hints.insert(*k, st.clone()); used += 1; }
                    }
                }
                for (e, st) in &l.declared_ret {
                    if !entries.contains(e) { continue; }
                    match ret_hints.get(e) {
                        Some(cur) if !extends(st, cur) => kept += 1,
                        _ => { ret_hints.insert(*e, st.clone()); used += 1; }
                    }
                }
                if round == 0 { eprintln!("mkds_gen: declared types: {used} used, {kept} where the code shows another struct"); }
            }
            eprintln!("mkds_gen: type round {round}: {} typed arguments, {} typed results", hints.len(), ret_hints.len());
            // a round that agrees with the last one ends the rounds: the next would emit the same and find the same
            let settled = PARAM_HINTS.read().unwrap().as_ref() == Some(&hints) && RET_HINTS.read().unwrap().as_ref() == Some(&ret_hints);
            // the same agreed types go to the callers (what they pass) and to the function itself
            // a pointer field the dictionary leaves untyped points to what every function loading it agrees on, when
            // two or more do (a field the dictionary gives a narrower type is no pointer)
            let field_hints: HashMap<(String, u32), String> = field_seen.into_iter().filter_map(|(k, m)| {
                let l = LAYOUT.get()?;
                if l.points_field.contains_key(&k) { return None; }
                if let Some((_, ty)) = l.fields.get(&k) {
                    if primary_access(ty).is_some_and(|a| a != ir::Access::U32) { return None; }
                }
                let mut it = m.into_iter();
                let (st, who) = it.next()?;
                (it.next().is_none() && who.len() >= 2).then_some((k, st))
            }).collect();
            eprintln!("mkds_gen: type round {round}: {} pointer fields typed by their uses", field_hints.len());
            *FIELD_HINTS.write().unwrap() = Some(field_hints);
            *PARAM_HINTS.write().unwrap() = Some(hints.clone());
            *ARG_HINTS.write().unwrap() = Some(hints);
            *RET_HINTS.write().unwrap() = Some(ret_hints);
            if settled { break; }
        }
    }
    // Block 5.5 (`--timing native`): closed functions and their direct signatures
    let mut own_sig: HashMap<(String, u32), raise_emit::DirectSig> = HashMap::new();
    let (mut flat_sig, mut poll_boundary) = (HashMap::new(), HashMap::new());
    let mut flat_info: HashMap<String, raise_emit::TypedInfo> = HashMap::new();
    let mut poll_selected = false;
    if raise() && std::env::var_os("MKDS_NO_T1").is_none() && raise_emit::nospill_enabled() {
        let t = std::time::Instant::now();
        let emit_facts = |seg: &str, f: &lift::Func, id: &str, src: &Option<String>| -> Option<raise_emit::Facts> {
            let img = image(src);
            raise_emit::set_current(seg, None);
            let r = with_notes9(seg, f.entry, |n| raise_emit::emit_t1_annotated(f, id, Some(&img), n));
            let _ = ir::take_field_uses();
            let _ = raise_emit::take_types();
            let _ = raise_emit::take_dump();
            let facts = raise_emit::take_facts();
            r.ok().and(facts)
        };
        // the same, with the entries whose table rows the emission looked up (see `raise_emit::track_reads`): the fixed
        // points below emit a function again only when one of those rows changed (`MKDS_FULL_ROUNDS=1`: every round)
        let emit_tracked = |seg: &str, f: &lift::Func, id: &str, src: &Option<String>| -> (Option<raise_emit::Facts>, Vec<u32>) {
            raise_emit::track_reads();
            let x = emit_facts(seg, f, id, src);
            (x, raise_emit::take_reads())
        };
        let full_rounds = std::env::var("MKDS_FULL_ROUNDS").as_deref() == Ok("1");
        let stale = |dirty: &Option<HashSet<u32>>, entry: u32, reads: &[u32]| match dirty {
            Some(d) if !full_rounds => d.contains(&(entry & !1)) || reads.iter().any(|t| d.contains(t)),
            _ => true,
        };
        // the functions that were direct before full boundary calls (2.2.1): dispatch points go before calls to the
        // others, so slices end where they did (`MKDS_DISPATCH_BASELINE=<file>`, else the dictionary's, beside the
        // metadata)
        if raise_emit::dispatch_points_enabled() {
            let path = std::env::var_os("MKDS_DISPATCH_BASELINE").map(PathBuf::from)
                .unwrap_or_else(|| args.metadata.with_file_name("direct_baseline.csv"));
            let csv = std::fs::read_to_string(&path).map_err(|e| format!("dispatch-point baseline {}: {e}", path.display()))?;
            raise_emit::set_dispatch_baseline(&csv);
        }
        raise_emit::set_direct(HashMap::new());
        raise_emit::set_needed(None);
        raise_emit::set_clobbers(None);
        raise_emit::set_boundary(HashMap::new());
        let boundary_requested = raise_emit::boundary_enabled();
        let poll_requested = raise_emit::poll_direct_enabled();
        poll_selected = poll_requested;
        let context_paths = if poll_requested {
            let initial: Vec<_> = par_map(jobs.len(), |i| { let (seg, f, id, src) = &jobs[i]; emit_facts(seg, f, id, src) });
            // stack-slot locals: the stack arguments each function reads, so its callers keep only those in memory
            // (overlays share addresses: the most any function at an address uses, unknown if any is unknown)
            let mut stack_args: HashMap<u32, Option<u32>> = HashMap::new();
            for ((_, f, _, _), x) in jobs.iter().zip(&initial) {
                let n = x.as_ref().and_then(|x| x.stack_args);
                let e = stack_args.entry(f.entry & !1).or_insert(n);
                *e = match (*e, n) { (Some(a), Some(b)) => Some(a.max(b)), _ => None };
            }
            raise_emit::set_stack_args(Some(stack_args.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()));
            let _ = raise_emit::take_stack_stats();
            let paths = poll_context_paths(&jobs, &initial);
            // experiment: functions that can reach a thread switch become direct too (each guest thread runs
            // in its own fiber, which keeps their Rust frames across the switch); the switch code itself stays
            // behind the dispatcher
            if std::env::var("MKDS_CONTEXT_DIRECT").as_deref() == Ok("1") || raise_emit::full_boundary_enabled() { HashSet::new() } else { paths }
        } else { HashSet::new() };
        let mut poll_before = [0usize; 2];
        let mut poll_before_entries = [HashSet::new(), HashSet::new()];
        for poll_pass in 0..if poll_requested { 2 } else { 1 } {
        if poll_requested {
            unsafe { std::env::set_var("MKDS_POLL_DIRECT", if poll_pass == 1 { "1" } else { "0" }); }
        }
        let mut direct_before = 0;
        let mut before_entries = HashSet::new();
        for boundary_pass in 0..if boundary_requested { 2 } else { 1 } {
        // Run the unchanged selection first so the before/after counts use the same ROM and facts.
        unsafe { std::env::set_var("MKDS_BOUNDARY", if boundary_pass == 1 { "1" } else { "0" }); }
        raise_emit::set_direct(HashMap::new());
        raise_emit::set_needed(None);
        raise_emit::set_clobbers(None);
        raise_emit::set_boundary(HashMap::new());
        raise_emit::set_poll_irq_preserved(false);
        let excluded = direct_excluded();
        if boundary_pass == 1 {
            let mut conventions: HashMap<u32, Vec<(String, raise_emit::BoundarySig)>> = HashMap::new();
            // Excluded entries that still keep r4-r11 and sp, so callers need not pass those through
            // (`MKDS_TRUST_NATIVES=0` opts out): the natives (Rust code that writes only r0-r3 and r12,
            // and restores what it saves) are trusted; the interrupt safe points and OS_GetTick are guest
            // code with a hook and take the ordinary proof. Context transfers, the overlay-load hooks and
            // mod event hooks stay unproven.
            let trust = raise_emit::full_boundary_enabled() && std::env::var("MKDS_TRUST_NATIVES").as_deref() != Ok("0");
            let natives: HashSet<u32> = if trust { direct_natives() } else { HashSet::new() };
            let proven: HashSet<u32> = if trust {
                recomp::os_hle::SAFE_ENTRIES.iter().map(|e| e.0 & !1).chain([recomp::os_hle::OS_GET_TICK & !1]).collect()
            } else { HashSet::new() };
            for (seg, f, _, _) in &jobs {
                let e = f.entry & !1;
                conventions.entry(f.entry).or_default().push((seg.clone(), raise_emit::BoundarySig {
                    params: 0, preserved: if excluded.contains(&e) && !natives.contains(&e) && !proven.contains(&e)
                        || poll_pass == 1 && context_paths.contains(&(seg.clone(), f.entry)) { 0 } else { 0x2FF0 },
                }));
            }
            // Greatest fixed point for preservation, least fixed point for arguments. Unknown
            // callees clobber saved registers; context/native/hook entries never certify a boundary.
            let mut converged = false;
            let mut last: Vec<(Option<raise_emit::Facts>, Vec<u32>)> = vec![(None, Vec::new()); jobs.len()];
            let mut dirty: Option<HashSet<u32>> = None;
            for _ in 0..64 {
                raise_emit::set_boundary(conventions.clone());
                let mut next = conventions.clone();
                let todo: Vec<usize> = (0..jobs.len()).filter(|&i| stale(&dirty, jobs[i].1.entry, &last[i].1)).collect();
                let found = par_map(todo.len(), |k| { let (seg, f, id, src) = &jobs[todo[k]]; emit_tracked(seg, f, id, src) });
                if std::env::var_os("MKDS_ROUND_STATS").is_some() {
                    eprintln!("mkds_gen: convention round: emitted {} of {} (at {:.1}s)", todo.len(), jobs.len(), t.elapsed().as_secs_f64());
                }
                for (i, x) in todo.into_iter().zip(found) {
                    last[i] = x;
                }
                for ((seg, f, _, _), (x, _)) in jobs.iter().zip(&last) {
                    let d = &mut next.get_mut(&f.entry).unwrap().iter_mut().find(|r| r.0 == *seg).unwrap().1;
                    // a native replaces its guest code: what that code would do does not count
                    if !natives.contains(&(f.entry & !1)) {
                        d.preserved &= x.as_ref().map_or(0, |x| x.preserved);
                    }
                    d.params |= x.as_ref().map_or(0x100F, |x| x.boundary_params);
                }
                if next == conventions { converged = true; break; }
                dirty = Some(next.iter().filter(|(e, r)| conventions.get(*e) != Some(*r)).map(|(e, _)| *e & !1).collect());
                conventions = next;
            }
            if !converged { return Err("boundary calling conventions did not converge".into()); }
            if poll_requested && poll_pass == 1 { poll_boundary = conventions.clone(); }
            raise_emit::set_boundary(conventions);
        }
        if std::env::var_os("MKDS_ROUND_STATS").is_some() {
            eprintln!("mkds_gen: pass {poll_pass}/{boundary_pass}: facts for every function (at {:.1}s)", t.elapsed().as_secs_f64());
        }
        let mut facts: Vec<Option<raise_emit::Facts>> = par_map(jobs.len(), |i| { let (seg, f, id, src) = &jobs[i]; emit_facts(seg, f, id, src) });
        if std::env::var_os("MKDS_ROUND_STATS").is_some() {
            eprintln!("mkds_gen: pass {poll_pass}/{boundary_pass}: facts done (at {:.1}s)", t.elapsed().as_secs_f64());
        }
        if poll_pass == 1 {
            // All address-taken entries are a conservative superset of possible IRQ callbacks.
            // Include the installed SDK dispatcher and its context-switching exit even when
            // flag analysis is disabled. A computed/context path has no preservation proof.
            let handlers: Vec<usize> = jobs.iter().enumerate().filter_map(|(i, (_, f, _, _))|
                (raise::direct_flag_observers(f.entry).1 || matches!(f.entry & !1, 0x01FF8000 | 0x01FF8058))
                    .then_some(i)).collect();
            let failed: Vec<usize> = handlers.iter().copied().filter(|&i|
                facts[i].as_ref().is_none_or(|x| x.irq_preserved & 0x2FF0 != 0x2FF0)).collect();
            // With full boundary calls (`MKDS_POLL_NARROW=0` opts out) polls spill only sp and lr even without the
            // proof: each guest thread runs in its own fiber, which keeps the interrupted function's locals across an
            // IRQ or a thread switch, and code below the poll sees the register file the dispatcher had (proven by races)
            let narrow = raise_emit::full_boundary_enabled() && std::env::var("MKDS_POLL_NARROW").map_or(true, |v| v != "0");
            let proven = !handlers.is_empty() && failed.is_empty() || narrow;
            raise_emit::set_poll_irq_preserved(proven);
            let sample: Vec<String> = failed.iter().take(8).map(|&i| format!("{}/{:#X}", jobs[i].0, jobs[i].1.entry)).collect();
            eprintln!("mkds_gen: poll-direct IRQ proof: {} candidates, {} preserved, {} unproven ({sample:?}); polls use {}", handlers.len(), handlers.len() - failed.len(), failed.len(), if proven { "sp/lr only" } else { "full IRQ/context spill" });
            if proven {
                facts = par_map(jobs.len(), |i| { let (seg, f, id, src) = &jobs[i]; emit_facts(seg, f, id, src) });
            }
            // The online area is outside readable-source work. Do not add to its direct set.
            for (i, x) in facts.iter_mut().enumerate() {
                if context_paths.contains(&(jobs[i].0.clone(), jobs[i].1.entry)) {
                    if let Some(x) = x { x.escape = Some("thread-context reachability (full spill)"); }
                    continue;
                }
                let key = (jobs[i].0.clone(), jobs[i].1.entry & !1);
                let net = match LAYOUT.get().and_then(|l| l.online.as_ref()) {
                    // a fixed list: renaming a function never moves it in or out
                    Some(set) => set.contains(&key),
                    None => CALL_NAMES.get().and_then(|n| n.get(&key)).is_some_and(|n| area_of(n, false) == "net"),
                };
                if net && !poll_before_entries[boundary_pass].contains(&i) {
                    if let Some(x) = x { x.escape = Some("online area (out of scope)"); }
                }
            }
        }
        let mut closed: Vec<bool> = jobs.iter().zip(&facts).map(|((_, f, _, _), x)| x.as_ref().is_some_and(|x| x.escape.is_none()) && !excluded.contains(&(f.entry & !1))).collect();
        let mut rows: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, (_, f, _, _)) in jobs.iter().enumerate() {
            rows.entry(f.entry).or_default().push(i);
        }
        // a call from `seg` reaches a closed row: the caller's own segment, or one always resident
        let reaches = |closed: &[bool], seg: &str, t: u32| -> Option<usize> {
            let r = rows.get(&t)?;
            r.iter().copied().find(|&j| closed[j] && jobs[j].0 == seg).or_else(|| r.iter().copied().find(|&j| closed[j] && !jobs[j].0.starts_with("ov9_")))
        };
        let boundary_rows: Vec<bool> = jobs.iter().zip(&facts).map(|((_, f, _, _), x)|
            !excluded.contains(&(f.entry & !1)) && x.as_ref().is_some_and(|x| x.preserved & 0x2FF0 == 0x2FF0)).collect();
        let table = |sigs: &BTreeMap<usize, raise_emit::DirectSig>| -> HashMap<u32, Vec<(String, raise_emit::DirectSig)>> {
            let mut m: HashMap<u32, Vec<(String, raise_emit::DirectSig)>> = HashMap::new();
            for (&i, d) in sigs {
                m.entry(jobs[i].1.entry).or_default().push((jobs[i].0.clone(), d.clone()));
            }
            m
        };
        // closed functions that fail the return check once the callee signatures are known
        let mut dropped: HashSet<usize> = HashSet::new();
        let (mut sigs, rounds) = 'outer: loop {
        loop {
            let mut changed = false;
            for i in 0..jobs.len() {
                if closed[i] && facts[i].as_ref().unwrap().calls.iter().any(|&t| reaches(&closed, &jobs[i].0, t).is_none()
                    && (boundary_pass == 0 || reaches(&boundary_rows, &jobs[i].0, t).is_none() && !(raise_emit::full_boundary_enabled() && rows.contains_key(&t)))) {
                    closed[i] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut why: BTreeMap<&str, usize> = BTreeMap::new();
        for (i, x) in facts.iter().enumerate() {
            let w = match x {
                None => "not raised",
                Some(_) if closed[i] => "closed",
                Some(_) if dropped.contains(&i) => "returns elsewhere (with the callee signatures)",
                Some(x) => x.escape.unwrap_or(if excluded.contains(&(jobs[i].1.entry & !1)) { "native, hook or thread context" } else { "calls a function that is not closed" }),
            };
            *why.entry(w).or_default() += 1;
            // `MKDS_WHY_LIST=<reason>`: the functions left out for that reason
            if std::env::var("MKDS_WHY_LIST").is_ok_and(|r| r == w) {
                eprintln!("mkds_gen: {w}: {:#X} {}", jobs[i].1.entry, jobs[i].0);
            }
        }
        eprintln!("mkds_gen: no-spill: functions by reason {why:?}");
        // readable unique names in the `direct` crate
        let mut count: HashMap<String, usize> = HashMap::new();
        let ident = |i: usize| -> Option<String> {
            let n = CALL_NAMES.get()?.get(&(jobs[i].0.clone(), jobs[i].1.entry & !1))?;
            let n: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
            let ok = n.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && !RUST_KEYWORDS.contains(&n.as_str()) && !n.starts_with("f_") && !n.starts_with("sub_");
            ok.then_some(n)
        };
        for i in (0..jobs.len()).filter(|&i| closed[i]) {
            if let Some(n) = ident(i) {
                *count.entry(n).or_default() += 1;
            }
        }
        let mut sigs: BTreeMap<usize, raise_emit::DirectSig> = BTreeMap::new();
        for i in (0..jobs.len()).filter(|&i| closed[i]) {
            let name = match ident(i) {
                Some(n) if count[&n] == 1 => n,
                Some(n) => format!("{n}_{}", jobs[i].2.to_lowercase()),
                None => format!("sub_{}", jobs[i].2.to_lowercase()),
            };
            sigs.insert(i, raise_emit::DirectSig { cpu: true, bus: false, params: 0, rets: 0, name });
        }
        // Results callers read (`MKDS_NEEDED_RETS=0` opts out; needs the whole-program facts for the
        // address-taken functions): a direct function's results are what some analysed call site reads after
        // it. Everything is needed for a function with no direct caller, one a computed call can reach, or one
        // called from code that is not closed (its liveness is not analysed); grows with the signatures.
        let prune = raise::flag_context_installed() && std::env::var("MKDS_NEEDED_RETS").as_deref() != Ok("0");
        let mut needed: HashMap<u32, u16> = HashMap::new();
        if prune {
            let closed_entries: HashSet<u32> = sigs.keys().map(|&i| jobs[i].1.entry & !1).collect();
            for &e in &closed_entries {
                needed.insert(e, if raise::direct_flag_observers(e).1 { 0x7FFF } else { 0 });
            }
            // every call and tail jump in code that is not closed, from the lifted code itself (an emission that
            // failed has no facts)
            let open: Vec<usize> = (0..jobs.len()).filter(|i| !sigs.contains_key(i)).collect();
            let targets = par_map(open.len(), |k| {
                let (_, f, _, src) = &jobs[open[k]];
                let (_, calls, tails, _) = raise::flag_facts(f, Some(&image(src)));
                calls.into_iter().filter_map(|c| c.0).chain(tails).collect::<Vec<u32>>()
            });
            for (k, ts) in targets.into_iter().enumerate() {
                for t in ts.into_iter().chain(facts[open[k]].iter().flat_map(|x| x.calls.iter().copied())) {
                    if let Some(n) = needed.get_mut(&(t & !1)) { *n = 0x7FFF; }
                }
            }
            raise_emit::set_needed(Some(needed.clone()));
        }
        // whether each closed function has a caller this analysis sees
        let mut called: HashSet<u32> = HashSet::new();
        let mut clobbers: HashMap<u32, u16> = needed.keys().map(|&e| (e, 0)).collect();
        if prune { raise_emit::set_clobbers(Some(clobbers.clone())); }
        // arguments and results: least fixed point (registers only get added). With results left out, a second
        // run starts again from nothing with the needed results and clobbers fixed, so the arguments the first
        // run added on its way (values passed through before a callee returned them) do not stay.
        let mut rounds = 0;
        // A round emits again only the functions that looked up a row that changed in the last one (a signature,
        // needed results or clobbers; see `stale`). The facts of the others are those of their last emission,
        // already merged (everything here only grows).
        let mut reads: HashMap<usize, Vec<u32>> = HashMap::new();
        for phase in 0..if prune { 2 } else { 1 } {
        if phase == 1 {
            for d in sigs.values_mut() {
                d.params = 0;
                d.rets = 0;
            }
        }
        let mut dirty: Option<HashSet<u32>> = None;
        loop {
            rounds += 1;
            raise_emit::set_direct(table(&sigs));
            let mut changed = false;
            let mut now_dirty: HashSet<u32> = HashSet::new();
            let keys: Vec<usize> = sigs.keys().copied().filter(|i| stale(&dirty, jobs[*i].1.entry, reads.get(i).map_or(&[][..], |r| &r[..]))).collect();
            let rt = std::time::Instant::now();
            let found = par_map(keys.len(), |k| { let (seg, f, id, src) = &jobs[keys[k]]; emit_tracked(seg, f, id, src) });
            let found: Vec<Option<raise_emit::Facts>> = keys.iter().zip(found).map(|(&i, (x, r))| { reads.insert(i, r); x }).collect();
            if std::env::var_os("MKDS_ROUND_STATS").is_some() {
                eprintln!("mkds_gen: round {rounds} (phase {phase}): emitted {} of {} ({:.1}s, at {:.1}s)", keys.len(), sigs.len(), rt.elapsed().as_secs_f64(), t.elapsed().as_secs_f64());
            }
            let mut next = needed.clone();
            let mut next_clobbers = clobbers.clone();
            for (i, x) in keys.into_iter().zip(found) {
                let x = x.expect("a closed function emits");
                // (a round where the function still escapes proves nothing about what it keeps)
                if prune && phase == 0 && x.escape.is_none() {
                    if let Some(k) = next_clobbers.get_mut(&(jobs[i].1.entry & !1)) { *k |= x.clobbers; }
                }
                if prune && phase == 0 {
                    for &(t, live) in &x.call_live {
                        if let Some(n) = next.get_mut(&(t & !1)) {
                            *n |= live;
                            called.insert(t & !1);
                        }
                    }
                }
                let d = sigs.get_mut(&i).unwrap();
                let (p, r) = (d.params | x.live_in, d.rets | x.written);
                if (p, r) != (d.params, d.rets) {
                    d.params = p;
                    d.rets = r;
                    changed = true;
                    now_dirty.insert(jobs[i].1.entry & !1);
                }
            }
            if prune && phase == 0 {
                // never seen called: some unknown caller (the runtime, the interpreter) may read anything
                for (e, n) in next.iter_mut() {
                    if !called.contains(e) { *n = 0x7FFF; }
                }
                if next != needed {
                    now_dirty.extend(next.iter().filter(|(e, n)| needed.get(*e) != Some(*n)).map(|(e, _)| *e));
                    needed = next;
                    raise_emit::set_needed(Some(needed.clone()));
                    changed = true;
                }
                if next_clobbers != clobbers {
                    now_dirty.extend(next_clobbers.iter().filter(|(e, k)| clobbers.get(*e) != Some(*k)).map(|(e, _)| *e));
                    clobbers = next_clobbers;
                    raise_emit::set_clobbers(Some(clobbers.clone()));
                    changed = true;
                }
            }
            if !changed || rounds >= 64 * (phase + 1) {
                break;
            }
            dirty = Some(now_dirty);
        }
        }
        if prune {
            let taken = needed.keys().filter(|&&e| raise::direct_flag_observers(e).1).count();
            let uncalled = needed.keys().filter(|e| !called.contains(e)).count();
            let all = needed.values().filter(|&&n| n == 0x7FFF).count();
            eprintln!("mkds_gen: results callers read: {} of {} direct functions keep every result ({taken} address-taken, {uncalled} without a direct caller, the rest called from code that is not direct)", all, needed.len());
        }
        if rounds >= 64 * if prune { 2 } else { 1 } {
            return Err("no-spill: direct signatures did not converge".into());
        }
        raise_emit::set_direct(table(&sigs));
        // the final check with the real callee signatures (the first pass assumed the calling convention)
        let keys: Vec<usize> = sigs.keys().copied().collect();
        let escaped = par_map(keys.len(), |k| {
            let (seg, f, id, src) = &jobs[keys[k]];
            emit_facts(seg, f, id, src).is_none_or(|x| x.escape.is_some())
        });
        let bad: Vec<usize> = keys.into_iter().zip(escaped).filter(|&(_, e)| e).map(|(i, _)| i).collect();
        // `MKDS_WHY=<entries>`: why a function stops being direct at this check
        if let Ok(list) = std::env::var("MKDS_WHY") {
            let want: HashSet<u32> = list.split(',').filter_map(|a| u32::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).map(|a| a & !1).collect();
            for &i in bad.iter().filter(|&&i| want.contains(&(jobs[i].1.entry & !1))) {
                let (seg, f, id, src) = &jobs[i];
                let img = image(src);
                raise_emit::set_current(seg, None);
                let r = with_notes9(seg, f.entry, |n| raise_emit::emit_t1_annotated(f, id, Some(&img), n));
                let _ = (ir::take_field_uses(), raise_emit::take_types(), raise_emit::take_dump());
                let x = raise_emit::take_facts();
                eprintln!("mkds_gen: why {:#X} ({seg}, pass {boundary_pass}/{poll_pass}): emission {:?}, escape {:?}", f.entry, r.err(), x.as_ref().map(|x| x.escape));
                for t in x.iter().flat_map(|x| x.calls.iter()) {
                    let d = sigs.iter().find(|(j, _)| jobs[**j].1.entry & !1 == t & !1).map(|(_, d)| (d.params, d.rets));
                    eprintln!("mkds_gen:   calls {t:#X}: sig {d:x?}, clobbers {:#06X}", clobbers.get(&(t & !1)).copied().unwrap_or(0xFFFF));
                }
            }
        }
        if std::env::var_os("MKDS_ROUND_STATS").is_some() {
            eprintln!("mkds_gen: final check: {} drop out (at {:.1}s)", bad.len(), t.elapsed().as_secs_f64());
        }
        if bad.is_empty() {
            break 'outer (sigs, rounds);
        }
        for i in bad {
            closed[i] = false;
            dropped.insert(i);
        }
        };
        // Opt-in natives take functions out of the direct call graph. Calls to a
        // function the default graph calls directly then become dispatches, and a dispatch is where an empty
        // slice budget ends the slice (and takes the pending IRQ), so the IRQ would move. Those calls are
        // emitted as `call_quiet`, which dispatches without that check (the default graph's behaviour).
        if matches!(std::env::var("MKDS_NATIVES").as_deref(), Ok("math" | "all")) || recomp::native::gameplay::enabled() {
            let base_excluded = direct_excluded_with(false, false);
            let mut base_closed: Vec<bool> = jobs.iter().zip(&facts).enumerate().map(|(i, ((_, f, _, _), x))| {
                x.as_ref().is_some_and(|x| x.escape.is_none()) && !base_excluded.contains(&(f.entry & !1)) && !dropped.contains(&i)
            }).collect();
            loop {
                let mut changed = false;
                for i in 0..jobs.len() {
                    if base_closed[i] && facts[i].as_ref().unwrap().calls.iter().any(|&t| reaches(&base_closed, &jobs[i].0, t).is_none()) {
                        base_closed[i] = false;
                        changed = true;
                    }
                }
                if !changed { break; }
            }
            let n_base = base_closed.iter().filter(|&&b| b).count();
            let mut quiet: HashMap<u32, Vec<String>> = HashMap::new();
            for i in 0..jobs.len() {
                if base_closed[i] && !closed[i] {
                    quiet.entry(jobs[i].1.entry).or_default().push(jobs[i].0.clone());
                }
            }
            eprintln!("mkds_gen: quiet calls: default graph has {n_base} closed functions, this one {}; {} entries dispatch quietly", closed.iter().filter(|&&b| b).count(), quiet.len());
            raise_emit::set_quiet(quiet);
        }
        let flag_locals = raise_emit::flag_locals_enabled();
        if flag_locals {
            let computed = sigs.keys().filter(|&&i| raise::direct_flag_observers(jobs[i].1.entry).1).count();
            let returned = sigs.keys().filter(|&&i| raise::direct_flag_observers(jobs[i].1.entry).0 != 0).count();
            eprintln!("mkds_gen: flag-locals guards: {computed} address-taken functions keep CPU flag emission; {returned} functions have caller-observed return flags");
        }
        {
            // CPU arguments can disappear as callees stop taking flags. The first
            // emission also identifies intrinsic bus use with all direct calls bus-free.
            let mut before = (0usize, 0usize);
            let mut after = (0usize, 0usize);
            let mut bus_sites = Vec::new();
            for round in 0..64 {
                raise_emit::set_direct(table(&sigs));
                let mut changed = false;
                after = (0, 0);
                let snapshot: Vec<(usize, raise_emit::DirectSig)> = sigs.iter().map(|(&i, d)| (i, d.clone())).collect();
                let found = par_map(snapshot.len(), |k| -> Result<raise_emit::Facts, String> {
                    let (i, d) = &snapshot[k];
                    let (seg, f, id, src) = &jobs[*i];
                    let img = image(src);
                    raise_emit::set_current(seg, Some(d.clone()));
                    with_notes9(seg, f.entry, |n| raise_emit::emit_t1_annotated(f, id, Some(&img), n))
                        .map_err(|e| format!("direct context arguments: {seg}/{id}: {e}"))?;
                    let x = raise_emit::take_facts().expect("direct function facts");
                    let _ = raise_emit::take_direct();
                    let _ = raise_emit::take_types();
                    let _ = raise_emit::take_dump();
                    let _ = ir::take_field_uses();
                    Ok(x)
                });
                for ((&i, d), x) in sigs.iter_mut().zip(found) {
                    let x = x?;
                    if round == 0 {
                        before.0 += x.cpu_before_flags as usize;
                        before.1 += x.flag_calls_before;
                        bus_sites.push((i, x.bus, x.calls));
                    }
                    after.0 += x.cpu as usize;
                    after.1 += x.flag_calls_after;
                    if flag_locals && d.cpu != x.cpu { d.cpu = x.cpu; changed = true; }
                }
                if !changed { break; }
                if round == 63 { return Err("flag-locals: CPU signatures did not converge".into()); }
            }
            propagate_bus_requirements(&mut sigs, bus_sites, |i, target| reaches(&closed, &jobs[i].0, target));
            raise_emit::set_direct(table(&sigs));
            if flag_locals {
                eprintln!("mkds_gen: flag-locals: {} direct functions; still using c: {} -> {}; R::*(c, ...) arithmetic sites: {} -> {}", sigs.len(), before.0, after.0, before.1, after.1);
            }
            let bus_free = sigs.values().filter(|d| !d.bus).count();
            let context_free = sigs.values().filter(|d| !d.bus && !d.cpu).count();
            eprintln!("mkds_gen: direct context arguments: {bus_free} functions omit the bus, {context_free} omit both the CPU and bus");
        }
        if raise_emit::typed_sig_enabled() {
            // typed signatures (default; MKDS_TYPED_SIG=0 opts out): which direct functions return to their unchanged `lr` (so it stays implicit),
            // and which parameters are `fx32` values; a printing change only
            raise_emit::set_typed_info(HashMap::new());
            let mut info: HashMap<String, raise_emit::TypedInfo> = HashMap::new();
            let snapshot: Vec<(usize, &raise_emit::DirectSig)> = sigs.iter().map(|(&i, d)| (i, d)).collect();
            let found = par_map(snapshot.len(), |k| -> Result<(String, raise_emit::TypedInfo), String> {
                let (i, d) = snapshot[k];
                let (seg, f, id, src) = &jobs[i];
                let img = image(src);
                raise_emit::set_current(seg, Some(d.clone()));
                with_notes9(seg, f.entry, |n| raise_emit::emit_t1_annotated(f, id, Some(&img), n))
                    .map_err(|e| format!("typed signatures: {seg}/{id}: {e}"))?;
                let x = raise_emit::take_facts().expect("direct function facts");
                let _ = raise_emit::take_direct();
                let _ = raise_emit::take_types();
                let _ = raise_emit::take_dump();
                let _ = ir::take_field_uses();
                Ok((d.name.clone(), raise_emit::TypedInfo { lr_implicit: x.lr_leaf && d.params >> 14 & 1 != 0, fx: x.fx_params }))
            });
            for r in found {
                let (name, ti) = r?;
                info.insert(name, ti);
            }
            let (lr, fx) = (info.values().filter(|i| i.lr_implicit).count(), info.values().filter(|i| i.fx != 0).count());
            eprintln!("mkds_gen: typed signatures: {} direct functions, {lr} with an implicit lr, {fx} with fx32 parameters", sigs.len());
            if poll_requested && poll_pass == 0 && boundary_pass == 0 {
                // the flat copies are emitted from this (pre-poll) graph: they print with these signatures
                flat_info = info.iter().map(|(k, v)| (format!("__poll_flat_{k}"), *v)).collect();
            }
            raise_emit::set_typed_info(info);
        }
        let sites: usize = (0..jobs.len())
            .filter_map(|i| facts[i].as_ref().map(|x| (i, x)))
            .map(|(i, x)| x.calls.iter().filter(|&&t| reaches(&closed, &jobs[i].0, t).is_some()).count())
            .sum();
        eprintln!("mkds_gen: no-spill: {} closed functions, signatures in {rounds} rounds, {sites} call sites call them directly ({:.1}s)", sigs.len(), t.elapsed().as_secs_f64());
        if boundary_pass == 0 {
            direct_before = sigs.len();
            before_entries.extend(sigs.keys().copied());
        }
        if boundary_pass == 1 {
            if before_entries.iter().any(|i| !sigs.contains_key(i)) {
                return Err("boundary selection lost an existing direct function".into());
            }
            eprintln!("mkds_gen: boundary: direct functions {direct_before} -> {} (boundary calls on)", sigs.len());
        }
        if poll_pass == 0 {
            poll_before[boundary_pass] = sigs.len();
            poll_before_entries[boundary_pass].extend(sigs.keys().copied());
        }
        if poll_pass == 1 {
            let lost = poll_before_entries[boundary_pass].iter().filter(|i| !sigs.contains_key(i)).count();
            eprintln!("mkds_gen: poll-direct: {lost} functions direct without polls are not direct with them (MKDS_BOUNDARY={boundary_pass})");
            eprintln!("mkds_gen: poll-direct: direct functions {} -> {} (MKDS_BOUNDARY={boundary_pass}); remaining reasons printed above", poll_before[boundary_pass], sigs.len());
        }
        own_sig.clear();
        for (i, d) in sigs {
            own_sig.insert((jobs[i].0.clone(), jobs[i].1.entry), d);
        }
        if poll_requested && poll_pass == 0 && boundary_pass == 0 {
            flat_sig = own_sig.iter().map(|(k, d)| {
                let mut d = d.clone(); d.name = format!("__poll_flat_{}", d.name); (k.clone(), d)
            }).collect();
        }
    }
        }
        if poll_requested { unsafe { std::env::set_var("MKDS_POLL_DIRECT", "1"); } }
        if boundary_requested { unsafe { std::env::set_var("MKDS_BOUNDARY", "1"); } }
    }
    if poll_selected { raise_emit::add_typed_info(std::mem::take(&mut flat_info)); }
    // `MKDS_DIRECT_LIST=<file>`: the direct functions (segment,entry), the dispatch-point baseline of a later build
    if let Some(path) = std::env::var_os("MKDS_DIRECT_LIST") {
        let mut rows: Vec<String> = own_sig.keys().map(|(s, e)| format!("{s},{e:#010X}")).collect();
        rows.sort();
        let _ = std::fs::write(&path, format!("segment,entry
{}
", rows.join("
")));
    }
    // Flat-mode copies (`*_flat_t1`, `direct::__poll_flat_*`) serve only flat dispatch (MKDS_FLAT=1, a diagnostic
    // mode: play runs in fibers, where every bus can suspend). They are about 30% of the generated code, so they are
    // emitted only on request (MKDS_FLAT_COPIES=1); without them flat dispatch falls back to the T0 functions.
    let flat_copies = std::env::var("MKDS_FLAT_COPIES").as_deref() == Ok("1");
    if poll_selected && !flat_copies {
        eprintln!("mkds_gen: flat-mode copies skipped (MKDS_FLAT_COPIES=1 emits them for MKDS_FLAT=1 diagnostics)");
    }
    let mut flat = if poll_selected && flat_copies { poll_flat::emit(&jobs, &image, &flat_sig) } else { HashMap::new() };
    if poll_selected {
        raise_emit::set_direct(poll_flat::table(&own_sig));
        raise_emit::set_boundary(poll_boundary);
    }
    // the type dump is taken per function and kept in job order
    let emitted = par_map(jobs.len(), |i| {
        let (seg, f, id, src) = &jobs[i];
        let img = image(src);
        raise_emit::set_current(seg, own_sig.get(&(seg.clone(), f.entry)).cloned());
        let lifted = lifted9(seg.clone(), f, id.clone(), &img);
        (lifted, raise_emit::take_dump())
    });
    for ((_, _, id, _), (mut lifted, dump)) in jobs.iter().zip(emitted) {
        TYPE_DUMP.lock().unwrap().extend(dump);
        if let Some(flat) = flat.remove(id) { poll_flat::attach(&mut lifted, flat); }
        funcs.push(lifted);
    }
    raise_emit::set_current("", None);
    raise_emit::set_needed(None);
    raise_emit::set_clobbers(None);
    if let Some(p) = std::env::var_os("MKDS_TYPE_DUMP") {
        let mut t = TYPE_DUMP.lock().unwrap().join("\n");
        t.push('\n');
        std::fs::write(&p, t).map_err(|e| format!("cannot write {}: {e}", Path::new(&p).display()))?;
    }
    if std::env::var_os("MKDS_FOLD_STATS").is_some() {
        eprintln!("mkds_gen: compare folding [no run, guarded, live after, live beyond cond, no form, folded] = {:?}", raise_emit::fold_stats());
        eprintln!("mkds_gen: flags as locals [compares, made locals, folded away] = {:?}", raise_emit::flag_stats());
    }
    // the ARM7 program keeps the per-function rule
    raise::set_flag_context(None);
    let (arm7_entry, arm7_secs) = build_support::arm7_sections(&rom)?;
    let mut arm7_ranges: Vec<(String, u32, u32)> = vec![("bios7".into(), 0x18, 0x18 + stub7.len() as u32)];
    arm7_ranges.extend(arm7_secs.iter().map(|s| (s.name.clone(), s.ram_address, s.ram_address + s.data.len() as u32)));
    let img7 = lift::Image {
        segs: std::iter::once((0x18u32, stub7.as_slice())).chain(arm7_secs.iter().map(|s| (s.ram_address, s.data.as_slice()))).collect(),
    };
    let seg7 = |a: u32| arm7_ranges.iter().find(|r| (r.1..r.2).contains(&(a & !1))).map(|r| r.0.clone());
    // every aligned word of the ARM7 image that points into its code is a pointer candidate
    // (handler tables live in data); discovery keeps only the ones that lift cleanly
    let words7: Vec<u32> = arm7_secs
        .iter()
        .flat_map(|s| s.data.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())))
        .filter(|&w| seg7(w).is_some())
        .collect();
    let funcs7 = lift::discover_program_with(&img7, &[arm7_entry, 0x18], &[], &words7, &|a| seg7(a).is_some(), MAX_FUNCTION_INSTRUCTIONS);
    let mut spans7: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    for (&entry, f) in &funcs7 {
        let seg = seg7(entry).expect("discovered inside a section");
        let id = format!("{seg}_{entry:08X}");
        let lo = f.insts.keys().next().copied().unwrap_or(entry) & !1;
        let hi = f.insts.iter().last().map(|(&a, d)| (a & !1) + d.size).unwrap_or(lo);
        spans7.entry(seg.clone()).or_default().push((lo, hi));
        extra.push(discovered_row(&seg, f));
        funcs.push(Lifted { arm7: true, segment: seg, entry, code: lift::emit_full(f, &id, Some(&img7), Some(&|d, jumped| rt::arm7_cycles(d, true, jumped)), raise()), t1: if raise() && std::env::var_os("MKDS_NO_T1").is_none() {
            let notes = raise_emit::Notes::NONE;
            raise_emit::emit_t1_full(f, &id, Some(&img7), &notes, Some(&|d, jumped| rt::arm7_cycles(d, true, jumped)))
        } else {
            Err("exact generation")
        }, t1_name: format!("f_{id}_t1"), id, fields: Vec::new(), direct: None });
    }

    // output directory: only create/replace our own previous output
    if args.out.exists() {
        let nonempty = std::fs::read_dir(&args.out).map_err(|e| e.to_string())?.next().is_some();
        if nonempty && !(args.out.join(MARKER).is_file() || args.out.join(OWNED).is_file()) {
            return Err(format!("{} is not empty and is not a previous generator output; refusing to use it", args.out.display()));
        }
    }
    std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?;
    std::fs::write(args.out.join(OWNED), "created by mkds_gen\n").map_err(|e| e.to_string())?;
    // an unfinished/replaced output must not look complete
    let _ = std::fs::remove_file(args.out.join(MARKER));
    if let Ok(dir) = std::fs::read_dir(&args.out) {
        for e in dir.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("part_") || n.starts_with("code_") || n == "lifted" || n == "game" || n == "layout" || n == "direct" || n.starts_with("direct_") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    // readable names as comments (ids and code unchanged)
    let mut named = 0usize;
    if !args.names.is_empty() {
        let mut texts = Vec::new();
        for p in &args.names {
            texts.push(std::fs::read_to_string(p).map_err(|e| format!("cannot read names table {}: {e}", p.display()))?);
        }
        let names = function_names(texts.iter().map(|t| t.as_str()))?;
        for f in funcs.iter_mut().filter(|f| !f.arm7) {
            if let Some(line) = names.get(&(f.segment.clone(), f.entry & !1)) {
                f.code = format!("// {line}\n{}", f.code);
                if let Ok(t1) = &f.t1 {
                    f.t1 = Ok(format!("/// {line}\n{t1}"));
                }
                if let Some(d) = &f.direct {
                    f.direct = Some(format!("/// {line}\n{d}"));
                }
                named += 1;
            }
        }
        let tables: Vec<String> = args.names.iter().map(|p| p.display().to_string()).collect();
        eprintln!("mkds_gen: {named} functions named from {}", tables.join(", "));
    }

    name_t1(&mut funcs);
    untyped_field_widths(&mut funcs);

    // one crate per game area (kart, item, menu, ...), split by emitted source size. The function
    // table keeps the original order, so only the place where the code lives changes.
    let recomp_dep = format!("recomp = {{ path = {} }}", toml_path(&recomp_path));
    let mut by_area: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
    for (i, f) in funcs.iter().enumerate() {
        by_area.entry(area_of(&f.t1_name, f.arm7)).or_default().push(i);
    }
    let mut parts: Vec<(String, Vec<usize>)> = Vec::new();
    for (area, idx) in &by_area {
        let mut chunks: Vec<Vec<usize>> = vec![Vec::new()];
        let mut cur = 0usize;
        for &i in idx {
            let f = &funcs[i];
            let len = f.code.len() + f.t1.as_ref().map_or(0, |t| t.len());
            if cur > 0 && cur + len > args.part_bytes {
                chunks.push(Vec::new());
                cur = 0;
            }
            cur += len;
            chunks.last_mut().unwrap().push(i);
        }
        let n = chunks.len();
        for (k, c) in chunks.into_iter().enumerate() {
            let name = if n == 1 { format!("code_{area}") } else { format!("code_{area}_{}", k + 1) };
            parts.push((name, c));
        }
    }
    let gen_id = generator_id();
    let rom_sha = info.sha256.clone();
    let meta_sha = sha_hex(&metadata_bytes);
    let mut table = format!(
        "//! Generated from the user's ROM: the lifted function table and its provenance.\n\
         pub const ROM_SHA256: &str = {rom_sha:?};\npub const METADATA_SHA256: &str = {meta_sha:?};\n\
         pub const GENERATOR_ID: &str = {gen_id:?};\npub const FUNCTION_COUNT: usize = {};\n\
         pub static LIFTED: &[recomp::mem::Lifted] = &[\n",
        funcs.iter().filter(|f| !f.arm7).count()
    );
    let mut table7 = String::from("/// The ARM7 program, found by whole-program discovery (no metadata), plus our ARM7 IRQ stub at 0x18.\npub static LIFTED7: &[recomp::mem::Lifted] = &[\n");
    let mut members = Vec::new();
    // Block 5.5: the direct variants of closed functions, in one crate (they only call each other)
    let direct_src: Vec<&str> = funcs.iter().filter_map(|f| f.direct.as_deref()).collect();
    let direct_dep = if direct_src.is_empty() { String::new() } else { "direct = { path = \"../direct\" }\n".to_string() };
    if !direct_src.is_empty() {
        let dir = args.out.join("direct");
        std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
        put(dir.join("Cargo.toml"), &format!("[package]\nname = \"direct\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\nlayout = {{ path = \"../layout\" }}\n"))?;
        let header = "//! Generated from the user's ROM: the game's functions as plain Rust, called directly with their\n//! registers as Rust arguments and results (Block 5.5, `--timing native`).\n#![allow(non_snake_case, non_upper_case_globals, unused, clippy::all)]\n#[allow(unused_imports)]\nuse layout::*;\n";
        // laid out like the original source when the dictionary has the original files
        let tree_csv = std::env::var_os("MKDS_SOURCE_FILES").map(PathBuf::from).unwrap_or_else(|| args.metadata.with_file_name("source_files.csv"));
        let tree = match std::env::var("MKDS_SOURCE_TREE").as_deref() {
            Ok("0") => None,
            _ => std::fs::read_to_string(&tree_csv).ok().map(|csv| source_tree(&funcs, &csv)),
        };
        if let Some(tree) = tree {
            let mut files: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
            // names by address, for docs that mention `sub_XXXXXXX` (an address with names in several
            // overlays is left unnamed)
            let mut by_addr: HashMap<u32, String> = HashMap::new();
            let mut dup: HashSet<u32> = HashSet::new();
            for ((_, a), n) in CALL_NAMES.get().into_iter().flatten() {
                if by_addr.insert(*a, n.clone()).is_some_and(|o| o != *n) {
                    dup.insert(*a);
                }
            }
            for a in dup {
                by_addr.remove(&a);
            }
            for (i, f) in funcs.iter().enumerate() {
                if let Some(d) = &f.direct {
                    let d = &polish_comments(d, &by_addr);
                    let module = tree.get(&i).cloned().unwrap_or_else(|| "other".to_string());
                    let origin = match tree.get(&i) {
                        Some(m) => {
                            let mut parts = m.rsplit('/');
                            let stem = parts.next().unwrap_or("").trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_').replace('_', " ");
                            let place = match parts.next().unwrap_or("") {
                                "object" => "course objects".to_string(),
                                "kart" => "karts".to_string(),
                                "item" => "items".to_string(),
                                "menu" => "menus and screens".to_string(),
                                "net" => "online and wireless play".to_string(),
                                "cpu_racer" => "computer-controlled racers".to_string(),
                                "misc" => "the game".to_string(),
                                p if m.starts_with("sdk/") => format!("Nintendo's {} library", p.replace('_', " ")),
                                p => format!("the game's {}", p.replace('_', " ")),
                            };
                            let mut c = stem.chars();
                            let title = c.next().map_or(String::new(), |x| x.to_uppercase().collect::<String>() + c.as_str());
                            format!("{title}: part of {place}.
//! One file of the original source ({}, from {:#010X}).", f.segment, f.entry & !1)
                        }
                        None => "Functions outside the known original source files.".to_string(),
                    };
                    files.entry(module).or_default().push((origin, d.clone()));
                }
            }
            let layout_names = root_names(&layout_crate(&funcs.iter().flat_map(|f| f.fields.iter().cloned()).collect()));
            if args.split_direct > 0 {
                let crates = split_direct(&files, args.split_direct);
                let names: Vec<String> = (0..crates.len()).map(|k| format!("direct_{:02}", k + 1)).collect();
                let fns_of: Vec<HashSet<String>> = crates.iter().map(|(f, _)| f.values().flatten().flat_map(|(_, c)| pub_fn_names(c)).collect()).collect();
                let mut facade = format!("{header}");
                let mut facade_deps = String::new();
                for (k, (crate_files, deps)) in crates.iter().enumerate() {
                    let kdir = args.out.join(&names[k]);
                    std::fs::create_dir_all(kdir.join("src")).map_err(|e| e.to_string())?;
                    let dep_lines: String = deps.iter().map(|&d| format!("{} = {{ path = \"../{}\" }}\n", names[d], names[d])).collect();
                    put(kdir.join("Cargo.toml"), &format!("[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\nlayout = {{ path = \"../layout\" }}\n{dep_lines}", names[k]))?;
                    let externs: HashSet<String> = deps.iter().flat_map(|&d| fns_of[d].iter().cloned()).collect();
                    let prelude: String = deps.iter().map(|&d| format!("#[allow(unused_imports)]\nuse {}::*;\n", names[d])).collect();
                    let khead = header.replacen("//! Generated from the user's ROM: the game's functions", &format!("//! Generated from the user's ROM, part {} of {}: the game's functions", k + 1, crates.len()), 1);
                    write_direct_tree(&kdir, &khead, crate_files, &layout_names, &externs, &prelude)?;
                    let _ = writeln!(facade, "pub use {}::*;", names[k]);
                    let _ = writeln!(facade_deps, "{} = {{ path = \"../{}\" }}", names[k], names[k]);
                    members.push(names[k].clone());
                }
                put(dir.join("Cargo.toml"), &format!("[package]\nname = \"direct\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\nlayout = {{ path = \"../layout\" }}\n{facade_deps}"))?;
                put(dir.join("src/lib.rs"), &facade)?;
                let biggest = crates.iter().map(|(f, _)| f.values().flatten().map(|(_, c)| c.len()).sum::<usize>()).max().unwrap_or(0);
                eprintln!("mkds_gen: direct code in {} source files, compiled as {} crates (largest {:.1} MB)", files.len(), crates.len(), biggest as f64 / 1e6);
            } else {
                write_direct_tree(&dir, header, &files, &layout_names, &HashSet::new(), "")?;
                eprintln!("mkds_gen: direct code in {} source files", files.len());
            }
        } else {
            let mut src = header.to_string();
            for d in &direct_src {
                src.push_str(d);
            }
            put(dir.join("src/lib.rs"), &drop_self_assignments(&src))?;
        }
        members.push("direct".to_string());
        eprintln!("mkds_gen: {} direct functions in crate direct", direct_src.len());
    }
    let mut part_of: HashMap<String, String> = HashMap::new();
    let mut deps = String::new();
    let mut bytes = 0usize;
    let mut table_rows: Vec<String> = vec![String::new(); funcs.len()];
    for (name, chunk) in parts.iter().filter(|(_, c)| !c.is_empty()) {
        let name = name.clone();
        let dir = args.out.join(&name);
        std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
        put(dir.join("Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\nlayout = {{ path = \"../layout\" }}\n{direct_dep}"))?;
        let mut src = String::from("//! Generated from the user's ROM (lifted machine code).\n#![allow(non_snake_case, non_upper_case_globals, unused, clippy::all)]\n#[allow(unused_imports)]\nuse layout::*;\n");
        for &i in chunk {
            let f = &funcs[i];
            part_of.insert(f.id.clone(), name.clone());
            src.push_str(&f.code);
            let t = &mut table_rows[i];
            if let Ok(t1) = &f.t1 {
                // listed first: the dispatcher maps a block to the first row that has it, so the
                // raised version runs at the entry and the translation everywhere else
                src.push_str(t1);
                let _ = writeln!(t, "    recomp::mem::Lifted {{ segment: {:?}, entry: {:#X}, blocks: &[{:#X}], insts: {name}::INSTS_{id}, f: {name}::{t1} }},", f.segment, f.entry, f.entry, id = f.id, t1 = f.t1_name);
            }
            let _ = writeln!(t, "    recomp::mem::Lifted {{ segment: {:?}, entry: {:#X}, blocks: {name}::BLOCKS_{id}, insts: {name}::INSTS_{id}, f: {name}::f_{id} }},", f.segment, f.entry, id = f.id);
        }
        let src = drop_self_assignments(&src);
        bytes += src.len();
        put(dir.join("src/lib.rs"), &src)?;
        let _ = writeln!(deps, "{name} = {{ path = \"../{name}\" }}");
        members.push(name);
    }
    // the table in the original function order: the dispatcher maps a block to the first row that has it
    for (f, r) in funcs.iter().zip(&table_rows) {
        (if f.arm7 { &mut table7 } else { &mut table }).push_str(r);
    }
    table.push_str("];\n");
    table7.push_str("];\n");
    table.push_str(&table7);
    let _ = writeln!(table, "pub const ARM7_FUNCTION_COUNT: usize = {};\npub const ARM7_ENTRY: u32 = {arm7_entry:#X};", funcs7.len());
    let names7: Vec<String> = arm7_ranges.iter().map(|r| format!("{:?}", r.0)).collect();
    let _ = writeln!(table, "/// Segments of `LIFTED7` (none is an overlay: dispatch them all).\npub const ARM7_SEGMENTS: &[&str] = &[{}];", names7.join(", "));
    // ARM7 code signatures: the bytes of every lifted ARM7 function (literal pools excluded), so a
    // host can check once after boot that the ARM7 code in memory is what was lifted
    table.push_str("/// ARM7 code signatures (same format as `SEGMENT_SIGS`); `bios7` is the runtime's own stub.\npub static ARM7_SIGS: &[recomp::residency::SegmentSig] = &[\n");
    for (seg, list) in spans7.iter_mut().filter(|(s, _)| s.as_str() != "bios7") {
        let (base, data) = arm7_secs.iter().find(|s| &s.name == seg).map(|s| (s.ram_address, &s.data)).unwrap();
        let _ = writeln!(table, "    recomp::residency::SegmentSig {{ segment: {seg:?}, ranges: &[");
        for (lo, hi) in merge(list) {
            let _ = writeln!(table, "        recomp::residency::CodeRange {{ start: {lo:#X}, len: {}, hash: {:#X} }},", hi - lo, fnv(&data[(lo - base) as usize..(hi - base) as usize]));
        }
        table.push_str("    ] },\n");
    }
    table.push_str("];\n");
    // overlay residency signatures: hash of every lifted function's bytes, merged into runs
    table.push_str("/// Overlay code signatures: an overlay is resident only if guest RAM matches all ranges.\npub static SEGMENT_SIGS: &[recomp::residency::SegmentSig] = &[\n");
    let mut sig_ranges = 0usize;
    // A ROM hack: every function apart, the main program's too (see where `spans` is rebuilt).
    let hack = !info.reference_match;
    for (seg, list) in spans.iter_mut().filter(|(seg, _)| seg.starts_with("ov9_") || hack) {
        let (base, data) = &images[seg];
        let _ = writeln!(table, "    recomp::residency::SegmentSig {{ segment: {seg:?}, ranges: &[");
        for (lo, hi) in if hack { list.iter().copied().collect::<BTreeSet<_>>().into_iter().collect() } else { merge(list) } {
            let hash = fnv(&data[(lo - base) as usize..(hi - base) as usize]);
            let _ = writeln!(table, "        recomp::residency::CodeRange {{ start: {lo:#X}, len: {}, hash: {hash:#X} }},", hi - lo);
            sig_ranges += 1;
        }
        table.push_str("    ] },\n");
    }
    table.push_str("];\n");
    let ldir = args.out.join("lifted");
    std::fs::create_dir_all(ldir.join("src")).map_err(|e| e.to_string())?;
    put(ldir.join("Cargo.toml"), &format!("[package]\nname = \"lifted\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\n{deps}"))?;
    put(ldir.join("src/lib.rs"), &table)?;
    members.push("lifted".into());
    // struct layouts and the field accessors the raised code calls
    let used: BTreeSet<(ir::FieldRef, ir::Access)> = funcs.iter().flat_map(|f| f.fields.iter().cloned()).collect();
    let ydir = args.out.join("layout");
    std::fs::create_dir_all(ydir.join("src")).map_err(|e| e.to_string())?;
    put(ydir.join("Cargo.toml"), &format!("[package]
name = \"layout\"
version = \"0.1.0\"
edition = \"2024\"

[dependencies]
{recomp_dep}
"))?;
    put(ydir.join("src/lib.rs"), &layout_crate(&used))?;
    members.push("layout".into());
    eprintln!("mkds_gen: {} field accessors in layout", used.len());
    if args.game {
        let builder = recomp_path.parent().unwrap().join("build_tool");
        let gdir = args.out.join("game");
        std::fs::create_dir_all(gdir.join("src")).map_err(|e| e.to_string())?;
        put(gdir.join("Cargo.toml"), &format!("[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{recomp_dep}\nlifted = {{ path = \"../lifted\" }}\nmkds_builder = {{ path = {} }}\n", toml_path(&builder)))?;
        put(gdir.join("src/main.rs"), concat!(
            "//! Generated boot probe: runs the user's ROM on the recompiled game code.\n",
            "//! `game <rom.nds> [budget_millions]` - refuses a ROM other than the one this was generated from.\n",
            "fn main() {\n",
            "    let mut a = std::env::args().skip(1);\n",
            "    let rom_path = a.next().unwrap_or_else(|| { eprintln!(\"usage: game <rom.nds> [budget_millions]\"); std::process::exit(1) });\n",
            "    let budget: u64 = a.next().and_then(|v| v.parse().ok()).unwrap_or(100);\n",
            "    let info = mkds_builder::rom::inspect_rom(std::path::Path::new(&rom_path)).unwrap_or_else(|e| { eprintln!(\"{}\", e.0); std::process::exit(1) });\n",
            "    if info.sha256 != lifted::ROM_SHA256 {\n",
            "        eprintln!(\"This build was generated from a different ROM (sha256 {}); regenerate for {}.\", lifted::ROM_SHA256, info.sha256);\n",
            "        std::process::exit(2);\n",
            "    }\n",
            "    let rom = std::fs::read(&rom_path).expect(\"cannot read the ROM\");\n",
            "    let image = mkds_builder::extract::arm9_main(&rom).expect(\"ARM9 binary\");\n",
            "    recomp::boot::probe(&rom, image, lifted::LIFTED, budget);\n",
            "}\n",
        ))?;
        members.push("game".into());
    }
    if let Some(lock) = &args.lockfile {
        let text = std::fs::read(lock).map_err(|e| format!("cannot read lockfile: {e}"))?;
        std::fs::write(args.out.join("Cargo.lock"), text).map_err(|e| e.to_string())?;
    }
    let list: Vec<String> = members.iter().map(|m| format!("\"{m}\"")).collect();
    // the direct crate is one codegen unit, as when it was one file: rustc never splits a module across
    // units, so the source tree would otherwise spread it over 16 and inline less (about 9% slower races)
    // (and so is each crate of a split direct crate)
    let direct_profile: String = members.iter().filter(|m| *m == "direct" || m.starts_with("direct_")).map(|m| format!("\n[profile.release.package.{m}]\ncodegen-units = 1\n")).collect();
    put(args.out.join("Cargo.toml"), &format!("[workspace]\nmembers = [{}]\nresolver = \"3\"\n\n[profile.release]\ncodegen-units = 16\ndebug = false\n{direct_profile}", list.join(", ")))?;
    if args.lockfile.is_some() {
        // Add the generated member crates to the copied lock without changing any pinned version,
        // so later `cargo build --locked [--offline]` runs reproduce the same dependency set.
        let status = std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(["update", "--workspace", "--offline", "--manifest-path"])
            .arg(args.out.join("Cargo.toml"))
            .status()
            .map_err(|e| format!("cannot run cargo to settle the lockfile: {e}"))?;
        if !status.success() {
            return Err("cargo could not settle the copied lockfile offline (are the dependencies cached?)".into());
        }
    }

    // coverage account
    let mut csv_out = String::from("status,segment,entry,mode,size,instructions,blocks,undecoded_sites,reason\n");
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut per_segment: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    let mut fallback_sites = 0usize;
    let mut fallback = Vec::new();
    for r in &rows {
        *counts.entry(r.status).or_default() += 1;
        *per_segment.entry(r.segment.clone()).or_default().entry(r.status).or_default() += 1;
        fallback_sites += r.undecoded.len();
        let _ = writeln!(csv_out, "{},{},{:#010X},{},{},{},{},{},{}", r.status, r.segment, r.entry, if r.thumb { "thumb" } else { "arm" }, r.size, r.insts, r.blocks, r.undecoded.len(), r.reason.replace([',', '\n', '\r'], " "));
        for (pc, word) in &r.undecoded {
            fallback.push(json!({"segment": r.segment, "function": format!("{:#010X}", r.entry), "pc": format!("{pc:#010X}"), "word": format!("{word:#010X}"), "category": "undecoded_instruction"}));
        }
    }
    let mut extra_counts: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    let mut fallback_sites7 = 0usize;
    for r in &extra {
        let e = extra_counts.entry(r.segment.clone()).or_default();
        *e = (e.0 + 1, e.1 + r.insts, e.2 + r.undecoded.len());
        fallback_sites7 += r.undecoded.len();
        let _ = writeln!(csv_out, "{},{},{:#010X},{},{},{},{},{},{}", r.status, r.segment, r.entry, if r.thumb { "thumb" } else { "arm" }, r.size, r.insts, r.blocks, r.undecoded.len(), r.reason);
        for (pc, word) in &r.undecoded {
            fallback.push(json!({"segment": r.segment, "function": format!("{:#010X}", r.entry), "pc": format!("{pc:#010X}"), "word": format!("{word:#010X}"), "category": "undecoded_instruction"}));
        }
    }
    let fallback_sites = fallback_sites + fallback_sites7;
    put(args.out.join("coverage.csv"), &csv_out)?;
    // block 4B tiers: which functions run raised (T1) and why the others stay exact translations
    let mut tiers = String::from("segment,entry,tier,name,part,reason
");
    let mut tier_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for f in &funcs {
        let (tier, reason) = match &f.t1 { Ok(_) => ("T1", ""), Err(r) => ("T0", *r) };
        *tier_counts.entry(if f.t1.is_ok() { "T1" } else { reason }).or_default() += 1;
        let part = part_of.get(&f.id).map(|s| s.as_str()).unwrap_or("");
        let name = if f.t1.is_ok() { f.t1_name.as_str() } else { "" };
        let _ = writeln!(tiers, "{},{:#010X},{tier},{name},{part},{reason}", f.segment, f.entry);
    }
    put(args.out.join("tiers.csv"), &tiers)?;
    eprintln!("mkds_gen: tiers {tier_counts:?}");
    let lifted_n = counts.get("lifted").unwrap_or(&0) + counts.get("lifted_with_fallback").unwrap_or(&0);
    let unaccounted = rows.len() - lifted_n;
    let complete = unaccounted == 0;
    let status = if !complete { "incomplete" } else if fallback_sites > 0 { "complete_with_interpreter_fallback" } else { "complete" };
    let mut report = json!({
        "status": status,
        "rom": {"path": info.path, "sha256": rom_sha, "game_code": info.game_code, "revision": info.revision, "arm9_sha256": info.arm9_sha256},
        "metadata": {"path": args.metadata.to_string_lossy(), "sha256": meta_sha, "entries": rows.len()},
        "generator_id": gen_id,
        "recomp_crate": recomp_path.to_string_lossy(),
        "lockfile_copied": args.lockfile.is_some(),
        "lift_cap": null,
        "counts": counts,
        "per_segment": per_segment,
        "lifted_functions": lifted_n,
        "named_functions": named,
        "rejected_or_absent_entries": unaccounted,
        "tiers": tier_counts,
        "undecoded_sites_left_to_interpreter": fallback_sites,
        "fallback_sites": fallback,
        "generated_source_bytes": bytes,
        "residency_signature_ranges": sig_ranges,
        "workspace_members": members,
        "rejected": rows.iter().filter(|r| !r.status.starts_with("lifted")).map(|r| json!({"status": r.status, "segment": r.segment, "entry": format!("{:#010X}", r.entry), "reason": r.reason})).collect::<Vec<_>>(),
        "service_replacements": "none declared by the generator; BIOS/SDK services are runtime concerns",
        "discovered": {
            "rule": "lift::discover_program: entry + calls + tail calls + literal/adr code pointers that lift with no undecodable site; IRQ stubs from rt.rs",
            "arm7_entry": format!("{arm7_entry:#010X}"),
            "arm7_sections": arm7_secs.iter().map(|s| json!({"name": s.name, "address": format!("{:#010X}", s.ram_address), "bytes": s.data.len()})).collect::<Vec<_>>(),
            "arm7_functions": funcs7.len(),
            "per_segment": extra_counts.iter().map(|(k, v)| (k.clone(), json!({"functions": v.0, "instructions": v.1, "undecoded_sites": v.2}))).collect::<BTreeMap<_, _>>(),
        },
    });
    if lift::timing_native() {
        report["timing"] = json!("native"); // Block 5.4: ARM9 code without the instruction budget
    }
    let (why, functions, slots) = raise_emit::take_stack_stats();
    if functions > 0 || !why.is_empty() {
        eprintln!("mkds_gen: stack-slot locals: {slots} slots in {functions} functions; the others by reason {why:?}");
    }
    put(args.out.join(MARKER), &serde_json::to_string_pretty(&report).unwrap())?;
    println!(
        "{status}: {lifted_n}/{} entries lifted in {} part crates ({:.1} MB), {fallback_sites} undecoded sites left to the interpreter -> {}",
        rows.len(),
        members.len() - 2 - args.game as usize - members.iter().filter(|m| *m == "direct" || m.starts_with("direct_")).count(),
        bytes as f64 / 1e6,
        args.out.display()
    );
    Ok(if complete || args.allow_incomplete { ExitCode::SUCCESS } else { ExitCode::from(2) })
}

/// The discovered functions that listed functions lead to, directly or through each other.
fn reached_functions(listed: &[Pending], found: &BTreeMap<u32, lift::Func>, img9: &lift::Image, image: &dyn Fn(&Pending) -> (u32, Vec<u8>)) -> BTreeSet<u32> {
    let mut images: HashMap<&str, (u32, Vec<u8>)> = HashMap::new();
    let mut work: Vec<u32> = Vec::new();
    for p in listed {
        let (base, data) = images.entry(p.segment.as_str()).or_insert_with(|| image(p));
        work.extend(lift::references(&p.func, &lift::Image::new(*base, data)).into_iter().map(|r| r.0));
    }
    let mut reached = BTreeSet::new();
    while let Some(t) = work.pop() {
        if let Some(f) = found.get(&t) {
            if reached.insert(t) {
                work.extend(lift::references(f, img9).into_iter().map(|r| r.0));
            }
        }
    }
    reached
}

/// Where calls return to when the called function moves its return address on (`add lr, lr, #n`, a hook that skips
/// some of its caller's instructions): each such call's return address plus `n`.
fn skipped_returns<'a>(funcs: impl Iterator<Item = &'a lift::Func> + Clone) -> Vec<u32> {
    let mut skips: HashMap<u32, Vec<u32>> = HashMap::new();
    for f in funcs.clone() {
        for d in f.insts.values() {
            if let arm::Inst::Dp { op: 4, rn: 14, rd: 14, op2, .. } = d.inst {
                let n = match op2 {
                    arm::Op2::Imm { imm8, rot } => imm8.rotate_right(rot * 2),
                    arm::Op2::Const(n) => n,
                    _ => continue,
                };
                skips.entry(f.entry).or_default().push(n);
            }
        }
    }
    let mut out = Vec::new();
    for f in funcs {
        for (&pc, d) in &f.insts {
            if let arm::Inst::Call { target } = d.inst {
                for n in skips.get(&target).into_iter().flatten() {
                    out.push(lift::Func::next(pc, d).wrapping_add(*n));
                }
            }
        }
    }
    out
}

/// Coverage row for a function found by the generator (no metadata entry): size = code span.
fn discovered_row(segment: &str, f: &lift::Func) -> Row {
    let lo = f.insts.keys().next().copied().unwrap_or(f.entry) & !1;
    let hi = f.insts.iter().last().map(|(&a, d)| (a & !1) + d.size).unwrap_or(lo);
    Row {
        status: "discovered",
        segment: segment.into(),
        entry: f.entry & !1,
        thumb: f.entry & 1 != 0,
        size: hi - lo,
        insts: f.insts.len(),
        blocks: f.blocks.len(),
        undecoded: f.undecoded.clone(),
        reason: String::new(),
    }
}

/// Sorted, overlapping/adjacent byte ranges merged.
fn merge(list: &mut [(u32, u32)]) -> Vec<(u32, u32)> {
    list.sort();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for &(lo, hi) in list.iter() {
        match merged.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    merged
}

/// FNV-1a 64, same as `recomp::residency::fnv1a64`.
fn fnv(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("mkds_gen: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listed function hooked twice: `b` to the hack's code (which branches back) and `bl` to code that skips one
    /// of the caller's instructions on return.
    #[test]
    fn rom_hack_hooks_lead_back_into_the_hooked_function() {
        let (main, hack) = (0x0200_0000u32, 0x021D_A340u32);
        let branch = |op: u32, from: u32, to: u32| op | (to.wrapping_sub(from + 8) >> 2 & 0x00FF_FFFF);
        let bytes = |words: &[u32]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        // main: bl hack; mov (skipped); b hack + 8; bx lr
        let m = bytes(&[branch(0xEB00_0000, main, hack), 0xE1A0_0000, branch(0xEA00_0000, main + 8, hack + 8), 0xE12F_FF1E]);
        // hack: add lr, lr, #4; bx lr / b main + 12
        let h = bytes(&[0xE28E_E004, 0xE12F_FF1E, branch(0xEA00_0000, hack + 8, main + 12)]);
        let func = lift::discover(&lift::Image::new(main, &m), main, Some((main, main + 16)), 100).unwrap();
        assert!(!func.insts.contains_key(&(main + 12)), "nothing in the function itself reaches the code behind the hook");
        let hack_img = lift::Image::new(hack, &h);
        let mut found: BTreeMap<u32, lift::Func> =
            [hack, hack + 8].into_iter().map(|e| (e, lift::discover(&hack_img, e, None, 100).unwrap())).collect();
        found.insert(hack + 4, lift::discover(&hack_img, hack + 4, None, 100).unwrap()); // led to by nothing
        assert_eq!(skipped_returns([&func].into_iter().chain(found.values())), [main + 8]);
        let listed = [Pending { row: 0, segment: "arm9_main".into(), lo: main, hi: main + 16, func, extra: BTreeSet::new() }];
        let all = lift::Image { segs: vec![(main, &m), (hack, &h)] };
        let reached = reached_functions(&listed, &found, &all, &|_| (main, m.clone()));
        assert_eq!(reached.into_iter().collect::<Vec<_>>(), [hack, hack + 8]);
        assert!(lift::references(&found[&(hack + 8)], &all).contains(&(main + 12, false)));
    }

    #[test]
    fn direct_bus_use_reaches_callers_through_cycles() {
        let mut signatures: BTreeMap<_, _> = (0..5).map(|i| (i, raise_emit::DirectSig {
            cpu: false, bus: false, params: 0, rets: 0, name: format!("function_{i}"),
        })).collect();
        let sites = [
            (0, false, vec![1]),
            (1, false, vec![0, 2]),
            (2, true, vec![]),
            (3, false, vec![4]),
            (4, false, vec![3]),
        ];
        propagate_bus_requirements(&mut signatures, sites, |_, target| Some(target as usize));
        assert_eq!(signatures.values().map(|d| d.bus).collect::<Vec<_>>(), [true, true, true, false, false]);
    }

    #[test]
    fn poll_context_exclusion_follows_callers_even_when_their_registers_are_preserved() {
        let root = 0x0200_E6ECu32;
        let caller = 0x0200_0000u32;
        let outer = caller + 0x20;
        let leaf = caller + 0x40;
        let make = |entry: u32, callee: Option<u32>| {
            let word = callee.map_or(0xE1A0_0000, |t|
                0xEB00_0000 | (t.wrapping_sub(entry + 8) >> 2 & 0x00FF_FFFF));
            let bytes: Vec<u8> = [word, 0xE12F_FF1E].iter().flat_map(|w| w.to_le_bytes()).collect();
            lift::discover(&lift::Image::new(entry, &bytes), entry, Some((entry, entry + 8)), 100).unwrap()
        };
        let funcs = [make(root, None), make(caller, Some(root)), make(outer, Some(caller)), make(leaf, None)];
        let jobs: Vec<_> = funcs.iter().map(|f| ("arm9_main".into(), f, String::new(), None)).collect();
        let facts = [vec![], vec![root], vec![caller], vec![]].into_iter().map(|calls|
            Some(raise_emit::Facts { calls, preserved: 0x2FF0, ..Default::default() })).collect::<Vec<_>>();
        let paths = poll_context_paths(&jobs, &facts);
        for e in [root, caller, outer] { assert!(paths.contains(&("arm9_main".into(), e))); }
        assert!(!paths.contains(&("arm9_main".into(), leaf)));
    }

    #[test]
    fn names_table_gives_one_comment_line_per_known_function() {
        let csv = "name,segment,ea,size,meaning\n\
                   sub_2000000,arm9_main,0x02000000,4,\"Copies a block, \"\"fast\"\"\nacross lines\"\n\
                   sub_2000010,arm9_main,0x02000010,4,\n\
                   OS_Init,arm9_main,0x02000021,8,\n";
        let names = function_names([csv]).unwrap();
        assert_eq!(names[&("arm9_main".to_string(), 0x0200_0000)], "sub_2000000: Copies a block, \"fast\" across lines");
        assert!(!names.contains_key(&("arm9_main".to_string(), 0x0200_0010)), "generic name, no meaning");
        assert_eq!(names[&("arm9_main".to_string(), 0x0200_0020)], "OS_Init", "Thumb bit ignored");
        assert!(function_names(["a,b\n1,2\n"]).is_err());
    }

    #[test]
    fn later_tables_override_only_what_they_fill_in() {
        let base = "address,segment,name,args,returns,notes
0x02000000,arm9_main,,a0:u32,void,copies words
";
        let refined = "address,segment,name,args,returns,notes
0x02000000,arm9_main,MI_CpuCopy32,,,
";
        let names = function_names([base, refined]).unwrap();
        assert_eq!(names[&("arm9_main".to_string(), 0x0200_0000)], "MI_CpuCopy32(a0:u32): copies words");
    }

    #[test]
    fn dictionary_rows_give_signature_and_notes() {
        let csv = "address,segment,size,name,kind,area,args,returns,status,confidence,notes\n\
                   0x02000000,arm9_main,4,,game,,,,described,guess,clears a flag\n\
                   0x02000010,arm9_main,4,FX_Div,sdk,,\"a:fx32, b:fx32\",fx32,native,likely,\n\
                   0x02000020,arm9_main,4,,game,,,,unknown,,\n";
        let names = function_names([csv]).unwrap();
        assert_eq!(names[&("arm9_main".to_string(), 0x0200_0000)], "sub_2000000: clears a flag");
        assert_eq!(names[&("arm9_main".to_string(), 0x0200_0010)], "FX_Div(a:fx32, b:fx32) -> fx32");
        assert!(!names.contains_key(&("arm9_main".to_string(), 0x0200_0020)));
    }
}

/// Drops lines like `r0 = r0;` (left by register moves onto themselves): they do nothing.
fn drop_self_assignments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        let t = line.trim();
        let is_self = t.strip_suffix(';').and_then(|a| a.split_once(" = ")).is_some_and(|(l, r)| {
            l == r && !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if !is_self {
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod self_assign_tests {
    #[test]
    fn drops_only_plain_self_assignments() {
        let src = "    r0 = r0;\n    r1 = r0;\n    c.r[0] = c.r[0];\n    sp = sp;\n";
        assert_eq!(super::drop_self_assignments(src), "    r1 = r0;\n    c.r[0] = c.r[0];\n");
    }

    #[test]
    fn split_direct_puts_callees_first_and_keeps_cycles_together() {
        use std::collections::BTreeMap;
        let f = |name: &str, calls: &str| (String::new(), format!("pub fn {name}() {{\n    {calls}\n}}\n"));
        let mut files: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        // top -> mid -> leaf; ping <-> pong (a cycle) -> leaf; a comment does not make a call
        files.insert("a".into(), vec![f("top", "mid();"), f("ping", "pong(); leaf();")]);
        files.insert("b".into(), vec![f("mid", "leaf(); // top()"), f("pong", "ping();"), f("leaf", "")]);
        let crates = super::split_direct(&files, 1);
        let crate_of = |name: &str| crates.iter().position(|(fs, _)| fs.values().flatten().any(|(_, c)| c.contains(&format!("pub fn {name}(")))).unwrap();
        assert!(crate_of("leaf") < crate_of("mid") && crate_of("mid") < crate_of("top"));
        assert_eq!(crate_of("ping"), crate_of("pong"));
        assert!(crate_of("leaf") < crate_of("ping"));
        // each crate depends only on earlier crates, and on every crate it calls into
        for (k, (_, deps)) in crates.iter().enumerate() {
            assert!(deps.iter().all(|&d| d < k), "crate {k} depends on a later crate: {deps:?}");
        }
        assert!(crates[crate_of("top")].1.contains(&crate_of("mid")));
        assert!(!crates[crate_of("mid")].1.contains(&crate_of("top")));
        // one large target keeps everything in one crate
        assert_eq!(super::split_direct(&files, usize::MAX).len(), 1);
    }
}
