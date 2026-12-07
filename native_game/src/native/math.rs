//! Fixed-point math pilot, derived from lifted behavior (not SDK source).
//!
//! The value functions in this module have no CPU or simulated-memory dependency.
//! The `*_block` functions below are the temporary ABI/device boundary. Trial only.
use super::{enter, ret};
use crate::rt::{self, Cpu};

/// Signed 20.12 fixed point; all overflowing arithmetic wraps, as on ARM9.
pub type Fx32 = i32;
pub const FX_ONE: Fx32 = 1 << 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct VecFx32 {
    pub x: Fx32,
    pub y: Fx32,
    pub z: Fx32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VecFx16 {
    pub x: i16,
    pub y: i16,
    pub z: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtxFx22(pub [[Fx32; 2]; 2]);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtxFx33(pub [[Fx32; 3]; 3]);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtxFx43(pub [[Fx32; 3]; 4]);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtxFx44(pub [[Fx32; 4]; 4]);

/// The minimum signed value stays negative (two's-complement wrapping absolute).
#[inline]
pub fn fx_abs(value: Fx32) -> Fx32 {
    value.wrapping_abs()
}

/// Arithmetic truncation, toward negative infinity before narrowing to 32 bits.
#[inline]
pub fn fx_mul_trunc(a: Fx32, b: Fx32) -> Fx32 {
    ((a as i64 * b as i64) >> 12) as Fx32
}

/// Add half a fixed-point unit before shifting; ties go toward positive infinity.
#[inline]
pub fn fx_mul(a: Fx32, b: Fx32) -> Fx32 {
    ((a as i64 * b as i64).wrapping_add(0x800) >> 12) as Fx32
}

pub fn vec_add(a: VecFx32, b: VecFx32) -> VecFx32 {
    VecFx32 {
        x: a.x.wrapping_add(b.x),
        y: a.y.wrapping_add(b.y),
        z: a.z.wrapping_add(b.z),
    }
}

pub fn vec_subtract(a: VecFx32, b: VecFx32) -> VecFx32 {
    VecFx32 {
        x: a.x.wrapping_sub(b.x),
        y: a.y.wrapping_sub(b.y),
        z: a.z.wrapping_sub(b.z),
    }
}

pub fn vec_mult_add(scale: Fx32, a: VecFx32, b: VecFx32) -> VecFx32 {
    VecFx32 {
        x: mult_add_component(scale, a.x, b.x),
        y: mult_add_component(scale, a.y, b.y),
        z: mult_add_component(scale, a.z, b.z),
    }
}

fn mult_add_component(scale: Fx32, a: Fx32, b: Fx32) -> Fx32 {
    fx_mul_trunc(scale, a).wrapping_add(b)
}

#[inline]
fn dot_wide(a: VecFx32, b: VecFx32) -> i64 {
    (a.x as i64 * b.x as i64)
        .wrapping_add(a.y as i64 * b.y as i64)
        .wrapping_add(a.z as i64 * b.z as i64)
}

#[inline]
pub fn vec_dot(a: VecFx32, b: VecFx32) -> Fx32 {
    (dot_wide(a, b).wrapping_add(0x800) >> 12) as Fx32
}

#[inline]
pub fn vec_dot_trunc(a: VecFx32, b: VecFx32) -> Fx32 {
    (dot_wide(a, b) >> 12) as Fx32
}

/// The x and y products accumulate in a signed 32-bit word before adding z.
pub fn vec_fx16_dot(a: VecFx16, b: VecFx16) -> Fx32 {
    let (xy, z, _) = dot_fx16_terms(a, b);
    (((xy as i64) + (z as i64)) >> 12) as Fx32
}

fn dot_fx16_terms(a: VecFx16, b: VecFx16) -> (i32, i32, bool) {
    let x = i32::from(a.x) * i32::from(b.x);
    let y = i32::from(a.y) * i32::from(b.y);
    let z = i32::from(a.z) * i32::from(b.z) + 0x800;
    let (xy, overflow) = x.overflowing_add(y);
    (xy, z, overflow)
}

fn cross_wide(a: VecFx32, b: VecFx32) -> [i64; 3] {
    let component = |a: Fx32, b: Fx32, c: Fx32, d: Fx32| {
        (a as i64 * b as i64).wrapping_sub(c as i64 * d as i64)
    };
    [
        component(a.y, b.z, a.z, b.y),
        component(a.z, b.x, a.x, b.z),
        component(a.x, b.y, a.y, b.x),
    ]
}

fn cross_with_bias(a: VecFx32, b: VecFx32, bias: i64) -> VecFx32 {
    let [x, y, z] = cross_wide(a, b).map(|value| (value.wrapping_add(bias) >> 12) as Fx32);
    VecFx32 { x, y, z }
}

#[inline]
pub fn vec_cross(a: VecFx32, b: VecFx32) -> VecFx32 {
    cross_with_bias(a, b, 0)
}

pub fn vec_cross_round(a: VecFx32, b: VecFx32) -> VecFx32 {
    cross_with_bias(a, b, 0x800)
}

fn widen(v: VecFx16) -> VecFx32 {
    VecFx32 {
        x: v.x.into(),
        y: v.y.into(),
        z: v.z.into(),
    }
}

pub fn vec_fx16_cross(a: VecFx16, b: VecFx16) -> VecFx16 {
    let wide = vec_cross_round(widen(a), widen(b));
    VecFx16 {
        x: wide.x as i16,
        y: wide.y as i16,
        z: wide.z as i16,
    }
}

/// Unsigned floor square root, including u64::MAX. Integer arithmetic only.
/// This is the result of the DS sqrt unit in 64-bit mode.
pub fn sqrt_u64(mut value: u64) -> u32 {
    let mut root = 0u64;
    let mut bit = 1u64 << 62;
    while bit > value {
        bit >>= 2;
    }
    while bit != 0 {
        if value >= root + bit {
            value -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root as u32
}

#[inline]
fn distance_squared(a: VecFx32, b: VecFx32) -> u64 {
    let d = vec_subtract(a, b);
    dot_wide(d, d) as u64
}

fn rounded_length(squared: u64) -> Fx32 {
    (sqrt_u64(squared.wrapping_shl(2)).wrapping_add(1) as i32) >> 1
}

/// Matches the leaf's signed final shift, even outside ordinary coordinate ranges.
pub fn vec_distance(a: VecFx32, b: VecFx32) -> Fx32 {
    rounded_length(distance_squared(a, b))
}

pub fn vec_length(v: VecFx32) -> Fx32 {
    rounded_length(dot_wide(v, v) as u64)
}

/// Full DS mode-0 divider result. The quotient's upper word is inverted on overflow.
/// GBATEK: https://problemkaputt.de/gbatek.htm#dsarithmeticunits
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Division {
    pub quotient: i64,
    pub remainder: i64,
}

pub fn div_s32(numerator: i32, denominator: i32) -> Division {
    if denominator == 0 {
        let low = if numerator < 0 { 1u32 } else { u32::MAX };
        Division {
            quotient: (((!low as u64) << 32) | low as u64) as i64,
            remainder: numerator as i64,
        }
    } else {
        // Widen first: MIN / -1 produces the hardware's positive 64-bit quotient.
        Division {
            quotient: numerator as i64 / denominator as i64,
            remainder: numerator as i64 % denominator as i64,
        }
    }
}

fn identity<const ROWS: usize, const COLS: usize>() -> [[Fx32; COLS]; ROWS] {
    let mut result = [[0; COLS]; ROWS];
    for (row, values) in result.iter_mut().enumerate() {
        if row < COLS {
            values[row] = FX_ONE;
        }
    }
    result
}
pub fn mtx_identity22() -> MtxFx22 {
    MtxFx22(identity())
}
pub fn mtx_identity33() -> MtxFx33 {
    MtxFx33(identity())
}
pub fn mtx_identity43() -> MtxFx43 {
    MtxFx43(identity())
}
pub fn mtx_identity44() -> MtxFx44 {
    MtxFx44(identity())
}

pub fn mtx_copy33_to_43(MtxFx33([x, y, z]): MtxFx33) -> MtxFx43 {
    MtxFx43([x, y, z, [0; 3]])
}

pub fn mtx_transpose33(MtxFx33(rows): MtxFx33) -> MtxFx33 {
    MtxFx33(std::array::from_fn(|col| rows.map(|row| row[col])))
}

fn extend_row([x, y, z]: [Fx32; 3], w: Fx32) -> [Fx32; 4] {
    [x, y, z, w]
}

fn truncate_row([x, y, z, _]: [Fx32; 4]) -> [Fx32; 3] {
    [x, y, z]
}

pub fn mtx_copy43_to_44(MtxFx43([x, y, z, translation]): MtxFx43) -> MtxFx44 {
    MtxFx44([
        extend_row(x, 0),
        extend_row(y, 0),
        extend_row(z, 0),
        extend_row(translation, FX_ONE),
    ])
}

pub fn mtx_copy44_to_43(MtxFx44(rows): MtxFx44) -> MtxFx43 {
    MtxFx43(rows.map(truncate_row))
}

pub fn mtx_rot22(sin: Fx32, cos: Fx32) -> MtxFx22 {
    MtxFx22([[cos, sin], [sin.wrapping_neg(), cos]])
}

pub fn mtx_rot_x33(sin: Fx32, cos: Fx32) -> MtxFx33 {
    MtxFx33([[FX_ONE, 0, 0], [0, cos, sin], [0, sin.wrapping_neg(), cos]])
}

pub fn mtx_rot_y33(sin: Fx32, cos: Fx32) -> MtxFx33 {
    MtxFx33([[cos, 0, sin.wrapping_neg()], [0, FX_ONE, 0], [sin, 0, cos]])
}

pub fn mtx_rot_z33(sin: Fx32, cos: Fx32) -> MtxFx33 {
    let MtxFx22([[xx, xy], [yx, yy]]) = mtx_rot22(sin, cos);
    MtxFx33([[xx, xy, 0], [yx, yy, 0], [0, 0, FX_ONE]])
}

pub fn mtx_rot_x43(sin: Fx32, cos: Fx32) -> MtxFx43 {
    mtx_copy33_to_43(mtx_rot_x33(sin, cos))
}

pub fn mtx_rot_y43(sin: Fx32, cos: Fx32) -> MtxFx43 {
    mtx_copy33_to_43(mtx_rot_y33(sin, cos))
}

pub fn mtx_rot_z43(sin: Fx32, cos: Fx32) -> MtxFx43 {
    mtx_copy33_to_43(mtx_rot_z33(sin, cos))
}

pub fn mtx_scale43(scale: VecFx32) -> MtxFx43 {
    MtxFx43([[scale.x, 0, 0], [0, scale.y, 0], [0, 0, scale.z], [0; 3]])
}

/// Multiply each basis row by its corresponding scale, truncating each product.
pub fn mtx_scale_apply33(MtxFx33(rows): MtxFx33, scale: VecFx32) -> MtxFx33 {
    let [x, y, z] = rows;
    MtxFx33([
        x.map(|v| fx_mul_trunc(v, scale.x)),
        y.map(|v| fx_mul_trunc(v, scale.y)),
        z.map(|v| fx_mul_trunc(v, scale.z)),
    ])
}

/// Transform a row vector by the linear part and add the matrix's translation.
pub fn mtx_mult_vec43(v: VecFx32, MtxFx43([x, y, z, translation]): MtxFx43) -> VecFx32 {
    let component = |i| {
        let column = VecFx32 {
            x: x[i],
            y: y[i],
            z: z[i],
        };
        vec_dot_trunc(v, column).wrapping_add(translation[i])
    };
    VecFx32 {
        x: component(0),
        y: component(1),
        z: component(2),
    }
}

// ABI adapters. Scratch registers/flags are observable to the current shadow checker;
// these details deliberately stay out of the value functions above.
fn save(c: &Cpu, m: &mut dyn rt::Bus, regs: &[usize]) {
    let base = c.r[13].wrapping_sub(4 * regs.len() as u32);
    for (i, &r) in regs.iter().enumerate() {
        rt::str_(m, base.wrapping_add(i as u32 * 4), c.r[r]);
    }
}
fn restore(c: &mut Cpu, m: &mut dyn rt::Bus, regs: &[usize]) {
    let base = c.r[13].wrapping_sub(4 * regs.len() as u32);
    for (i, &r) in regs.iter().enumerate() {
        c.r[r] = m.r32(base.wrapping_add(i as u32 * 4) & !3);
    }
}

fn load_vec(m: &mut dyn rt::Bus, address: u32) -> VecFx32 {
    VecFx32 {
        x: rt::ldr(m, address) as i32,
        y: rt::ldr(m, address.wrapping_add(4)) as i32,
        z: rt::ldr(m, address.wrapping_add(8)) as i32,
    }
}

fn vec_add_sub_block(
    c: &mut Cpu,
    m: &mut dyn rt::Bus,
    pc: u32,
    combine: fn(Fx32, Fx32) -> Fx32,
) -> u32 {
    if !enter(c, pc, 13) {
        return rt::BUDGET_EXHAUSTED;
    }
    let [a, b, dst] = [c.r[0], c.r[1], c.r[2]];
    // A store can affect the following component when vectors partially overlap.
    for offset in [0, 4] {
        let lhs = rt::ldr(m, a.wrapping_add(offset));
        let rhs = rt::ldr(m, b.wrapping_add(offset));
        let value = combine(lhs as Fx32, rhs as Fx32) as u32;
        rt::str_(m, dst.wrapping_add(offset), value);
        c.r[12] = lhs;
    }
    c.r[3] = rt::ldr(m, a.wrapping_add(8));
    let rhs = rt::ldr(m, b.wrapping_add(8));
    c.r[0] = combine(c.r[3] as Fx32, rhs as Fx32) as u32;
    rt::str_(m, dst.wrapping_add(8), c.r[0]);
    ret(c)
}

pub fn vec_add_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    vec_add_sub_block(c, m, pc, Fx32::wrapping_add)
}

pub fn vec_subtract_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    vec_add_sub_block(c, m, pc, Fx32::wrapping_sub)
}

pub fn vec_mult_add_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 24) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 14];
    save(c, m, &saved);
    let [scale, a, b, dst] = [c.r[0], c.r[1], c.r[2], c.r[3]];
    for offset in [0, 4] {
        let lhs = rt::ldr(m, a.wrapping_add(offset)) as Fx32;
        let rhs = rt::ldr(m, b.wrapping_add(offset)) as Fx32;
        let value = mult_add_component(scale as Fx32, lhs, rhs);
        rt::str_(m, dst.wrapping_add(offset), value as u32);
    }
    let lhs = rt::ldr(m, a.wrapping_add(8)) as Fx32;
    let rhs = rt::ldr(m, b.wrapping_add(8)) as Fx32;
    let product = scale as Fx32 as i64 * lhs as i64;
    c.r[0] = mult_add_component(scale as Fx32, lhs, rhs) as u32;
    c.r[1] = (product >> 32) as u32;
    c.r[2] = product as u32;
    c.r[12] = rhs as u32;
    rt::str_(m, dst.wrapping_add(8), c.r[0]);
    restore(c, m, &saved);
    ret(c)
}

