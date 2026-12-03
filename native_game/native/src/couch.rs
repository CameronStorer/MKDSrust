//! Host-only couch session. No guest memory or wireless changes.
use std::{path::PathBuf, sync::{OnceLock,atomic::{AtomicBool,Ordering}}};
static ACTIVE: AtomicBool = AtomicBool::new(false);
static RUN: OnceLock<Option<PathBuf>> = OnceLock::new();
fn run() -> Option<&'static PathBuf> { RUN.get_or_init(|| std::env::var_os("MKDS_COUCH_RUN").map(PathBuf::from)).as_ref() }
pub fn refresh() -> bool {
    let active=run().is_some_and(|p| p.join("active").is_file());
    ACTIVE.store(active,Ordering::Release); active
}
pub fn active() -> bool { ACTIVE.load(Ordering::Acquire) }
pub fn player_slot() -> Option<usize> { std::env::var("MKDS_COUCH_PLAYER").ok()?.parse().ok().filter(|n| *n<2) }
pub fn pad_slot() -> Option<usize> { std::env::var("MKDS_COUCH_PAD").ok()?.parse().ok() }
pub fn settings_path() -> Option<PathBuf> {
    std::env::var_os("MKDS_COUCH_SETTINGS").map(PathBuf::from).or_else(mkds_builder::settings::default_path)
}
pub fn request_return() { if let Some(p)=run() { let _=std::fs::write(p.join("return"),b"solo"); } }
pub fn return_requested() -> bool { run().is_some_and(|p| p.join("return").is_file()) }
