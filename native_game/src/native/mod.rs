//! Native functions (block 3, `https://github.com/CameronStorer/MKDSrust-Docs`): readable Rust that replaces a whole guest
//! function once the function dictionary knows what it does. Contains no game code or data: each
//! entry is our own implementation, found by the address of the function it replaces.
//!
//! Contract for every native function:
//! - It has the shape of a lifted block ([`LiftedFn`]) and is installed by the [`Dispatcher`] at the
//!   function's entry block of its segment (overlays share addresses, so the segment matters). It
//!   runs when execution reaches that entry, the way the lifted code would.
//! - It does the function's whole job: reads arguments from r0-r3 / the stack, works on DS memory
//!   through the bus (an array; DS addresses stay DS addresses), sets the results, and returns where
//!   the original's `bx lr` would go ([`ret`]). Registers the original leaves changed must end up the
//!   same (the shadow checker compares r0-r3, r12, sp, lr and the flags); stack bytes below the entry
//!   sp are dead and not compared.
//! - It pays its instruction budget first ([`enter`]), so time keeps moving and a slice can end.
//! - It is a leaf: it may not run other guest code. In the game, `Bus::call` does not run the callee
//!   (calls continue in the dispatch loop), so functions that call others are not native yet.
//!
//! [`Dispatcher`]: crate::dispatch::Dispatcher
use crate::mem::LiftedFn;
use crate::rt::{self, Cpu};

/// One native function: the segment and entry (bit 0 = Thumb) of the function it replaces.
pub struct Native {
    pub segment: &'static str,
    pub entry: u32,
    pub name: &'static str,
    pub f: LiftedFn,
}

/// Block 5.4: set by a budget-free machine (`MKDS_TIMING=native`, `Machine::budget_free`): natives pay no
/// instruction budget, like the generated code around them.
pub static BUDGET_FREE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Charges `cost` instructions; `false` means the slice is out of budget and the caller must return
/// [`rt::BUDGET_EXHAUSTED`] (the dispatch loop comes back to the same entry later). In a budget-free build
/// ([`BUDGET_FREE`]) nothing is charged and the call always proceeds.
#[inline]
pub fn enter(c: &mut Cpu, pc: u32, cost: u32) -> bool {
    if BUDGET_FREE.load(std::sync::atomic::Ordering::Relaxed) || rt::spend(c, cost) {
        return true;
    }
    c.r[15] = pc;
    false
}

/// The pc after the function returns (`bx lr`).
#[inline]
pub fn ret(c: &Cpu) -> u32 {
    crate::arm::interwork(c.r[14])
}

/// Nintendo SDK / C library leaves (lane B2), each differential-tested against the ROM's code
/// (`tests/native_sdk.rs`).
mod sdk;

/// T3 pilot: fixed-point value functions and trial ABI adapters.
pub mod math;

/// Readable kart physics, with an opt-in adapter for the lifted game.
pub mod gameplay;

/// Block 5.1: ROM-archive file reads from the in-memory ROM (`MKDS_HW_FS=native`).
pub mod fs;

/// Every native function (on trial until it passes the shadow checker), in no particular order.
/// Functions mod scripts can hook as events (`Machine::hook_after`): AMCE revision 0 entries. Native-timing
/// builds never call them directly, so every call passes the dispatcher and its hooks.
/// - 0x020F8A04 `item_roulette_select`: the item an item box gives.
pub const EVENT_ENTRIES: &[u32] = &[0x020F_8A04, crate::rear_view::UPDATE, crate::rear_view::DRAW, crate::rear_view::MATRIX, crate::rear_view::VISIBILITY_TRANSFORM]; // MKDS_COUCH_V15_VISIBILITY // MKDS_COUCH_V14_REAR