pub fn abs_block(c: &mut Cpu, _: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 3) {
        return rt::BUDGET_EXHAUSTED;
    }
    rt::subs(c, c.r[0], 0);
    c.r[0] = fx_abs(c.r[0] as i32) as u32;
    ret(c)
}

pub fn mul_trunc_block(c: &mut Cpu, _: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 4) {
        return rt::BUDGET_EXHAUSTED;
    }
    let (a, b) = (c.r[0] as i32, c.r[1] as i32);
    let product = a as i64 * b as i64;
    c.r[2] = product as u32;
    c.r[1] = (product >> 32) as u32;
    c.r[0] = fx_mul_trunc(a, b) as u32;
    ret(c)
}

pub fn mul_block(c: &mut Cpu, _: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 7) {
        return rt::BUDGET_EXHAUSTED;
    }
    let (a, b) = (c.r[0] as i32, c.r[1] as i32);
    let product = a as i64 * b as i64;
    c.r[2] = product as u32;
    rt::adds(c, c.r[2], 0x800);
    c.r[1] = (product.wrapping_add(0x800) >> 32) as u32;
    c.r[0] = fx_mul(a, b) as u32;
    ret(c)
}

fn dot_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32, round: bool) -> u32 {
    if !enter(c, pc, if round { 17 } else { 14 }) {
        return rt::BUDGET_EXHAUSTED;
    }
    save(c, m, &[4, 14]);
    let a = load_vec(m, c.r[0]);
    let b = load_vec(m, c.r[1]);
    c.r[2] = b.x as u32;
    c.r[3] = a.z as u32;
    c.r[12] = a.x as u32;
    if round {
        let sum = dot_wide(a, b);
        rt::adds(c, sum as u32, 0x800);
        c.r[1] = (sum.wrapping_add(0x800) >> 32) as u32;
        c.r[0] = vec_dot(a, b) as u32;
    } else {
        c.r[0] = vec_dot_trunc(a, b) as u32;
    }
    ret(c)
}
pub fn dot_round_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    dot_block(c, m, pc, true)
}
pub fn dot_trunc_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    dot_block(c, m, pc, false)
}

