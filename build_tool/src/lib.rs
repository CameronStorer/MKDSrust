//! Shared ROM validation, ARM9 extraction and asset ripping (used by the builder and the recompiler).
pub mod controls;
pub mod extract;
pub mod rip;
pub mod rom;
pub mod settings;
pub mod dsfiles;
#[cfg(feature = "diff")]
pub mod modding;
pub mod modpkg;
pub mod mkds_save;

extern crate self as mkds_builder;
pub mod build;
pub mod paths;
pub mod mods_repo;
pub mod runtime_pack;
#[allow(dead_code)] // `write` is for the launcher's build script
pub mod winres;
