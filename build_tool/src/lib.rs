//! Shared ROM validation, ARM9 extraction and asset ripping (used by the builder and the recompiler).
pub mod patch;
pub mod download;
pub mod controls;
pub mod extract;
pub mod rip;
pub mod rom;
pub mod region_dictionary;
pub mod settings;
pub mod dsfiles;
#[cfg(feature = "diff")]
pub mod modding;
pub mod modpkg;
pub mod mkds_save;
pub mod achievements;

extern crate self as mkds_builder;
pub mod build;
/// `mkds_builder android`: an APK of a built game (the builder and the launcher; generated games leave it out).
#[cfg(feature = "android-apk")]
pub mod android;
#[cfg(feature = "portmaster")]
pub mod portmaster;
pub mod paths;
pub mod mods_repo;
pub mod runtime_pack;
#[allow(dead_code)] // `write` is for the launcher's build script
pub mod winres;