pub fn cross_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 35) {
        return rt::BUDGET_EXHAUSTED;
    }
    save(c, m, &[4, 5, 6, 7, 8, 9, 14]);
    let a = load_vec(m, c.r[0]);
    let b = load_vec(m, c.r[1]);
    let result = vec_cross(a, b);
    let z_positive = a.x as i64 * b.y as i64;
    let z_negative = a.y as i64 * b.x as i64;
    rt::subs(c, z_positive as u32, z_negative as u32);
    c.r[0] = (z_positive.wrapping_sub(z_negative) >> 32) as u32;
    c.r[1] = result.z as u32;
    c.r[3] = result.y as u32;
    c.r[12] = result.x as u32;
    for (offset, value) in [(0, result.x), (4, result.y), (8, result.z)] {
        rt::str_(m, c.r[2].wrapping_add(offset), value as u32);
    }
    ret(c)
}

pub fn cross_round_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 39) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 5, 6, 7, 8, 9, 10, 11, 14];
    save(c, m, &saved);
    let [a, b] = [c.r[0], c.r[1]];
    let bz = rt::ldr(m, b.wrapping_add(8));
    let ay = rt::ldr(m, a.wrapping_add(4));
    let ax = rt::ldr(m, a);
    let by = rt::ldr(m, b.wrapping_add(4));
    let az = rt::ldr(m, a.wrapping_add(8));
    let bx = rt::ldr(m, b);
    let a = VecFx32 {
        x: ax as Fx32,
        y: ay as Fx32,
        z: az as Fx32,
    };
    let b = VecFx32 {
        x: bx as Fx32,
        y: by as Fx32,
        z: bz as Fx32,
    };
    let result = vec_cross_round(a, b);
    let z = (a.x as i64 * b.y as i64).wrapping_sub(a.y as i64 * b.x as i64);
    rt::adds(c, z as u32, 0x800);
    c.r[0] = (z.wrapping_add(0x800) >> 32) as u32;
    c.r[1] = result.z as u32;
    c.r[3] = ((a.y as i64 * b.x as i64) >> 32) as u32;
    c.r[12] = ((a.x as i64 * b.z as i64) >> 32) as u32;
    store_matrix(m, c.r[2], [[result.x, result.y, result.z]]);
    restore(c, m, &saved);
    ret(c)
}

