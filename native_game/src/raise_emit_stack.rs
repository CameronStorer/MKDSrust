//! Stack slots as named locals (readable Rust; `MKDS_STACK_LOCALS=0` opts out). A word of the function's own frame
//! that is only ever read and written whole at a fixed offset from sp becomes a local, `local_14` for `sp + 0x14`
//! (the offset from the deepest sp of the function, as the original code addresses it).
//!
//! Memory stays exact. A slot is only taken when no pointer to the stack exists (sp is used for nothing but these
//! accesses, its own adjustments and pushes and pops), so nothing else can see the frame while the function runs:
//! callees get their own stack below sp, and the words a callee could read as stack arguments (the 0x40 bytes above
//! sp at a call) stay in memory. The local is loaded from the frame when the frame is made, if any read could come
//! before the first write, and the frame gets its words back before it is released and before every way out of the
//! function (a return, a tail call, a jump the function does not structure), so memory afterwards is as the
//! original leaves it.
use super::*;

pub fn enabled() -> bool {
    std::env::var("MKDS_STACK_LOCALS").map_or(true, |v| v != "0")
}

/// Bytes above sp at a call that a callee may read as stack arguments, when the callee's own use is not known.
const ARGS: i64 = 0x40;

static STACK_ARGS: std::sync::RwLock<Option<std::sync::Arc<HashMap<u32, u32>>>> = std::sync::RwLock::new(None);

/// For each function (entry without the Thumb bit) whose stack use is known: the bytes above its entry sp it reads
/// or writes (its stack arguments; 0 for none). Callers keep only those words of their frame in memory at a call.
pub fn set_stack_args(map: Option<HashMap<u32, u32>>) {
    *STACK_ARGS.write().unwrap() = map.map(std::sync::Arc::new);
}

/// Function entry -> why it has no stack-slot locals, or how many it has (the latest emission of each).
static REASONS: std::sync::Mutex<BTreeMap<u32, Result<usize, &'static str>>> = std::sync::Mutex::new(BTreeMap::new());

fn no<T>(entry: u32, why: &'static str) -> Option<T> {
    if std::env::var_os("MKDS_STACK_DEBUG").is_some() {
        eprintln!("stack-locals {entry:#X}: {why}");
    }
    REASONS.lock().unwrap().insert(entry, Err(why));
    None
}

/// Functions by why they have no stack-slot locals, and the functions and slots that have them, since the last call.
pub fn take_stats() -> (BTreeMap<&'static str, usize>, usize, usize) {
    let all = std::mem::take(&mut *REASONS.lock().unwrap());
    let mut why: BTreeMap<&'static str, usize> = BTreeMap::new();
    let (mut functions, mut slots) = (0, 0);
    for r in all.values() {
        match r {
            Ok(n) => {
                functions += 1;
                slots += n;
            }
            Err(w) => *why.entry(w).or_default() += 1,
        }
    }
    (why, functions, slots)
}

fn args_window(target: Option<u32>) -> i64 {
    target
        .and_then(|t| STACK_ARGS.read().unwrap().as_ref().and_then(|m| m.get(&(t & !1)).copied()))
        .map_or(ARGS, |n| n as i64)
}

/// `e` as sp plus a constant, when it is one (a word access's alignment mask included).
fn sp_rel(e: &E) -> Option<i64> {
    match e {
        E::Reg(13) => Some(0),
        E::Bin(ir::Bin::Add, a, k) => match &**k {
            E::Const(c) => sp_rel(a).map(|o| o + *c as i32 as i64),
            _ => None,
        },
        E::Bin(ir::Bin::Sub, a, k) => match &**k {
            E::Const(c) => sp_rel(a).map(|o| o - *c as i32 as i64),
            _ => None,
        },
        E::Bin(ir::Bin::And, a, k) if **k == E::Not(Box::new(E::Lit(3))) => sp_rel(a),
        _ => None,
    }
}

fn mentions_sp(e: &E) -> bool {
    let mut regs = BTreeSet::new();
    regs_e(e, &mut regs);
    regs.contains(&13)
}