pub static NATIVE: &[Native] = &[
    // Math pilot: opt in with MKDS_NATIVES=math or MKDS_NATIVES=all.
    Native { segment: "arm9_main", entry: 0x020738f8, name: "fx_abs", f: math::abs_block },
    Native { segment: "arm9_main", entry: 0x02091f44, name: "fx_mul_trunc", f: math::mul_trunc_block },
    Native { segment: "arm9_main", entry: 0x021488e8, name: "FX_Mul", f: math::mul_block },
    Native { segment: "arm9_main", entry: 0x02039828, name: "vec_dot_product", f: math::dot_trunc_block },
    Native { segment: "arm9_main", entry: 0x0214848c, name: "VEC_DotProduct", f: math::dot_round_block },
    Native { segment: "arm9_main", entry: 0x020397a8, name: "vec_cross_product", f: math::cross_block },
    Native { segment: "arm9_main", entry: 0x02147f50, name: "VEC_Distance", f: math::distance_block },
    Native { segment: "arm9_main", entry: 0x02146c98, name: "MTX_Identity22", f: math::identity22_block },
    Native { segment: "arm9_main", entry: 0x02146cbc, name: "MTX_Identity33", f: math::identity33_block },
    Native { segment: "arm9_main", entry: 0x021471bc, name: "MTX_Identity43", f: math::identity43_block },
    Native { segment: "arm9_main", entry: 0x02147954, name: "MTX_Identity44", f: math::identity44_block },
    Native { segment: "arm9_main", entry: 0x0214_6ce0, name: "MTX_Copy33To43", f: math::copy33_to_43_block },
    Native { segment: "arm9_main", entry: 0x0214_6d0c, name: "MTX_Transpose33", f: math::transpose33_block },
    Native { segment: "arm9_main", entry: 0x0214_71e4, name: "MTX_Copy43To44", f: math::copy43_to_44_block },
    Native { segment: "arm9_main", entry: 0x0214_7980, name: "MTX_Copy44To43", f: math::copy44_to_43_block },
    Native { segment: "arm9_main", entry: 0x0214_7fd8, name: "VEC_MultAdd", f: math::vec_mult_add_block },
    Native { segment: "arm9_main", entry: 0x0214_82cc, name: "vec_length_rounded", f: math::length_block },
    Native { segment: "arm9_main", entry: 0x0214_8334, name: "VEC_Fx16CrossProduct", f: math::cross_fx16_block },
    Native { segment: "arm9_main", entry: 0x0214_83a0, name: "vec_cross_rounded", f: math::cross_round_block },
    Native { segment: "arm9_main", entry: 0x0214_843c, name: "VEC_Fx16DotProduct", f: math::dot_fx16_block },
    Native { segment: "arm9_main", entry: 0x0214_84d0, name: "VEC_Subtract", f: math::vec_subtract_block },
    Native { segment: "arm9_main", entry: 0x0214_8504, name: "VEC_Add", f: math::vec_add_block },
    Native { segment: "arm9_main", entry: 0x0214_6cb1, name: "MTX_Rot22", f: math::rot22_block },
    Native { segment: "arm9_main", entry: 0x0214_6d29, name: "MTX_RotX33", f: math::rot_x33_block },
    Native { segment: "arm9_main", entry: 0x0214_6d45, name: "MTX_RotY33", f: math::rot_y33_block },
    Native { segment: "arm9_main", entry: 0x0214_6d61, name: "MTX_RotZ33", f: math::rot_z33_block },
    Native { segment: "arm9_main", entry: 0x0214_70f8, name: "MTX_ScaleApply33", f: math::scale_apply33_block },
    Native { segment: "arm9_main", entry: 0x0214_7219, name: "MTX_Scale43", f: math::scale43_block },
    Native { segment: "arm9_main", entry: 0x0214_7231, name: "MTX_RotX43", f: math::rot_x43_block },
    Native { segment: "arm9_main", entry: 0x0214_7251, name: "MTX_RotY43", f: math::rot_y43_block },
    Native { segment: "arm9_main", entry: 0x0214_726d, name: "MTX_RotZ43", f: math::rot_z43_block },
    Native { segment: "arm9_main", entry: 0x0214_7288, name: "MTX_MultVec43", f: math::mult_vec43_block },
    Native { segment: "arm9_main", entry: 0x0200_fe74, name: "MATH_CountLeadingZeros", f: sdk::count_leading_zeros_block },
    Native { segment: "arm9_main", entry: 0x0213_3048, name: "msl_multiply_u64", f: sdk::multiply64_block },
    Native { segment: "arm9_main", entry: 0x0213_a434, name: "strlen", f: sdk::strlen_block },
    Native { segment: "arm9_main", entry: 0x0214_cfe4, name: "MIi_CpuClear16", f: sdk::fill16_block },
    Native { segment: "arm9_main", entry: 0x0214_cffc, name: "MIi_CpuCopy16", f: sdk::copy16_block },
    Native { segment: "arm9_main", entry: 0x0214_d02c, name: "MIi_CpuCopy32", f: sdk::copy32_block },
    Native { segment: "arm9_main", entry: 0x0214_d05c, name: "MIi_CpuClearFast", f: sdk::fill_fast_block },
    Native { segment: "arm9_main", entry: 0x0214_d168, name: "MI_CpuFill8", f: sdk::fill8_block },
    Native { segment: "arm9_main", entry: 0x0214_7cd8, name: "FX_Mod", f: math::mod_block },
    Native { segment: "arm9_main", entry: 0x0214_7d30, name: "FX_DivS32", f: math::div_s32_block },
    Native { segment: "arm9_main", entry: 0x0214_7d88, name: "FX_DivAsync", f: sdk::div_async_block },
    Native { segment: "arm9_main", entry: 0x0214_7dc0, name: "FX_GetSqrtResult", f: sdk::sqrt_result_block },
    Native { segment: "arm9_main", entry: 0x0214_7e28, name: "FX_GetDivResult", f: sdk::div_result_block },
];

