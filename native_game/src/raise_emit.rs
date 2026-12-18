//! Block 4B: the T1 emitter. One raised Rust function per eligible guest function:
//! - registers are local variables (`r0`..`r12`, `sp`, `lr`); flags stay in `c`;
//! - single-use temporaries are folded ([`ir::fold_temps`]) and dead flags dropped ([`raise`]);
//! - control flow is structured: `if`, labeled blocks and `loop` with `break`/`continue`, laid out
//!   over the dominator tree as in "Beyond Relooper" (N. Ramsey, ICFP 2022).
//!
//! Exactness rules (the run must stay identical to T0, instruction for instruction):
//! - every original block start still pays its budget with the same charge;
//! - before anything that reads or writes `c.r` directly (calls, slice ends, SWI, MSR, block
//!   transfers, every exit) the locals are written back ("spill"), and read again afterwards
//!   ("reload");
//! - T1 is installed at the entry only. Leaving early is always safe: a call that returns somewhere
//!   unexpected, or a slice end in the flat runtime, spills and returns the pc, and the dispatcher
//!   continues in the T0 translation, which stays registered for every block.
use crate::ir::{self, CmpOp, Width, E, H, S};
use crate::lift::{Func, Image};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

#[path = "raise_emit_flags.rs"]
pub(crate) mod flag_locals;

#[path = "raise_emit_poll.rs"]
mod poll_direct;

#[path = "raise_emit_stack.rs"]
mod stack_locals;
pub use poll_direct::{enabled as poll_direct_enabled, set_irq_preserved as set_poll_irq_preserved};

pub fn flag_locals_enabled() -> bool { flag_locals::enabled() }

/// Why a function stays T0.
pub type Reason = &'static str;

struct Block {
    start: u32,
    insts: Vec<ir::Ins>,
    /// Internal successors (blocks of this function reached by a constant jump or by falling through).
    succ: Vec<u32>,
    /// The address after the last instruction, if control can fall through.
    falls_to: Option<u32>,
    charge: u32,
}

struct Ctx<'a> {
    blocks: &'a BTreeMap<u32, Block>,
    /// The named field accesses, per statement.
    fields: FieldMap,
    rpo: BTreeMap<u32, usize>,
    idom: BTreeMap<u32, u32>,
    merge: BTreeSet<u32>,
    header: BTreeSet<u32>,
    children: BTreeMap<u32, Vec<u32>>,
    names: &'a dyn Fn(u32) -> Option<String>,
    notes: &'a Notes<'a>,
    /// Block -> the cases of the compiled switch ending it.
    switches: &'a BTreeMap<u32, Vec<u32>>,
    /// Block start -> the flag writes a slice end there needs (flags held in locals).
    budget_flags: BTreeMap<u32, Vec<S>>,
    /// Block 5.4 (`--timing native`, ARM9 only): blocks pay no budget except poll points (loop headers and
    /// [`crate::lift::polls`]), which use `poll!` (the budget's slice-end check).
    native_timing: bool,
    /// Block 5.5: no-spill emission (see [`DirectSig`]).
    nospill: bool,
    /// Emitting a direct variant: exits return; full spill/reload macros are forbidden.
    selfn: bool,
    /// T3a: direct arithmetic flags live in Rust locals, with observable exit writes.
    local_flags: bool,
    /// Original computed jumps, retained for the exact dispatcher fallback.
    tail_fallback: BTreeMap<(u32, u32), E>,
    /// Registers the body may change: before a direct call, the ones the callee reads from `c.r` go back there.
    dirty: u16,
    /// Registers live after each constant call (by instruction address): the results a caller takes from `c.r`.
    live_after: HashMap<u32, u16>,
    /// The instruction being printed.
    ins: std::cell::Cell<u32>,
}

// ---------------------------------------------------------------------------------------------
// Block 5.5: fewer `spill!/reload!` (`--timing native` ARM9 builds only; `MKDS_SPILL=keep` turns it off).
//
// Without an instruction budget, IRQs and thread switches happen only at safe points (waits, poll
// points, interrupt-enable calls), and only code outside the raised function (the dispatch loop, an IRQ
// handler, a native, the BIOS) reads `c.r`. So:
// - block transfers (`push`/`pop`/`ldm`/`stm`) work on the locals directly (no `c.r` involved);
// - `msr` syncs only the banked registers (r8-r14) around the mode switch;
// - a call to a *closed* function (one that can reach no safe point and never leaves raised code: no
//   loops (they poll), no SWI, no coprocessor access, no unproven computed call or tail jump, no exception return,
//   and calls only closed functions) is a direct Rust call of its direct variant (`direct::name`), which
//   takes the registers it reads before writing them as arguments and returns the pc it returns to plus
//   every register it writes. Nothing can observe `c.r` while it runs, so nothing is spilled.
// The whole-program part (which functions are closed, their arguments and results) is computed by
// `mkds_gen` from the [`Facts`] each emission records, and handed back with [`set_direct`].
// Boundary calls (default; `MKDS_BOUNDARY=0` opts out) also admit constant dispatcher calls whose callee is certified to preserve
// r4-r11 and sp. Only its volatile inputs, sp and lr are synchronized; r4-r11 remain local.
// ---------------------------------------------------------------------------------------------

/// A closed function's direct variant: register masks (bit n = rn) of its arguments and results, and its
/// Rust name in the `direct` crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectSig {
    pub params: u16,
    pub rets: u16,
    pub name: String,
    /// Whether this variant still needs the CPU (default true unless proven otherwise).
    pub cpu: bool,
    /// Whether this variant needs guest memory or other bus operations.
    pub bus: bool,
}

impl DirectSig {
    fn call(&self, path: &str, registers: impl IntoIterator<Item = String>) -> String {
        let args: Vec<_> = takes_cpu(self).then_some("c").into_iter()
            .chain(self.bus.then_some("m"))
            .map(str::to_owned)
            .chain(registers)
            .collect();
        format!("{path}({})", args.join(", "))
    }
}

/// Dispatcher boundary facts. `params` includes volatile values passed through unchanged: they
/// must be synchronized too, since the boundary reloads all five volatile registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundarySig {
    pub params: u16,
    pub preserved: u16,
}

const CALLEE_SAVED: u16 = 0x2FF0; // r4-r11, sp
const VOLATILE: u16 = 0x100F; // r0-r3, r12
/// r4-r12, sp and lr: the registers a direct function reads from the CPU instead of taking them as parameters.
const IN_CPU: u16 = 0x7FF0;

/// Registers in the CPU (native builds, on by default, `MKDS_REGS_IN_CPU=0` opts out): a direct function takes only
/// r0-r3 as parameters. The saved registers, r12, sp and lr it reads come from `c.r`, which holds the caller's
/// values at every direct call: a caller writes back the ones it changed that the callee reads, and a function
/// that wrote back a register it keeps puts it back on the way out. Pushes still store the exact values.
pub fn regs_in_cpu_enabled() -> bool {
    nospill_enabled() && std::env::var("MKDS_REGS_IN_CPU").map_or(true, |v| v != "0")
}

/// The registers the direct function `d` reads from `c.r` (an implicit `lr` is never read).
fn in_cpu(d: &DirectSig) -> u16 {
    if !regs_in_cpu_enabled() { return 0; }
    let lr = if typed_sig_enabled() && typed_info(&d.name).lr_implicit { 1 << 14 } else { 0 };
    d.params & IN_CPU & !lr
}

/// The results of the direct function `d` it leaves in `c.r` instead of returning them (r4-r12, sp, lr).
fn rets_in_cpu(d: &DirectSig) -> u16 {
    if regs_in_cpu_enabled() { d.rets & IN_CPU } else { 0 }
}

/// Whether the direct function `d` takes the CPU: for flags and the like, or for the registers it keeps there.
fn takes_cpu(d: &DirectSig) -> bool {
    d.cpu || in_cpu(d) != 0 || rets_in_cpu(d) != 0
}

/// `body` without the moves of register `r` (local `name`) to and from the CPU: `c.r[12] = r12;`, `r12 = c.r[12];`.
fn strip_moves(body: &str, r: u8, name: &str) -> String {
    let pats = [format!("c.r[{r}] = {name};"), format!("{name} = c.r[{r}];")];
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        let mut t = line.to_string();
        for p in &pats {
            let mut from = 0;
            while let Some(k) = t[from..].find(p.as_str()).map(|k| k + from) {
                let b = t.as_bytes();
                if k > 0 && (b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_' || b[k - 1] == b'.') {
                    from = k + 1;
                    continue;
                }
                let end = if t[k + p.len()..].starts_with(' ') { k + p.len() + 1 } else { k + p.len() };
                t.replace_range(k..end, "");
                from = k;
            }
        }
        if t.trim().is_empty() && !line.trim().is_empty() { continue; }
        out.push_str(t.trim_end());
        out.push('\n');
    }
    out
}

/// `r12 = c.r[12]; ` for the registers in `regs`: results a direct callee left in the CPU.
fn read_back(regs: u16) -> String {
    mask_regs(regs).map(|r| format!("{} = c.r[{r}]; ", ir::reg_name(r))).collect()
}

/// The results of a call to `d` this function reads from `c.r` after it: the live ones (all of them in code that
/// is not direct, whose `c.r` must be exact when it leaves).
fn reads_after(c: &Ctx, d: &DirectSig, tail: bool) -> String {
    let live = if c.selfn && !tail { c.live_after.get(&c.ins.get()).copied().unwrap_or(0x7FFF) } else { 0x7FFF };
    read_back(rets_in_cpu(d) & live)
}

/// `c.r[4] = r4; c.r[13] = sp; ` for the registers in `regs`.
fn write_back(regs: u16) -> String {
    mask_regs(regs).map(|r| format!("c.r[{r}] = {}; ", ir::reg_name(r))).collect()
}

/// The text without its register moves to and from the CPU (`c.r[4] = r4;`, `r12 = c.r[12];`): what a body needs
/// the CPU for besides them.
fn without_read_backs(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(i) = rest.find(" = c.r[") {
        // the name before ` = c.r[`, then the digits and `];`
        let b = rest.as_bytes();
        let n = b[..i].iter().rev().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
        let starts_word = n > 0 && (i == n || !(b[i - n - 1].is_ascii_alphanumeric() || b[i - n - 1] == b'_' || b[i - n - 1] == b'.'));
        let tail = &rest[i + 7..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let end = tail[digits..].strip_prefix("];").filter(|_| digits > 0 && starts_word);
        match end {
            Some(r) => { out.push_str(&rest[..i - n]); rest = r.strip_prefix(' ').unwrap_or(r); }
            None => { out.push_str(&rest[..i + 7]); rest = &rest[i + 7..]; }
        }
    }
    out.push_str(rest);
    out
}

fn without_write_backs(body: &str) -> String {
    let owned = without_read_backs(body);
    let mut out = String::with_capacity(owned.len());
    let mut rest: &str = &owned;
    while let Some(i) = rest.find("c.r[") {
        let b = rest.as_bytes();
        let starts_word = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let tail = &rest[i + 4..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let skip = tail[digits..].strip_prefix("] = ").and_then(|v| {
            let n = v.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            if n == 0 || digits == 0 || !starts_word { return None; }
            v[n..].strip_prefix(';').map(|r| r.strip_prefix(' ').unwrap_or(r))
        });
        match skip {
            Some(r) => { out.push_str(&rest[..i]); rest = r; }
            None => { out.push_str(&rest[..i + 4]); rest = &rest[i + 4..]; }
        }
    }
    out.push_str(rest);
    out
}

/// Generator feature confined to native no-spill emission: on by default, `MKDS_BOUNDARY=0` opts out.
pub fn boundary_enabled() -> bool {
    nospill_enabled() && std::env::var("MKDS_BOUNDARY").map_or(true, |v| v != "0")
}

/// Per-segment calling-convention proofs, including rejected rows (with an incomplete mask).
pub fn set_boundary(map: HashMap<u32, Vec<(String, BoundarySig)>>) {
    BOUNDARY.with(|d| *d.borrow_mut() = map);
}

/// What an emission found (no-spill mode): why the function is not closed (`None`: it may be), the
/// functions it calls by constant address, and its register facts given the current [`set_direct`]
/// table: registers live at its entry and registers it writes (results of direct calls included).
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub escape: Option<&'static str>,
    pub calls: Vec<u32>,
    pub live_in: u16,
    pub written: u16,
    /// CPU use in the direct body, for the generator's signature fixed point.
    pub cpu: bool,
    /// Bus use in the direct body, including the current direct callee signatures.
    pub bus: bool,
    pub cpu_before_flags: bool,
    pub flag_calls_before: usize,
    pub flag_calls_after: usize,
    pub preserved: u16,
    pub boundary_params: u16,
    /// Typed signatures: a leaf that returns to its unchanged `lr` on every exit (so `lr` can stay implicit).
    pub lr_leaf: bool,
    /// Typed signatures: parameter registers stored unchanged into an `fx32` field.
    pub fx_params: u16,
    /// Independent IRQ proof: preservation plus no implicit saved-register inputs.
    /// Zero for computed/context paths, helpers, and unknown callees.
    pub irq_preserved: u16,
    pub polls: bool,
    /// Closed functions: (callee entry, registers live after the call) at each constant call, and for each
    /// tail jump the callee with this function's own needed results (its returns reach our callers).
    pub call_live: Vec<(u32, u16)>,
    /// Registers a call to this function may change (see [`set_clobbers`]).
    pub clobbers: u16,
    /// The bytes above its entry sp it uses (its stack arguments), when its stack use is known (see
    /// [`set_stack_args`]).
    pub stack_args: Option<u32>,
}

pub use stack_locals::{set_stack_args, take_stats as take_stack_stats};

/// Typed signatures (native builds, on by default, `MKDS_TYPED_SIG=0` opts out): a printing change only.
/// Parameters and results print as `Ptr<Struct>` / `Fx32` where the type rounds or the field types say so,
/// with the same bits.
pub fn typed_sig_enabled() -> bool {
    nospill_enabled() && std::env::var("MKDS_TYPED_SIG").map_or(true, |v| v != "0")
}

/// What the generator found about a direct function, for printing its signature and its calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TypedInfo {
    /// `lr` is not a parameter and no pc is returned: the function is a leaf returning to its `lr`.
    pub lr_implicit: bool,
    /// Parameter registers (bit n = rn) that print as `Fx32`.
    pub fx: u16,
}

/// Sets the typed-signature facts of the direct functions, by their `direct` crate name.
pub fn set_typed_info(map: HashMap<String, TypedInfo>) {
    TYPED_INFO.with(|t| *t.borrow_mut() = map);
}

pub fn add_typed_info(map: HashMap<String, TypedInfo>) {
    TYPED_INFO.with(|t| t.borrow_mut().extend(map));
}

fn typed_info(name: &str) -> TypedInfo {
    TYPED_INFO.with(|t| t.borrow().get(name).copied().unwrap_or_default())
}

/// Names a root alias must not take: the `layout` crate's own root items, and names the generated crates
/// (which `use layout::*`) or the layout crate itself use unqualified. A glob import shadows the prelude, and
/// a marker is a unit struct (a value too), so `Some`, `Ok`, `Clone` and the like are all taken.
const RESERVED_ALIASES: &[&str] = &[
    "Ptr", "Fx32", "T", "Self", "R", "Mem", "Bus", "Cpu", "PhantomData",
    "Option", "Some", "None", "Result", "Ok", "Err", "Box", "Vec", "String", "ToString", "ToOwned",
    "Copy", "Clone", "Send", "Sync", "Sized", "Unpin", "Drop", "Fn", "FnMut", "FnOnce", "AsyncFn", "AsyncFnMut",
    "AsyncFnOnce", "Default", "Eq", "PartialEq", "Ord", "PartialOrd", "Debug", "Hash", "Iterator",
    "IntoIterator", "DoubleEndedIterator", "ExactSizeIterator", "Extend", "FromIterator", "AsRef", "AsMut",
    "Into", "From", "TryFrom", "TryInto", "Future", "IntoFuture",
];

/// The `layout` crate's root alias of a struct's marker type (`Kart` for `kart::T`), if it gets one. The
/// other root items are `Ptr`, `Fx32` (reserved here) and the struct modules, whose names are lower case.
pub fn marker_alias(st: &str) -> Option<String> {
    let ok = st.starts_with(|c: char| c.is_ascii_uppercase()) && st.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !RESERVED_ALIASES.contains(&st);
    ok.then(|| st.to_string())
}

/// `Ptr<Kart>` for a struct with module `kart`.
fn ptr_type(st: &str, module: &str) -> String {
    format!("Ptr<{}>", marker_alias(st).unwrap_or_else(|| format!("{module}::T")))
}

/// The type a direct function's parameter register prints as.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    U32,
    Fx32,
    /// (struct, `Ptr<..>` type)
    Ptr(String, String),
}

fn param_kind(entry: u32, r: u8, info: TypedInfo, notes: &Notes) -> Kind {
    if let Some(st) = (notes.param_of)(entry, r) {
        if let Some(m) = (notes.module_of)(&st) {
            let ty = ptr_type(&st, &m);
            return Kind::Ptr(st, ty);
        }
    }
    if info.fx >> r & 1 != 0 { Kind::Fx32 } else { Kind::U32 }
}

fn ret_kind(entry: u32, r: u8, notes: &Notes) -> Kind {
    if r == 0 {
        if let Some(st) = (notes.ret_of)(entry) {
            if let Some(m) = (notes.module_of)(&st) {
                let ty = ptr_type(&st, &m);
                return Kind::Ptr(st, ty);
            }
        }
    }
    Kind::U32
}

impl Kind {
    fn ty(&self) -> String {
        match self {
            Kind::U32 => "u32".into(),
            Kind::Fx32 => "Fx32".into(),
            Kind::Ptr(_, t) => t.clone(),
        }
    }
    /// `raw` (a u32) as this kind.
    fn wrap(&self, raw: &str) -> String {
        match self {
            Kind::U32 => raw.to_string(),
            Kind::Fx32 => format!("Fx32::from_bits({raw})"),
            Kind::Ptr(..) => format!("Ptr::new({raw})"),
        }
    }
    /// A value of this kind as a u32.
    fn unwrap(&self, v: &str) -> String {
        match self {
            Kind::U32 => v.to_string(),
            Kind::Fx32 => format!("{v}.bits()"),
            Kind::Ptr(..) => format!("{v}.0"),
        }
    }
}

/// Whether `word` occurs in `text` as a whole identifier.
fn has_word(text: &str, word: &str) -> bool {
    let b = text.as_bytes();
    let id = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    text.match_indices(word).any(|(i, _)| (i == 0 || !id(b[i - 1])) && b.get(i + word.len()).is_none_or(|&c| !id(c)))
}

/// A leaf that returns to its unchanged `lr` on every exit.
fn lr_leaf(body: &str) -> bool {
    let exits = body.matches("exit!(").count();
    exits > 0 && exits == body.matches("exit!(iw(lr))").count() && !has_word(&body.replace("exit!(iw(lr))", ""), "lr")
}