/// A word load at sp + offset: `E::Load` or `R::ldr`.
fn word_load(e: &E) -> Option<i64> {
    match e {
        E::Load { w: Width::B32, addr, .. } => sp_rel(addr),
        E::Call(H::Ldr, a) if a.len() == 2 => sp_rel(&a[1]),
        _ => None,
    }
}

#[derive(Default)]
struct Scan {
    /// Every byte offset (from the entry sp) read or written other than as a whole aligned word load/store.
    bad: BTreeSet<i64>,
    /// Word slots accessed whole: offset -> seen.
    words: BTreeSet<i64>,
}

impl Scan {
    fn bytes(&mut self, at: i64, n: i64) {
        for b in at..at + n {
            self.bad.insert(b);
        }
    }
    /// Collects sp-relative accesses in `e`; false when sp appears anywhere else.
    fn expr(&mut self, e: &E, sp: i64) -> bool {
        if let Some(o) = word_load(e) {
            let k = sp + o;
            // below sp the word is outside the frame (a callee's or an interrupt's to use)
            if k % 4 == 0 && o >= 0 {
                self.words.insert(k);
            } else {
                self.bytes(k & !3, 8);
            }
            return true;
        }
        match e {
            E::Load { w, addr, .. } => match sp_rel(addr) {
                Some(o) => {
                    let n = if *w == Width::B16 { 2 } else { 1 };
                    self.bytes((sp + o) & !3, 4 + n);
                    true
                }
                None => self.expr(addr, sp),
            },
            E::Reg(13) => false,
            E::Bin(_, a, b) | E::Cmp(_, _, a, b) => self.expr(a, sp) && self.expr(b, sp),
            E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a)
            | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => self.expr(a, sp),
            E::Call(_, a) => a.iter().all(|x| self.expr(x, sp)),
            _ => !mentions_sp(e),
        }
    }
}

/// Where a statement is: block, instruction, statement.
type Pos = (u32, usize, usize);

struct Point {
    pos: Pos,
    /// sp (from the entry sp) before the statement.
    sp: i64,
    /// sp after it, when it changes sp.
    after: Option<i64>,
    /// The frame must be in memory here: the function may be left (a return, a tail call, a jump it does not
    /// structure, a switch's default).
    exit: bool,
    /// Control does not go on to the next statement when it runs (a return or a tail call).
    leaves: bool,
    /// The instruction runs unconditionally.
    always: bool,
}

/// sp after a plain block transfer through sp, and the words it touches.
fn block_sp(e: &E, sp: i64) -> Option<(Option<i64>, Vec<i64>)> {
    let (_, pre, up, wb, rn, list) = plain_block(e)?;
    if rn != 13 || list >> 13 & 1 != 0 {
        return None;
    }
    let n = list.count_ones() as i64;
    let first = match (up, pre) {
        (true, false) => 0,
        (true, true) => 4,
        (false, false) => -4 * (n - 1),
        (false, true) => -4 * n,
    };
    let words = (0..n).map(|i| sp + first + 4 * i).collect();
    let after = wb.then_some(if up { sp + 4 * n } else { sp - 4 * n });
    Some((after, words))
}

pub(super) struct Plan {
    /// slot offset (from the entry sp) -> local name
    pub names: BTreeMap<i64, String>,
}