/// The natives that passed the shadow checker over whole recorded races (`native-verified` in the
/// dictionary): what the game installs. Evidence (2026-10-16, GP race to the finish, `MKDS_SHADOW=1`):
/// calls without a mismatch in brackets; natives with fewer than 50 calls stay on trial.
pub static VERIFIED: &[Native] = &[
    Native { segment: "arm9_main", entry: 0x0200_fe74, name: "MATH_CountLeadingZeros", f: sdk::count_leading_zeros_block }, // [91]
    Native { segment: "arm9_main", entry: 0x0213_3048, name: "msl_multiply_u64", f: sdk::multiply64_block }, // [21,538]
    Native { segment: "arm9_main", entry: 0x0213_a434, name: "strlen", f: sdk::strlen_block }, // [763]
    Native { segment: "arm9_main", entry: 0x0214_cfe4, name: "MIi_CpuClear16", f: sdk::fill16_block }, // [89]
    Native { segment: "arm9_main", entry: 0x0214_d05c, name: "MIi_CpuClearFast", f: sdk::fill_fast_block }, // [74,473]
    Native { segment: "arm9_main", entry: 0x0214_d168, name: "MI_CpuFill8", f: sdk::fill8_block }, // [120]
    // second race, with memory-like 3D table writes compared
    Native { segment: "arm9_main", entry: 0x0214_cffc, name: "MIi_CpuCopy16", f: sdk::copy16_block }, // [12,448]
    Native { segment: "arm9_main", entry: 0x0214_7d88, name: "FX_DivAsync", f: sdk::div_async_block }, // [842,552]
    Native { segment: "arm9_main", entry: 0x0214_7dc0, name: "FX_GetSqrtResult", f: sdk::sqrt_result_block }, // [168,974]
    Native { segment: "arm9_main", entry: 0x0214_7e28, name: "FX_GetDivResult", f: sdk::div_result_block }, // [852,381]
];