thread_local! {
    /// Direct-callable functions: entry (exact, with the Thumb bit) -> (segment, signature) rows.
    static DIRECT: std::cell::RefCell<HashMap<u32, Vec<(String, DirectSig)>>> = std::cell::RefCell::new(HashMap::new());
    static BOUNDARY: std::cell::RefCell<HashMap<u32, Vec<(String, BoundarySig)>>> = std::cell::RefCell::new(HashMap::new());
    /// The segment of the function being emitted, and its own signature when it is closed (its direct
    /// variant is emitted, and its T1 entry becomes a wrapper).
    static CURRENT: std::cell::RefCell<(String, Option<DirectSig>)> = std::cell::RefCell::new((String::new(), None));
    static TYPED_INFO: std::cell::RefCell<HashMap<String, TypedInfo>> = std::cell::RefCell::new(HashMap::new());
    static LAST_FACTS: std::cell::RefCell<Option<Facts>> = const { std::cell::RefCell::new(None) };
    static LAST_DIRECT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Whether no-spill emission is on: `--timing native` and not `MKDS_SPILL=keep`.
pub fn nospill_enabled() -> bool {
    crate::lift::timing_native() && std::env::var("MKDS_SPILL").map_or(true, |v| v != "keep")
}

/// The tables an emission reads besides its arguments (all per thread): the generator copies them into its worker
/// threads so a function prints the same on any thread.
#[derive(Clone, Default)]
pub struct EmitState {
    direct: HashMap<u32, Vec<(String, DirectSig)>>,
    boundary: HashMap<u32, Vec<(String, BoundarySig)>>,
    typed_info: HashMap<String, TypedInfo>,
    current: (String, Option<DirectSig>),
    poll_irq_preserved: bool,
}

/// This thread's [`EmitState`].
pub fn emit_state() -> EmitState {
    EmitState {
        direct: DIRECT.with(|d| d.borrow().clone()),
        boundary: BOUNDARY.with(|d| d.borrow().clone()),
        typed_info: TYPED_INFO.with(|t| t.borrow().clone()),
        current: CURRENT.with(|c| c.borrow().clone()),
        poll_irq_preserved: poll_direct::irq_preserved(),
    }
}

/// Installs a copy of another thread's [`EmitState`] on this thread.
pub fn set_emit_state(s: &EmitState) {
    DIRECT.with(|d| *d.borrow_mut() = s.direct.clone());
    BOUNDARY.with(|d| *d.borrow_mut() = s.boundary.clone());
    TYPED_INFO.with(|t| *t.borrow_mut() = s.typed_info.clone());
    CURRENT.with(|c| *c.borrow_mut() = s.current.clone());
    poll_direct::set_irq_preserved(s.poll_irq_preserved);
}

/// Sets the direct-callable functions (see [`DirectSig`]).
pub fn set_direct(map: HashMap<u32, Vec<(String, DirectSig)>>) {
    DIRECT.with(|d| *d.borrow_mut() = map);
}

static NEEDED: std::sync::RwLock<Option<std::sync::Arc<HashMap<u32, u16>>>> = std::sync::RwLock::new(None);

/// Caller-read results (`MKDS_NEEDED_RETS=0` opts out): for each direct function (entry without the Thumb bit),
/// the registers some caller reads after it returns. A direct function returns only those of the registers it
/// writes; the others are dead in every caller. `None` (or an entry missing): every register is needed.
pub fn set_needed(map: Option<HashMap<u32, u16>>) {
    *NEEDED.write().unwrap() = map.map(std::sync::Arc::new);
}

static CLOBBERS: std::sync::RwLock<Option<std::sync::Arc<HashMap<u32, u16>>>> = std::sync::RwLock::new(None);

/// With [`set_needed`]: for each direct function, every register a call to it may change (what it writes,
/// its callees included, before results no caller reads are left out). Preservation proofs and liveness at
/// returns use these, so leaving a result out never hides a change.
pub fn set_clobbers(map: Option<HashMap<u32, u16>>) {
    *CLOBBERS.write().unwrap() = map.map(std::sync::Arc::new);
}

/// What a call to the direct function `entry` may change besides `rets`.
fn clobbers_for(entry: u32) -> u16 {
    note_read(entry);
    CLOBBERS.read().unwrap().as_ref().and_then(|m| m.get(&(entry & !1)).copied()).unwrap_or(0)
}

fn needed_for(entry: u32) -> u16 {
    note_read(entry);
    NEEDED.read().unwrap().as_ref().and_then(|m| m.get(&(entry & !1)).copied()).unwrap_or(0x7FFF)
}

thread_local! {
    static READS: std::cell::RefCell<Option<Vec<u32>>> = const { std::cell::RefCell::new(None) };
}

/// Starts recording, on this thread, every entry whose direct signature, calling convention, needed results or
/// clobbers an emission looks up (the generator's fixed points emit again only functions whose lookups changed).
pub fn track_reads() {
    READS.with(|r| *r.borrow_mut() = Some(Vec::new()));
}

/// The entries looked up since [`track_reads`] (without the Thumb bit), and stops recording.
pub fn take_reads() -> Vec<u32> {
    let mut v = READS.with(|r| r.borrow_mut().take()).unwrap_or_default();
    v.sort_unstable();
    v.dedup();
    v
}

fn note_read(entry: u32) {
    READS.with(|r| if let Some(v) = r.borrow_mut().as_mut() { v.push(entry & !1) });
}

static QUIET: std::sync::RwLock<Option<HashMap<u32, Vec<String>>>> = std::sync::RwLock::new(None);

/// Entries (exact, with the Thumb bit) the default native call graph calls directly but this one dispatches:
/// calls to them are emitted as `call_quiet` (see `Bus::call_quiet`). Empty unless an opt-in native set is on.
pub fn set_quiet(map: HashMap<u32, Vec<String>>) {
    *QUIET.write().unwrap() = Some(map);
}

fn quiet_for(target: u32) -> bool {
    let guard = QUIET.read().unwrap();
    let Some(map) = guard.as_ref() else { return false };
    let Some(rows) = map.get(&target) else { return false };
    let seg = CURRENT.with(|c| c.borrow().0.clone());
    rows.iter().any(|s| *s == seg) || rows.iter().any(|s| !s.starts_with("ov9_"))
}

/// Sets the segment of the next function emitted, and its signature if it is closed.
pub fn set_current(segment: &str, own: Option<DirectSig>) {
    CURRENT.with(|c| *c.borrow_mut() = (segment.to_string(), own));
}

/// The facts of the last emission (no-spill mode only).
pub fn take_facts() -> Option<Facts> {
    LAST_FACTS.with(|f| f.borrow_mut().take())
}

/// The direct variant the last emission produced (a closed function), for the `direct` crate.
pub fn take_direct() -> Option<String> {
    LAST_DIRECT.with(|f| f.borrow_mut().take())
}

/// The direct variant a call from the current function reaches at `target`: the caller's own segment, or
/// a segment that is always resident (not an overlay).
fn direct_for(target: u32) -> Option<DirectSig> {
    note_read(target);
    let seg = CURRENT.with(|c| c.borrow().0.clone());
    DIRECT.with(|d| {
        let d = d.borrow();
        let rows = d.get(&target)?;
        rows.iter().find(|(s, _)| *s == seg).or_else(|| rows.iter().find(|(s, _)| !s.starts_with("ov9_"))).map(|r| r.1.clone())
    })
}

fn convention_for(target: u32) -> Option<BoundarySig> {
    if !boundary_enabled() { return None; }
    note_read(target);
    let seg = CURRENT.with(|c| c.borrow().0.clone());
    BOUNDARY.with(|d| {
        let d = d.borrow();
        let rows = d.get(&target)?;
        rows.iter().find(|(s, _)| *s == seg)
            .or_else(|| rows.iter().find(|(s, _)| !s.starts_with("ov9_")))
            .map(|r| r.1.clone())
    })
}

/// A function entry in an overlay the caller does not share (overlays that load at the same address have no row the
/// caller can pick, so [`convention_for`] finds none): a jump there leaves for another function, which the
/// dispatcher finds in whichever overlay is loaded when the jump runs.
fn overlay_entry(target: u32) -> bool {
    boundary_enabled() && convention_for(target).is_none()
        && BOUNDARY.with(|d| d.borrow().get(&target).is_some_and(|rows| rows.iter().any(|(s, _)| s.starts_with("ov9_"))))
}

fn boundary_for(target: u32) -> Option<BoundarySig> {
    convention_for(target).filter(|d| d.preserved & CALLEE_SAVED == CALLEE_SAVED)
}

/// Full boundary calls (native builds, on by default, `MKDS_FULL_BOUNDARY=0` opts out): a direct function may also call a function that is not
/// proven to keep the saved registers. Around such a call it writes back every register it holds and reads
/// back the volatile ones and the saved ones it holds, which is what code without locals does at every call.
pub fn full_boundary_enabled() -> bool {
    boundary_enabled() && std::env::var("MKDS_FULL_BOUNDARY").map_or(true, |v| v != "0")
}

/// Calls through a register (with full boundary calls; `MKDS_ABI_CALLS=0` opts out): the callee is unknown, so it is
/// taken to follow the ARM calling convention, as every other call already is for its parameters: it reads
/// r0-r3 (and r12), may change them, and keeps r4-r11 and sp.
pub fn abi_calls_enabled() -> bool {
    full_boundary_enabled() && std::env::var("MKDS_ABI_CALLS").map_or(true, |v| v != "0")
}

/// Dispatch points (with full boundary calls; `MKDS_DISPATCH_POINTS=0` opts out): before a direct call, the check the
/// dispatch loop makes when it enters a function (a slice ends there once code was written or the budget is
/// used up), so slices end where they did when the call went through the dispatcher.
pub fn dispatch_points_enabled() -> bool {
    full_boundary_enabled() && std::env::var("MKDS_DISPATCH_POINTS").map_or(true, |v| v != "0")
}

/// The functions that were direct when the dispatch points were last placed (`segment,entry` rows, from
/// `MKDS_DIRECT_LIST`): every call to one of them already bypassed the dispatcher.
/// (rows, entries of the rows outside overlays)
static DISPATCH_BASELINE: std::sync::OnceLock<(HashSet<(String, u32)>, HashSet<u32>)> = std::sync::OnceLock::new();

pub fn set_dispatch_baseline(csv: &str) {
    let rows: HashSet<(String, u32)> = csv.lines().skip(1).filter_map(|l| {
        let (s, e) = l.split_once(',')?;
        Some((s.trim().to_string(), u32::from_str_radix(e.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()?))
    }).collect();
    let resident = rows.iter().filter(|(s, _)| !s.starts_with("ov9_")).map(|r| r.1).collect();
    let _ = DISPATCH_BASELINE.set((rows, resident));
}

/// Was the function at `entry` direct in the baseline: the caller's own row, or (a callee) the row a direct call
/// from `seg` reaches (its own segment's, else one outside overlays).
fn in_baseline(seg: &str, entry: u32, callee: bool) -> bool {
    // no baseline (unit tests): nothing to keep in step with
    let Some((rows, resident)) = DISPATCH_BASELINE.get() else { return true };
    rows.contains(&(seg.to_string(), entry)) || callee && resident.contains(&entry)
}

fn dispatch_point(c: &Ctx, target: u32) -> String {
    if !(c.selfn && dispatch_points_enabled()) { return String::new(); }
    // a call to a function that was already direct never reached the dispatcher (every caller called it directly)
    let seg = CURRENT.with(|x| x.borrow().0.clone());
    if in_baseline(&seg, target, true) { return String::new(); }
    // sp and lr as the IRQ entry needs them: the function's locals, else the values already in `c.r`
    let held = held_regs(c);
    let [sp, lr] = [13u8, 14].map(|r| if held >> r & 1 != 0 { ir::reg_name(r) } else { format!("c.r[{r}]") });
    if c.local_flags {
        format!("c.dispatch_point_with_flags(m, {target:#X}, {sp}, {lr}, [flag_n, flag_z, flag_c, flag_v]); ")
    } else {
        format!("c.dispatch_point(m, {target:#X}, {sp}, {lr}); ")
    }
}

/// The registers a function's body names (its locals).
fn held_regs(c: &Ctx) -> u16 {
    let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
    for b in c.blocks.values() {
        for ins in &b.insts {
            ins.stmts.iter().for_each(|s| regs_s(s, &mut used, &mut written));
            if let Some(g) = &ins.guard { regs_e(g, &mut used); }
        }
    }
    to_mask(&used.union(&written).copied().collect())
}

/// The parameters of a call that only a full boundary can make (none when a direct or checked one can).
fn full_for(target: u32) -> Option<u16> {
    if !full_boundary_enabled() || direct_for(target).is_some() || boundary_for(target).is_some() { return None; }
    Some(convention_for(target).map_or(VOLATILE, |d| d.params))
}

fn mask_regs(m: u16) -> impl Iterator<Item = u8> {
    (0..15u8).filter(move |i| m >> i & 1 != 0)
}

/// A plain block transfer (`push`, `pop`, `ldm`, `stm`; not the user-bank form): (load, pre, up, wb, rn, list).
fn plain_block(e: &E) -> Option<(bool, bool, bool, bool, u8, u16)> {
    if let E::Call(H::Block, a) = e {
        if let [_, _, E::Bool(load), E::Bool(pre), E::Bool(up), E::Bool(wb), E::Lit(rn), E::Hex(list), _] = a.as_slice() {
            return Some((*load, *pre, *up, *wb, *rn as u8, *list as u16));
        }
    }
    None
}

/// The statement is `pop {.., pc}`-like: a plain block load whose loaded pc is jumped to.
fn block_return(s: &S) -> Option<&E> {
    match s {
        S::IfSome(e, body) if plain_block(e).is_some() && matches!(body.as_slice(), [S::Goto(E::Iw(v))] if **v == E::Tmp(ir::Tmp::V)) => Some(e),
        _ => None,
    }
}

fn has_helper(e: &E, p: &dyn Fn(H) -> bool) -> bool {
    match e {
        E::Call(h, a) => p(*h) || a.iter().any(|x| has_helper(x, p)),
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => has_helper(a, p) || has_helper(b, p),
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => has_helper(a, p),
        E::Load { addr, .. } => has_helper(addr, p),
        _ => false,
    }
}

const BANKED: u16 = 0x7F00; // r8-r14

/// [`regs_s`] for no-spill emission: block transfers name their registers, direct calls read their
/// arguments and write their results, and `msr` reads and writes the banked registers in `all`.
fn regs_ext(s: &S, all: u16, used: &mut BTreeSet<u8>, written: &mut BTreeSet<u8>) {
    let blk = match s {
        S::Do(e) => plain_block(e),
        S::IfSome(e, _) if block_return(s).is_some() => plain_block(e),
        _ => None,
    };
    if let Some((load, _, _, wb, rn, list)) = blk {
        used.insert(rn);
        if wb {
            written.insert(rn);
        }
        for i in mask_regs(list) {
            if load { written.insert(i) } else { used.insert(i) };
        }
        return;
    }
    if let S::Call { target: E::Const(t), .. } | S::Goto(E::Const(t)) = s {
        if let Some(d) = direct_for(*t) {
            used.extend(mask_regs(d.params));
            written.extend(mask_regs(d.rets));
            return;
        }
        if let Some(d) = boundary_for(*t) {
            used.extend(mask_regs(d.params | 1 << 13 | 1 << 14));
            written.extend(mask_regs(VOLATILE));
            return;
        }
        // a jump counts only when it leaves for another function (a branch inside this one has no convention row)
        let leaves = matches!(s, S::Call { .. }) || convention_for(*t).is_some() || overlay_entry(*t);
        if let Some(params) = full_for(*t).filter(|_| leaves) {
            used.extend(mask_regs(all | params | 1 << 13 | 1 << 14));
            written.extend(mask_regs(VOLATILE | all & 0x0FF0));
            return;
        }
    }
    if let S::Call { target, .. } = s {
        if !matches!(target, E::Const(_)) && abi_calls_enabled() {
            regs_e(target, used);
            used.extend(mask_regs(VOLATILE | 1 << 13 | 1 << 14));
            written.extend(mask_regs(VOLATILE));
            return;
        }
    }
    if let S::Do(e) = s {
        if matches!(e, E::Call(H::Msr, _)) {
            used.extend(mask_regs(all & BANKED));
            written.extend(mask_regs(all & BANKED));
        }
    }
    regs_s(s, used, written);
}

fn to_mask(s: &BTreeSet<u8>) -> u16 {
    s.iter().filter(|&&i| i < 15).fold(0, |m, &i| m | 1 << i)
}

/// Inline code for a plain block transfer on the locals (as `R::block` does on `c.r`). For a load of the
/// pc, binds it to `v`.
fn inline_block(e: &E) -> String {
    let (load, pre, up, wb, rn, list) = plain_block(e).unwrap();
    let E::Call(_, a) = e else { unreachable!() };
    let n = list.count_ones();
    let start: i64 = match (up, pre) {
        (true, false) => 0,
        (true, true) => 4,
        (false, false) => -4 * (n as i64 - 1),
        (false, true) => -4 * n as i64,
    };
    let off = |k: i64| -> String {
        match k {
            0 => "ea".into(),
            k if k > 0 => format!("ea.wrapping_add({k:#X})"),
            k => format!("ea.wrapping_sub({:#X})", -k),
        }
    };
    // the readable form, when the base register is not one of the words: `[r4, lr] = R::load_words(m, sp);
    // sp = sp.wrapping_add(0x8);` and `sp = sp.wrapping_sub(0x8); R::store_words(m, sp, [r4, lr]);`
    // (same reads and writes, in the same order, as the form below)
    if list >> rn & 1 == 0 && (load || list & 0x8000 == 0) {
        let base = ir::reg_name(rn);
        let words: Vec<String> = (0..16u8).filter(|i| list >> i & 1 != 0)
            .map(|i| if i == 15 { "v".to_string() } else { ir::reg_name(i) }).collect();
        let step = |k: i64| -> String {
            match k {
                0 => base.clone(),
                k if k > 0 => format!("{base}.wrapping_add({k:#X})"),
                k => format!("{base}.wrapping_sub({:#X})", -k),
            }
        };
        let end = if up { 4 * n as i64 } else { -4 * n as i64 };
        let transfer = |at: &str| if load {
            format!("[{}] = R::load_words(m, {at});", words.join(", "))
        } else {
            format!("R::store_words(m, {at}, [{}]);", words.join(", "))
        };
        let mut s = if wb && start == end {
            // a push: the base moves first and the words go where it now points
            format!("{base} = {}; {}", step(end), transfer(&base))
        } else if wb {
            format!("{} {base} = {};", transfer(&step(start)), step(end))
        } else {
            transfer(&step(start))
        };
        if load && list & 0x8000 != 0 {
            s = format!("let v: u32; {s}");
        }
        return s;
    }
    let mut s = format!("{{ let ea = {}; ", ir::reg_name(rn));
    let mut k = start;
    for i in 0..16u8 {
        if list >> i & 1 == 0 {
            continue;
        }
        let at = off(k);
        if load {
            let to = if i == 15 { "v".to_string() } else { ir::reg_name(i) };
            let _ = write!(s, "{to} = m.r32({at} & !3); ");
        } else {
            let v = if i == 15 { ir::expr_locals(&a[8]) } else { ir::reg_name(i) };
            let _ = write!(s, "m.w32({at} & !3, {v}); ");
        }
        k += 4;
    }
    if wb {
        let _ = write!(s, "{} = {}; ", ir::reg_name(rn), off(if up { 4 * n as i64 } else { -4 * n as i64 }));
    }
    s.push('}');
    if load && list & 0x8000 != 0 {
        s = format!("let v: u32; {s}");
    }
    s
}

/// A register's value in [`preserved_regs`]: its value at the entry, the entry sp plus an offset, unknown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sym {
    Entry(u8),
    /// The entry value, unless an `msr` in between switched the register bank.
    Banked(u8),
    Sp(i64),
    Unk,
}

#[derive(Clone, PartialEq)]
struct SymState {
    regs: [Sym; 15],
    slots: BTreeMap<i64, Sym>,
}

impl SymState {
    fn join(&mut self, o: &SymState) {
        for i in 0..15 {
            if self.regs[i] != o.regs[i] {
                self.regs[i] = Sym::Unk;
            }
        }
        self.slots.retain(|k, v| o.slots.get(k) == Some(v));
    }
    fn eval(&self, e: &E) -> Sym {
        match e {
            E::Reg(i) if *i < 15 => self.regs[*i as usize],
            E::Bin(op @ (ir::Bin::Add | ir::Bin::Sub), a, b) => match (self.eval(a), &**b) {
                (Sym::Sp(k), E::Const(c)) => Sym::Sp(if *op == ir::Bin::Add { k + *c as i32 as i64 } else { k - *c as i32 as i64 }),
                _ => Sym::Unk,
            },
            E::Bin(ir::Bin::And, a, k) if matches!(**k, E::Not(_)) => self.eval(a),
            _ => Sym::Unk,
        }
    }
}

/// Block 5.5, the T1 calling-convention check: the registers of r4-r11 and sp a closed function gives back
/// unchanged on every return (saved by a push and restored by the matching pop, or never written), so its
/// direct variant does not return them. Values are followed through the function's own stack slots
/// (offsets from the entry sp); stores through other pointers are assumed not to hit those slots (the
/// calling convention: nothing else writes a frame's saved registers). `kept(target)`: the registers a
/// direct callee keeps. Ordinary closed functions need one reverse-postorder pass;
/// boundary and poll-direct proofs also join loop back edges to convergence.
fn preserved_regs(blocks: &BTreeMap<u32, Block>, order: &[u32], entry: u32, all: u16, switches: &BTreeMap<u32, Vec<u32>>, kept: &dyn Fn(u32) -> Option<u16>, boundary: bool) -> (u16, bool) {
    let thumb = entry & 1;
    let internal = |t: u32| blocks.contains_key(&((t & !1) | thumb));
    let mut start = SymState { regs: std::array::from_fn(|i| Sym::Entry(i as u8)), slots: BTreeMap::new() };
    start.regs[13] = Sym::Sp(0);
    let mut ins_state: BTreeMap<u32, SymState> = BTreeMap::new();
    ins_state.insert(entry, start);
    let mut keep: u16 = 0x2FF0; // r4-r11, sp
    // every return goes to the link register's entry value
    let mut ret_ok = true;
    let check = |st: &SymState, keep: &mut u16| {
        if boundary && mask_regs(VOLATILE).any(|r| matches!(st.regs[r as usize], Sym::Entry(4..=11))) {
            *keep = 0;
        }
        for r in 4..12u8 {
            if st.regs[r as usize] != Sym::Entry(r) {
                *keep &= !(1 << r);
            }
        }
        if st.regs[13] != Sym::Sp(0) {
            *keep &= !(1 << 13);
        }
    };
    // one statement on one path's state; `None` once the path has left (a jump or a return)
    let dball = std::env::var("MKDS_NOSPILL_DEBUG").as_deref() == Ok("all");
    let dbg = std::env::var("MKDS_NOSPILL_DEBUG").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) == Some(entry & !1);
    let step = |st: &mut Option<SymState>, s: &S, b: u32, ins_state: &mut BTreeMap<u32, SymState>, keep: &mut u16, ret_ok: &mut bool| {
        let Some(x) = st.as_mut() else { return };
        if boundary {
            // Saving an incoming saved register in our frame is allowed. Using it as an
            // implicit argument is not: a narrow caller keeps that value only in its locals.
            let saves = matches!(s, S::Store { addr, val, .. }
                if matches!(x.eval(addr), Sym::Sp(_)) && matches!(x.eval(val), Sym::Entry(4..=11)));
            // Block transfers carry their registers as literals, which `regs_s` does not see: a
            // transfer whose base is not sp reads/writes through its list and base; an unplain one is unknown.
            let blk = match s { S::Do(e) | S::IfSome(e, _) | S::SetReg(_, e) => Some(e), _ => None };
            if let Some(e @ E::Call(H::Block, _)) = blk {
                match plain_block(e) {
                    None => *keep = 0,
                    Some((load, _, _, _, rn, list)) => {
                        let entry = |r: usize| matches!(x.regs[r], Sym::Entry(4..=11));
                        let sp_base = matches!(x.regs[rn as usize], Sym::Sp(_));
                        if entry(rn as usize) && !sp_base { *keep = 0; }
                        if !load && !sp_base && (0..16).any(|r| list >> r & 1 != 0 && entry(r)) { *keep = 0; }
                    }
                }
            }
            if !saves {
                let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
                regs_s(s, &mut used, &mut written);
                if let S::Call { target, .. } = s {
                    if !matches!(target, E::Const(_)) { used.extend(mask_regs(VOLATILE)); }
                }
                if let S::Call { target: E::Const(t), .. } = s {
                    used.extend(mask_regs(convention_for(*t).map_or(VOLATILE, |d| d.params)));
                    // a full boundary writes back every register it holds
                    if full_for(*t).is_some() { used.extend(0..15); }
                }
                if used.iter().any(|&r| r < 15 && matches!(x.regs[r as usize], Sym::Entry(4..=11))) {
                    *keep = 0;
                }
            }
        }
        // the pc a block load returns to, read before the load changes the state
        if let Some(e) = block_return(s) {
            let (_, pre, up, _, rn, list) = plain_block(e).unwrap();
            let n = list.count_ones() as i64;
            let first = match (up, pre) {
                (true, false) => 0,
                (true, true) => 4,
                (false, false) => -4 * (n - 1),
                (false, true) => -4 * n,
            };
            let v = match x.regs[rn as usize] {
                Sym::Sp(o) => x.slots.get(&(o + first + 4 * (n - 1))).copied().unwrap_or(Sym::Unk),
                _ => Sym::Unk,
            };
            *ret_ok &= matches!(v, Sym::Entry(14) | Sym::Banked(14));
            if !matches!(v, Sym::Entry(14) | Sym::Banked(14)) && dball { eprintln!("retfail {entry:#X} block {b:#X} pop pc {v:?} sp {:?}", x.regs[13]); }
            if dbg { eprintln!("retdbg {b:#X} pop pc {v:?} regs {:?}", x.regs); }
        }
        if let S::Goto(e) = s {
            if let E::Const(t) = e {
                if !internal(*t) {
                    // A tail callee returns using our current lr, without setting a new one.
                    *ret_ok &= matches!(x.regs[14], Sym::Entry(14) | Sym::Banked(14));
                }
            }
            if !matches!(e, E::Const(_)) && !switches.contains_key(&b) {
                let t = match e {
                    E::Iw(y) => &**y,
                    y => y,
                };
                *ret_ok &= matches!(x.eval(t), Sym::Entry(14) | Sym::Banked(14));
                if !matches!(x.eval(t), Sym::Entry(14) | Sym::Banked(14)) && dball { eprintln!("retfail {entry:#X} block {b:#X} goto {t:?} = {:?}", x.eval(t)); }
                if dbg { eprintln!("retdbg {b:#X} goto {:?} = {:?} regs {:?} slots {:?}", t, x.eval(t), x.regs, x.slots); }
            }
        }
        if let S::Goto(E::Const(t)) = s {
            if !internal(*t) {
                step_sym(x, &S::Call { target: E::Const(*t), ret: 0 }, all, kept);
            }
        } else {
            step_sym(x, s, all, kept);
        }
        match s {
            S::Goto(E::Const(t)) if internal(*t) => {
                let t = (t & !1) | thumb;
                match ins_state.get_mut(&t) {
                    Some(y) => y.join(x),
                    None => {
                        ins_state.insert(t, x.clone());
                    }
                }
                *st = None;
            }
            S::Goto(_) | S::IfSome(..) | S::ExcReturn(_) => {
                check(x, keep);
                *st = None;
            }
            _ => {}
        }
    };
    let join = |a: Option<SymState>, b: Option<SymState>| match (a, b) {
        (None, y) | (y, None) => y,
        (Some(mut a), Some(b)) => {
            a.join(&b);
            Some(a)
        }
    };
    // may the statement change the flags a condition reads? (Guards are folded forms of the instruction's
    // condition on the current flags; a compare made into flag locals writes `fa`/`fb`/`fz`.)
    let invalidates = |s: &S, _guard: &Option<E>| -> bool {
        if matches!(s, S::Do(e) if plain_block(e).is_some()) {
            return false;
        }
        crate::raise::stmt_flags(s).1 != 0
            || matches!(s, S::Call { .. } | S::IfSome(..) | S::ExcReturn(_))
            || matches!(s, S::Do(e) | S::SetReg(_, e) if syncs(e))
            || matches!(s, S::Let(ir::Tmp::Fa | ir::Tmp::Fb | ir::Tmp::Fz, _))
    };
    // Boundary callees and poll-direct bodies may contain loops. Join back edges until the symbolic inputs settle;
    // a one-pass proof could miss a register changed on a later iteration.
    for _round in 0..64 {
    let before = ins_state.clone();
    for &b in order {
        let Some(st0) = ins_state.get(&b).cloned() else { continue };
        let blk = &blocks[&b];
        // path-sensitive for one condition at a time: `st` is the path where the current condition holds,
        // `alt` the one where it does not (instructions with the same condition share one split)
        let mut st = Some(st0);
        let mut alt: Option<(String, Option<SymState>, Option<E>)> = None;
        for ins in &blk.insts {
            if boundary {
                if let Some(g) = &ins.guard {
                    let mut used = BTreeSet::new();
                    regs_e(g, &mut used);
                    if st.as_ref().is_some_and(|s| used.iter().any(|&r|
                        r < 15 && matches!(s.regs[r as usize], Sym::Entry(4..=11)))) {
                        keep = 0;
                    }
                }
            }
            let cond = ins.cond != 14 || ins.guard.is_some();
            if cond {
                let key = if ins.cond != 14 { ins.cond.to_string() } else { format!("{:?}", ins.guard) };
                if alt.as_ref().map(|a| &a.0) != Some(&key) {
                    if let Some((_, o, _)) = alt.take() {
                        st = join(st, o);
                    }
                    alt = Some((key, st.clone(), ins.guard.clone()));
                }
                let mut inv = false;
                for s in &ins.stmts {
                    step(&mut st, s, b, &mut ins_state, &mut keep, &mut ret_ok);
                    inv |= invalidates(s, &ins.guard);
                }
                if inv {
                    if let Some((_, o, _)) = alt.take() {
                        st = join(st, o);
                    }
                }
            } else {
                for s in &ins.stmts {
                    if alt.as_ref().is_some_and(|a| invalidates(s, &a.2)) {
                        let (_, o, _) = alt.take().unwrap();
                        st = join(st, o);
                    }
                    step(&mut st, s, b, &mut ins_state, &mut keep, &mut ret_ok);
                    if let Some((_, o, _)) = alt.as_mut() {
                        step(o, s, b, &mut ins_state, &mut keep, &mut ret_ok);
                    }
                }
            }
        }
        if let Some((_, o, _)) = alt.take() {
            st = join(st, o);
        }
        let Some(st) = st else { continue };
        if let Some(t) = blk.falls_to {
            if internal(t) {
                let t = (t & !1) | thumb;
                match ins_state.get_mut(&t) {
                    Some(x) => x.join(&st),
                    None => {
                        ins_state.insert(t, st.clone());
                    }
                }
            } else {
                check(&st, &mut keep);
                if dball { eprintln!("retfail {entry:#X} block {b:#X} falls out"); }
                ret_ok = false;
            }
        }
    }
    if !(boundary || poll_direct_enabled()) || ins_state == before { return (keep, ret_ok); }
    }
    (0, false)
}