/// Rewrites the function's own word stack slots to locals. `None` when the function has none it can take.
/// sp at every statement of the function and what touches the stack, or `None` when sp is not followed exactly.
fn frame(blocks: &BTreeMap<u32, Block>, order: &[u32], entry: u32, switches: &BTreeMap<u32, Vec<u32>>) -> Result<(Vec<Point>, Scan, Vec<(i64, i64)>), &'static str> {
    let thumb = entry & 1;
    let internal = |t: u32| blocks.contains_key(&((t & !1) | thumb));
    // 1. sp at every statement (one value per point, or the function is left alone), and what touches the stack
    let mut sp_in: BTreeMap<u32, i64> = BTreeMap::new();
    sp_in.insert(entry, 0);
    let mut scan = Scan::default();
    let mut points: Vec<Point> = Vec::new();
    // (sp at the call, the bytes above it the callee may use)
    let mut calls: Vec<(i64, i64)> = Vec::new();
    for &b in order {
        let mut sp = match sp_in.get(&b) { Some(&x) => x, None => return Err("block reached with unknown sp") };
        let blk = &blocks[&b];
        let mut left = false;
        // a conditional sp change that later instructions under the same condition leave from (`addne sp, sp, #8`
        // then `popne {r4, pc}`): (condition, sp when it does not run, sp when it does)
        let mut pending: Option<((u8, Option<E>), i64, i64)> = None;
        for (i, ins) in blk.insts.iter().enumerate() {
            let always = ins.cond == 14 && ins.guard.is_none();
            // the condition: its code, which reads the CPU flags (a folded guard may print the same compare through
            // the flag locals); a guard alone when there is no code
            let key = (ins.cond, if ins.cond == 14 { ins.guard.clone() } else { None });
            if let Some((k, _, taken)) = &pending {
                if always {
                    return Err("conditional sp change (then unconditional)");
                }
                if *k != key {
                    if std::env::var_os("MKDS_STACK_DEBUG").is_some() { eprintln!("stack-locals chain {:#X}: {:?} vs {:?}", ins.addr, k, key); }
                    return Err("conditional sp change (another condition)");
                }
                if let Some(w) = ins.stmts.iter().find(|s| writes_flags(s)) {
                    if std::env::var_os("MKDS_STACK_DEBUG").is_some() { eprintln!("stack-locals flags {:#X}: {w:?}", ins.addr); }
                    return Err("conditional sp change (flags)");
                }
                sp = *taken;
            }
            if let Some(g) = &ins.guard {
                if !scan.expr(g, sp) {
                    return Err("sp used in a guard");
                }
            }
            let start = pending.as_ref().map_or(sp, |p| p.1);
            let mut ins_exits = false;
            for (j, s) in ins.stmts.iter().enumerate() {
                let mut after = None;
                let mut exit = false;
                let mut leaves = false;
                match s {
                    S::SetReg(13, e) => after = Some(sp + match sp_rel(e) { Some(o) => o, None => return Err("sp set to a non-constant") }),
                    S::Store { w, addr, val } => {
                        if !scan.expr(val, sp) {
                            return Err("sp in a stored value");
                        }
                        match sp_rel(addr) {
                            Some(o) if *w == Width::B32 && (sp + o) % 4 == 0 && o >= 0 => {
                                scan.words.insert(sp + o);
                            }
                            Some(o) => scan.bytes((sp + o) & !3, 8),
                            None => {
                                if !scan.expr(addr, sp) {
                                    return Err("sp in a store address");
                                }
                            }
                        }
                    }
                    S::Let(_, e) | S::Let2(_, _, e) | S::SetFlag(_, e) | S::SetNz(e) | S::SetReg(_, e) => {
                        if let Some((after_sp, words)) = block_sp(e, sp) {
                            words.iter().for_each(|&w| scan.bytes(w, 4));
                            after = after_sp;
                        } else if matches!(e, E::Call(H::Block | H::BlockUser | H::Msr | H::Swi, _)) {
                            return Err("block transfer or mode switch");
                        } else if !scan.expr(e, sp) {
                            return Err("sp escapes (expression)");
                        }
                    }
                    S::Do(e) => {
                        if let Some((after_sp, words)) = block_sp(e, sp) {
                            words.iter().for_each(|&w| scan.bytes(w, 4));
                            after = after_sp;
                        } else if matches!(e, E::Call(H::Block | H::BlockUser | H::Msr, _)) {
                            return Err("block transfer or mode switch");
                        } else if !scan.expr(e, sp) {
                            return Err("sp escapes (expression)");
                        }
                    }
                    S::IfSome(e, body) => {
                        let Some((after_sp, words)) = block_sp(e, sp) else { return Err("block load of pc not through sp") };
                        words.iter().for_each(|&w| scan.bytes(w, 4));
                        after = after_sp;
                        let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
                        body.iter().for_each(|x| regs_s(x, &mut used, &mut written));
                        if used.contains(&13) || written.contains(&13) {
                            return Err("sp in a return path");
                        }
                        exit = true;
                        leaves = true;
                    }
                    S::Goto(E::Const(t)) if internal(*t) => {}
                    S::Goto(t) => {
                        if !matches!(t, E::Const(_)) && switches.contains_key(&b) {
                            if !scan.expr(t, sp) {
                                return Err("sp escapes (switch)");
                            }
                            // its cases are blocks of the function; an index outside the table leaves
                            exit = true;
                        } else {
                            if !scan.expr(t, sp) {
                                return Err("sp escapes (jump)");
                            }
                            // a tail call reads its stack arguments where a call would
                            calls.push((sp, args_window(if let E::Const(t) = t { Some(*t) } else { None })));
                            exit = true;
                            leaves = true;
                        }
                    }
                    S::ExcReturn(_) => return Err("exception return"),
                    S::Call { target, .. } => {
                        if !scan.expr(target, sp) {
                            return Err("sp escapes (call target)");
                        }
                        calls.push((sp, args_window(if let E::Const(t) = target { Some(*t) } else { None })));
                    }
                }
                // nothing else may write sp
                let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
                regs_s(s, &mut used, &mut written);
                if written.contains(&13) && after.is_none() && !matches!(s, S::SetReg(13, _)) {
                    return Err("sp written another way");
                }
                points.push(Point { pos: (b, i, j), sp, after, exit, leaves, always });
                if let Some(a) = after {
                    sp = a;
                }
                ins_exits |= leaves;
            }
            if !always && (sp != start || pending.is_some()) {
                // a conditional instruction that moves sp must leave the function when it runs, or be followed by
                // ones under the same condition that do
                if ins_exits {
                    pending = None;
                } else {
                    if ins.stmts.iter().any(writes_flags) {
                        return Err("conditional sp change (sets flags)");
                    }
                    pending = Some((key, start, sp));
                }
                sp = start;
            }
            if always && ins_exits {
                left = true;
            }
        }
        if pending.is_some() {
            return Err("conditional sp change (block ends)");
        }
        if left {
            continue;
        }
        for &s in &blocks[&b].succ {
            match sp_in.get(&s) {
                Some(&x) if x != sp => return Err("sp differs between paths"),
                Some(_) => {}
                None => {
                    sp_in.insert(s, sp);
                }
            }
        }
    }
    Ok((points, scan, calls))
}