fn load_fx16(m: &mut dyn rt::Bus, a: u32) -> i16 {
    rt::load_h(m, a, 3) as i16
}

pub fn cross_fx16_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 27) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 5, 6, 14];
    save(c, m, &saved);
    let [a, b, dst] = [c.r[0], c.r[1], c.r[2]];
    let bz = load_fx16(m, b.wrapping_add(4));
    let ay = load_fx16(m, a.wrapping_add(2));
    let ax = load_fx16(m, a);
    let by = load_fx16(m, b.wrapping_add(2));
    let az = load_fx16(m, a.wrapping_add(4));
    let bx = load_fx16(m, b);
    let a = VecFx16 {
        x: ax,
        y: ay,
        z: az,
    };
    let b = VecFx16 {
        x: bx,
        y: by,
        z: bz,
    };
    let result = vec_cross_round(widen(a), widen(b));
    for (offset, value) in [(0, result.x), (2, result.y), (4, result.z)] {
        m.w16(dst.wrapping_add(offset) & !1, value as u16);
    }
    c.r[0] = result.z as u32;
    c.r[1] = ((i32::from(ax) * i32::from(by))
        .wrapping_sub(i32::from(ay) * i32::from(bx))
        .wrapping_add(0x800)) as u32;
    c.r[3] = (i32::from(ax) * i32::from(by)) as u32;
    c.r[12] = i32::from(ay) as u32;
    restore(c, m, &saved);
    ret(c)
}