/// The game installs [`VERIFIED`] by default. With `MKDS_NATIVES`, `off` uses only the
/// lifted translation and `all` enables every trial. `math` and `gameplay` each add their
/// respective pilot to [`VERIFIED`]. Use the same selection when generating and running
/// a native-timing build so the affected functions use the dispatcher.
pub fn selected() -> &'static [Native] {
    let selection = std::env::var("MKDS_NATIVES");
    let math_only = selection.as_deref() == Ok("math");
    let gameplay_on = gameplay::enabled();
    let base = match selection.as_deref() {
        Ok("off") => &[],
        Ok("all") => NATIVE,
        _ => VERIFIED,
    };
    let fs_on = fs::enabled();
    // Diagnostics: MKDS_NATIVES_SKIP=0xADDR,... leaves those entries lifted (the generated call graph stays).
    let skip: Vec<u32> = std::env::var("MKDS_NATIVES_SKIP").map(|v| v.split(',').filter_map(|x| u32::from_str_radix(x.trim().trim_start_matches("0x"), 16).ok()).collect()).unwrap_or_default();
    if !fs_on && !math_only && !gameplay_on && skip.is_empty() {
        return base;
    }
    // Block 5 hardware services (`MKDS_HW_<UNIT>=native`) come on top of the selection.
    let all: Vec<Native> = base
        .iter()
        .chain(NATIVE.iter().filter(|n| math_only && math::ENTRIES.contains(&n.entry)))
        .chain(gameplay::NATIVES.iter().filter(|_| gameplay_on))
        .chain(fs::NATIVES.iter().filter(|_| fs_on))
        .filter(|n| !skip.contains(&n.entry))
        .map(|n| Native { segment: n.segment, entry: n.entry, name: n.name, f: n.f })
        .collect();
    Box::leak(all.into_boxed_slice())
}

/// The original function behind each native a game installs: entry, bytes of code, their [`fnv1a64`]. These functions
/// are the same, at the same address, in both supported versions.
///
/// [`fnv1a64`]: crate::residency::fnv1a64
const ORIGINALS: &[(u32, usize, u64)] = &[
    (0x0200_5064, 68, 0x7724_5A0D_FCDB_5222), // FSi_ReadRomCallback
    (0x0200_FE74, 8, 0x66E9_44EC_1352_41AF),  // MATH_CountLeadingZeros
    (0x0213_3048, 32, 0x3327_F0E2_E6B6_736E), // msl_multiply_u64
    (0x0213_A434, 28, 0xB314_2A5B_80CB_5E15), // strlen
    (0x0214_7D88, 44, 0xD27A_F32F_5E9C_F5CA), // FX_DivAsync
    (0x0214_7DC0, 36, 0xCAC0_AEE5_89D5_3E74), // FX_GetSqrtResult
    (0x0214_7E28, 52, 0x9373_9E22_2E78_936D), // FX_GetDivResult
    (0x0214_CFE4, 24, 0x5C14_DBFE_B382_54C4), // MIi_CpuClear16
    (0x0214_CFFC, 28, 0xD1D0_FFD7_496F_A581), // MIi_CpuCopy16
    (0x0214_D05C, 76, 0x67AE_B546_3E27_42B3), // MIi_CpuClearFast
    (0x0214_D168, 148, 0x3372_2ECC_02DF_68DA), // MI_CpuFill8
];

/// The natives to install for a game whose ARM9 program is `image`, loaded at `base`. In a ROM hack's game a native
/// stands in only for a function the hack left as it was: Ermii Kart DS branches from `FSi_ReadRomCallback` to its own
/// file reader, which must run. The original game's natives are always [`selected`].
pub fn selected_for(image: &[u8], base: u32) -> &'static [Native] {
    let all = selected();
    if !rt::INTERPRETS_UNLIFTED.load(std::sync::atomic::Ordering::Relaxed) {
        return all;
    }
    let kept: Vec<Native> = all
        .iter()
        .filter(|n| {
            let same = is_original(n.entry, image, base);
            if !same {
                eprintln!("ROM hack: it has its own {}; that runs instead of the native one.", n.name);
            }
            same
        })
        .map(|n| Native { segment: n.segment, entry: n.entry, name: n.name, f: n.f })
        .collect();
    Box::leak(kept.into_boxed_slice())
}