/// The bytes above its entry sp the function reads or writes (its stack arguments), when its stack use is known.
pub(super) fn stack_args(blocks: &BTreeMap<u32, Block>, order: &[u32], entry: u32, switches: &BTreeMap<u32, Vec<u32>>) -> Option<u32> {
    let (_, scan, _) = frame(blocks, order, entry, switches).ok()?;
    let words = scan.words.iter().filter(|&&k| k >= 0).map(|&k| k + 4);
    let bytes = scan.bad.iter().filter(|&&b| b >= 0).map(|&b| b + 1);
    Some(words.chain(bytes).max().unwrap_or(0) as u32)
}

pub(super) fn to_locals(blocks: &mut BTreeMap<u32, Block>, order: &[u32], preds: &BTreeMap<u32, Vec<u32>>, entry: u32, switches: &BTreeMap<u32, Vec<u32>>) -> Option<Plan> {
    let (points, scan, calls) = match frame(blocks, order, entry, switches) {
        Ok(x) => x,
        Err(why) => return no(entry, why),
    };
    // 2. the slots: words of this frame (below the entry sp), accessed only whole, out of reach of callees
    let slots: BTreeSet<i64> = scan.words.iter().copied()
        .filter(|&k| k < 0 && (k..k + 4).all(|x| !scan.bad.contains(&x)))
        .filter(|&k| calls.iter().all(|&(s, n)| !(s <= k && k < s + n)))
        .collect();
    if slots.is_empty() {
        let frame: Vec<i64> = scan.words.iter().copied().filter(|&k| k < 0).collect();
        if frame.is_empty() {
            return no(entry, "no frame words");
        }
        if frame.iter().all(|&k| (k..k + 4).any(|x| scan.bad.contains(&x))) {
            return no(entry, "frame words also accessed in part");
        }
        if std::env::var_os("MKDS_STACK_DEBUG").is_some() {
            eprintln!("stack-locals args {entry:#X}: words {frame:?} calls {calls:?}");
        }
        return no(entry, "frame words are callees' stack arguments");
    }
    let deepest = points.iter().map(|p| p.sp.min(p.after.unwrap_or(p.sp))).min().unwrap_or(0);
    let names: BTreeMap<i64, String> = slots.iter().map(|&k| (k, format!("local_{:x}", k - deepest))).collect();
    let index: BTreeMap<i64, u16> = slots.iter().enumerate().map(|(i, &k)| (k, i as u16)).collect();
    // 3. which slots hold a value written by the function: on every path (must) and on some (may)
    let full: BTreeSet<i64> = slots.clone();
    let mut must_in: BTreeMap<u32, BTreeSet<i64>> = BTreeMap::new();
    let mut may_in: BTreeMap<u32, BTreeSet<i64>> = BTreeMap::new();
    must_in.insert(entry, BTreeSet::new());
    may_in.insert(entry, BTreeSet::new());
    let point_at: HashMap<Pos, usize> = points.iter().enumerate().map(|(i, p)| (p.pos, i)).collect();
    let stores_in = |s: &S, sp: i64| -> Option<i64> {
        match s {
            S::Store { w: Width::B32, addr, .. } => sp_rel(addr).map(|o| sp + o).filter(|k| slots.contains(k)),
            _ => None,
        }
    };
    // a frame that is made (sp moves below a slot) starts the slot over: its memory is not the function's write
    let made = |p: &Point, set: &mut BTreeSet<i64>| {
        if let Some(a) = p.after {
            set.retain(|&k| !(a <= k && k < p.sp) && !(p.sp <= k && k < a));
        }
    };
    let mut needs_init: BTreeSet<i64> = BTreeSet::new();
    let mut writeback: Vec<(usize, Vec<i64>)> = Vec::new();
    for _round in 0..64 {
        let mut changed = false;
        needs_init.clear();
        writeback.clear();
        for &b in order {
            let (Some(mut must), Some(mut may)) = (must_in.get(&b).cloned(), may_in.get(&b).cloned()) else { continue };
            let mut left = false;
            for (i, ins) in blocks[&b].insts.iter().enumerate() {
                let always = ins.cond == 14 && ins.guard.is_none();
                let (must0, may0) = (must.clone(), may.clone());
                let mut ins_exits = false;
                for j in 0..ins.stmts.len() {
                    let p = &points[point_at[&(b, i, j)]];
                    let s = &ins.stmts[j];
                    // reads before the statement's own write
                    let mut reads = Vec::new();
                    collect_reads(s, p.sp, &slots, &mut reads);
                    if let Some(g) = (j == 0).then_some(()).and(ins.guard.as_ref()) {
                        collect_reads_e(g, p.sp, &slots, &mut reads);
                    }
                    for k in reads {
                        if !must.contains(&k) {
                            needs_init.insert(k);
                        }
                    }
                    // the frame's words go back before it is released or the function is left
                    let releasing: Vec<i64> = slots.iter().copied()
                        .filter(|&k| p.sp <= k && (p.exit || p.after.is_some_and(|a| a > k)))
                        .collect();
                    if !releasing.is_empty() {
                        for &k in &releasing {
                            if may.contains(&k) && !must.contains(&k) {
                                needs_init.insert(k);
                            }
                        }
                        let back: Vec<i64> = releasing.into_iter().filter(|k| may.contains(k)).collect();
                        if !back.is_empty() {
                            writeback.push((point_at[&(b, i, j)], back));
                        }
                    }
                    if let Some(k) = stores_in(s, p.sp) {
                        must.insert(k);
                        may.insert(k);
                    }
                    made(p, &mut must);
                    made(p, &mut may);
                    ins_exits |= p.leaves;
                }
                if !always {
                    // the instruction may not run: only what held before it is certain
                    must = must.intersection(&must0).copied().collect();
                    may.extend(may0);
                    if ins_exits {
                        must = must0;
                    }
                }
                if always && ins_exits {
                    left = true;
                }
            }
            if left {
                continue;
            }
            for &s in &blocks[&b].succ {
                let m2 = match must_in.get(&s) {
                    Some(x) => x.intersection(&must).copied().collect(),
                    None => must.clone(),
                };
                let y2: BTreeSet<i64> = may_in.get(&s).map_or(may.clone(), |x| x.union(&may).copied().collect());
                if must_in.get(&s) != Some(&m2) || may_in.get(&s) != Some(&y2) {
                    must_in.insert(s, m2);
                    may_in.insert(s, y2);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        if _round == 63 {
            return no(entry, "write-back analysis did not settle");
        }
    }
    let _ = (preds, &full);
    // 4. rewrite: accesses to locals, loads into the frame when it is made, write-backs
    let local = |k: i64| E::Tmp(ir::Tmp::Slot(index[&k]));
    let mut inserts: BTreeMap<Pos, (Vec<S>, Vec<S>)> = BTreeMap::new();
    for (pi, back) in &writeback {
        let p = &points[*pi];
        let v = &mut inserts.entry(p.pos).or_default().0;
        for &k in back {
            v.push(S::Store { w: Width::B32, addr: word_addr(k - p.sp), val: local(k) });
        }
    }
    for p in &points {
        if let Some(a) = p.after {
            let v = &mut inserts.entry(p.pos).or_default().1;
            for &k in needs_init.iter().filter(|&&k| a <= k && k < p.sp) {
                v.push(S::Let(ir::Tmp::Slot(index[&k]), E::Load { w: Width::B32, signed: false, addr: Box::new(word_addr(k - a)) }));
            }
        }
    }
    for p in &points {
        let (b, i, j) = p.pos;
        let s = &mut blocks.get_mut(&b).unwrap().insts[i].stmts[j];
        rewrite_s(s, p.sp, &index);
        if j == 0 {
            if let Some(g) = blocks.get_mut(&b).unwrap().insts[i].guard.as_mut() {
                rewrite_e(g, p.sp, &index);
            }
        }
    }
    for (&(b, i, j), (before, after)) in inserts.iter().rev() {
        let stmts = &mut blocks.get_mut(&b).unwrap().insts[i].stmts;
        for (n, s) in after.iter().enumerate() {
            stmts.insert(j + 1 + n, s.clone());
        }
        for (n, s) in before.iter().enumerate() {
            stmts.insert(j + n, s.clone());
        }
    }
    let names = slots.iter().map(|k| (index[k] as i64, names[k].clone())).collect();
    REASONS.lock().unwrap().insert(entry, Ok(slots.len()));
    Some(Plan { names })
}

/// The statement changes the flags a later instruction's condition reads: a compare (into the flag locals `fa`, `fb`,
/// `fz` too) or a flag set from anything but those locals (which only copies the flags into the CPU).
fn writes_flags(s: &S) -> bool {
    fn from_locals(e: &E) -> bool {
        match e {
            E::Tmp(ir::Tmp::Fa | ir::Tmp::Fb | ir::Tmp::Fz) | E::Const(_) | E::Lit(_) | E::Hex(_) | E::ConstDec(_) | E::Bool(_) => true,
            E::Bin(_, a, b) | E::Cmp(_, _, a, b) => from_locals(a) && from_locals(b),
            E::Not(a) | E::Msb(a) | E::Lsb(a) | E::Bit(a, _) | E::BoolU32(a) => from_locals(a),
            _ => false,
        }
    }
    matches!(s, S::SetFlag(_, e) if !from_locals(e))
        || matches!(s, S::SetNz(_) | S::Let(ir::Tmp::Fa | ir::Tmp::Fb | ir::Tmp::Fz, _))
        || matches!(s, S::Do(E::Call(H::Subs | H::Adds, a)) if !a[1..].iter().all(from_locals))
        || matches!(s, S::Do(E::Call(H::Adcs | H::Sbcs | H::MulLong | H::HalfMul | H::Qalu | H::Msr | H::Swi, _)))
}

/// `sp + o`, masked as a word access is.
fn word_addr(o: i64) -> E {
    let base = if o == 0 { E::Reg(13) } else { E::Bin(ir::Bin::Add, Box::new(E::Reg(13)), Box::new(E::Const(o as u32))) };
    E::Bin(ir::Bin::And, Box::new(base), Box::new(E::Not(Box::new(E::Lit(3)))))
}

fn collect_reads_e(e: &E, sp: i64, slots: &BTreeSet<i64>, out: &mut Vec<i64>) {
    if let Some(o) = word_load(e) {
        if slots.contains(&(sp + o)) {
            out.push(sp + o);
            return;
        }
    }
    match e {
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => {
            collect_reads_e(a, sp, slots, out);
            collect_reads_e(b, sp, slots, out);
        }
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a)
        | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => collect_reads_e(a, sp, slots, out),
        E::Load { addr, .. } => collect_reads_e(addr, sp, slots, out),
        E::Call(_, a) => a.iter().for_each(|x| collect_reads_e(x, sp, slots, out)),
        _ => {}
    }
}

fn collect_reads(s: &S, sp: i64, slots: &BTreeSet<i64>, out: &mut Vec<i64>) {
    match s {
        S::Let(_, e) | S::Let2(_, _, e) | S::SetReg(_, e) | S::SetFlag(_, e) | S::SetNz(e) | S::Do(e) | S::Goto(e) | S::ExcReturn(e) => collect_reads_e(e, sp, slots, out),
        S::Store { addr, val, .. } => {
            collect_reads_e(val, sp, slots, out);
            if sp_rel(addr).is_none() {
                collect_reads_e(addr, sp, slots, out);
            }
        }
        S::Call { target, .. } => collect_reads_e(target, sp, slots, out),
        S::IfSome(e, _) => collect_reads_e(e, sp, slots, out),
    }
}

fn rewrite_e(e: &mut E, sp: i64, index: &BTreeMap<i64, u16>) {
    if let Some(o) = word_load(e) {
        if let Some(&i) = index.get(&(sp + o)) {
            *e = E::Tmp(ir::Tmp::Slot(i));
            return;
        }
    }
    match e {
        E::Bin(_, a, b) | E::Cmp(_, _, a, b) => {
            rewrite_e(a, sp, index);
            rewrite_e(b, sp, index);
        }
        E::Not(a) | E::Shl(a, _) | E::Lsr(a, _) | E::Asr(a, _) | E::Ror(a, _) | E::Rrx(a) | E::Bit(a, _) | E::Msb(a) | E::Lsb(a)
        | E::BoolU32(a) | E::Clz(a) | E::Iw(a) => rewrite_e(a, sp, index),
        E::Load { addr, .. } => rewrite_e(addr, sp, index),
        E::Call(_, a) => a.iter_mut().for_each(|x| rewrite_e(x, sp, index)),
        _ => {}
    }
}

fn rewrite_s(s: &mut S, sp: i64, index: &BTreeMap<i64, u16>) {
    if let S::Store { w: Width::B32, addr, val } = s {
        if let Some(&i) = sp_rel(addr).and_then(|o| index.get(&(sp + o))) {
            let mut v = val.clone();
            rewrite_e(&mut v, sp, index);
            *s = S::Let(ir::Tmp::Slot(i), v);
            return;
        }
    }
    match s {
        S::Let(_, e) | S::Let2(_, _, e) | S::SetReg(_, e) | S::SetFlag(_, e) | S::SetNz(e) | S::Do(e) | S::Goto(e) | S::ExcReturn(e) => rewrite_e(e, sp, index),
        S::Store { addr, val, .. } => {
            rewrite_e(val, sp, index);
            if sp_rel(addr).is_none() {
                rewrite_e(addr, sp, index);
            }
        }
        S::Call { target, .. } => rewrite_e(target, sp, index),
        S::IfSome(e, _) => rewrite_e(e, sp, index),
    }
}
