//! The game version being run: USA (AMCE, revision 0) or Europe (AMCP, revision 0). Addresses in this crate are
//! USA addresses; [`a`] gives the running version's. Most of the ARM9 code and data sit at the same addresses in
//! both; the end of the static image (from 0x02167EE8), its BSS and the overlays are shifted (see `region_map`).
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "region_map.rs"]
pub mod map;

static EUROPE: AtomicBool = AtomicBool::new(false);

/// Sets the version from the ROM header's game code (`AMCE`, `AMCP`). Called once the ROM is loaded, before the
/// game runs; any other code keeps the USA addresses.
pub fn set_from_game_code(code: &[u8]) {
    EUROPE.store(code == b"AMCP", Ordering::Relaxed);
}

/// Whether the European version is running.
pub fn europe() -> bool {
    EUROPE.load(Ordering::Relaxed)
}

/// A USA address of the static ARM9 code or data (main RAM up to the overlays, ITCM, DTCM) in the running version.
pub fn a(usa: u32) -> u32 {
    if europe() { map::eur_static(usa) } else { usa }
}

/// Whether a ROM header's game code and revision is a supported version.
pub fn supported(code: &[u8], revision: u8) -> bool {
    revision == 0 && (code == b"AMCE" || code == b"AMCP")
}

#[cfg(test)]
mod tests {
    use super::map::*;

    #[test]
    fn shifts() {
        // the same code at the same address for most of the static image
        assert_eq!(eur_static(0x0204_03FC), 0x0204_03FC);
        assert_eq!(eur_static(0x01FF_9144), 0x01FF_9144);
        // OSi_CurrentThreadPtr and the BSS after it
        assert_eq!(eur_static(0x0216_FF34), 0x0216_FF54);
        assert_eq!(eur_static(0x0217_AA68), 0x0217_AA88);
        // overlays (both 0 and 1 load at 0x021804C0 in the USA version and 0x021804E0 in the European one)
        assert_eq!(eur_overlay(0, 0x0218_04C0), 0x0218_04E0);
        assert_eq!(eur_overlay(1, 0x0218_04C0), 0x0218_04E0);
        assert_eq!(eur_overlay(3, 0x021B_7B60), 0x021B_7BA0);
        assert_eq!(eur_in("arm7_main", 0x0238_0000), 0x0238_0000);
    }
}