pub fn dot_fx16_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 20) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 5, 14];
    save(c, m, &saved);
    let [a, b] = [c.r[0], c.r[1]];
    let ay = load_fx16(m, a.wrapping_add(2));
    let by = load_fx16(m, b.wrapping_add(2));
    let az = load_fx16(m, a.wrapping_add(4));
    let bz = load_fx16(m, b.wrapping_add(4));
    let ax = load_fx16(m, a);
    let bx = load_fx16(m, b);
    let a = VecFx16 {
        x: ax,
        y: ay,
        z: az,
    };
    let b = VecFx16 {
        x: bx,
        y: by,
        z: bz,
    };
    let (xy, z, overflow) = dot_fx16_terms(a, b);
    c.q |= overflow;
    c.r[2] = rt::adds(c, xy as u32, z as u32);
    c.r[0] = vec_fx16_dot(a, b) as u32;
    c.r[1] = ((i64::from(xy) + i64::from(z)) >> 32) as u32;
    c.r[3] = i32::from(az) as u32;
    c.r[12] = i32::from(by) as u32;
    restore(c, m, &saved);
    ret(c)
}

pub fn length_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 23) {
        return rt::BUDGET_EXHAUSTED;
    }
    let address = c.r[0];
    let y = rt::ldr(m, address.wrapping_add(4)) as Fx32;
    let x = rt::ldr(m, address) as Fx32;
    let z = rt::ldr(m, address.wrapping_add(8)) as Fx32;
    let vector = VecFx32 { x, y, z };
    length_result(c, m, dot_wide(vector, vector) as u64)
}

pub fn distance_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 31) {
        return rt::BUDGET_EXHAUSTED;
    }
    save(c, m, &[4, 14]);
    let a = load_vec(m, c.r[0]);
    let b = load_vec(m, c.r[1]);
    length_result(c, m, distance_squared(a, b))
}

fn length_result(c: &mut Cpu, m: &mut dyn rt::Bus, squared: u64) -> u32 {
    let operand = squared.wrapping_shl(2);
    m.w16(0x0400_02b0, 1);
    m.w32(0x0400_02b8, operand as u32);
    m.w32(0x0400_02bc, (operand >> 32) as u32);
    while m.r16(0x0400_02b0) & 0x8000 != 0 {}
    // Keep the observable device read; arithmetic itself is computed in Rust.
    let _ = m.r32(0x0400_02b4);
    c.n = false;
    c.z = true;
    c.c = false;
    c.r[0] = rounded_length(squared) as u32;
    c.r[1] = (operand >> 32) as u32;
    c.r[2] = operand as u32;
    c.r[3] = 0x0400_02b0;
    // The original retains the low word of the unshifted squared sum.
    c.r[12] = squared as u32;
    ret(c)
}

fn divide_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32, remainder: bool) -> u32 {
    if !enter(c, pc, 20) {
        return rt::BUDGET_EXHAUSTED;
    }
    save(c, m, &[14]);
    let result = div_s32(c.r[0] as i32, c.r[1] as i32);
    m.w16(0x0400_0280, 0);
    m.w32(0x0400_0290, c.r[0]);
    m.w32(0x0400_0298, c.r[1]);
    m.w32(0x0400_029c, 0);
    while m.r16(0x0400_0280) & 0x8000 != 0 {}
    let _ = m.r32(if remainder { 0x0400_02a8 } else { 0x0400_02a0 });
    c.n = false;
    c.z = true;
    c.c = false;
    c.r[0] = if remainder {
        result.remainder
    } else {
        result.quotient
    } as u32;
    c.r[2] = 0x0400_0298;
    c.r[3] = 0x0400_0290;
    c.r[12] = 0x0400_0280;
    ret(c)
}
pub fn div_s32_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    divide_block(c, m, pc, false)
}
pub fn mod_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    divide_block(c, m, pc, true)
}

fn store_matrix<const R: usize, const C: usize>(
    m: &mut dyn rt::Bus,
    address: u32,
    values: [[Fx32; C]; R],
) {
    for (i, &value) in values.iter().flatten().enumerate() {
        rt::str_(m, address.wrapping_add(i as u32 * 4), value as u32);
    }
}

fn store_matrix_in_order(m: &mut dyn rt::Bus, address: u32, values: &[Fx32], indices: &[usize]) {
    for &i in indices {
        rt::str_(m, address.wrapping_add(i as u32 * 4), values[i] as u32);
    }
}

pub fn rot22_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 6) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_rot22(c.r[1] as Fx32, c.r[2] as Fx32).0);
    c.r[1] = rt::subs(c, 0, c.r[1]);
    ret(c)
}

pub fn rot_x33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 14) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_rot_x33(c.r[1] as Fx32, c.r[2] as Fx32).0);
    c.r[1] = rt::subs(c, 0, c.r[1]);
    c.r[3] = 0;
    ret(c)
}

// The Thumb sequence MOVS #1; LSLS #12 leaves V alone and clears N, Z and C.
fn set_unit_flags(c: &mut Cpu) {
    rt::set_nz(c, FX_ONE as u32);
    c.c = false;
}

pub fn rot_y33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 14) {
        return rt::BUDGET_EXHAUSTED;
    }
    let matrix = mtx_rot_y33(c.r[1] as Fx32, c.r[2] as Fx32);
    store_matrix_in_order(
        m,
        c.r[0],
        matrix.0.as_flattened(),
        &[0, 8, 1, 3, 5, 7, 6, 2, 4],
    );
    c.r[2] = rt::subs(c, 0, c.r[1]);
    c.r[3] = FX_ONE as u32;
    set_unit_flags(c);
    ret(c)
}