fn step_sym(st: &mut SymState, s: &S, all: u16, kept: &dyn Fn(u32) -> Option<u16>) {
    let blk = match s {
        S::Do(e) => plain_block(e),
        S::IfSome(e, _) if block_return(s).is_some() => plain_block(e),
        _ => None,
    };
    if let Some((load, pre, up, wb, rn, list)) = blk {
        let base = st.regs[rn as usize];
        let n = list.count_ones() as i64;
        let first = match (up, pre) {
            (true, false) => 0,
            (true, true) => 4,
            (false, false) => -4 * (n - 1),
            (false, true) => -4 * n,
        };
        let mut k = 0;
        for i in 0..16u8 {
            if list >> i & 1 == 0 {
                continue;
            }
            let at = match base {
                Sym::Sp(o) => Some(o + first + 4 * k),
                _ => None,
            };
            if load {
                if i < 15 {
                    st.regs[i as usize] = at.and_then(|a| st.slots.get(&a).copied()).unwrap_or(Sym::Unk);
                }
            } else if let Some(a) = at {
                let v = if i < 15 { st.regs[i as usize] } else { Sym::Unk };
                st.slots.insert(a, v);
            }
            k += 1;
        }
        if wb {
            st.regs[rn as usize] = match base {
                Sym::Sp(o) => Sym::Sp(if up { o + 4 * n } else { o - 4 * n }),
                _ => Sym::Unk,
            };
        }
        return;
    }
    match s {
        S::SetReg(i, e) if *i < 15 => {
            let v = match e {
                E::Load { w: Width::B32, addr, .. } => match st.eval(addr) {
                    Sym::Sp(a) => st.slots.get(&a).copied().unwrap_or(Sym::Unk),
                    _ => Sym::Unk,
                },
                E::Call(H::Ldr, a) if a.len() == 2 => match st.eval(&a[1]) {
                    Sym::Sp(a) if a % 4 == 0 => st.slots.get(&a).copied().unwrap_or(Sym::Unk),
                    _ => Sym::Unk,
                },
                e => st.eval(e),
            };
            st.regs[*i as usize] = v;
        }
        S::Store { w, addr, val } => {
            if let Sym::Sp(a) = st.eval(addr) {
                let a = a & !3;
                if *w == Width::B32 {
                    let v = st.eval(val);
                    st.slots.insert(a, v);
                } else {
                    st.slots.insert(a, Sym::Unk);
                }
            }
        }
        S::Call { target: E::Const(t), .. } => {
            let d = direct_for(*t);
            // Poll-direct's ABI admits only ordinary stack-preserving returns.
            // Even the full context spill returns sp as a value, but does not
            // make the caller's saved stack slots unknown to this proof.
            let direct_sp = poll_direct_enabled() && d.is_some();
            let proof = kept(*t);
            let keeps = proof.unwrap_or(0);
            // not (yet) in the direct table: the calling convention's clobbers (checked once it is)
            let mut rets = d.map_or_else(|| {
                if proof.is_some() { 0x500F | (CALLEE_SAVED & !keeps) } else { 0x500F }
            }, |d| d.rets | clobbers_for(*t));
            if direct_sp { rets &= !(1 << 13); }
            for r in mask_regs(rets & !keeps) {
                st.regs[r as usize] = Sym::Unk;
            }
            // the callee's frame lies below this sp
            if let Sym::Sp(o) = st.regs[13] {
                st.slots.retain(|&k, _| k >= o);
            }
        }
        S::Call { .. } if abi_calls_enabled() => {
            // through a register: the calling convention (r0-r3, r12 and lr change; r4-r11 and sp are kept)
            for r in mask_regs(0x500F) {
                st.regs[r as usize] = Sym::Unk;
            }
            if let Sym::Sp(o) = st.regs[13] {
                st.slots.retain(|&k, _| k >= o);
            }
        }
        S::Do(E::Call(H::Msr, _)) => {
            // a mode switch may swap r8-r14 (checked at run time: a return elsewhere leaves exactly)
            for r in 8..15 {
                st.regs[r] = match st.regs[r] {
                    Sym::Entry(x) | Sym::Banked(x) => Sym::Banked(x),
                    _ => Sym::Unk,
                };
            }
        }
        _ => {
            let (mut u, mut w) = (BTreeSet::new(), BTreeSet::new());
            regs_ext(s, all, &mut u, &mut w);
            for r in w.into_iter().filter(|&r| r < 15) {
                st.regs[r as usize] = Sym::Unk;
            }
        }
    }
}

/// Why a statement keeps the function from being closed (no-spill mode), if it does.
fn stmt_escape(s: &S) -> Option<&'static str> {
    let bad = |h: H| matches!(h, H::Swi | H::BlockUser | H::Mrc | H::Mcr);
    match s {
        S::Call { target: E::Const(_), .. } => None,
        S::Call { .. } if abi_calls_enabled() => None,
        S::Call { .. } => Some("computed call"),
        S::Goto(E::Const(_)) => None,
        S::Goto(e) => has_helper(e, &bad).then_some("helper"),
        S::ExcReturn(_) => Some("exception return"),
        S::IfSome(..) => block_return(s).is_none().then_some("exception return"),
        S::Do(e) if plain_block(e).is_some() || matches!(e, E::Call(H::Msr, _)) => None,
        S::Do(e) | S::SetReg(_, e) if syncs(e) => Some("sync helper"),
        S::Let(_, e) | S::Let2(_, _, e) | S::SetFlag(_, e) | S::SetNz(e) | S::Do(e) | S::SetReg(_, e) => has_helper(e, &bad).then_some("helper"),
        S::Store { addr, val, .. } => (has_helper(addr, &bad) || has_helper(val, &bad)).then_some("helper"),
    }
}

/// Needs the locals written to `c.r` first (and read back after): the helper uses `c.r` itself.
fn syncs(e: &E) -> bool {
    matches!(e, E::Call(H::Block | H::BlockUser | H::Swi | H::Msr, _))
}

fn label(a: u32) -> String {
    format!("{:X}", a & !1)
}

/// Registers (as T1 locals) an expression or statement reads or writes.
fn regs_e(e: &E, set: &mut BTreeSet<u8>) {
    if let E::Reg(i) = e {
        set.insert(*i);
    }
    match e {
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => {
            regs_e(a, set);
            regs_e(b, set);
        }
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => regs_e(a, set),
        E::Load { addr, .. } => regs_e(addr, set),
        E::Call(_, a) => a.iter().for_each(|x| regs_e(x, set)),
        _ => {}
    }
}

fn regs_s(s: &S, used: &mut BTreeSet<u8>, written: &mut BTreeSet<u8>) {
    match s {
        S::Let(_, e) | S::Let2(_, _, e) | S::SetFlag(_, e) | S::SetNz(e) | S::Do(e) | S::Goto(e) | S::ExcReturn(e) => regs_e(e, used),
        S::SetReg(i, e) => {
            written.insert(*i);
            regs_e(e, used);
        }
        S::Store { addr, val, .. } => {
            regs_e(addr, used);
            regs_e(val, used);
        }
        S::Call { target, .. } => regs_e(target, used),
        S::IfSome(e, b) => {
            regs_e(e, used);
            b.iter().for_each(|x| regs_s(x, used, written));
        }
    }
}

/// The raised (T1) Rust function `f_<id>_t1` for `f`, or why it stays T0. `t0` is the name of the
/// exact translation it falls back to when entered anywhere but its entry.
pub fn emit_t1(f: &Func, id: &str, img: Option<&Image>) -> Result<String, Reason> {
    emit_t1_named(f, id, img, &|_| None)
}

/// The condition `cc` after a compare as one expression, if it has a plain form: `cmp a, b`
/// (`R::subs`), `cmn a, b` (`R::adds`, Z/N only) or a flag-setting logical result (Z/N only).
fn fold_cond(cmp: &[S], cc: u8) -> Option<E> {
    use CmpOp::*;
    let b = |e: &E| Box::new(e.clone());
    let zn = |v: &E| -> Option<E> {
        let zero = Box::new(E::Lit(0));
        Some(match cc {
            0 => E::Cmp(Eq, false, b(v), zero),
            1 => E::Cmp(Ne, false, b(v), zero),
            4 => E::Cmp(Lt, true, b(v), zero),
            5 => E::Cmp(Ge, true, b(v), zero),
            _ => return None,
        })
    };
    match cmp {
        [S::Do(E::Call(H::Subs, a))] if a.len() == 3 => {
            let (x, y) = (&a[1], &a[2]);
            Some(match cc {
                0 => E::Cmp(Eq, false, b(x), b(y)),
                1 => E::Cmp(Ne, false, b(x), b(y)),
                2 => E::Cmp(Ge, false, b(x), b(y)),
                3 => E::Cmp(Lt, false, b(x), b(y)),
                8 => E::Cmp(Gt, false, b(x), b(y)),
                9 => E::Cmp(Le, false, b(x), b(y)),
                10 => E::Cmp(Ge, true, b(x), b(y)),
                11 => E::Cmp(Lt, true, b(x), b(y)),
                12 => E::Cmp(Gt, true, b(x), b(y)),
                13 => E::Cmp(Le, true, b(x), b(y)),
                4 | 5 => return zn(&E::Bin(ir::Bin::Sub, b(x), b(y))),
                _ => return None,
            })
        }
        [S::Do(E::Call(H::Adds, a))] if a.len() == 3 => zn(&E::Bin(ir::Bin::Add, b(&a[1]), b(&a[2]))),
        [S::SetNz(v)] => zn(v),
        _ => None,
    }
}

/// `cmp`/`cmn`/`tst`-like instruction followed by one conditional instruction that is the only
/// reader of the flags: the compare goes, the condition becomes an expression (`if r0 == 0x13`).
fn fold_compares(insts: &mut [ir::Ins], live: &BTreeMap<u32, u8>) {
    'outer: for k in 0..insts.len().saturating_sub(1) {
        if insts[k].cond != 14 || fold_cond(&insts[k].stmts, 0).is_none() {
            continue;
        }
        // registers the compare reads: nothing in between may change them
        let (mut read, mut _w) = (BTreeSet::new(), BTreeSet::new());
        insts[k].stmts.iter().for_each(|s| regs_s(s, &mut read, &mut _w));
        let mut j = k + 1;
        while j < insts.len() {
            let ins = &insts[j];
            if ins.cond != 14 {
                break;
            }
            // a plain instruction: no flags, no sync, no control transfer, keeps the compared registers
            let (mut r, mut w) = (BTreeSet::new(), BTreeSet::new());
            let mut flags = 0;
            for s in &ins.stmts {
                regs_s(s, &mut r, &mut w);
                let (fr, fw) = crate::raise::stmt_flags(s);
                flags |= fr | fw;
                if matches!(s, S::Goto(_) | S::Call { .. } | S::IfSome(..) | S::ExcReturn(_)) || matches!(s, S::Do(e) if syncs(e)) {
                    continue 'outer;
                }
            }
            if flags != 0 || w.iter().any(|x| read.contains(x)) {
                continue 'outer;
            }
            j += 1;
        }
        if j >= insts.len() {
            continue;
        }
        // the readers: a run of instructions with the same condition, evaluated once
        let cc = insts[j].cond;
        let Some(e) = cond_run(insts, j) else {
            fold_stat(0);
            continue;
        };
        if insts[j..=e].iter().any(|i| i.guard.is_some()) {
            fold_stat(1);
            continue;
        }
        // the opposite condition right after (`moveq` / `movne`): its own folded guard, when the
        // first run can't change what the condition reads
        let mut other = None;
        if live[&insts[e].addr] != 0 && e + 1 < insts.len() && insts[e + 1].cond == (cc ^ 1) && insts[e + 1].guard.is_none() {
            let calm = insts[j..=e].iter().all(|i| {
                i.stmts.iter().all(|s| {
                    let (mut r, mut w) = (BTreeSet::new(), BTreeSet::new());
                    regs_s(s, &mut r, &mut w);
                    crate::raise::stmt_flags(s).1 == 0 && !ends_run(s) && w.iter().all(|x| !read.contains(x))
                })
            });
            if calm {
                if let Some(e2) = cond_run(insts, e + 1) {
                    if live[&insts[e2].addr] == 0 {
                        other = Some(e2);
                    }
                }
            }
        }
        if live[&insts[e].addr] != 0 && other.is_none() {
            fold_stat(2);
            continue;
        }
        if live[&insts[k].addr] & !crate::raise::cond_reads(cc) != 0 {
            fold_stat(3);
            continue;
        }
        if fold_cond(&insts[k].stmts, cc).is_none() {
            fold_stat(4);
        } else {
            fold_stat(5);
        }
        if let Some(g) = fold_cond(&insts[k].stmts, cc) {
            if let Some(e2) = other {
                match fold_cond(&insts[k].stmts, cc ^ 1) {
                    Some(g2) if ir::is_pure(&g) => {
                        insts[e + 1].guard = Some(g2);
                        join(insts, e + 1, e2);
                    }
                    _ => continue,
                }
            }
            insts[j].guard = Some(g);
            insts[k].stmts.clear();
            join(insts, j, e);
        }
    }
}