/// Whether `image` holds the original code of the function at `entry` ([`ORIGINALS`]); `false` for one not listed.
fn is_original(entry: u32, image: &[u8], base: u32) -> bool {
    ORIGINALS.iter().find(|o| o.0 == entry).is_some_and(|&(_, len, hash)| {
        let at = entry.wrapping_sub(base) as usize;
        at.checked_add(len).and_then(|end| image.get(at..end)).is_some_and(|code| crate::residency::fnv1a64(code) == hash)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::Dispatcher;
    use crate::mem::Lifted;
    use crate::rt::{Bus, BUDGET_EXHAUSTED};

    fn lifted_double(c: &mut Cpu, _m: &mut dyn Bus, pc: u32) -> u32 {
        if pc == 0x0200_0000 {
            c.r[0] = c.r[0].wrapping_mul(2);
            return 0x0200_0010; // a second block of the same function
        }
        c.r[1] = 0xdead;
        ret(c)
    }
    fn native_double(c: &mut Cpu, _m: &mut dyn Bus, pc: u32) -> u32 {
        if !enter(c, pc, 3) {
            return BUDGET_EXHAUSTED;
        }
        c.r[0] = c.r[0].wrapping_mul(2) | 1;
        ret(c)
    }
    static TABLE: &[Lifted] = &[Lifted { segment: "arm9_main", entry: 0x0200_0000, blocks: &[0x0200_0000, 0x0200_0010], insts: &[], f: lifted_double }];
    static NAT: &[Native] = &[
        Native { segment: "arm9_main", entry: 0x0200_0000, name: "double", f: native_double },
        Native { segment: "ov9_000", entry: 0x0200_0000, name: "elsewhere", f: native_double },
    ];

    /// Every native a game installs by default has its original listed; without that a ROM hack's game would lose it.
    #[test]
    fn every_installed_native_has_its_original() {
        for n in VERIFIED.iter().chain(fs::NATIVES) {
            assert!(ORIGINALS.iter().any(|o| o.0 == n.entry), "{}", n.name);
        }
    }

    /// `MATH_CountLeadingZeros` is `clz r0, r0; bx lr`: a hack that branches away from it, or cuts it off, is seen.
    #[test]
    fn a_hooked_function_is_not_the_original() {
        let (entry, base) = (0x0200_FE74u32, 0x0200_FE70u32);
        let image = |w: [u32; 3]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let original = image([0, 0xE16F_0F10, 0xE12F_FF1E]);
        assert!(is_original(entry, &original, base));
        assert!(!is_original(entry, &image([0, 0xEA00_0100, 0xE12F_FF1E]), base));
        assert!(!is_original(entry, &original[..8], base));
        assert!(!is_original(entry, &original, entry + 4));
    }

    #[test]
    fn natives_replace_only_the_entry_of_their_own_segment() {
        let d = Dispatcher::new(TABLE);
        let mut m = crate::mem::Ram::new(&[], 0, 1);
        let mut c = Cpu { budget: 10, ..Cpu::default() };
        c.r[0] = 5;
        c.r[14] = 0x0200_1000;
        assert_eq!(d.get(0x0200_0000).unwrap()(&mut c, &mut m, 0x0200_0000), 0x0200_0010, "lifted before");
        d.set_natives(NAT);
        c.r[0] = 5;
        assert_eq!(d.get(0x0200_0000).unwrap()(&mut c, &mut m, 0x0200_0000), 0x0200_1000);
        assert_eq!((c.r[0], c.budget), (11, 7), "native ran and paid its cost");
        assert!(d.get(0x0200_0010).is_some(), "the function's other blocks stay lifted");
        c.budget = 0;
        assert_eq!(d.get(0x0200_0000).unwrap()(&mut c, &mut m, 0x0200_0000), BUDGET_EXHAUSTED);
        assert_eq!(c.r[15], 0x0200_0000, "resumes at the entry");
        d.set_natives(&[]);
        assert_eq!(d.get(0x0200_0000).unwrap() as usize, lifted_double as LiftedFn as usize, "removable");
    }
}