pub fn rot_z33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 12) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_rot_z33(c.r[1] as Fx32, c.r[2] as Fx32).0);
    rt::subs(c, 0, c.r[1]);
    c.r[0] = c.r[0].wrapping_add(20);
    c.r[1] = FX_ONE as u32;
    c.r[3] = 0;
    set_unit_flags(c);
    ret(c)
}

pub fn rot_x43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 15) {
        return rt::BUDGET_EXHAUSTED;
    }
    let matrix = mtx_rot_x43(c.r[1] as Fx32, c.r[2] as Fx32);
    store_matrix_in_order(
        m,
        c.r[0],
        matrix.0.as_flattened(),
        &[5, 7, 0, 1, 2, 3, 4, 6, 8, 9, 10, 11],
    );
    let tail = rt::adds(c, c.r[0].wrapping_add(20), 12);
    c.r[0] = tail.wrapping_add(16);
    c.r[1] = 0;
    c.r[3] = 0;
    ret(c)
}

pub fn rot_y43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 13) {
        return rt::BUDGET_EXHAUSTED;
    }
    let matrix = mtx_rot_y43(c.r[1] as Fx32, c.r[2] as Fx32);
    store_matrix_in_order(
        m,
        c.r[0],
        matrix.0.as_flattened(),
        &[6, 0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 11],
    );
    let tail = rt::adds(c, c.r[0].wrapping_add(24), 4);
    c.r[0] = tail.wrapping_add(20);
    c.r[1] = 0;
    c.r[3] = 0;
    rt::set_nz(c, 0);
    ret(c)
}

pub fn rot_z43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 13) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_rot_z43(c.r[1] as Fx32, c.r[2] as Fx32).0);
    rt::subs(c, 0, c.r[1]);
    set_unit_flags(c);
    c.r[0] = c.r[0].wrapping_add(48);
    c.r[1] = 0;
    c.r[2] = 0;
    c.r[3] = 0;
    rt::set_nz(c, 0);
    ret(c)
}

pub fn scale43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 11) {
        return rt::BUDGET_EXHAUSTED;
    }
    let scale = VecFx32 {
        x: c.r[1] as Fx32,
        y: c.r[2] as Fx32,
        z: c.r[3] as Fx32,
    };
    let matrix = mtx_scale43(scale);
    store_matrix_in_order(
        m,
        c.r[0],
        matrix.0.as_flattened(),
        &[0, 8, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11],
    );
    let tail = rt::adds(c, c.r[0].wrapping_add(32), 4);
    c.r[0] = tail.wrapping_add(12);
    c.r[1] = 0;
    c.r[2] = 0;
    c.r[3] = 0;
    ret(c)
}

pub fn scale_apply33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 49) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 14];
    save(c, m, &saved);
    let [src, dst, x, y] = [c.r[0], c.r[1], c.r[2], c.r[3]];
    let first = rt::ldr(m, src) as Fx32;
    let z = rt::ldr(m, c.r[13]);
    let scales = [x as Fx32, y as Fx32, z as Fx32];
    // Reads and writes interleave, allowing an in-place scale with shifted overlaps.
    for index in 0..9 {
        let offset = index as u32 * 4;
        let value = if index == 0 {
            first
        } else {
            rt::ldr(m, src.wrapping_add(offset)) as Fx32
        };
        let scale = scales[index / 3];
        let scaled = fx_mul_trunc(value, scale) as u32;
        rt::str_(m, dst.wrapping_add(offset), scaled);
        if index == 7 {
            c.r[3] = scaled;
        }
        if index == 8 {
            c.r[0] = ((value as i64 * scale as i64) >> 32) as u32;
            c.r[2] = scaled;
        }
    }
    c.r[12] = z;
    restore(c, m, &saved);
    ret(c)
}

pub fn mult_vec43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 45) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 5, 6, 14];
    save(c, m, &saved);
    let [src, matrix, dst] = [c.r[0], c.r[1], c.r[2]];
    let y = rt::ldr(m, src.wrapping_add(4)) as Fx32;
    let yx = rt::ldr(m, matrix.wrapping_add(12)) as Fx32;
    let x = rt::ldr(m, src) as Fx32;
    let xx = rt::ldr(m, matrix) as Fx32;
    let z = rt::ldr(m, src.wrapping_add(8)) as Fx32;
    let zx = rt::ldr(m, matrix.wrapping_add(24)) as Fx32;
    let vector = VecFx32 { x, y, z };
    let first = VecFx32 {
        x: xx,
        y: yx,
        z: zx,
    };
    for offset in [0u32, 4, 8] {
        let column = if offset == 0 {
            first
        } else {
            let y = rt::ldr(m, matrix.wrapping_add(offset + 12)) as Fx32;
            let x = rt::ldr(m, matrix.wrapping_add(offset)) as Fx32;
            let z = rt::ldr(m, matrix.wrapping_add(offset + 24)) as Fx32;
            VecFx32 { x, y, z }
        };
        let out = dst.wrapping_add(offset);
        rt::str_(m, out, vec_dot_trunc(vector, column) as u32);
        // Reload after the store so aliases and unaligned LDR rotation are visible.
        let linear = rt::ldr(m, out);
        let translation = rt::ldr(m, matrix.wrapping_add(offset + 36));
        let result = linear.wrapping_add(translation);
        rt::str_(m, out, result);
        if offset == 8 {
            c.r[0] = result;
            c.r[3] = linear;
        }
    }
    c.r[12] = y as u32;
    restore(c, m, &saved);
    ret(c)
}