static FOLD_STATS: [std::sync::atomic::AtomicUsize; 6] = [const { std::sync::atomic::AtomicUsize::new(0) }; 6];
fn fold_stat(i: usize) {
    FOLD_STATS[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
/// Compare folding outcomes so far: no run, guarded, flags live after, flags live beyond the
/// condition, no plain form, folded.
pub fn fold_stats() -> [usize; 6] {
    std::array::from_fn(|i| FOLD_STATS[i].load(std::sync::atomic::Ordering::Relaxed))
}

/// Ends a statement list's run of same-condition instructions: control leaves or the flags may
/// change (a call, a CPU sync).
fn ends_run(s: &S) -> bool {
    matches!(s, S::Goto(_) | S::Call { .. } | S::IfSome(..) | S::ExcReturn(_)) || matches!(s, S::Do(e) | S::SetReg(_, e) if syncs(e))
}

/// The last instruction of the run starting at `j`: following instructions with the same
/// condition while none reads a flag besides its condition, and none but the last writes flags or
/// ends a run (control leaves, a call). `None` if an instruction reads flags itself.
fn cond_run(insts: &[ir::Ins], j: usize) -> Option<usize> {
    let cc = insts[j].cond;
    let mut e = j;
    loop {
        let ins = &insts[e];
        if ins.cond != cc {
            return None;
        }
        let mut ends = false;
        for s in &ins.stmts {
            let (r, w) = crate::raise::stmt_flags(s);
            let exit = matches!(s, S::Goto(_) | S::Call { .. });
            if r != 0 && !exit {
                return None;
            }
            // a flag write ends the run: later instructions would read the new flags
            ends |= ends_run(s) || w != 0;
        }
        if ends || e + 1 >= insts.len() || insts[e + 1].cond != cc || insts[e + 1].guard.is_some() {
            return Some(e);
        }
        e += 1;
    }
}

/// Moves the statements of instructions `j+1..=e` into instruction `j` (one `if`).
fn join(insts: &mut [ir::Ins], j: usize, e: usize) {
    for i in j + 1..=e {
        let moved = std::mem::take(&mut insts[i].stmts);
        insts[j].stmts.extend(moved);
        insts[i].cond = 14;
    }
}

/// Joins the remaining runs of conditional instructions (same condition, see [`cond_run`]) into
/// one `if` each.
fn join_runs(insts: &mut [ir::Ins]) {
    let mut j = 0;
    while j < insts.len() {
        if insts[j].cond != 14 && insts[j].guard.is_none() {
            if let Some(e) = cond_run(insts, j) {
                join(insts, j, e);
                j = e + 1;
                continue;
            }
        }
        j += 1;
    }
}

// ---------------------------------------------------------------------------------------------
// Flags as locals.
//
// A compare (`R::subs(c, a, b)`, `R::adds(c, a, b)`, `R::set_nz(c, v)`) whose flags are only read
// by conditions it fits becomes an assignment to function-wide locals (`fa = a; fb = b;` or
// `fz = v;`), and its readers become expressions (`if fa == fb`, or `if r0 == 0x13` when the
// compare is in the same block and its operands are unchanged). Exactness: wherever code outside
// the raised function could see the CPU flags while such a compare is the current flag value (a
// slice end at a block start, a call, an exit, a helper reading flags), the flags are written to
// `c` from the locals first. A compare whose flags can meet a flag value written another way is
// left as it is; the analysis drops those compares and repeats until it is consistent.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum FKind {
    Sub,
    Add,
    Nz,
}

const UNK: usize = usize::MAX;
const FLAGS: [u8; 4] = [crate::raise::N, crate::raise::Z, crate::raise::C, crate::raise::V];
type Reach = [BTreeSet<usize>; 4];

struct FDef {
    b: u32,
    i: usize,
    s: usize,
    kind: FKind,
    ops: Vec<E>,
}

fn fdef_kind(s: &S) -> Option<(FKind, Vec<E>)> {
    match s {
        S::Do(E::Call(H::Subs, a)) if a.len() == 3 => Some((FKind::Sub, vec![a[1].clone(), a[2].clone()])),
        S::Do(E::Call(H::Adds, a)) if a.len() == 3 => Some((FKind::Add, vec![a[1].clone(), a[2].clone()])),
        S::SetNz(v) => Some((FKind::Nz, vec![v.clone()])),
        _ => None,
    }
}

fn fkind_mask(k: FKind) -> u8 {
    match k {
        FKind::Nz => crate::raise::N | crate::raise::Z,
        _ => crate::raise::NZCV,
    }
}

fn ftmp(t: ir::Tmp) -> E {
    E::Tmp(t)
}

/// The compare a kind of def stands for, over the given operands.
fn fcompare(k: FKind, ops: &[E]) -> S {
    match k {
        FKind::Sub => S::Do(E::Call(H::Subs, vec![E::CpuArg, ops[0].clone(), ops[1].clone()])),
        FKind::Add => S::Do(E::Call(H::Adds, vec![E::CpuArg, ops[0].clone(), ops[1].clone()])),
        FKind::Nz => S::SetNz(ops[0].clone()),
    }
}

fn flocals(k: FKind) -> Vec<E> {
    match k {
        FKind::Nz => vec![ftmp(ir::Tmp::Fz)],
        _ => vec![ftmp(ir::Tmp::Fa), ftmp(ir::Tmp::Fb)],
    }
}

fn has_tmp(e: &E) -> bool {
    match e {
        E::Tmp(_) => true,
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => has_tmp(a) || has_tmp(b),
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => has_tmp(a),
        E::Load { addr, .. } => has_tmp(addr),
        E::Call(_, a) => a.iter().any(has_tmp),
        _ => false,
    }
}

/// Changes registers in ways [`regs_s`] doesn't list (helpers that write `c.r`).
fn clobbers_regs(s: &S) -> bool {
    matches!(s, S::Call { .. } | S::IfSome(..)) || matches!(s, S::Do(e) | S::SetReg(_, e) if syncs(e))
}

/// Leaves the raised code or hands the CPU state to other code (which may read `c`'s flags).
fn fpoint(s: &S, internal: &dyn Fn(u32) -> bool) -> bool {
    match s {
        S::Goto(E::Const(t)) => !internal(*t),
        S::Goto(_) | S::Call { .. } | S::IfSome(..) | S::ExcReturn(_) => true,
        _ => false,
    }
}

/// Function-wide flag locals. Returns, per block start, the flag writes its slice end needs, and
/// whether `fa`/`fb` and `fz` are used.
fn flags_to_locals(
    blocks: &mut BTreeMap<u32, Block>,
    entry: u32,
    live_after: &BTreeMap<u32, u8>,
    live_in0: &BTreeMap<u32, u8>,
    sf: &dyn Fn(&S, u32) -> (u8, u8),
) -> (BTreeMap<u32, Vec<S>>, bool, bool) {
    let thumb = entry & 1;
    let keys: Vec<u32> = blocks.keys().copied().collect();
    let internal = |t: u32| blocks.contains_key(&((t & !1) | thumb));
    // candidate compares
    let mut defs: Vec<FDef> = Vec::new();
    let mut at: HashMap<(u32, usize, usize), usize> = HashMap::new();
    for (&b, blk) in blocks.iter() {
        for (i, ins) in blk.insts.iter().enumerate() {
            for (si, s) in ins.stmts.iter().enumerate() {
                if let Some((kind, ops)) = fdef_kind(s) {
                    at.insert((b, i, si), defs.len());
                    defs.push(FDef { b, i, s: si, kind, ops });
                }
            }
        }
    }
    if defs.is_empty() {
        return Default::default();
    }
    // flags live before each statement (and before each instruction's condition)
    let mut live_stmt: HashMap<(u32, usize), Vec<u8>> = HashMap::new();
    let mut live_ins: HashMap<(u32, usize), u8> = HashMap::new();
    let mut live_start: BTreeMap<u32, u8> = BTreeMap::new();
    for (&b, blk) in blocks.iter() {
        let last = blk.insts.last().map(|i| i.addr).unwrap_or(b);
        let mut live = live_after.get(&last).copied().unwrap_or(crate::raise::NZCV);
        for (i, ins) in blk.insts.iter().enumerate().rev() {
            let after = live;
            let mut v = vec![0u8; ins.stmts.len()];
            let mut inner = live;
            let mut sc_dead = true;
            for (si, s) in ins.stmts.iter().enumerate().rev() {
                inner = crate::raise::live_step(s, inner, sf(s, ins.addr), &mut sc_dead);
                v[si] = inner;
            }
            live = if ins.cond == 14 && ins.guard.is_none() {
                inner
            } else if ins.guard.is_some() {
                inner | after
            } else {
                inner | after | crate::raise::cond_reads(ins.cond)
            };
            live_stmt.insert((b, i), v);
            live_ins.insert((b, i), live);
        }
        live_start.insert(b, live | live_in0.get(&b).copied().unwrap_or(crate::raise::NZCV));
    }
    let end_live = |b: u32| -> u8 {
        let blk = &blocks[&b];
        let last = blk.insts.last().map(|i| i.addr).unwrap_or(b);
        live_after.get(&last).copied().unwrap_or(crate::raise::NZCV)
    };
    let mut preds: BTreeMap<u32, Vec<u32>> = keys.iter().map(|&b| (b, Vec::new())).collect();
    for (&b, blk) in blocks.iter() {
        for s in &blk.succ {
            if let Some(p) = preds.get_mut(s) {
                p.push(b);
            }
        }
    }
    let may_write = |s: &S, a: u32| -> u8 {
        if matches!(s, S::Call { .. } | S::IfSome(..) | S::ExcReturn(_)) {
            crate::raise::NZCV
        } else {
            sf(s, a).1
        }
    };
    let mut conv: BTreeSet<usize> = (0..defs.len()).collect();
    loop {
        // reaching flag values (forward)
        let step = |st: &mut Reach, b: u32, i: usize, si: usize, s: &S, addr: u32, conv: &BTreeSet<usize>| {
            if let Some(&d) = at.get(&(b, i, si)) {
                if conv.contains(&d) {
                    let m = fkind_mask(defs[d].kind);
                    for (k, &f) in FLAGS.iter().enumerate() {
                        if m & f != 0 {
                            st[k] = BTreeSet::from([d]);
                        }
                    }
                    return;
                }
            }
            let w = may_write(s, addr);
            for (k, &f) in FLAGS.iter().enumerate() {
                if w & f != 0 {
                    st[k] = BTreeSet::from([UNK]);
                }
            }
        };
        let ins_out = |st_in: &Reach, b: u32, i: usize, ins: &ir::Ins, conv: &BTreeSet<usize>| -> Reach {
            let mut st = st_in.clone();
            for (si, s) in ins.stmts.iter().enumerate() {
                step(&mut st, b, i, si, s, ins.addr, conv);
            }
            if ins.cond != 14 || ins.guard.is_some() {
                for k in 0..4 {
                    st[k].extend(st_in[k].iter().copied());
                }
            }
            st
        };
        let mut inn: BTreeMap<u32, Reach> = keys.iter().map(|&b| (b, Default::default())).collect();
        inn.insert(entry, std::array::from_fn(|_| BTreeSet::from([UNK])));
        let mut outs: BTreeMap<u32, Reach> = BTreeMap::new();
        loop {
            let mut changed = false;
            for &b in &keys {
                let mut st: Reach = if b == entry { std::array::from_fn(|_| BTreeSet::from([UNK])) } else { Default::default() };
                for p in &preds[&b] {
                    if let Some(o) = outs.get(p) {
                        for k in 0..4 {
                            st[k].extend(o[k].iter().copied());
                        }
                    }
                }
                inn.insert(b, st.clone());
                for (i, ins) in blocks[&b].insts.iter().enumerate() {
                    st = ins_out(&st, b, i, ins, &conv);
                }
                if outs.get(&b) != Some(&st) {
                    outs.insert(b, st);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // check every reader and every point where `c` must hold the flags
        let mut demote: BTreeSet<usize> = BTreeSet::new();
        let mut readers: Vec<(u32, usize, Vec<usize>)> = Vec::new();
        let mut mats: Vec<(u32, usize, usize, Vec<S>, Vec<usize>)> = Vec::new(); // block, ins (usize::MAX = start, len = end), stmt
        let point = |st: &Reach, live: u8, demote: &mut BTreeSet<usize>| -> Option<(Vec<S>, Vec<usize>)> {
            let mut big: BTreeSet<FKind> = BTreeSet::new();
            let (mut nz, mut unk) = (false, false);
            let mut used = Vec::new();
            let mut bad = false;
            for (k, &f) in FLAGS.iter().enumerate() {
                if live & f == 0 {
                    continue;
                }
                let set = &st[k];
                let cs: Vec<usize> = set.iter().copied().filter(|&d| d != UNK).collect();
                if cs.is_empty() {
                    unk = true;
                    continue;
                }
                if set.contains(&UNK) {
                    bad = true;
                }
                let kinds: BTreeSet<FKind> = cs.iter().map(|&d| defs[d].kind).collect();
                if kinds.len() > 1 {
                    bad = true;
                }
                for kd in kinds {
                    if kd == FKind::Nz {
                        nz = true;
                    } else {
                        big.insert(kd);
                    }
                }
                used.extend(cs);
            }
            if big.len() > 1 || (!big.is_empty() && unk) {
                bad = true;
            }
            if bad {
                demote.extend(used);
                return None;
            }
            if used.is_empty() {
                return None;
            }
            let mut out = Vec::new();
            if let Some(&kd) = big.iter().next() {
                out.push(fcompare(kd, &flocals(kd)));
            }
            if nz {
                out.push(fcompare(FKind::Nz, &flocals(FKind::Nz)));
            }
            Some((out, used))
        };
        for &b in &keys {
            let mut st = inn[&b].clone();
            if let Some((m, used)) = point(&st, live_start[&b], &mut demote) {
                mats.push((b, usize::MAX, 0, m, used));
            }
            let n = blocks[&b].insts.len();
            for i in 0..n {
                let ins = &blocks[&b].insts[i];
                let st_in = st.clone();
                if ins.cond != 14 && ins.guard.is_none() {
                    let rd = crate::raise::cond_reads(ins.cond);
                    let mut set = BTreeSet::new();
                    for (k, &f) in FLAGS.iter().enumerate() {
                        if rd & f != 0 {
                            set.extend(st[k].iter().copied());
                        }
                    }
                    let cs: Vec<usize> = set.iter().copied().filter(|&d| d != UNK).collect();
                    if !cs.is_empty() {
                        let kinds: BTreeSet<FKind> = cs.iter().map(|&d| defs[d].kind).collect();
                        let ok = !set.contains(&UNK)
                            && kinds.len() == 1
                            && fold_cond(&[fcompare(defs[cs[0]].kind, &flocals(defs[cs[0]].kind))], ins.cond).is_some();
                        if ok {
                            readers.push((b, i, cs));
                        } else {
                            demote.extend(cs);
                        }
                    }
                }
                let lv = &live_stmt[&(b, i)];
                for (si, s) in ins.stmts.iter().enumerate() {
                    let (r, _) = sf(s, ins.addr);
                    if r != 0 || fpoint(s, &internal) {
                        if let Some((m, used)) = point(&st, lv[si], &mut demote) {
                            mats.push((b, i, si, m, used));
                        }
                    }
                    step(&mut st, b, i, si, s, ins.addr, &conv);
                }
                if ins.cond != 14 || ins.guard.is_some() {
                    for k in 0..4 {
                        st[k].extend(st_in[k].iter().copied());
                    }
                }
            }
            if let Some(t) = blocks[&b].falls_to {
                if !internal(t) {
                    if let Some((m, used)) = point(&st, end_live(b), &mut demote) {
                        mats.push((b, n, 0, m, used));
                    }
                }
            }
        }
        let demote: BTreeSet<usize> = demote.intersection(&conv).copied().collect();
        if !demote.is_empty() {
            conv = conv.difference(&demote).copied().collect();
            continue;
        }
        // consistent: rewrite. Readers first (they may read the original operands)
        let mut needed: BTreeSet<usize> = BTreeSet::new();
        for (_, _, _, _, used) in &mats {
            needed.extend(used.iter().copied());
        }
        let mut guards: Vec<(u32, usize, E)> = Vec::new();
        for (b, i, cs) in &readers {
            let cc = blocks[b].insts[*i].cond;
            let d = &defs[cs[0]];
            // the operands themselves, when this is the only compare reaching and nothing in
            // between changes them
            let mut direct = None;
            if cs.len() == 1 && d.b == *b && d.i < *i && d.ops.iter().all(|e| ir::is_pure(e) && !has_tmp(e)) {
                let mut read = BTreeSet::new();
                d.ops.iter().for_each(|e| regs_e(e, &mut read));
                let insts = &blocks[b].insts;
                let mut clean = true;
                for (k, ins) in insts.iter().enumerate().take(*i).skip(d.i) {
                    let from = if k == d.i { d.s + 1 } else { 0 };
                    for s in &ins.stmts[from..] {
                        let (mut r, mut w) = (BTreeSet::new(), BTreeSet::new());
                        // a plain block transfer writes only its list (and the base on write-back)
                        let block = matches!(s, S::Do(e) if plain_block(e).is_some());
                        if block { regs_ext(s, 0, &mut r, &mut w) } else { regs_s(s, &mut r, &mut w) }
                        if (!block && clobbers_regs(s)) || w.iter().any(|x| read.contains(x)) {
                            clean = false;
                        }
                    }
                }
                if clean {
                    direct = fold_cond(&[fcompare(d.kind, &d.ops)], cc);
                }
            }
            let g = match direct {
                Some(g) => g,
                None => {
                    needed.extend(cs.iter().copied());
                    fold_cond(&[fcompare(d.kind, &flocals(d.kind))], cc).unwrap()
                }
            };
            guards.push((*b, *i, g));
        }
        for (b, i, g) in guards {
            blocks.get_mut(&b).unwrap().insts[i].guard = Some(g);
        }
        // statement inserts and replacements, from the back of each instruction
        let mut edits: BTreeMap<(u32, usize), Vec<(usize, Vec<S>, bool)>> = BTreeMap::new(); // stmt index, new stmts, replaces
        for &d in &conv {
            let df = &defs[d];
            let new = if needed.contains(&d) {
                let locs = flocals(df.kind);
                locs.iter().zip(&df.ops).map(|(l, e)| match l {
                    E::Tmp(t) => S::Let(*t, e.clone()),
                    _ => unreachable!(),
                }).collect()
            } else {
                // its value is never used: keep only what the operands do
                df.ops.iter().filter(|e| !ir::is_pure(e)).map(|e| S::Do(e.clone())).collect()
            };
            edits.entry((df.b, df.i)).or_default().push((df.s, new, true));
        }
        let mut budget: BTreeMap<u32, Vec<S>> = BTreeMap::new();
        let mut tails: Vec<(u32, Vec<S>)> = Vec::new();
        for (b, i, si, m, _) in mats {
            if i == usize::MAX {
                budget.insert(b, m);
            } else if i == blocks[&b].insts.len() {
                tails.push((b, m));
            } else {
                edits.entry((b, i)).or_default().push((si, m, false));
            }
        }
        for ((b, i), mut list) in edits {
            // replacements after inserts at the same index; highest index first
            list.sort_by(|x, y| y.0.cmp(&x.0).then(y.2.cmp(&x.2)));
            let stmts = &mut blocks.get_mut(&b).unwrap().insts[i].stmts;
            for (si, new, replaces) in list {
                if replaces {
                    stmts.splice(si..si + 1, new);
                } else {
                    stmts.splice(si..si, new);
                }
            }
        }
        for (b, m) in tails {
            let blk = blocks.get_mut(&b).unwrap();
            let addr = blk.insts.last().map(|i| i.addr).unwrap_or(b);
            blk.insts.push(ir::Ins { addr, cond: 14, stmts: m, guard: None });
        }
        let ab = conv.iter().any(|&d| needed.contains(&d) && defs[d].kind != FKind::Nz);
        let z = conv.iter().any(|&d| needed.contains(&d) && defs[d].kind == FKind::Nz);
        FLAG_STATS[0].fetch_add(defs.len(), std::sync::atomic::Ordering::Relaxed);
        FLAG_STATS[1].fetch_add(conv.len(), std::sync::atomic::Ordering::Relaxed);
        FLAG_STATS[2].fetch_add(conv.iter().filter(|d| !needed.contains(d)).count(), std::sync::atomic::Ordering::Relaxed);
        return (budget, ab, z);
    }
}

static FLAG_STATS: [std::sync::atomic::AtomicUsize; 3] = [const { std::sync::atomic::AtomicUsize::new(0) }; 3];
/// Flags-as-locals so far: compares seen, made locals, folded away entirely.
pub fn flag_stats() -> [usize; 3] {
    std::array::from_fn(|i| FLAG_STATS[i].load(std::sync::atomic::Ordering::Relaxed))
}

/// `{r4, r5, lr}` for a register list.
fn reg_list(list: u32) -> String {
    let regs: Vec<String> = (0..16).filter(|i| list >> i & 1 != 0).map(|i| if i == 15 { "pc".into() } else { ir::reg_name(i as u8) }).collect();
    format!("{{{}}}", regs.join(", "))
}

/// A readable note for a block transfer: `push {r4, lr}`, `pop {r4, pc}`, else `ldm`/`stm`.
fn block_note(e: &E) -> String {
    if let E::Call(H::Block | H::BlockUser, a) = e {
        if let [_, _, E::Bool(load), E::Bool(pre), E::Bool(up), E::Bool(wb), E::Lit(rn), E::Hex(list), _] = a.as_slice() {
            let what = match (load, pre, up, wb, rn) {
                (false, true, false, true, 13) => "push".to_string(),
                (true, false, true, true, 13) => "pop".to_string(),
                _ => format!("{} {}{}", if *load { "ldm" } else { "stm" }, ir::reg_name(*rn as u8), if *wb { "!" } else { "" }),
            };
            return format!(" // {what} {}", reg_list(*list));
        }
    }
    String::new()
}

/// Comment sources for raised code: call target names, field names by offset (for this function)
/// and global names by address.
pub struct Notes<'a> {
    pub call: &'a dyn Fn(u32) -> Option<String>,
    /// The named field at an offset (from a base register) in this function: printed as an accessor.
    pub field: &'a dyn Fn(u32) -> Option<ir::FieldRef>,
    /// The structs this function is known to use a field of at an offset (struct inference votes).
    pub fields_of: &'a dyn Fn(u32) -> Vec<String>,
    /// A struct's field at an offset.
    pub field_in: &'a dyn Fn(&str, u32) -> Option<ir::FieldRef>,
    /// A struct's Rust module name (for local names: `kart`).
    pub module_of: &'a dyn Fn(&str) -> Option<String>,
    /// The struct an argument register (r0..r3) points to, as the callers pass it (votes).
    pub arg_hint: &'a dyn Fn(u8) -> Option<String>,
    /// The struct an argument register points to as the function is declared (the decompilation's prototype),
    /// where the code agrees: it decides the register's type.
    pub declared: &'a dyn Fn(u8) -> Option<String>,
    /// The struct a call target's argument register points to, as that function and its other
    /// callers use it (votes for the value this function passes).
    pub param_of: &'a dyn Fn(u32, u8) -> Option<String>,
    /// The struct a call target returns a pointer to in r0 (votes for the value after the call).
    pub ret_of: &'a dyn Fn(u32) -> Option<String>,
    /// The struct the pointer stored at a global address points to (`*0x021755FC` is a race manager).
    pub global_points: &'a dyn Fn(u32) -> Option<String>,
    /// The struct the pointer in a struct's field points to.
    pub field_points: &'a dyn Fn(&str, u32) -> Option<String>,
    /// Every struct with a known field at an offset (layout matching for values without votes).
    pub structs_with: &'a dyn Fn(u32) -> Vec<String>,
    /// The share of a struct's word slots that have a known field (how easily offsets match it).
    pub density: &'a dyn Fn(&str) -> f64,
    pub global: &'a dyn Fn(u32) -> Option<String>,
    /// The struct stored at a global address itself (not a pointer to it).
    pub global_is: &'a dyn Fn(u32) -> Option<String>,
    /// A named global variable that starts at an address: its accessor name in the `globals` module and the
    /// access its type implies (a scalar or a pointer), for its reads and writes.
    pub global_var: &'a dyn Fn(u32) -> Option<(String, Option<ir::Access>)>,
}

impl Notes<'static> {
    /// No comments, no field names.
    pub const NONE: Notes<'static> = Notes { call: &|_| None, field: &|_| None, fields_of: &|_| Vec::new(), field_in: &|_, _| None, module_of: &|_| None, arg_hint: &|_| None, declared: &|_| None, param_of: &|_, _| None, ret_of: &|_| None, global_points: &|_| None, field_points: &|_, _| None, structs_with: &|_| Vec::new(), density: &|_| 1.0, global: &|_| None, global_is: &|_| None, global_var: &|_| None };
}

/// [`emit_t1`]; `names(target)` gives a call target's name for a comment.
pub fn emit_t1_named(f: &Func, id: &str, img: Option<&Image>, names: &dyn Fn(u32) -> Option<String>) -> Result<String, Reason> {
    emit_t1_annotated(f, id, img, &Notes { call: names, ..Notes::NONE })
}

/// The comment for one statement: the global a constant address or value names. (Struct fields
/// print as accessors, see [`infer_fields`].)
fn stmt_note(n: &Notes, s: &S) -> Option<String> {
    fn addr_of(e: &E) -> Option<&E> {
        match e {
            E::Load { addr, .. } => Some(addr),
            E::Call(H::Ldr, a) => a.get(1),
            E::Bin(_, a, b) | E::Cmp(_, _, a, b) => addr_of(a).or_else(|| addr_of(b)),
            _ => None,
        }
    }
    let (access, value) = match s {
        S::Store { addr, val, .. } => (Some(addr), Some(val)),
        S::SetReg(_, e) | S::Let(_, e) => (addr_of(e), Some(e)),
        _ => (None, None),
    };
    if let Some(a) = access {
        if let E::Const(g) = a {
            if let Some(g) = (n.global)(*g) {
                return Some(g);
            }
        }
    }
    if let Some(E::Const(v)) = value {
        return (n.global)(*v).map(|g| format!("&{g}"));
    }
    None
}

/// Accesses to name, per printed statement: `(block, instruction, statement index)` (the index
/// `usize::MAX` is the instruction's guard) -> `(base register, offset)` -> field.
type FieldMap = HashMap<(u32, u32, usize), HashMap<(u8, u32), (ir::FieldRef, u32)>>;

/// The kind of a memory access, for the layout dump: loads `u8`/`s8`/`u16`/`s16`/`u32` (`ldr`)
/// /`w32` (aligned), stores `st8`/`st16`/`st32`.
const KINDS: [&str; 9] = ["u8", "s8", "u16", "s16", "u32", "w32", "st8", "st16", "st32"];

fn load_kind(w: ir::Width, signed: bool) -> u8 {
    match (w, signed) {
        (ir::Width::B8, false) => 0,
        (ir::Width::B8, true) => 1,
        (ir::Width::B16, false) => 2,
        (ir::Width::B16, true) => 3,
        (ir::Width::B32, _) => 5,
    }
}

/// `base + off` memory accesses in `e` with a register base (not `sp`/`pc`), each with its kind
/// (an index into [`KINDS`]).
fn at(a: &E, kind: u8, out: &mut Vec<(u8, u32, u8)>) {
    let a = match a {
        E::Bin(ir::Bin::And, x, k) if matches!(**k, E::Not(_)) => &**x,
        _ => a,
    };
    match a {
        E::Bin(ir::Bin::Add, b, k) => {
            if let (E::Reg(r), E::Const(v)) = (&**b, &**k) {
                if *r < 13 {
                    out.push((*r, *v, kind));
                }
            }
        }
        E::Reg(r) if *r < 13 => out.push((*r, 0, kind)),
        _ => {}
    }
}

fn accesses_e(e: &E, out: &mut Vec<(u8, u32, u8)>) {
    match e {
        E::Load { w, signed, addr } => {
            at(addr, load_kind(*w, *signed), out);
            accesses_e(addr, out);
        }
        E::Call(H::Ldr, a) if a.len() == 2 => {
            at(&a[1], 4, out);
            accesses_e(&a[1], out);
        }
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => {
            accesses_e(a, out);
            accesses_e(b, out);
        }
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => accesses_e(a, out),
        E::Call(_, a) => a.iter().for_each(|x| accesses_e(x, out)),
        _ => {}
    }
}

fn accesses_s(s: &S, out: &mut Vec<(u8, u32, u8)>) {
    match s {
        S::Let(_, e) | S::Let2(_, _, e) | S::SetFlag(_, e) | S::SetNz(e) | S::Do(e) | S::Goto(e) | S::ExcReturn(e) | S::SetReg(_, e) => accesses_e(e, out),
        S::Store { w, addr, val } => {
            at(addr, 6 + load_kind(*w, false).min(4) / 2, out);
            accesses_e(addr, out);
            accesses_e(val, out);
        }
        S::Call { target, .. } => accesses_e(target, out),
        S::IfSome(e, b) => {
            accesses_e(e, out);
            b.iter().for_each(|x| accesses_s(x, out));
        }
    }
}

/// Registers a statement writes, each with the register it copies (`r6 = r0`), if a plain copy.
/// Calls clobber the argument registers, `r12` and `lr` (the ARM calling convention).
fn defs_s(s: &S) -> Vec<(u8, Option<u8>)> {
    fn defs_e(e: &E, out: &mut Vec<(u8, Option<u8>)>) {
        match e {
            E::Call(H::Block | H::BlockUser, a) if a.len() == 9 => {
                if a[2] == E::Bool(true) {
                    if let E::Hex(list) = a[7] {
                        out.extend((0..15u8).filter(|i| list >> i & 1 != 0).map(|i| (i, None)));
                    }
                }
                if let (E::Bool(true), E::Lit(rn)) = (&a[5], &a[6]) {
                    out.push((*rn as u8, None));
                }
            }
            E::Call(H::Swi, _) => out.extend((0..4u8).map(|i| (i, None))),
            _ => {}
        }
    }
    let mut out = Vec::new();
    match s {
        S::SetReg(i, E::Reg(j)) => out.push((*i, Some(*j))),
        S::SetReg(i, e) => {
            defs_e(e, &mut out);
            out.push((*i, None));
        }
        S::Do(e) | S::IfSome(e, _) => defs_e(e, &mut out),
        S::Call { .. } => out.extend([0u8, 1, 2, 3, 12, 14].map(|i| (i, None))),
        _ => {}
    }
    out
}

/// Struct inference: which struct each base register points to. Reaching definitions give each
/// register read the values it can hold; reads sharing a value, and plain copies, form one group.
/// Each access in a group votes for the structs this function is known to use at that offset;
/// a unique winner names every access of the group that is one of its fields. Accesses without a
/// winner keep the per-offset rule (`notes.field`).
/// What struct inference found: the named accesses, the registers that hold one struct pointer
/// wherever they are read (register -> struct), and the arguments known to point to a struct.
struct Typed {
    fields: FieldMap,
    regs: BTreeMap<u8, String>,
    args: BTreeMap<u8, String>,
    /// Struct-typed arguments at calls: (target, register, struct).
    calls: Vec<(u32, u8, String)>,
    /// The struct r0 points to wherever the function returns, if one.
    ret: Option<String>,
    /// Every function called with a constant target.
    callees: BTreeSet<u32>,
    /// Pointers loaded from a field of a typed value that are typed themselves: (struct, field offset, struct the
    /// loaded pointer is).
    field_ptrs: Vec<(String, u32, String)>,
}

/// The types the last [`emit_t1_full`] found, for whole-program propagation.
#[derive(Default)]
pub struct Types {
    /// Struct-typed arguments (register -> struct), with every hint.
    pub args: BTreeMap<u8, String>,
    /// Struct-typed arguments it passes: (target, register, struct).
    pub calls: Vec<(u32, u8, String)>,
    /// Arguments typed by the function's own code alone (no hints from callers or callees).
    pub own_args: BTreeMap<u8, String>,
    /// The struct its r0 result points to, by its own code alone.
    pub own_ret: Option<String>,
    /// Every function it calls with a constant target.
    pub callees: BTreeSet<u32>,
    /// What pointers loaded from struct fields point to: (struct, field offset, struct).
    pub field_ptrs: Vec<(String, u32, String)>,
}

thread_local! {
    static LAST_TYPES: std::cell::RefCell<Types> = std::cell::RefCell::new(Default::default());
}

/// Takes the types found by the last emission (empty if none).
pub fn take_types() -> Types {
    LAST_TYPES.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

thread_local! {
    static DUMP: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether struct inference records its raw facts for the dictionary tools (`MKDS_TYPE_DUMP`).
fn dumping() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MKDS_TYPE_DUMP").is_some())
}

/// Takes the layout facts recorded since the last call (`MKDS_TYPE_DUMP`): CSV lines
/// `miss,entry,struct,offset,kind` (a typed access with no known field), `gacc,entry,address,kind`
/// (an access to a constant address), `gptr,entry,global,offset,kind,struct` (an access through the
/// pointer stored at a global), `fptr,entry,struct,field,offset,kind` (through a pointer field),
/// `arg,entry,register,offset,kind` (through an untyped argument).
pub fn take_dump() -> Vec<String> {
    DUMP.with(|d| std::mem::take(&mut *d.borrow_mut()))
}

fn infer_fields(blocks: &BTreeMap<u32, Block>, order: &[u32], preds: &BTreeMap<u32, Vec<u32>>, entry: u32, notes: &Notes) -> Typed {
    type St = Vec<BTreeSet<usize>>;
    let mut ids: HashMap<(u32, usize, usize, u8), usize> = HashMap::new();
    let mut id = |k: (u32, usize, usize, u8)| -> usize {
        let n = ids.len() + 16;
        *ids.entry(k).or_insert(n)
    };
    let start: St = (0..16).map(|i| BTreeSet::from([i])).collect();
    let mut ins_state: HashMap<u32, St> = HashMap::new();
    let mut out_state: HashMap<u32, St> = HashMap::new();
    // reaching definitions to a fixed point
    loop {
        let mut changed = false;
        for &b in order {
            let mut st: St = if b == entry { start.clone() } else { vec![BTreeSet::new(); 16] };
            for p in preds.get(&b).into_iter().flatten() {
                if let Some(o) = out_state.get(p) {
                    for r in 0..16 {
                        st[r].extend(o[r].iter().copied());
                    }
                }
            }
            if ins_state.get(&b) == Some(&st) && out_state.contains_key(&b) {
                continue;
            }
            ins_state.insert(b, st.clone());
            for (ii, ins) in blocks[&b].insts.iter().enumerate() {
                let cond = ins.cond != 14 || ins.guard.is_some();
                for (si, s) in ins.stmts.iter().enumerate() {
                    for (r, _) in defs_s(s) {
                        let d = id((b, ii, si, r));
                        let set = &mut st[r as usize & 15];
                        if !cond {
                            set.clear();
                        }
                        set.insert(d);
                    }
                }
            }
            out_state.insert(b, st);
            changed = true;
        }
        if !changed {
            break;
        }
    }
    // group values: union-find over definitions
    let mut parent: Vec<usize> = (0..ids.len() + 16).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let union = |p: &mut Vec<usize>, a: usize, b: usize| {
        let (a, b) = (find(p, a), find(p, b));
        if a != b {
            p[a.max(b)] = a.min(b);
        }
    };
    let mut uses: Vec<((u32, u32, usize), u8, u32, usize, u8)> = Vec::new();
    // constant definitions (`r1 = 0x0217ACF8`) and definitions adding a constant to one reaching
    // definition of another register (`r3 = r0 + 0x200`): (definition, base definition, constant)
    let mut consts: HashMap<usize, u32> = HashMap::new();
    let mut derived: Vec<(usize, usize, u32)> = Vec::new();
    // argument registers at calls with a known target: (target, register, a reaching definition)
    let mut call_args: Vec<(u32, u8, usize)> = Vec::new();
    // r0 after calls with a known target: (target, definition); r0 where the function returns
    let mut call_rets: Vec<(u32, usize)> = Vec::new();
    let mut ret_defs: Vec<usize> = Vec::new();
    // word loads into registers: (definition, global address or (base definition, offset))
    let mut loads: Vec<(usize, Result<u32, (usize, u32)>)> = Vec::new();
    // every register read: (register, a reaching definition); its reaching definitions are united
    let mut reads_all: Vec<(u8, usize)> = Vec::new();
    let read_regs = |e: &[&E], st: &St, parent: &mut Vec<usize>, reads_all: &mut Vec<(u8, usize)>| {
        let mut used = BTreeSet::new();
        e.iter().for_each(|x| regs_e(x, &mut used));
        for r in used.into_iter().filter(|&r| r < 13) {
            let defs = &st[r as usize];
            let Some(&first) = defs.iter().next() else { continue };
            for &d in defs {
                union(parent, first, d);
            }
            reads_all.push((r, first));
        }
    };
    for &b in order {
        let Some(mut st) = ins_state.get(&b).cloned() else { continue };
        for (ii, ins) in blocks[&b].insts.iter().enumerate() {
            let cond = ins.cond != 14 || ins.guard.is_some();
            let mut reads = |key: (u32, u32, usize), acc: Vec<(u8, u32, u8)>, st: &St, parent: &mut Vec<usize>| {
                for (r, off, kind) in acc {
                    let defs = &st[r as usize];
                    let Some(&first) = defs.iter().next() else { continue };
                    for &d in defs {
                        union(parent, first, d);
                    }
                    uses.push((key, r, off, first, kind));
                }
            };
            if let Some(g) = &ins.guard {
                let mut acc = Vec::new();
                accesses_e(g, &mut acc);
                reads((b, ins.addr, usize::MAX), acc, &st, &mut parent);
                read_regs(&[g], &st, &mut parent, &mut reads_all);
            }
            for (si, s) in ins.stmts.iter().enumerate() {
                let mut acc = Vec::new();
                accesses_s(s, &mut acc);
                reads((b, ins.addr, si), acc, &st, &mut parent);
                let returns = match s {
                    S::Goto(E::Const(_)) => false,
                    S::Goto(_) => true,
                    _ => block_return(s).is_some(),
                };
                if returns {
                    ret_defs.extend(st[0].iter().copied());
                }
                if let S::Call { target: E::Const(t), .. } = s {
                    if let Some(&d) = ids.get(&(b, ii, si, 0)) {
                        call_rets.push((*t, d));
                    }
                    for r in 0..4u8 {
                        if let Some(&d) = st[r as usize].iter().next() {
                            if st[r as usize].len() == 1 {
                                call_args.push((*t, r, d));
                            }
                        }
                    }
                }
                let (mut used, mut _w) = (BTreeSet::new(), BTreeSet::new());
                regs_s(s, &mut used, &mut _w);
                let regs: Vec<E> = used.into_iter().map(E::Reg).collect();
                read_regs(&regs.iter().collect::<Vec<_>>(), &st, &mut parent, &mut reads_all);
                if let S::SetReg(i, e) = s {
                    let addr = match e {
                        E::Call(H::Ldr, a) if a.len() == 2 => Some(&a[1]),
                        E::Load { w: ir::Width::B32, addr, .. } => Some(match &**addr {
                            E::Bin(ir::Bin::And, x, k) if matches!(**k, E::Not(_)) => &**x,
                            a => a,
                        }),
                        _ => None,
                    };
                    let from = match addr {
                        Some(E::Const(g)) => Some(Ok(*g)),
                        Some(E::Bin(ir::Bin::Add, x, k)) => match (&**x, &**k) {
                            (E::Reg(r), E::Const(off)) if *r < 13 => st[*r as usize].iter().next().map(|&bd| Err((bd, *off))),
                            _ => None,
                        },
                        Some(E::Reg(r)) if *r < 13 => st[*r as usize].iter().next().map(|&bd| Err((bd, 0))),
                        _ => None,
                    };
                    if let (Some(from), Some(&d)) = (from, ids.get(&(b, ii, si, *i))) {
                        loads.push((d, from));
                    }
                    if let Some(&d) = ids.get(&(b, ii, si, *i)) {
                        match e {
                            E::Const(v) => {
                                consts.insert(d, *v);
                            }
                            E::Bin(ir::Bin::Add, x, k) => {
                                if let (E::Reg(r), E::Const(k)) = (&**x, &**k) {
                                    if *r < 13 && st[*r as usize].len() == 1 {
                                        derived.push((d, *st[*r as usize].iter().next().unwrap(), *k));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                for (r, src) in defs_s(s) {
                    let d = ids[&(b, ii, si, r)];
                    if let Some(j) = src {
                        for &x in &st[j as usize & 15] {
                            union(&mut parent, d, x);
                        }
                    }
                    let set = &mut st[r as usize & 15];
                    if !cond {
                        set.clear();
                    }
                    set.insert(d);
                }
            }
        }
    }
    let groups = parent.len();
    let mut gsize: HashMap<usize, usize> = HashMap::new();
    for x in 0..groups {
        *gsize.entry(find(&mut parent, x)).or_default() += 1;
    }
    // constants through added constants (`r2 = r1 + 0x10` with `r1 = 0x0217A9F4`)
    for _ in 0..4 {
        for &(d, bd, k) in &derived {
            if let Some(&c) = consts.get(&bd) {
                consts.entry(d).or_insert(c.wrapping_add(k));
            }
        }
    }
    // a group holding one constant wherever it is read (every definition sets the same value)
    let mut gconst: HashMap<usize, Option<u32>> = HashMap::new();
    let mut nconst: HashMap<usize, usize> = HashMap::new();
    for (&d, &v) in &consts {
        let g = find(&mut parent, d);
        *nconst.entry(g).or_default() += 1;
        let e = gconst.entry(g).or_insert(Some(v));
        if *e != Some(v) {
            *e = None;
        }
    }
    let gconst: HashMap<usize, u32> = gconst.into_iter().filter_map(|(g, v)| Some((g, v?))).filter(|(g, _)| nconst[g] == gsize[g]).collect();
    // interior pointers: a group whose definitions all add the same constant to one other group
    // (`r3 = kart + 0x200`; halfword and byte accesses reach only 0xFF past their base)
    let mut inner: HashMap<usize, Option<(usize, u32)>> = HashMap::new();
    let mut nder: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    for &(d, bd, k) in &derived {
        let (g, bg) = (find(&mut parent, d), find(&mut parent, bd));
        nder.entry(g).or_default().insert(d);
        let e = inner.entry(g).or_insert(Some((bg, k)));
        if *e != Some((bg, k)) || bg == g {
            *e = None;
        }
    }
    let inner: HashMap<usize, (usize, u32)> = inner.into_iter().filter_map(|(g, v)| Some((g, v?))).filter(|(g, _)| nder[g].len() == gsize[g] && !gconst.contains_key(g)).collect();
    // a group's root (the struct's own address) and the bias its values carry past it
    let resolve = |mut g: usize| -> (usize, u32) {
        let mut bias = 0u32;
        for _ in 0..8 {
            match inner.get(&g) {
                Some(&(bg, k)) => {
                    bias = bias.wrapping_add(k);
                    g = bg;
                }
                None => break,
            }
        }
        (g, bias)
    };
    // vote per root group, at the struct offsets (bias plus access offset)
    let mut offs: HashMap<usize, BTreeSet<u32>> = HashMap::new();
    for u in &uses {
        let g = find(&mut parent, u.3);
        let (g, bias) = resolve(g);
        offs.entry(g).or_default().insert(bias.wrapping_add(u.2));
    }
    let mut votes: HashMap<usize, BTreeMap<String, usize>> = HashMap::new();
    for (g, ks) in &offs {
        let score = votes.entry(*g).or_default();
        for &k in ks {
            for st in (notes.fields_of)(k) {
                *score.entry(st).or_default() += 1;
            }
        }
    }
    // what the callers pass counts double; what the function is declared to take decides
    for r in 0..4u8 {
        if let Some(st) = (notes.arg_hint)(r) {
            let g = find(&mut parent, r as usize);
            *votes.entry(g).or_default().entry(st).or_default() += 2;
        }
        if let Some(st) = (notes.declared)(r) {
            let g = find(&mut parent, r as usize);
            *votes.entry(g).or_default().entry(st).or_default() += 1000;
        }
    }
    // what the called function takes (its own accesses and its other callers) counts double
    for &(t, r, d) in &call_args {
        if let Some(st) = (notes.param_of)(t, r) {
            let g = find(&mut parent, d);
            *votes.entry(g).or_default().entry(st).or_default() += 2;
        }
    }
    // what the called function returns counts double
    for &(t, d) in &call_rets {
        if let Some(st) = (notes.ret_of)(t) {
            let g = find(&mut parent, d);
            *votes.entry(g).or_default().entry(st).or_default() += 2;
        }
    }
    // the address of a global that is a struct itself
    for (&g, &v) in &gconst {
        if let Some(st) = (notes.global_is)(v) {
            *votes.entry(g).or_default().entry(st).or_default() += 2;
        }
    }
    let decide = |votes: &HashMap<usize, BTreeMap<String, usize>>| -> HashMap<usize, String> {
        let mut winner = HashMap::new();
        for (g, score) in votes {
            let best = score.values().copied().max().unwrap_or(0);
            let mut top = score.iter().filter(|(_, v)| **v == best && best > 0);
            if let (Some((st, _)), None) = (top.next(), top.next()) {
                winner.insert(*g, st.clone());
            }
        }
        winner
    };
    let mut winner = decide(&votes);
    // the global or the (root group, struct offset) a loaded pointer comes from
    let source = |from: &Result<u32, (usize, u32)>, parent: &mut Vec<usize>| -> Result<u32, (usize, u32)> {
        match from {
            Ok(g) => Ok(*g),
            Err((bd, off)) => match consts.get(bd) {
                Some(&c) => Ok(c.wrapping_add(*off)),
                None => {
                    let (g, bias) = resolve(find(parent, *bd));
                    Err((g, bias.wrapping_add(*off)))
                }
            },
        }
    };
    // pointers loaded from typed globals and from pointer fields of typed values vote for what
    // they point to; a newly typed value can type the pointers loaded from it, so repeat
    for _ in 0..4 {
        let mut more = votes.clone();
        for (d, from) in &loads {
            let st = match source(from, &mut parent) {
                Ok(g) => (notes.global_points)(g),
                Err((g, off)) => winner.get(&g).and_then(|w| (notes.field_points)(w, off)),
            };
            if let Some(st) = st {
                *more.entry(find(&mut parent, *d)).or_default().entry(st).or_default() += 2;
            }
        }
        let next = decide(&more);
        if next == winner {
            break;
        }
        winner = next;
    }
    // values still untyped: accessed at 3+ distinct offsets that are all fields of exactly one
    // known struct, and unlikely to all match it by chance (density^offsets under 2%)
    for (g, ks) in &offs {
        if winner.contains_key(g) || ks.len() < 3 {
            continue;
        }
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for &k in ks {
            for st in (notes.structs_with)(k) {
                *count.entry(st).or_default() += 1;
            }
        }
        let mut full = count.iter().filter(|(_, n)| **n == ks.len());
        if let (Some((st, _)), None) = (full.next(), full.next()) {
            if (notes.density)(st).powi(ks.len() as i32) < 0.02 {
                winner.insert(*g, st.clone());
            }
        }
    }
    // a register read only where it holds one struct-typed value takes the struct's name
    let mut seen: BTreeMap<u8, Option<usize>> = BTreeMap::new();
    for &(r, d) in &reads_all {
        let g = find(&mut parent, d);
        let e = seen.entry(r).or_insert(Some(g));
        if *e != Some(g) {
            *e = None;
        }
    }
    let regs: BTreeMap<u8, String> = seen.iter().filter_map(|(&r, g)| Some((r, winner.get(&(*g)?)?.clone()))).collect();
    // arguments: entry values the function reads
    let mut entry_read = BTreeSet::new();
    for &(r, d) in &reads_all {
        if r < 4 && find(&mut parent, d) == find(&mut parent, r as usize) {
            entry_read.insert(r);
        }
    }
    let args: BTreeMap<u8, String> = entry_read.into_iter().filter_map(|r| {
        let g = find(&mut parent, r as usize);
        Some((r, winner.get(&g)?.clone()))
    }).collect();
    let calls: Vec<(u32, u8, String)> = call_args.into_iter().filter_map(|(t, r, d)| {
        let g = find(&mut parent, d);
        Some((t, r, winner.get(&g)?.clone()))
    }).collect();
    let mut map = FieldMap::new();
    // what loaded pointers come from, by group (for the dump)
    let mut loaded: HashMap<usize, Result<u32, (usize, u32)>> = HashMap::new();
    if dumping() {
        for (d, from) in &loads {
            let g = find(&mut parent, *d);
            let src = source(from, &mut parent);
            loaded.insert(g, src);
        }
    }
    let mut dump = Vec::new();
    for (key, r, off, d, kind) in uses {
        let (g, bias) = resolve(find(&mut parent, d));
        let at = bias.wrapping_add(off);
        let f = match winner.get(&g) {
            Some(st) => (notes.field_in)(st, at),
            None => (notes.field)(at),
        };
        // the base holds one constant wherever it is read: an access at the start of a named global variable is
        // that variable's (`globals::g_race(m)`)
        let f = f.or_else(|| {
            let a = gconst.get(&g)?.wrapping_add(at);
            let (name, primary) = (notes.global_var)(a)?;
            Some(ir::FieldRef { strukt: ir::GLOBALS.to_string(), module: "globals".to_string(), name, off: a, primary, fx: false })
        });
        if dumping() {
            let k = KINDS[kind as usize];
            if let Some(&v) = gconst.get(&g) {
                dump.push(format!("gacc,{entry:#X},{:#X},{k}", v.wrapping_add(at)));
            } else if let (Some(st), None) = (winner.get(&g), &f) {
                dump.push(format!("miss,{entry:#X},{st},{at:#X},{k}"));
            } else if f.is_none() {
                match loaded.get(&g) {
                    Some(Ok(gl)) => dump.push(format!("gptr,{entry:#X},{gl:#X},{at:#X},{k},")),
                    Some(Err((bg, foff))) => {
                        if let Some(w) = winner.get(bg) {
                            dump.push(format!("fptr,{entry:#X},{w},{foff:#X},{at:#X},{k}"));
                        }
                    }
                    None => {
                        if let Some(a) = (0..4u8).find(|&a| find(&mut parent, a as usize) == g) {
                            dump.push(format!("arg,{entry:#X},{a},{at:#X},{k}"));
                        }
                    }
                }
            } else if let (Some(Ok(gl)), Some(st)) = (loaded.get(&g), winner.get(&g)) {
                dump.push(format!("gptr,{entry:#X},{gl:#X},{at:#X},{k},{st}"));
            }
        }
        if let Some(f) = f {
            map.entry(key).or_default().insert((r, off), (f, bias));
        }
    }
    if !dump.is_empty() {
        DUMP.with(|x| x.borrow_mut().extend(dump));
    }
    // every returned value is the same struct, or null (`return 0` paths don't count)
    let ret_groups: BTreeSet<usize> = ret_defs.iter().map(|&d| find(&mut parent, d)).filter(|g| gconst.get(g) != Some(&0)).collect();
    let ret_types: BTreeSet<Option<String>> = ret_groups.iter().map(|g| winner.get(g).cloned()).collect();
    let ret = match ret_types.into_iter().collect::<Vec<_>>().as_slice() {
        [Some(st)] => Some(st.clone()),
        _ => None,
    };
    let callees = call_rets.iter().map(|&(t, _)| t & !1).collect();
    let mut field_ptrs = Vec::new();
    for (d, from) in &loads {
        if let Err((g, off)) = source(from, &mut parent) {
            if let (Some(w), Some(t)) = (winner.get(&g), winner.get(&find(&mut parent, *d))) {
                field_ptrs.push((w.clone(), off, t.clone()));
            }
        }
    }
    Typed { fields: map, regs, args, calls, ret, callees, field_ptrs }
}

/// Local names for the struct-typed registers: the struct's module name (`kart`), numbered when
/// several registers hold the same struct (`kart`, `kart_2`); never a name the code already uses.
fn typed_names(regs: &BTreeMap<u8, String>, module: &dyn Fn(&str) -> Option<String>) -> HashMap<u8, String> {
    const TAKEN: &[&str] = &["c", "m", "pc", "t", "x", "v", "th", "sc", "res", "ea", "ax", "v0", "v1", "l", "h", "target", "old", "iw", "sp", "lr", "R"];
    let mut used: BTreeSet<String> = TAKEN.iter().map(|s| s.to_string()).collect();
    if flag_locals::enabled() && CURRENT.with(|c| c.borrow().1.is_some()) {
        used.extend(["flag_n", "flag_z", "flag_c", "flag_v"].map(str::to_string));
    }
    let mut out = HashMap::new();
    for (&r, st) in regs {
        let Some(base) = module(st) else { continue };
        let base = if base.starts_with('r') && base[1..].chars().all(|c| c.is_ascii_digit()) { format!("{base}_") } else { base };
        let mut n = base.clone();
        let mut k = 2;
        while !used.insert(n.clone()) {
            n = format!("{base}_{k}");
            k += 1;
        }
        out.insert(r, n);
    }
    out
}

/// [`emit_t1`] with comments from `notes`.
pub fn emit_t1_annotated(f: &Func, id: &str, img: Option<&Image>, notes: &Notes) -> Result<String, Reason> {
    emit_t1_full(f, id, img, notes, None)
}

/// Per-instruction budget cost `(instruction, ends its block with a jump)`, as for
/// [`crate::lift::emit_cost`] (the ARM7 charges cycles); `None` charges one per instruction.
pub type Cost<'a> = Option<&'a dyn Fn(&crate::arm::Decoded, bool) -> u32>;

/// Prove block-local constant BX targets. Never carry values across a call, helper,
/// conditional write or block boundary. Literal-pool loads have already been folded
/// by lowering; arbitrary memory reads are deliberately not evaluated here.
fn constant_tails(insts: &mut [ir::Ins], f: &Func, thumb: u32, block: u32, fallback: &mut BTreeMap<(u32, u32), E>) {
    fn value(e: &E, regs: &HashMap<u8, u32>, temps: &HashMap<ir::Tmp, u32>) -> Option<u32> {
        match e {
            E::Const(v) => Some(*v),
            E::Reg(r) => regs.get(r).copied(),
            E::Tmp(t) => temps.get(t).copied(),
            E::Iw(e) => value(e, regs, temps).map(|v| if v & 1 != 0 { v } else { v & !3 }),
            _ => None,
        }
    }
    let mut regs = HashMap::new();
    for ins in insts {
        let unconditional = ins.cond == 14 && ins.guard.is_none();
        let mut temps = HashMap::new();
        for s in &mut ins.stmts {
            if let S::Goto(e) = s {
                if let Some(t) = value(e, &regs, &temps) {
                    if !f.blocks.contains(&((t & !1) | thumb)) {
                        fallback.insert((block, t), e.clone());
                        *e = E::Const(t);
                    }
                }
            }
            match s {
                S::Let(t, e) => {
                    if let Some(v) = value(e, &regs, &temps) { temps.insert(*t, v); }
                    else { temps.remove(t); }
                }
                S::Let2(a, b, _) => {
                    temps.remove(a);
                    temps.remove(b);
                }
                S::SetReg(r, e) => {
                    let v = unconditional.then(|| value(e, &regs, &temps)).flatten();
                    if let Some(v) = v { regs.insert(*r, v); }
                    else { regs.remove(r); }
                }
                S::Call { .. } | S::Do(_) | S::IfSome(..) | S::ExcReturn(_) => {
                    regs.clear();
                    temps.clear();
                }
                _ => {}
            }
        }
    }
}

/// Memory addresses `base + reg` where `reg` holds, wherever the access runs, a small constant set earlier in the same
/// block become `base + constant`: the same address, so the access reads as a field of what `base` points to. Only
/// unconditional plain register writes of constants are followed; any other write of the register, or a statement
/// that calls out (which may change any register), forgets it. Constants that look like addresses are left alone
/// (`table + index` is not a field).
fn const_offsets(insts: &mut [ir::Ins]) {
    fn has_call(e: &E) -> bool {
        match e {
            // a word load is no call
            E::Call(H::Ldr, a) => a.iter().any(has_call),
            E::Call(..) => true,
            E::Bin(_, a, b) | E::Cmp(_, _, a, b) => has_call(a) || has_call(b),
            E::Load { addr, .. } => has_call(addr),
            E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => has_call(a),
            _ => false,
        }
    }
    fn fix(a: &mut E, known: &HashMap<u8, u32>) {
        match a {
            E::Bin(ir::Bin::And, x, k) if matches!(**k, E::Not(_)) => fix(x, known),
            E::Bin(ir::Bin::Add, x, y) => {
                if let (E::Reg(r), E::Reg(i)) = (&**x, &**y) {
                    if *r < 13 && !known.contains_key(r) {
                        if let Some(&v) = known.get(i) {
                            **y = E::Const(v);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn fix_e(e: &mut E, known: &HashMap<u8, u32>) {
        match e {
            E::Load { addr, .. } => {
                fix(addr, known);
                fix_e(addr, known);
            }
            E::Call(H::Ldr, a) if a.len() == 2 => {
                fix(&mut a[1], known);
                fix_e(&mut a[1], known);
            }
            E::Bin(_, a, b) | E::Cmp(_, _, a, b) => {
                fix_e(a, known);
                fix_e(b, known);
            }
            E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a) | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => fix_e(a, known),
            _ => {}
        }
    }
    let mut known: HashMap<u8, u32> = HashMap::new();
    for ins in insts {
        let always = ins.cond == 14 && ins.guard.is_none();
        for s in &mut ins.stmts {
            match s {
                S::Store { addr, val, .. } if !has_call(addr) && !has_call(val) => {
                    fix(addr, &known);
                    fix_e(addr, &known);
                    fix_e(val, &known);
                }
                S::SetReg(r, e) if !has_call(e) => {
                    fix_e(e, &known);
                    match e {
                        E::Const(v) if always && *v < 0x1_0000 => {
                            known.insert(*r, *v);
                        }
                        _ => {
                            known.remove(r);
                        }
                    }
                }
                S::Let(_, e) | S::SetFlag(_, e) | S::SetNz(e) if !has_call(e) => fix_e(e, &known),
                _ => known.clear(),
            }
        }
    }
}

/// [`emit_t1_annotated`] with the translation's budget cost model.
pub fn emit_t1_full(f: &Func, id: &str, img: Option<&Image>, notes: &Notes, cost: Cost) -> Result<String, Reason> {
    let names = notes.call;
    let (live, live_in0) = crate::raise::flag_liveness_blocks(f, img);
    // blocks reachable from the entry through internal edges
    let mut blocks: BTreeMap<u32, Block> = BTreeMap::new();
    let mut switches: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut tail_fallback = BTreeMap::new();
    let mut work = vec![f.entry];
    while let Some(b) = work.pop() {
        if blocks.contains_key(&b) || !f.blocks.contains(&b) {
            continue;
        }
        let mut insts = ir::lower_block(f, b, img);
        if insts.is_empty() {
            return Err("empty block");
        }
        let thumb = b & 1;
        let mut succ = Vec::new();
        let mut falls = true;
        for ins in &mut insts {
            crate::raise::drop_dead_flags(&mut ins.stmts, live[&ins.addr]);
            ir::fold_temps(&mut ins.stmts);
        }
        if cost.is_none() && nospill_enabled() {
            constant_tails(&mut insts, f, thumb, b, &mut tail_fallback);
        }
        fold_compares(&mut insts, &live);
        join_runs(&mut insts);
        for ins in &mut insts {
            for s in &ins.stmts {
                let unconditional = ins.cond == 14;
                match s {
                    S::Goto(E::Const(t)) => {
                        let t = (*t & !1) | thumb;
                        if f.blocks.contains(&t) {
                            succ.push(t);
                        }
                        falls &= !unconditional;
                    }
                    S::Goto(_) => {
                        // a compiled switch: its table's cases become successors (`match`)
                        if let Some(img) = img {
                            let t = crate::lift::computed_targets(f, img, ins.addr);
                            if !t.is_empty() {
                                succ.extend(t.iter().copied());
                                switches.insert(b, t);
                            }
                        }
                        falls &= !unconditional;
                    }
                    S::ExcReturn(_) => falls &= !unconditional,
                    _ => {}
                }
            }
        }
        let last = insts.last().unwrap().addr;
        let next = Func::next(last, &f.insts[&last]);
        let falls_to = falls.then_some(next);
        if falls && f.blocks.contains(&next) {
            succ.push(next);
        }
        let mut seen_s = BTreeSet::new();
        succ.retain(|x| seen_s.insert(*x));
        work.extend(succ.iter().copied());
        let charge = match cost {
            None => insts.len() as u32,
            Some(cost) => {
                let raw = f.block(b);
                raw.iter().enumerate().map(|(i, (_, d))| cost(d, i + 1 == raw.len() && (d.inst.writes_pc() || d.inst.is_call()))).sum()
            }
        };
        blocks.insert(b, Block { start: b, insts, succ, falls_to, charge });
    }
    let sf = crate::raise::flag_effects(f, img);
    let (budget_flags, use_fab, use_fz) = if std::env::var_os("MKDS_FLAG_LOCALS_OFF").is_some() {
        Default::default()
    } else {
        flags_to_locals(&mut blocks, f.entry, &live, &live_in0, &sf)
    };
    // reverse postorder
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    fn dfs(b: u32, blocks: &BTreeMap<u32, Block>, seen: &mut BTreeSet<u32>, order: &mut Vec<u32>) {
        if !seen.insert(b) {
            return;
        }
        for &s in &blocks[&b].succ {
            dfs(s, blocks, seen, order);
        }
        order.push(b);
    }
    dfs(f.entry, &blocks, &mut seen, &mut order);
    order.reverse();
    let rpo: BTreeMap<u32, usize> = order.iter().enumerate().map(|(i, &b)| (b, i)).collect();
    let mut preds: BTreeMap<u32, Vec<u32>> = order.iter().map(|&b| (b, Vec::new())).collect();
    for &b in &order {
        for &s in &blocks[&b].succ {
            preds.get_mut(&s).unwrap().push(b);
        }
    }
    // stack slots as named locals (no-spill emission with suspending polls only: every way out goes through the
    // write-backs, and nothing unwinds past them)
    let stack_args = stack_locals::stack_args(&blocks, &order, f.entry, &switches);
    let slot_names: Vec<String> = if cost.is_none() && crate::lift::timing_native() && nospill_enabled() && poll_direct_enabled() && stack_locals::enabled() {
        stack_locals::to_locals(&mut blocks, &order, &preds, f.entry, &switches).map_or(Vec::new(), |p| p.names.into_values().collect())
    } else {
        Vec::new()
    };
    // a constant offset held in a register (Thumb `movs r4, #0x5DC` then `ldr r0, [r3, r4]`) reads as `r3 + 0x5DC`
    if cost.is_none() && crate::lift::timing_native() {
        for b in &order {
            if let Some(blk) = blocks.get_mut(b) {
                const_offsets(&mut blk.insts);
            }
        }
    }
    let slot_decl = if slot_names.is_empty() {
        String::new()
    } else {
        format!("    let ({}) = ({});\n", slot_names.iter().map(|n| format!("mut {n}")).collect::<Vec<_>>().join(", "), slot_names.iter().map(|_| "0u32").collect::<Vec<_>>().join(", "))
    };
    // dominators (Cooper, Harvey, Kennedy)
    let mut idom: BTreeMap<u32, u32> = BTreeMap::new();
    idom.insert(f.entry, f.entry);
    loop {
        let mut changed = false;
        for &b in order.iter().skip(1) {
            let mut new: Option<u32> = None;
            for &p in &preds[&b] {
                if !idom.contains_key(&p) {
                    continue;
                }
                new = Some(match new {
                    None => p,
                    Some(mut a) => {
                        let mut q = p;
                        while a != q {
                            while rpo[&a] > rpo[&q] {
                                a = idom[&a];
                            }
                            while rpo[&q] > rpo[&a] {
                                q = idom[&q];
                            }
                        }
                        a
                    }
                });
            }
            if let Some(n) = new {
                if idom.get(&b) != Some(&n) {
                    idom.insert(b, n);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let dominates = |a: u32, mut b: u32| loop {
        if a == b {
            return true;
        }
        if b == f.entry {
            return false;
        }
        b = idom[&b];
    };
    let mut merge = BTreeSet::new();
    let mut header = BTreeSet::new();
    for &b in &order {
        let mut forward = 0;
        for &p in &preds[&b] {
            if rpo[&p] >= rpo[&b] {
                if !dominates(b, p) {
                    return Err("irreducible control flow");
                }
                header.insert(b);
            } else {
                forward += 1;
            }
        }
        if forward >= 2 {
            merge.insert(b);
        }
    }
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &b in order.iter().skip(1) {
        children.entry(idom[&b]).or_default().push(b);
    }
    // registers the function touches
    let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
    for b in blocks.values() {
        for ins in &b.insts {
            ins.stmts.iter().for_each(|s| regs_s(s, &mut used, &mut written));
            if let Some(g) = &ins.guard {
                regs_e(g, &mut used);
            }
        }
    }
    let mut all: BTreeSet<u8> = used.union(&written).copied().filter(|&i| i < 15).collect();
    // Block 5.5: no-spill emission (ARM9, `--timing native`)
    let nospill = cost.is_none() && crate::lift::timing_native() && nospill_enabled();
    let own = if nospill { CURRENT.with(|c| c.borrow().1.clone()) } else { None };
    let mut body_written = 0u16;
    // the registers this function proves it keeps (no-spill emission, a function without escapes)
    let mut kept = 0u16;
    // registers live after each constant call, by the calling instruction's address
    let mut live_after: HashMap<u32, u16> = HashMap::new();
    let has_poll = nospill && blocks.values().any(|b| header.contains(&b.start) || crate::lift::polls(b.start));
    if nospill {
        let thumb = f.entry & 1;
        let internal = |t: u32| blocks.contains_key(&((t & !1) | thumb));
        // the registers again, with block transfers, direct calls and `msr`
        let all0 = to_mask(&all);
        let (mut u2, mut w2) = (BTreeSet::new(), BTreeSet::new());
        let mut escape: Option<&'static str> = None;
        let mut boundary_bad = false;
        let mut calls = Vec::new();
        for b in blocks.values() {
            if !poll_direct_enabled() && (header.contains(&b.start) || crate::lift::polls(b.start)) {
                escape.get_or_insert("loop (poll point)");
            }
            if b.falls_to.is_some_and(|t| !internal(t)) {
                escape.get_or_insert("falls through");
                boundary_bad = true;
            }
            for ins in &b.insts {
                for s in &ins.stmts {
                    regs_ext(s, all0, &mut u2, &mut w2);
                    if let Some(e) = stmt_escape(s) {
                        escape.get_or_insert(e);
                        boundary_bad = true;
                    }
                    if let S::Call { target: E::Const(t), .. } = s {
                        calls.push(*t);
                    }
                    if let S::Goto(E::Const(t)) = s {
                        if !internal(*t) { calls.push(*t); }
                    }
                }
                if let Some(g) = &ins.guard {
                    regs_e(g, &mut u2);
                }
            }
        }
        if has_poll && poll_direct_enabled() {
            let regs = if poll_direct::narrow() { 0x6000 } else { 0x7FFF };
            u2.extend(mask_regs(regs));
            if !poll_direct::narrow() { w2.extend(mask_regs(regs)); }
        }
        written = w2.into_iter().filter(|&i| i < 15).collect();
        // every register the body can change: `SetReg` (a `bl` sets `lr` this way), plain block loads (`ldm`/`pop`,
        // base write-back), direct calls (their results; what they keep is proven preserved), boundary calls (the
        // volatile registers), `msr` (the banked ones) and full polls. Other helpers that touch `c.r` are escapes,
        // and flag locals hold flags only. Typed `Ptr` parameters and `fx_param_scan` rely on this.
        body_written = to_mask(&written);
        all = u2.union(&written).copied().filter(|&i| i < 15).collect();
        let mut rets = to_mask(&written);
        // what the body may change, with the callees' full effect (their results callers don't read included)
        let mut potential = rets;
        for b in blocks.values() {
            for ins in &b.insts {
                for s in &ins.stmts {
                    if let S::Call { target: E::Const(t), .. } | S::Goto(E::Const(t)) = s {
                        if direct_for(*t).is_some() { potential |= clobbers_for(*t) & 0x7FFF; }
                    }
                }
            }
        }
        let mut own_keep: Option<u16> = None;
        let mut preserved = 0;
        let mut irq_preserved = 0;
        if poll_direct_enabled() && !boundary_bad {
            let (keep, ok) = preserved_regs(&blocks, &order, f.entry, to_mask(&all), &switches,
                &|t| Some(convention_for(t).map_or(0, |d| d.preserved)), true);
            if ok { irq_preserved = keep; }
        }
        if boundary_enabled() {
            // Helpers, computed calls and abnormal returns require the full register file.
            if poll_direct_enabled() {
                // The same symbolic proof was just computed for IRQ certification.
                // Its extra volatile-input restriction is applied separately below.
                preserved = irq_preserved;
            } else if !boundary_bad {
                let (keep, ok) = preserved_regs(&blocks, &order, f.entry, to_mask(&all), &switches,
                    &|t| Some(convention_for(t).map_or(0, |d| d.preserved)), true);
                if ok { preserved = keep; }
            }
        }
        if has_poll && poll_direct_enabled() && !poll_direct::narrow() {
            // A narrow boundary caller cannot supply the interrupted saved
            // registers needed by an unproven IRQ/context path.
            preserved = 0;
        }
        if escape.is_none() {
            let (keep, ret_ok) = preserved_regs(&blocks, &order, f.entry, to_mask(&all), &switches,
                &|_| None, false);
            if !ret_ok {
                // a jump through a register or a popped value that is not the return address (a tail call)
                escape = Some("returns elsewhere");
            } else if poll_direct_enabled() && keep & (1 << 13) == 0 {
                escape = Some("stack pointer not preserved (poll ABI)");
            } else {
                own_keep = Some(keep);
                kept = keep;
                if !(has_poll && poll_direct_enabled() && !poll_direct::narrow())
                    && std::env::var("MKDS_SPILL").map_or(true, |v| v != "exact") {
                    // a closed function's results leave out the registers it keeps (`MKDS_SPILL=exact`: all it
                    // writes) and the ones no caller reads
                    rets &= !keep & needed_for(f.entry);
                }
            }
        }
        let allm = to_mask(&all);
        // register liveness (backward, to a fixed point); every exit reads the results
        let sites = std::cell::RefCell::new(Vec::new());
        let site_live = std::cell::RefCell::new(HashMap::new());
        let entry_live = |results: u16, poll_inputs: bool| {
        let mut lin: BTreeMap<u32, u16> = blocks.keys().map(|&b| (b, 0)).collect();
        loop {
            let mut changed = false;
            // the last round changes nothing, so its call sites hold the final liveness
            sites.borrow_mut().clear();
            for &b in order.iter().rev() {
                let blk = &blocks[&b];
                let mut live = blk.succ.iter().fold(0u16, |a, s| a | lin.get(s).copied().unwrap_or(0));
                if blk.falls_to.is_some_and(|t| !internal(t)) {
                    live |= results;
                }
                for ins in blk.insts.iter().rev() {
                    let cond = ins.cond != 14 || ins.guard.is_some();
                    for s in ins.stmts.iter().rev() {
                        let (mut u, mut w) = (BTreeSet::new(), BTreeSet::new());
                        regs_ext(s, allm, &mut u, &mut w);
                        if let S::Call { target: E::Const(_), .. } = s { site_live.borrow_mut().insert(ins.addr, live); }
                        match s {
                            S::Call { target: E::Const(t), .. } => sites.borrow_mut().push((*t, live)),
                            S::Goto(E::Const(t)) if !internal(*t) => sites.borrow_mut().push((*t, needed_for(f.entry))),
                            _ => {}
                        }
                        match s {
                            S::Goto(E::Const(t)) if internal(*t) => live |= lin.get(&((t & !1) | thumb)).copied().unwrap_or(0),
                            S::Goto(_) | S::IfSome(..) | S::ExcReturn(_) => live |= results,
                            _ => {}
                        }
                        if !cond {
                            live &= !to_mask(&w);
                        }
                        live |= to_mask(&u);
                    }
                    if let Some(g) = &ins.guard {
                        let mut u = BTreeSet::new();
                        regs_e(g, &mut u);
                        live |= to_mask(&u);
                    }
                }
                if poll_inputs && poll_direct_enabled() && (header.contains(&b) || crate::lift::polls(b)) {
                    // A poll observes values even when the function overwrites them
                    // before its ordinary return (e.g. Thumb pops lr into r3).
                    live |= if poll_direct::narrow() { 0x6000 } else { 0x7FFF };
                }
                if lin[&b] != live {
                    lin.insert(b, live);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        lin[&f.entry]
        };
        // returns read what callers read of everything this function may change (results left out of a callee
        // come back once a caller needs them)
        let results = own_keep.map_or(rets, |keep| rets | needed_for(f.entry) & potential & !keep);
        let live_in = entry_live(results, true);
        let call_live = sites.take();
        live_after = site_live.take();
        let boundary_params = if boundary_enabled() { entry_live(VOLATILE, true) & VOLATILE } else { 0 };
        // The BIOS stub preserves volatile values, but a handler must not consume
        // them as implicit interrupted-function arguments when they remain local.
        if poll_direct_enabled() && entry_live(0, false) & VOLATILE != 0 { irq_preserved = 0; }
        LAST_FACTS.with(|x| *x.borrow_mut() = Some(Facts { escape, calls, live_in, written: rets, preserved, boundary_params, irq_preserved, polls: has_poll, cpu: true, call_live, clobbers: potential & !own_keep.unwrap_or(0), stack_args, ..Facts::default() }));
        if let Some(o) = &own {
            // the signature handed in must cover what this emission found (mkds_gen iterates to a fixed point)
            if o.params & live_in != live_in || o.rets & rets != rets {
                return Err("direct signature not converged");
            }
            written = mask_regs(o.rets).collect();
            all = all.union(&written).copied().chain(mask_regs(o.params)).collect();
        }
    }
    // named struct fields at the accesses (printed as accessors)
    let typed = infer_fields(&blocks, &order, &preds, f.entry, notes);
    // what the function's own code shows, without hints from callers or callees (its dump lines are
    // dropped: inference records its facts once)
    let dumped = DUMP.with(|d| d.borrow().len());
    let own_typed = Some(infer_fields(&blocks, &order, &preds, f.entry, &Notes { arg_hint: &|_| None, declared: &|_| None, param_of: &|_, _| None, ret_of: &|_| None, ..*notes }));
    DUMP.with(|d| d.borrow_mut().truncate(dumped));
    let reg_names = typed_names(&typed.regs, notes.module_of);
    let args_doc: Vec<String> = typed.args.iter().map(|(r, st)| match reg_names.get(r) {
        Some(n) => format!("r{r} = `{n}` (a `{st}`)"),
        None => format!("r{r} points to a `{st}`"),
    }).collect();
    // typed signatures (default; `MKDS_TYPED_SIG=0` opts out): the parameters' kinds, and the pointer parameters that stay as they
    // are for the whole function (their accesses print as methods: `kart.bounce_height(m)`)
    let mut reg_names = reg_names;
    let typed_sig = own.is_some() && typed_sig_enabled();
    let sig_info = own.as_ref().map(|o| typed_info(&o.name)).unwrap_or_default();
    let fx_params = own.as_ref().filter(|_| typed_sig).map_or(0, |o| fx_param_scan(&blocks, &typed.fields, o.params, body_written));
    let sig_info = TypedInfo { fx: sig_info.fx | fx_params, ..sig_info };
    // (register, the signature's parameter name, the body's name for the raw value, kind)
    let mut sig_params: Vec<(u8, String, String, Kind)> = Vec::new();
    let mut ptr_regs: HashMap<u8, (String, String)> = HashMap::new();
    // registers in the CPU: the ones this function reads from `c.r`, and the ones its direct calls write back there
    let own_in_cpu = own.as_ref().map_or(0, in_cpu);
    let written_back = if own.is_some() && regs_in_cpu_enabled() {
        let mut m = 0u16;
        for s in blocks.values().flat_map(|b| b.insts.iter()).flat_map(|i| i.stmts.iter()) {
            if let S::Call { target: E::Const(t), .. } | S::Goto(E::Const(t)) = s {
                if let Some(d) = direct_for(*t) { m |= in_cpu(&d); }
            }
        }
        m & body_written
    } else { 0 };
    if let (true, Some(o)) = (typed_sig, &own) {
        for r in mask_regs(o.params & !own_in_cpu).filter(|&r| !(sig_info.lr_implicit && r == 14)) {
            let kind = param_kind(f.entry, r, sig_info, notes);
            let mut handle = reg_names.get(&r).cloned().unwrap_or_else(|| ir::reg_name(r));
            let mut raw = handle.clone();
            // a register named for what it holds later (a saved `r5` that becomes `kart`) keeps its register
            // name in the signature when nothing shows the incoming value is that object
            if kind == Kind::U32 && r < 13 && handle != format!("r{r}") && !typed.args.iter().any(|(a, _)| *a == r) {
                handle = format!("r{r}");
            }
            if let Kind::Ptr(st, _) = &kind {
                if body_written >> r & 1 == 0 {
                    raw = format!("{handle}_raw");
                    reg_names.insert(r, raw.clone());
                    ptr_regs.insert(r, (handle.clone(), st.clone()));
                }
            }
            sig_params.push((r, handle, raw, kind));
        }
    }
    ir::set_ptr_regs(ptr_regs);
    let flag_plan = if own.is_some() && flag_locals::enabled() { flag_locals::for_function(&blocks, f.entry, &order, &live, &sf, has_poll) } else { None };
    let mut ctx = Ctx { local_flags: flag_plan.is_some(), blocks: &blocks, rpo, idom, merge, header, children, names, notes, switches: &switches, fields: typed.fields, budget_flags, native_timing: cost.is_none() && crate::lift::timing_native(), nospill, selfn: own.is_some(), tail_fallback, dirty: body_written, live_after, ins: std::cell::Cell::new(0) };
    ir::set_reg_names(reg_names);
    ir::set_slot_names(slot_names.clone());
    let (own_args, own_ret) = match own_typed {
        Some(o) => (o.args, o.ret),
        None => (typed.args.clone(), typed.ret.clone()),
    };
    LAST_TYPES.with(|t| *t.borrow_mut() = Types { args: typed.args.clone(), calls: typed.calls.clone(), own_args, own_ret, callees: typed.callees.clone(), field_ptrs: typed.field_ptrs.clone() });
    ir::take_field_uses();
    let mut body = String::new();
    let local_flags = ctx.local_flags;
    ctx.local_flags = false;
    do_tree(&ctx, f.entry, 2, &mut body);
    let cpu_before_flags = has_poll || flag_locals::uses_identifier(&body, "c");
    let flag_calls_before = flag_locals::call_count(&body);
    ctx.local_flags = local_flags;
    if local_flags {
        body.clear();
        let _ = ir::take_field_uses();
        ir::set_local_flags(true);
        do_tree(&ctx, f.entry, 2, &mut body);
    }
    ir::set_local_flags(false);
    ir::set_fields(Default::default());

    let mut s = String::new();
    if !args_doc.is_empty() {
        let _ = writeln!(s, "/// Arguments: {}.", args_doc.join(", "));
    }
    if let Some(o) = &own {
        // Block 5.5: the direct variant (for the `direct` crate) and a T1 entry that wraps it
        // A register the body only moves between the CPU and its local (passed on to callees, results of one callee
        // for the next or for the caller) stays in the CPU: the moves go, and so does the local.
        let mut passed = 0u16;
        if regs_in_cpu_enabled() && !has_poll {
            for r in mask_regs(IN_CPU) {
                let name = ir::reg_name(r);
                let stripped = strip_moves(&body, r, &name);
                if stripped != body && !flag_locals::uses_identifier(&stripped, &name) {
                    body = stripped;
                    passed |= 1 << r;
                }
            }
        }
        let params: Vec<u8> = mask_regs(o.params & !own_in_cpu).collect();
        let rets: Vec<u8> = mask_regs(o.rets & !rets_in_cpu(o)).collect();
        let ret_kinds: Vec<Kind> = rets.iter().map(|&r| if typed_sig { ret_kind(f.entry, r, notes) } else { Kind::U32 }).collect();
        let lr_imp = typed_sig && sig_info.lr_implicit;
        let ret_tys: Vec<String> = ret_kinds.iter().map(Kind::ty).collect();
        let ret_ty = match (lr_imp, ret_tys.len()) {
            (false, 0) => "u32".to_string(),
            (false, _) => format!("(u32, {})", ret_tys.join(", ")),
            (true, 0) => "()".to_string(),
            (true, 1) => ret_tys[0].clone(),
            (true, _) => format!("({})", ret_tys.join(", ")),
        };
        let mut d = s.clone();
        let _ = writeln!(d, "#[allow(non_snake_case, unused_variables, unused_assignments, unused_mut, unreachable_code, unused_parens, unused_braces, unused_macros, unused_labels, clippy::all)]");
        let mut ps = Vec::new();
        if takes_cpu(o) { ps.push("c: &mut recomp::rt::Cpu".to_owned()); }
        if o.bus { ps.push("m: &mut recomp::port::Port".to_owned()); }
        let registers = if typed_sig {
            sig_params.iter().map(|(_, handle, raw, k)| match k {
                Kind::U32 if handle == raw => format!("mut {handle}: u32"),
                _ => format!("{handle}: {}", k.ty()),
            }).collect()
        } else {
            params.iter().map(|&i| format!("mut {}: u32", ir::reg_name(i))).collect::<Vec<_>>()
        };
        ps.extend(registers);
        let _ = writeln!(d, "pub fn {}({}) -> {ret_ty} {{", o.name, ps.join(", "));
        let _ = writeln!(d, "    #[allow(unused_imports)] use recomp::rt as R;\n    #[allow(unused_imports)] use recomp::arm::interwork as iw;\n    #[allow(unused_imports)] use recomp::rt::Mem as _;");
        for (_, handle, raw, k) in sig_params.iter().filter(|p| p.3 != Kind::U32 || p.1 != p.2) {
            let _ = writeln!(d, "    let mut {raw} = {};", k.unwrap(handle));
        }
        // the caller's registers this function reads (saved ones, sp, lr), from the CPU
        // (only the ones it names: a register it passes on untouched stays in the CPU)
        let loads: Vec<u8> = mask_regs(own_in_cpu & !passed)
            .filter(|&r| has_poll || o.rets >> r & 1 != 0 || written_back >> r & 1 != 0 || flag_locals::uses_identifier(&body, &ir::reg_name(r))).collect();
        match loads.as_slice() {
            [] => {}
            [r] => { let _ = writeln!(d, "    let mut {} = c.r[{r}];", ir::reg_name(*r)); }
            _ => {
                let _ = writeln!(d, "    let ({}) = ({});", loads.iter().map(|&r| format!("mut {}", ir::reg_name(r))).collect::<Vec<_>>().join(", "),
                    loads.iter().map(|r| format!("c.r[{r}]")).collect::<Vec<_>>().join(", "));
            }
        }
        let locals: Vec<u8> = all.iter().copied().filter(|i| o.params >> i & 1 == 0 && passed >> i & 1 == 0 && !(lr_imp && *i == 14)).collect();
        if !locals.is_empty() {
            let _ = writeln!(d, "    let ({}) = ({});", locals.iter().map(|&i| format!("mut {}", ir::reg_name(i))).collect::<Vec<_>>().join(", "), locals.iter().map(|_| "0u32").collect::<Vec<_>>().join(", "));
        }
        if use_fab || use_fz {
            let mut v = Vec::new();
            if use_fab {
                v.extend(["fa", "fb"]);
            }
            if use_fz {
                v.push("fz");
            }
            let _ = writeln!(d, "    let ({}) = ({});", v.iter().map(|x| format!("mut {x}")).collect::<Vec<_>>().join(", "), v.iter().map(|_| "0u32").collect::<Vec<_>>().join(", "));
        }
        d.push_str(&slot_decl);
        let flag_init = flag_plan.map_or(String::new(), |(input, _)| flag_locals::init(input));
        let flag_exit = flag_plan.map_or(String::new(), |(_, output)| flag_locals::sync(output, false));
        if !flag_init.is_empty() { let _ = writeln!(d, "    {flag_init}"); }
        // the CPU for anything but registers kept there (a function that only writes some back takes it too)
        let cpu = has_poll || [&without_write_backs(&body), &flag_init, &flag_exit].iter().any(|s| flag_locals::uses_identifier(s, "c"))
            || (written_back != 0 || without_read_backs(&body) != body) && o.params & IN_CPU & !(1 << 14) == 0 && rets_in_cpu(o) == 0;
        let bus = has_poll || flag_locals::uses_identifier(&body, "m");
        LAST_FACTS.with(|x| { if let Some(f) = &mut *x.borrow_mut() {
            f.cpu = cpu;
            f.bus = bus;
            f.cpu_before_flags = cpu_before_flags;
            f.flag_calls_before = flag_calls_before;
            f.flag_calls_after = flag_locals::call_count(&body);
            // the poll macro spills and reloads `lr` with the rest of the register file
            f.lr_leaf = lr_leaf(&body) && !(has_poll && poll_direct_enabled());
            f.fx_params = fx_params;
        } });
        let vals: Vec<String> = rets.iter().zip(&ret_kinds).map(|(&i, k)| k.wrap(&ir::reg_name(i))).collect();
        let back = match (lr_imp, vals.len()) {
            (false, 0) => "t".to_string(),
            (false, _) => format!("(t, {})", vals.join(", ")),
            (true, 0) => "()".to_string(),
            (true, 1) => vals[0].clone(),
            (true, _) => format!("({})", vals.join(", ")),
        };
        // an implicit `lr` is never read: every exit of the function returns to it (see `lr_leaf`)
        let let_t = if lr_imp { "" } else { "let t: u32 = $e; " };
        // a register it keeps and wrote back goes back to the caller's value (it holds that value again on the way out)
        // and the results it leaves in the CPU go there
        let restore = write_back((written_back & kept | rets_in_cpu(o)) & !passed);
        let _ = writeln!(d, "    macro_rules! exit {{ ($e:expr) => {{{{ {let_t}{flag_exit}{restore}return {back}; }}}} }}");
        if has_poll && poll_direct_enabled() {
            let _ = writeln!(d, "    macro_rules! poll {{ {} }}", poll_direct::macro_body(local_flags));
        } else {
            let _ = writeln!(d, "    macro_rules! poll {{ ($($x:tt)*) => {{ compile_error!(\"poll in a direct function\") }} }}");
        }
        for mac in ["spill", "reload", "leave"] {
            let _ = writeln!(d, "    macro_rules! {mac} {{ ($($x:tt)*) => {{ compile_error!(\"{mac} in a direct function\") }} }}");
        }
        let _ = writeln!(d, "    macro_rules! budget {{ ($($x:tt)*) => {{}} }}");
        d.push_str(&body);
        d.push_str("}\n");
        LAST_DIRECT.with(|x| *x.borrow_mut() = Some(d));
        // the T1 entry: registers from `c.r`, results back to `c.r`, then on as the translation would
        let _ = writeln!(s, "#[allow(non_snake_case, unused_variables, clippy::all)]");
        let _ = writeln!(s, "pub fn f_{id}_t1(c: &mut recomp::rt::Cpu, m: &mut dyn recomp::rt::Bus, pc: u32) -> u32 {{");
        let _ = writeln!(s, "    #[allow(unused_imports)] use recomp::rt as R;");
        let _ = writeln!(s, "    if pc != {:#X} || !R::t1_enabled({:#X}) {{ return f_{id}(c, m, pc); }}", f.entry, f.entry);
        if poll_direct_enabled() {
            let _ = writeln!(s, "    if !m.can_suspend() {{ return f_{id}(c, m, pc); }}");
        }
        let _ = writeln!(s, "    let mut m = recomp::port::Port::new(m); let m = &mut m;");
        let path = format!("direct::{}", o.name);
        if typed_sig {
            let call = o.call(&path, sig_params.iter().map(|(r, _, _, k)| k.wrap(&format!("c.r[{r}]"))));
            let vs: Vec<String> = (0..rets.len()).map(|k| format!("v{k}")).collect();
            if lr_imp {
                let _ = writeln!(s, "    use recomp::arm::interwork as iw;\n    let x = iw(c.r[14]);");
                match rets.len() {
                    0 => { let _ = writeln!(s, "    {call};"); }
                    1 => { let _ = writeln!(s, "    let v0 = {call};"); }
                    _ => { let _ = writeln!(s, "    let ({}) = {call};", vs.join(", ")); }
                }
            } else if rets.is_empty() {
                let _ = writeln!(s, "    let x = {call};");
            } else {
                let _ = writeln!(s, "    let (x, {}) = {call};", vs.join(", "));
            }
            let sets: String = rets.iter().zip(&vs).zip(&ret_kinds).map(|((i, v), k)| format!("c.r[{i}] = {}; ", k.unwrap(v))).collect();
            if !sets.is_empty() { let _ = writeln!(s, "    {}", sets.trim_end()); }
        } else {
        let call = o.call(&path, params.iter().map(|&i| format!("c.r[{i}]")));
        if rets.is_empty() {
            let _ = writeln!(s, "    let x = {call};");
        } else {
            let vs: Vec<String> = (0..rets.len()).map(|k| format!("v{k}")).collect();
            let _ = writeln!(s, "    let (x, {}) = {call};", vs.join(", "));
            let sets: String = rets.iter().zip(&vs).map(|(i, v)| format!("c.r[{i}] = {v}; ")).collect();
            let _ = writeln!(s, "    {}", sets.trim_end());
        }
        }
        let _ = writeln!(s, "    f_{id}(c, m, x)\n}}");
        ir::set_reg_names(Default::default());
        ir::set_slot_names(Vec::new());
        return Ok(s);
    }
    let _ = writeln!(s, "#[allow(non_snake_case, unused_variables, unused_assignments, unused_mut, unreachable_code, unused_parens, unused_braces, unused_macros, unused_labels, clippy::all)]");
    let _ = writeln!(s, "pub fn f_{id}_t1(c: &mut recomp::rt::Cpu, m: &mut dyn recomp::rt::Bus, pc: u32) -> u32 {{");
    let _ = writeln!(s, "    #[allow(unused_imports)] use recomp::rt as R;\n    #[allow(unused_imports)] use recomp::arm::interwork as iw;\n    #[allow(unused_imports)] use recomp::rt::Mem as _;");
    let _ = writeln!(s, "    if pc != {:#X} || !R::t1_enabled({:#X}) {{ return f_{id}(c, m, pc); }}", f.entry, f.entry);
    if nospill && poll_direct_enabled() {
        let _ = writeln!(s, "    if !m.can_suspend() {{ return f_{id}(c, m, pc); }}");
    }
    let _ = writeln!(s, "    let mut m = recomp::port::Port::new(m); let m = &mut m;");
    let names: Vec<String> = all.iter().map(|&i| ir::reg_name(i)).collect();
    if !all.is_empty() {
        let loads: Vec<String> = all.iter().map(|&i| format!("c.r[{i}]")).collect();
        let _ = writeln!(s, "    let ({}) = ({});", names.iter().map(|n| format!("mut {n}")).collect::<Vec<_>>().join(", "), loads.join(", "));
    }
    if use_fab || use_fz {
        let mut v = Vec::new();
        if use_fab {
            v.push(("fa", "0u32"));
            v.push(("fb", "0u32"));
        }
        if use_fz {
            v.push(("fz", "0u32"));
        }
        let _ = writeln!(s, "    let ({}) = ({});", v.iter().map(|x| format!("mut {}", x.0)).collect::<Vec<_>>().join(", "), v.iter().map(|x| x.1).collect::<Vec<_>>().join(", "));
    }
    s.push_str(&slot_decl);
    let spill: String = written.iter().filter(|&&i| i < 15).map(|&i| format!("c.r[{i}] = {}; ", ir::reg_name(i))).collect();
    let reload: String = all.iter().map(|&i| format!("{} = c.r[{i}]; ", ir::reg_name(i))).collect();
    let _ = writeln!(s, "    macro_rules! spill {{ () => {{ {spill}}} }}");
    let _ = writeln!(s, "    macro_rules! reload {{ () => {{ {reload}}} }}");
    // leaving for anywhere but a fixed block of this function: continue exactly as the translation
    // would (it runs the target if it is one of its blocks, else returns it at once)
    let _ = writeln!(s, "    macro_rules! exit {{ ($e:expr) => {{{{ let t: u32 = $e; spill!(); return f_{id}(c, m, t); }}}} }}");
    // the same when `c.r` is already newer than the locals (after a call, a block load or a mode switch)
    let _ = writeln!(s, "    macro_rules! leave {{ ($e:expr) => {{{{ let t: u32 = $e; return f_{id}(c, m, t); }}}} }}");
    let ctx_native_timing = ctx.native_timing;
    let charge_body = "($pc:expr, $n:expr) => { if !R::spend(c, $n) { spill!(); if !m.slice_end(c, $pc, $n) { c.r[15] = $pc; return R::BUDGET_EXHAUSTED; } reload!(); } }; ($pc:expr, $n:expr, $f:block) => { if !R::spend(c, $n) { spill!(); $f if !m.slice_end(c, $pc, $n) { c.r[15] = $pc; return R::BUDGET_EXHAUSTED; } reload!(); } }";
    if ctx_native_timing {
        // Block 5.4 (`--timing native`): no instruction budget; busy-wait loops keep a poll point
        let _ = writeln!(s, "    macro_rules! budget {{ ($pc:expr, $n:expr) => {{}}; ($pc:expr, $n:expr, $f:block) => {{}} }}");
        let _ = writeln!(s, "    macro_rules! poll {{ {charge_body} }}");
    } else {
        let _ = writeln!(s, "    macro_rules! budget {{ {charge_body} }}");
    }
    s.push_str(&body);
    s.push_str("}\n");
    ir::set_reg_names(Default::default());
    ir::set_slot_names(Vec::new());
    Ok(s)
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}

/// Code for the dominator subtree rooted at `x`.
fn do_tree(c: &Ctx, x: u32, depth: usize, out: &mut String) {
    let mut ys: Vec<u32> = c.children.get(&x).map(|v| v.iter().copied().filter(|y| c.merge.contains(y)).collect()).unwrap_or_default();
    ys.sort_by_key(|y| std::cmp::Reverse(c.rpo[y]));
    if c.header.contains(&x) {
        indent(out, depth);
        let _ = writeln!(out, "'L{}: loop {{", label(x));
        node_within(c, x, &ys, depth + 1, out);
        indent(out, depth);
        out.push_str("}\n");
    } else {
        node_within(c, x, &ys, depth, out);
    }
}

/// `x`'s code inside labeled blocks, each followed by the code of one merge child.
fn node_within(c: &Ctx, x: u32, ys: &[u32], depth: usize, out: &mut String) {
    match ys.split_first() {
        None => block_code(c, x, depth, out),
        Some((&y, rest)) => {
            indent(out, depth);
            let _ = writeln!(out, "'B{}: {{", label(y));
            node_within(c, x, rest, depth + 1, out);
            indent(out, depth);
            out.push_str("}\n");
            do_tree(c, y, depth, out);
        }
    }
}

/// A jump from block `x` to block `y` of this function.
fn branch(c: &Ctx, x: u32, y: u32, depth: usize, out: &mut String) {
    if c.rpo[&y] <= c.rpo[&x] {
        indent(out, depth);
        let _ = writeln!(out, "continue 'L{};", label(y));
    } else if c.merge.contains(&y) {
        indent(out, depth);
        let _ = writeln!(out, "break 'B{};", label(y));
    } else {
        debug_assert_eq!(c.idom[&y], x);
        do_tree(c, y, depth, out);
    }
}

fn block_code(c: &Ctx, x: u32, depth: usize, out: &mut String) {
    let b = &c.blocks[&x];
    indent(out, depth);
    // Block 5.4 (`--timing native`): poll points keep the slice-end check, every other block's `budget!` is empty
    let mac = if c.native_timing && (crate::lift::polls(b.start) || c.header.contains(&x)) { "poll" } else { "budget" };
    if c.nospill && mac == "budget" {
        // Block 5.5: `budget!` is empty without a budget; the line goes (the poll points stay)
        out.truncate(out.len() - 4 * depth);
    } else {
    match c.budget_flags.get(&x) {
        Some(fl) => {
            let _ = writeln!(out, "{mac}!({:#X}, {}, {{ {} }}); // {:#X}", b.start, b.charge, ir::print_locals(fl).replace(char::from(10), " "), b.start & !1);
        }
        None => {
            let _ = writeln!(out, "{mac}!({:#X}, {}); // {:#X}", b.start, b.charge, b.start & !1);
        }
    }
    }
    // `register = source + constant` facts within this block (registers r0-r12 only): a register's
    // entry lives until it or its source is written; anything less plain than a register write clears all
    let mut derived: HashMap<u8, (u8, u32)> = HashMap::new();
    // the last `if` printed, while later instructions with the same condition can join it (`addeq`, `ldmeq`,
    // `bxeq` as one `if`): its condition, where its closing line starts, the registers the condition reads
    let mut open: Option<(String, usize, BTreeSet<u8>)> = None;
    let disturbs = |s: &S, regs: &BTreeSet<u8>| -> bool {
        let (mut r, mut w) = (BTreeSet::new(), BTreeSet::new());
        let block = matches!(s, S::Do(e) if plain_block(e).is_some());
        if block { regs_ext(s, 0, &mut r, &mut w) } else { regs_s(s, &mut r, &mut w) }
        (!block && (clobbers_regs(s) || crate::raise::stmt_flags(s).1 != 0))
            || matches!(s, S::Let(..) | S::Let2(..) | S::Goto(_) | S::ExcReturn(_))
            || w.iter().any(|x| regs.contains(x))
    };
    for ins in &b.insts {
        let mut text = String::new();
        let inner = if ins.cond == 14 && ins.guard.is_none() { depth } else { depth + 1 };
        let set = |k: usize| ir::set_fields(c.fields.get(&(x, ins.addr, k)).cloned().unwrap_or_default());
        let at_start = derived.clone();
        let plain = ins.cond == 14 && ins.guard.is_none();
        for (si, s) in ins.stmts.iter().enumerate() {
            set(si);
            ir::set_bases(derived.clone());
            c.ins.set(ins.addr);
            stmt_code(c, x, s, &ins.stmts[..si], inner, &mut text);
            match s {
                // flag-setting helpers (`R::subs`) and plain block transfers name what they write; a mode
                // change (`msr`, user-bank transfers) can swap banked registers, so it clears everything
                S::Do(e) if has_helper(e, &|h| matches!(h, H::Msr | H::BlockUser)) => derived.clear(),
                S::SetReg(..) | S::Store { .. } | S::Let(..) | S::Let2(..) | S::SetFlag(..) | S::SetNz(_) | S::Do(_) => {
                    for (r, _) in defs_s(s) {
                        derived.remove(&r);
                        derived.retain(|_, (src, _)| *src != r);
                    }
                    if let S::SetReg(i, E::Bin(ir::Bin::Add, a, k)) = s {
                        if let (E::Reg(j), E::Const(k)) = (&**a, &**k) {
                            if plain && *i < 13 && *j < 13 && i != j {
                                derived.insert(*i, (*j, *k));
                            }
                        }
                    }
                }
                _ => derived.clear(),
            }
        }
        ir::set_bases(at_start);
        let cond = match &ins.guard {
            Some(g) => {
                set(usize::MAX);
                let mut regs = BTreeSet::new();
                regs_e(g, &mut regs);
                Some((ir::expr_locals(g), regs))
            }
            None if ins.cond != 14 => Some((ir::cond_expr(ins.cond).to_string(), BTreeSet::new())),
            None => None,
        };
        if !text.is_empty() {
            match cond {
                None => {
                    out.push_str(&text);
                    open = None;
                }
                Some((ct, regs)) => {
                    let close = 4 * depth + 2;
                    match &open {
                        // nothing printed since an `if` with this condition: continue inside it
                        Some((t, at, _)) if *t == ct && out.len() == at + close => out.truncate(*at),
                        _ => {
                            indent(out, depth);
                            let _ = writeln!(out, "if {ct} {{");
                        }
                    }
                    out.push_str(&text);
                    let at = out.len();
                    indent(out, depth);
                    out.push_str("}
");
                    open = Some((ct, at, regs));
                }
            }
        }
        if open.as_ref().is_some_and(|(_, _, regs)| ins.stmts.iter().any(|s| disturbs(s, regs))) {
            open = None;
        }
    }
    if let Some(next) = b.falls_to {
        if c.blocks[&x].succ.contains(&next) && c.rpo.contains_key(&next) {
            branch(c, x, next, depth, out);
        } else {
            indent(out, depth);
            let _ = writeln!(out, "exit!({next:#X});");
        }
    }
}

/// Whether the statements before a call in its instruction (`before`) set `lr` to `ret` and leave it so: a
/// standard `bl` (`lr = ret`, then perhaps flag statements, then the call).
fn lr_set_to(before: &[S], ret: u32) -> bool {
    for s in before.iter().rev() {
        if let S::SetReg(14, E::Const(v)) = s {
            return *v == ret;
        }
        let (mut u, mut w) = (BTreeSet::new(), BTreeSet::new());
        regs_ext(s, 0xFFFF, &mut u, &mut w);
        let plain = matches!(s, S::Let(..) | S::Let2(..) | S::SetFlag(..) | S::SetNz(_) | S::SetReg(..) | S::Store { .. } | S::Do(_))
            && !matches!(s, S::Do(e) if has_helper(e, &|h| matches!(h, H::Msr | H::Block | H::BlockUser)));
        if !plain || w.contains(&14) {
            return false;
        }
    }
    false
}

/// `before` are the statements before `s` in the same instruction.
fn stmt_code(c: &Ctx, x: u32, s: &S, before: &[S], depth: usize, out: &mut String) {
    let thumb = x & 1;
    let line = |out: &mut String, t: &str| {
        indent(out, depth);
        out.push_str(t);
        out.push('\n');
    };
    match s {
        S::Goto(E::Const(t)) if c.rpo.contains_key(&((*t & !1) | thumb)) => branch(c, x, (*t & !1) | thumb, depth, out),
        S::Goto(e) if c.switches.contains_key(&x) => {
            line(out, &format!("match {} {{", ir::expr_locals(e)));
            for &t in &c.switches[&x] {
                indent(out, depth + 1);
                let _ = writeln!(out, "{t:#X} => {{");
                branch(c, x, t, depth + 2, out);
                indent(out, depth + 1);
                out.push_str("}\n");
            }
            line(out, "    t => exit!(t),");
            line(out, "}");
        }
        S::Goto(E::Const(t)) if c.selfn && direct_for(*t).is_some() => {
            let d = direct_for(*t).unwrap();
            let sync = if c.local_flags && d.cpu { flag_locals::sync(crate::raise::NZCV, false) } else { String::new() };
            let reload = if c.local_flags && d.cpu { flag_locals::sync(crate::raise::NZCV, true) } else { String::new() };
            let call = direct_call(c, *t, &d, &d.name);
            // a dispatch point goes on its own line, before the call
            let point = dispatch_point(c, *t);
            if !point.is_empty() { line(out, point.trim_end()); }
            let back = write_back(in_cpu(&d) & c.dirty);
            if !back.is_empty() { line(out, back.trim_end()); }
            let stmt = if typed_sig_enabled() { typed_call_stmt(c, *t, &d, &call, true) } else {
                let rets: Vec<String> = mask_regs(d.rets & !rets_in_cpu(&d)).map(ir::reg_name).collect();
                if rets.is_empty() { format!("let x = {call};") } else { format!("let x: u32; (x, {}) = {call};", rets.join(", ")) }
            };
            let after = reads_after(c, &d, true);
            line(out, &format!("{sync}{stmt} {after}{reload}exit!(x);"));
        }
        S::Goto(E::Const(t)) if c.selfn && boundary_for(*t).is_some() => {
            let d = boundary_for(*t).unwrap();
            line(out, &boundary_call(*t, &ir::reg_name(14), &d, c.local_flags));
            line(out, "exit!(x);");
        }
        // a tail jump into an overlay (`ldr r12, =f; bx r12` from the main image) is a call that returns to our `lr`
        S::Goto(E::Const(t)) if c.selfn && full_for(*t).is_some() && (convention_for(*t).is_some() || overlay_entry(*t)) => {
            line(out, &full_boundary_call(c, *t, &ir::reg_name(14), full_for(*t).unwrap()));
            line(out, "exit!(x);");
        }
        S::Goto(e) => {
            let original = match e { E::Const(t) => c.tail_fallback.get(&(x, *t)).unwrap_or(e), _ => e };
            line(out, &format!("exit!({});", ir::expr_locals(original)));
        }
        S::ExcReturn(e) => {
            let v = ir::expr_locals(e);
            line(out, &format!("spill!(); let v = {v}; let th = c.restore_spsr(); leave!(if th {{ v | 1 }} else {{ v & !3 }});"))
        }
        S::Call { target: E::Const(t), ret } if c.nospill && direct_for(*t).is_some() => {
            // Block 5.5: a closed callee, called directly (nothing to spill)
            let d = direct_for(*t).unwrap();
            // the name as a comment only where the call does not already print it
            let name = (c.names)(*t).filter(|n| *n != d.name).map(|n| format!(" // {n}")).unwrap_or_default();
            let path = if c.selfn { d.name.clone() } else { format!("direct::{}", d.name) };
            let sync = if c.local_flags && d.cpu { flag_locals::sync(crate::raise::NZCV, false) } else { String::new() };
            let reload = if c.local_flags && d.cpu { flag_locals::sync(crate::raise::NZCV, true) } else { String::new() };
            let call = direct_call(c, *t, &d, &path);
            // a dispatch point goes on its own line, before the call
            let point = dispatch_point(c, *t);
            if !point.is_empty() { line(out, point.trim_end()); }
            // the registers the callee reads from the CPU that this function changed
            let back = write_back(in_cpu(&d) & c.dirty);
            if !back.is_empty() { line(out, back.trim_end()); }
            if typed_sig_enabled() {
                // typed call; a leaf with an implicit `lr` returns no pc: it returns to `lr`. That is `ret` (no
                // check needed) only when this very instruction set `lr` to `ret` (a standard `bl`, see `lr_set_to`); otherwise the
                // call keeps the check, on `lr` as the leaf leaves it
                let stmt = typed_call_stmt(c, *t, &d, &call, false);
                let implicit = typed_info(&d.name).lr_implicit;
                let lr_is_ret = lr_set_to(before, *ret);
                let check = if implicit && lr_is_ret { String::new() } else {
                    let x = if implicit { format!("let x = iw({});", ir::reg_name(14)) } else { String::new() };
                    let check = if c.selfn { format!("R::check_return(x, {ret:#X});") } else { format!("if x != {ret:#X} {{ exit!(x); }}") };
                    format!(" {x}{check}")
                };
                let after = reads_after(c, &d, false);
                let after = if after.is_empty() { after } else { format!(" {}", after.trim_end()) };
                line(out, &format!("{sync}{stmt}{check}{after}{reload}{name}"));
                return;
            }
            let rets: Vec<String> = mask_regs(d.rets & !rets_in_cpu(&d)).map(ir::reg_name).collect();
            let stmt = if rets.is_empty() { format!("let x = {call};") } else { format!("let x: u32; (x, {}) = {call};", rets.join(", ")) };
            let check = if c.selfn { format!("R::check_return(x, {ret:#X});") } else { format!("if x != {ret:#X} {{ exit!(x); }}") };
            let after = reads_after(c, &d, false);
            line(out, &format!("{sync}{stmt} {check} {after}{reload}{name}"))
        }
        S::Call { target: E::Const(t), ret } if c.selfn && boundary_for(*t).is_some() => {
            let d = boundary_for(*t).unwrap();
            line(out, &boundary_call(*t, &format!("{ret:#X}"), &d, c.local_flags));
            let check = if c.selfn { format!("R::check_return(x, {ret:#X});") } else { format!("if x != {ret:#X} {{ exit!(x); }}") };
            line(out, &check);
        }
        S::Call { target: E::Const(t), ret } if c.selfn && full_for(*t).is_some() => {
            line(out, &full_boundary_call(c, *t, &format!("{ret:#X}"), full_for(*t).unwrap()));
            line(out, &format!("R::check_return(x, {ret:#X});"));
        }
        S::IfSome(e, _) if c.nospill && block_return(s).is_some() => {
            line(out, &format!("{} exit!(iw(v));{}", inline_block(e), block_note(e)))
        }
        S::Do(e) if c.nospill && plain_block(e).is_some() => line(out, &format!("{}{}", inline_block(e), block_note(e))),
        S::Do(e) if c.nospill && matches!(e, E::Call(H::Msr, _)) => {
            // only the banked registers take part in a mode switch
            let mut regs = BTreeSet::new();
            let mut w = BTreeSet::new();
            for b in c.blocks.values() {
                for ins in &b.insts {
                    ins.stmts.iter().for_each(|s| regs_ext(s, 0, &mut regs, &mut w));
                }
            }
            let banked: Vec<u8> = regs.union(&w).copied().filter(|&i| (8..15).contains(&i)).collect();
            let sp: String = banked.iter().map(|&i| format!("c.r[{i}] = {}; ", ir::reg_name(i))).collect();
            let rl: String = banked.iter().map(|&i| format!(" {} = c.r[{i}];", ir::reg_name(i))).collect();
            line(out, &format!("{sp}{};{rl}", ir::expr_locals(e)))
        }
        S::Call { target, ret } if c.selfn && !matches!(target, E::Const(_)) && abi_calls_enabled() => {
            // a call through a register (a function pointer): checked like a dispatcher boundary
            let (fsync, freload) = if c.local_flags { (flag_locals::sync(crate::raise::NZCV, false), flag_locals::sync(crate::raise::NZCV, true)) } else { Default::default() };
            let spill: String = mask_regs(VOLATILE | 1 << 13 | 1 << 14).map(|r| format!("c.r[{r}] = {}; ", ir::reg_name(r))).collect();
            let reload: String = mask_regs(VOLATILE).map(|r| format!("{} = c.r[{r}]; ", ir::reg_name(r))).collect();
            line(out, &format!("let fptr = {}; let sp0 = c.r[13]; {spill}{fsync}let x = m.call(c, fptr, {ret:#X}); c.r[13] = sp0; {reload}{freload}// function pointer", ir::expr_locals(target)));
            line(out, &format!("R::check_return(x, {ret:#X});"));
        }
        S::Call { target, ret } => {
            let name = match target {
                E::Const(t) => (c.names)(*t).map(|n| format!(" // {n}")).unwrap_or_default(),
                _ => String::new(),
            };
            let call = if c.nospill && matches!(target, E::Const(t) if quiet_for(*t)) { "call_quiet" } else { "call" };
            line(out, &format!("spill!(); let x = m.{call}(c, {}, {ret:#X}); if x != {ret:#X} {{ leave!(x); }} reload!();{name}", ir::expr_locals(target)))
        }
        S::IfSome(e, body) => {
            let exit = match body.as_slice() {
                [S::Goto(E::Iw(v))] if **v == E::Tmp(ir::Tmp::V) => "leave!(iw(v));".to_string(),
                [S::ExcReturn(E::Tmp(ir::Tmp::V))] => "let th = c.restore_spsr(); leave!(if th { v | 1 } else { v & !3 });".to_string(),
                _ => unreachable!("block loads only jump"),
            };
            line(out, &format!("spill!(); if let Some(v) = {} {{ {exit} }} reload!();{}", ir::expr_locals(e), block_note(e)))
        }
        S::Do(e) if syncs(e) => line(out, &format!("spill!(); {}; reload!();{}", ir::expr_locals(e), block_note(e))),
        S::SetReg(i, e) if syncs(e) => line(out, &format!("spill!(); let t = {}; reload!(); {} = t;", ir::expr_locals(e), ir::reg_name(*i))),
        S::Store { w: Width::B32, .. } | _ => {
            let text = ir::print_locals(std::slice::from_ref(s));
            let note = stmt_note(c.notes, s).map(|n| format!(" // {n}")).unwrap_or_default();
            line(out, &format!("{text}{note}"))
        }
    }
}

/// A typed pointer parameter passes as it is,
/// everything else is wrapped in its kind.
fn direct_call(c: &Ctx, target: u32, d: &DirectSig, path: &str) -> String {
    if !typed_sig_enabled() {
        return d.call(path, mask_regs(d.params & !in_cpu(d)).map(ir::reg_name));
    }
    let info = typed_info(&d.name);
    let registers = mask_regs(d.params & !in_cpu(d)).filter(|&i| !(info.lr_implicit && i == 14)).map(|i| {
        let raw = ir::reg_name(i);
        let kind = param_kind(target, i, info, c.notes);
        if let Kind::Ptr(st, _) = &kind {
            if let Some(var) = ir::ptr_var(i, st) { return var; }
        }
        kind.wrap(&raw)
    });
    d.call(path, registers)
}

/// The statement of a typed call: binds the pc to `x` unless `lr` is implicit (a tail call then returns to the
/// caller's own `lr`), and the results to their registers.
fn typed_call_stmt(c: &Ctx, target: u32, d: &DirectSig, call: &str, tail: bool) -> String {
    let info = typed_info(&d.name);
    let regs: Vec<u8> = mask_regs(d.rets & !rets_in_cpu(d)).collect();
    let kinds: Vec<Kind> = regs.iter().map(|&r| ret_kind(target, r, c.notes)).collect();
    let names: Vec<String> = regs.iter().map(|&r| ir::reg_name(r)).collect();
    let plain = kinds.iter().all(|k| *k == Kind::U32);
    let tmps: Vec<String> = (0..regs.len()).map(|k| format!("ret{k}")).collect();
    let moves: String = regs.iter().enumerate().map(|(k, _)| format!(" {} = {};", names[k], kinds[k].unwrap(&tmps[k]))).collect();
    let lr = if info.lr_implicit {
        match (regs.len(), plain) {
            (0, _) => format!("{call};"),
            (1, true) => format!("{} = {call};", names[0]),
            (_, true) => format!("({}) = {call};", names.join(", ")),
            (1, false) => format!("let ret0 = {call};{moves}"),
            (_, false) => format!("let ({}) = {call};{moves}", tmps.join(", ")),
        }
    } else if regs.is_empty() {
        format!("let x = {call};")
    } else if plain {
        format!("let x: u32; (x, {}) = {call};", names.join(", "))
    } else {
        format!("let (x, {}) = {call};{moves}", tmps.join(", "))
    };
    if info.lr_implicit && tail { format!("{lr} let x = iw(lr);") } else { lr }
}

/// Parameter registers that are stored, unchanged and unwritten, into an `fx32` field: they print as `Fx32`.
fn fx_param_scan(blocks: &BTreeMap<u32, Block>, fields: &FieldMap, params: u16, written: u16) -> u16 {
    let mut out = 0u16;
    for b in blocks.values() {
        for ins in &b.insts {
            for (si, s) in ins.stmts.iter().enumerate() {
                let S::Store { w: Width::B32, addr, val: E::Reg(p) } = s else { continue };
                if *p >= 15 || params >> p & 1 == 0 || written >> p & 1 != 0 { continue }
                let addr = match addr { E::Bin(ir::Bin::And, a, m) if **m == E::Not(Box::new(E::Lit(3))) => &**a, a => a };
                let (r, off) = match addr {
                    E::Bin(ir::Bin::Add, b, k) => match (&**b, &**k) { (E::Reg(r), E::Const(v)) => (*r, *v), _ => continue },
                    E::Reg(r) => (*r, 0),
                    _ => continue,
                };
                if fields.get(&(b.start, ins.addr, si)).and_then(|m| m.get(&(r, off))).is_some_and(|(f, _)| f.fx) {
                    out |= 1 << p;
                }
            }
        }
    }
    out
}

/// A call to a function not proven to keep the saved registers: every register the caller holds goes to
/// `c.r` first, and the volatile ones and the saved ones it holds come back after (see [`full_for`]).
fn full_boundary_call(c: &Ctx, target: u32, ret: &str, params: u16) -> String {
    let (fsync, freload) = if c.local_flags { (flag_locals::sync(crate::raise::NZCV, false), flag_locals::sync(crate::raise::NZCV, true)) } else { Default::default() };
    let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
    for b in c.blocks.values() {
        for ins in &b.insts {
            ins.stmts.iter().for_each(|s| regs_s(s, &mut used, &mut written));
            if let Some(g) = &ins.guard { regs_e(g, &mut used); }
        }
    }
    let held = to_mask(&used.union(&written).copied().collect());
    let spill: String = mask_regs(held | params | 1 << 13 | 1 << 14)
        .map(|r| format!("c.r[{r}] = {}; ", ir::reg_name(r))).collect();
    let reload: String = mask_regs(VOLATILE | held & 0x0FF0)
        .map(|r| format!("{} = c.r[{r}]; ", ir::reg_name(r))).collect();
    // the dispatcher's register file is put back afterwards: the saved registers written here belong to this frame,
    // and code below a direct caller must not see them (as in `poll!`)
    format!("let outer = c.r; {spill}{fsync}let x = m.call(c, {target:#X}, {ret}); {reload}{freload}c.r = outer; // full dispatcher boundary")
}

fn boundary_call(target: u32, ret: &str, d: &BoundarySig, local_flags: bool) -> String {
    // The callee takes the CPU and may read or write flags there (hand-written SDK asm): keep the
    // flag locals coherent with `c` across the call, like any other call that still takes a CPU.
    let (fsync, freload) = if local_flags { (flag_locals::sync(crate::raise::NZCV, false), flag_locals::sync(crate::raise::NZCV, true)) } else { Default::default() };
    let spill: String = mask_regs(d.params | 1 << 13 | 1 << 14)
        .map(|r| format!("c.r[{r}] = {}; ", ir::reg_name(r))).collect();
    let reload: String = mask_regs(VOLATILE)
        .map(|r| format!("{} = c.r[{r}]; ", ir::reg_name(r))).collect();
    // `c.r[13]` is not a result of a direct function: put back the value it had before the spill
    format!("let sp0 = c.r[13]; {spill}{fsync}let x = m.call(c, {target:#X}, {ret}); c.r[13] = sp0; {reload}{freload}// checked dispatcher boundary")
}

#[cfg(test)]
mod typed_sig_tests {
    use super::*;

    #[test]
    fn lr_stays_implicit_only_for_leaves_returning_to_it() {
        assert!(lr_leaf("if r0 == 0 { exit!(iw(lr)); }\nexit!(iw(lr));"));
        assert!(!lr_leaf("lr = 5; exit!(iw(lr));"), "lr is written");
        assert!(!lr_leaf("exit!(iw(r3));"), "returns elsewhere");
        assert!(!lr_leaf("exit!(iw(lr)); exit!(x);"), "one exit is not a return to lr");
        assert!(!lr_leaf("r0 = r1;"), "no exit at all");
        assert!(lr_leaf("let lrx = 1; exit!(iw(lr));"), "a longer identifier is not lr");
    }

    #[test]
    fn marker_aliases_avoid_reserved_names() {
        assert_eq!(marker_alias("Kart").as_deref(), Some("Kart"));
        assert_eq!(marker_alias("Ptr"), None);
        for taken in ["Fx32", "T", "Some", "None", "Ok", "Err", "Option", "Clone", "Default", "Box", "Vec", "R", "Mem"] {
            assert_eq!(marker_alias(taken), None, "{taken}");
        }
        assert_eq!(marker_alias("kart"), None);
        assert_eq!(marker_alias("A B"), None);
    }

    #[test]
    fn implicit_lr_check_dropped_only_after_a_standard_bl() {
        let ret = 0x0200_1235;
        let bl = S::SetReg(14, E::Const(ret));
        let flags = S::SetNz(E::Reg(0));
        assert!(lr_set_to(&[bl.clone()], ret));
        assert!(lr_set_to(&[bl.clone(), flags.clone()], ret), "flag statements between keep the proof");
        assert!(!lr_set_to(&[], ret), "no `lr = ret` in the instruction");
        assert!(!lr_set_to(&[S::SetReg(14, E::Const(ret + 4))], ret), "another return address");
        assert!(!lr_set_to(&[bl, S::SetReg(14, E::Reg(0))], ret), "lr overwritten before the call");
    }

    #[test]
    fn kinds_wrap_and_unwrap_the_same_bits() {
        let p = Kind::Ptr("Kart".into(), "Ptr<Kart>".into());
        assert_eq!(p.wrap("r0"), "Ptr::new(r0)");
        assert_eq!(p.unwrap("v"), "v.0");
        assert_eq!(Kind::Fx32.wrap("r1"), "Fx32::from_bits(r1)");
        assert_eq!(Kind::Fx32.unwrap("v"), "v.bits()");
        assert_eq!(Kind::U32.wrap("r2"), "r2");
    }
}
