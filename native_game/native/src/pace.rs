//! Display sync: the DS draws 59.826 frames a second, a display refreshes 60, 120, 144 ... times. Paced at exactly
//! the DS's rate, a frame now and then stays up one refresh longer than the others (every ~4 s on a 119.88 Hz
//! display), which reads as a small hitch, most visible on repeating road textures. When the display's rate is within
//! 1% of a whole multiple of the DS's, the game is paced at that rate instead (60 Hz: 0.29% faster) and the sound
//! is played that much faster to match, so every frame stays up equally long. Only wall-clock pacing changes: what
//! the game computes is the same.
use std::sync::atomic::{AtomicU64, Ordering};

/// The DS's frame rate (one frame is 560190 cycles of the 33.51 MHz bus).
pub const DS_HZ: f64 = 59.8261;

static FACTOR: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000); // 1.0

/// How much faster than the DS the game runs to match the display (1.0: not matched).
pub fn factor() -> f64 {
    f64::from_bits(FACTOR.load(Ordering::Relaxed))
}

/// The factor for a display refreshing `hz` times a second: 1.0 when its rate is not close to a multiple of the DS's.
pub fn factor_for(hz: f64) -> f64 {
    let n = (hz / DS_HZ).round();
    if !(1.0..=8.0).contains(&n) {
        return 1.0;
    }
    let f = hz / n / DS_HZ;
    if (f - 1.0).abs() < 0.01 { f } else { 1.0 }
}

/// Sets the pacing for the display's refresh rate in millihertz (`None`, or `enabled` false: the DS's own rate).
/// Returns whether it changed.
pub fn set_display(millihertz: Option<u32>, enabled: bool) -> bool {
    let f = match millihertz {
        Some(m) if enabled && m > 0 => factor_for(m as f64 / 1000.0),
        _ => 1.0,
    };
    let old = FACTOR.swap(f.to_bits(), Ordering::Relaxed);
    if old != f.to_bits() {
        if f != 1.0 {
            eprintln!("Display sync: {:.3} Hz display, the game runs {:+.2}% to match it", millihertz.unwrap_or(0) as f64 / 1000.0, (f - 1.0) * 100.0);
        } else {
            eprintln!("Display sync: off (the DS's own {DS_HZ} frames a second)");
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_refresh_rates() {
        assert!((factor_for(60.0) - 60.0 / DS_HZ).abs() < 1e-12);
        assert!((factor_for(119.88) - 59.94 / DS_HZ).abs() < 1e-12);
        assert!((factor_for(240.0) - 60.0 / DS_HZ).abs() < 1e-12);
        assert_eq!(factor_for(144.0), 1.0, "144 / 2 = 72 is far from 59.8");
        assert_eq!(factor_for(75.0), 1.0);
        assert_eq!(factor_for(0.0), 1.0);
    }
}