fn load_words<const N: usize>(m: &mut dyn rt::Bus, start: u32) -> [Fx32; N] {
    std::array::from_fn(|i| m.r32(start.wrapping_add(i as u32 * 4) & !3) as Fx32)
}

pub fn copy33_to_43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 11) {
        return rt::BUDGET_EXHAUSTED;
    }
    let [a, dst] = [c.r[0], c.r[1]];
    for offset in [0, 12, 24] {
        let row = load_words::<3>(m, a.wrapping_add(offset));
        store_matrix(m, dst.wrapping_add(offset), [row]);
        c.r[3] = row[1] as u32;
        c.r[12] = row[2] as u32;
    }
    store_matrix(m, dst.wrapping_add(36), [[0; 3]]);
    c.r[0] = a.wrapping_add(36);
    c.r[1] = dst.wrapping_add(36);
    c.r[2] = 0;
    ret(c)
}

pub fn transpose33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 7) {
        return rt::BUDGET_EXHAUSTED;
    }
    let saved = [4, 5, 6, 7, 8, 9];
    save(c, m, &saved);
    let words = load_words::<9>(m, c.r[0]);
    let source = MtxFx33(std::array::from_fn(|i| {
        std::array::from_fn(|j| words[3 * i + j])
    }));
    store_matrix(m, c.r[1], mtx_transpose33(source).0);
    c.r[1] = c.r[1].wrapping_add(36);
    c.r[2] = words[0] as u32;
    c.r[3] = words[1] as u32;
    c.r[12] = words[8] as u32;
    restore(c, m, &saved);
    ret(c)
}

pub fn copy43_to_44_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 13) {
        return rt::BUDGET_EXHAUSTED;
    }
    save(c, m, &[4]);
    let [a, dst] = [c.r[0], c.r[1]];
    for (index, w) in [0, 0, 0, FX_ONE].into_iter().enumerate() {
        let row = load_words(m, a.wrapping_add(index as u32 * 12));
        store_matrix(m, dst.wrapping_add(index as u32 * 16), [extend_row(row, w)]);
        c.r[2] = row[0] as u32;
        c.r[3] = row[1] as u32;
    }
    c.r[0] = a.wrapping_add(48);
    c.r[1] = dst.wrapping_add(64);
    c.r[12] = FX_ONE as u32;
    restore(c, m, &[4]);
    ret(c)
}

pub fn copy44_to_43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 13) {
        return rt::BUDGET_EXHAUSTED;
    }
    let [a, dst] = [c.r[0], c.r[1]];
    for index in 0..4 {
        // The source projection skips the fourth word without reading it.
        let [x, y, z] = load_words(m, a.wrapping_add(index * 16));
        store_matrix(m, dst.wrapping_add(index * 12), [[x, y, z]]);
        [c.r[2], c.r[3], c.r[12]] = [x as u32, y as u32, z as u32];
    }
    c.r[0] = a.wrapping_add(64);
    c.r[1] = dst.wrapping_add(48);
    ret(c)
}

pub fn identity22_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 6) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_identity22().0);
    c.r[0] = c.r[0].wrapping_add(16);
    c.r[1] = 0;
    c.r[2] = FX_ONE as u32;
    c.r[3] = 0;
    ret(c)
}
pub fn identity33_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 9) {
        return rt::BUDGET_EXHAUSTED;
    }
    let matrix = mtx_identity33();
    rt::str_(m, c.r[0].wrapping_add(32), matrix.0[2][2] as u32);
    for (i, &value) in matrix.0.iter().flatten().take(8).enumerate() {
        rt::str_(m, c.r[0].wrapping_add(i as u32 * 4), value as u32);
    }
    c.r[0] = c.r[0].wrapping_add(32);
    c.r[1] = 0;
    c.r[2] = FX_ONE as u32;
    c.r[3] = 0;
    ret(c)
}
pub fn identity43_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 10) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_identity43().0);
    c.r[0] = c.r[0].wrapping_add(48);
    c.r[1] = 0;
    c.r[2] = FX_ONE as u32;
    c.r[3] = 0;
    ret(c)
}
pub fn identity44_block(c: &mut Cpu, m: &mut dyn rt::Bus, pc: u32) -> u32 {
    if !enter(c, pc, 11) {
        return rt::BUDGET_EXHAUSTED;
    }
    store_matrix(m, c.r[0], mtx_identity44().0);
    c.r[0] = c.r[0].wrapping_add(64);
    c.r[1] = 0;
    c.r[2] = FX_ONE as u32;
    c.r[3] = 0;
    ret(c)
}

