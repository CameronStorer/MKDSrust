//! The European version (AMCP, revision 0) is the USA version (AMCE, revision 0) moved: of the 11,298 ARM9 functions
//! 9,614 are byte for byte the same and 1,675 differ only in the addresses they hold, all at shifted places. These
//! tables give the shift (EUR minus USA) from each USA address on, per code segment, from the symbols of the
//! [tylzars/mkds](https://github.com/tylzars/mkds) decompilation (MIT), which names the same 17,856 symbols in both.
//! The ARM7 code is the same in both. Shared by the runtime (`recomp::region`) and the builder.

/// ARM9 static code and data: main RAM, ITCM and DTCM (they do not overlap).
pub const EUR_SHIFT_STATIC: &[(u32, i32)] = &[
    (0x01FF8000, 0),
    (0x0200007E, 500),
    (0x020000D0, 318),
    (0x02000142, 1206),
    (0x020001B8, 624),
    (0x0200021A, 314),
    (0x0200029C, -478),
    (0x020002F4, -670),
    (0x02000378, 288),
    (0x020003D4, 750),
    (0x02000410, 244),
    (0x02000472, 498),
    (0x020004EA, 150),
    (0x02000540, -378),
    (0x020005BE, -710),
    (0x0200063E, 348),
    (0x020006BE, -1318),
    (0x02000732, 2),
    (0x0200079A, -1642),
    (0x02000800, 0),
    (0x02167EE8, 4),
    (0x02167EF8, 8),
    (0x02169760, 32),
    (0x02400000, 0),
    (0x027E0000, 0),
];
/// Overlay 0.
pub const EUR_SHIFT_OV0: &[(u32, i32)] = &[
    (0x021804C0, 32),
    (0x0218066C, 52),
    (0x021B07C0, 64),
];
/// Overlay 1.
pub const EUR_SHIFT_OV1: &[(u32, i32)] = &[
    (0x021804C0, 32),
    (0x021A76F4, 36),
    (0x021A770C, 40),
    (0x021A7720, 48),
    (0x021A99C0, 32),
];
/// Overlay 2.
pub const EUR_SHIFT_OV2: &[(u32, i32)] = &[
    (0x021804E0, 32),
];
/// Overlay 3.
pub const EUR_SHIFT_OV3: &[(u32, i32)] = &[
    (0x021B7B60, 64),
];

/// The shift for `a` in a table: the one of the last entry at or below it (none below the first).
pub const fn shift(table: &[(u32, i32)], a: u32) -> i32 {
    let mut i = 0;
    let mut d = 0;
    while i < table.len() {
        if table[i].0 > a { break; }
        d = table[i].1;
        i += 1;
    }
    d
}

/// A USA address of the static ARM9 code or data (main RAM up to the overlays, ITCM, DTCM) in the European version.
pub const fn eur_static(a: u32) -> u32 {
    a.wrapping_add(shift(EUR_SHIFT_STATIC, a) as u32)
}

/// A USA address of ARM9 overlay `ov` in the European version.
pub const fn eur_overlay(ov: u32, a: u32) -> u32 {
    let t = match ov { 0 => EUR_SHIFT_OV0, 1 => EUR_SHIFT_OV1, 2 => EUR_SHIFT_OV2, _ => EUR_SHIFT_OV3 };
    a.wrapping_add(shift(t, a) as u32)
}

/// A USA address in segment `seg` (`arm9_main`, `arm9_autoload1_itcm`, `ov9_003`, ...) in the European version; ARM7
/// segments are unchanged.
pub fn eur_in(seg: &str, a: u32) -> u32 {
    match seg.strip_prefix("ov9_").and_then(|n| n.parse::<u32>().ok()) {
        Some(ov) => eur_overlay(ov, a),
        None if seg.starts_with("arm9") => eur_static(a),
        None => a,
    }
}