/// AMCE revision-0 entries covered by this pilot (including the existing trial divider leaves).
pub const ENTRIES: &[u32] = &[
    0x020738f8,
    0x02091f44,
    0x021488e8,
    0x02039828,
    0x0214848c,
    0x020397a8,
    0x02147f50,
    0x02146c98,
    0x02146cbc,
    0x021471bc,
    0x02147954,
    0x02147cd8,
    0x02147d30,
    0x0214_6ce0,
    0x0214_6d0c,
    0x0214_71e4,
    0x0214_7980,
    0x0214_7fd8,
    0x0214_82cc,
    0x0214_8334,
    0x0214_83a0,
    0x0214_843c,
    0x0214_84d0,
    0x0214_8504,
    0x0214_6cb1,
    0x0214_6d29,
    0x0214_6d45,
    0x0214_6d61,
    0x0214_70f8,
    0x0214_7219,
    0x0214_7231,
    0x0214_7251,
    0x0214_726d,
    0x0214_7288,
];

/// The divider leaves were already trial natives before this pilot. Only the
/// additional entries must be gated when choosing the generator's direct calls.
pub fn is_new_entry(entry: u32) -> bool {
    ENTRIES.contains(&entry) && !matches!(entry, 0x0214_7cd8 | 0x0214_7d30)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_sqrt_full_range() {
        let mut seed = 0x7519_318a_917d_832du64;
        for i in 0..4096 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let value = if i < 4 {
                [0, 1, u64::MAX, 1 << 63][i]
            } else {
                seed
            };
            let root = sqrt_u64(value) as u128;
            assert!(root * root <= value as u128);
            assert!((root + 1) * (root + 1) > value as u128);
        }
    }

    #[test]
    fn divider_full_result_matches_hardware() {
        use crate::rt::Mem;
        let mut hw = crate::ds_mem::Bus::new();
        let edges = [i32::MIN, i32::MAX, -1, 0, 1, 4096, -4096];
        for n in edges {
            for d in edges {
                hw.w16(0x0400_0280, 0);
                hw.w32(0x0400_0290, n as u32);
                hw.w32(0x0400_0298, d as u32);
                hw.w32(0x0400_029c, 0);
                let pair = |hw: &mut crate::ds_mem::Bus, address| {
                    (hw.r32(address) as u64 | ((hw.r32(address + 4) as u64) << 32)) as i64
                };
                let actual = div_s32(n, d);
                assert_eq!(actual.quotient, pair(&mut hw, 0x0400_02a0), "{n}/{d}");
                assert_eq!(actual.remainder, pair(&mut hw, 0x0400_02a8), "{n}%{d}");
            }
        }
    }

    #[test]
    fn fixed_point_rounding_boundaries() {
        assert_eq!(fx_abs(i32::MIN), i32::MIN);
        assert_eq!(fx_mul(1, 2048), 1);
        assert_eq!(fx_mul(-1, 2048), 0);
        assert_eq!(fx_mul_trunc(-1, 2048), -1);
        let a = VecFx32 {
            x: i32::MIN,
            y: i32::MIN,
            z: i32::MIN,
        };
        assert_eq!(vec_dot(a, a), 0); // overflowing 64-bit sum, then narrow
    }

    #[test]
    fn vector_length_cross_rounding_and_halfword_dot_overflow() {
        let vector = VecFx32 {
            x: 3 * FX_ONE,
            y: 4 * FX_ONE,
            z: 0,
        };
        assert_eq!(vec_length(vector), 5 * FX_ONE);

        let a = VecFx32 { x: 1, y: 0, z: 0 };
        let b = VecFx32 {
            x: 0,
            y: 2048,
            z: 0,
        };
        assert_eq!(vec_cross(a, b).z, 0);
        assert_eq!(vec_cross_round(a, b).z, 1);
        assert_eq!(vec_mult_add(-2048, a, b).x, -1);

        let min = VecFx16 {
            x: i16::MIN,
            y: i16::MIN,
            z: i16::MIN,
        };
        assert_eq!(vec_fx16_dot(min, min), -262_144);
    }

    #[test]
    fn matrix_shapes_preserve_the_linear_transform_and_translation() {
        let linear = MtxFx33([[1, 2, 3], [4, 5, 6], [7, 8, 9]]);
        assert_eq!(mtx_transpose33(linear).0, [[1, 4, 7], [2, 5, 8], [3, 6, 9]]);
        assert_eq!(mtx_copy33_to_43(linear).0[3], [0, 0, 0]);
        let affine = MtxFx43([[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]]);
        let homogeneous = mtx_copy43_to_44(affine);
        assert_eq!(
            homogeneous.0,
            [
                [1, 2, 3, 0],
                [4, 5, 6, 0],
                [7, 8, 9, 0],
                [10, 11, 12, FX_ONE]
            ]
        );
        assert_eq!(mtx_copy44_to_43(homogeneous), affine);
    }

    #[test]
    fn rotation_and_scaling_use_row_vectors() {
        let v = VecFx32 {
            x: FX_ONE,
            y: 0,
            z: 0,
        };
        let mut matrix = mtx_rot_z43(FX_ONE, 0);
        matrix.0[3] = [2 * FX_ONE, 0, -FX_ONE];
        assert_eq!(
            mtx_mult_vec43(v, matrix),
            VecFx32 {
                x: 2 * FX_ONE,
                y: FX_ONE,
                z: -FX_ONE
            }
        );

        let scale = VecFx32 {
            x: 2 * FX_ONE,
            y: -FX_ONE,
            z: FX_ONE / 2,
        };
        let scaled = mtx_scale_apply33(mtx_rot_z33(FX_ONE, 0), scale);
        assert_eq!(
            scaled.0,
            [[0, 2 * FX_ONE, 0], [FX_ONE, 0, 0], [0, 0, FX_ONE / 2]]
        );
    }
}
