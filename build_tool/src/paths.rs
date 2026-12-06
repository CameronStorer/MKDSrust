//! Shared portable paths. Game processes only discover existing data; launchers select and create it.
//!
//! A portable install (launcher 0.9 and later):
//! ```text
//! MKDSrust/
//!   MKDSrust.exe   the launcher
//!   Game/          the built game (game.exe, assets/)
//!   Saves/         the player's saves
//!   System/        settings, controls, launcher state, toolchain, build cache, the kept ROM copy
//! ```
//! Older installs (`data/`, `data/saves/`, `games/MKDSrust/`) are moved into this layout on the launcher's first start.
use std::path::{Path, PathBuf};

/// Everything technical in a portable install.
pub const SYSTEM: &str = "System";
/// The same folder before launcher 0.9.
pub const LEGACY_DATA: &str = "data";
/// The built game in a portable install.
pub const GAME: &str = "Game";
/// Saves in a portable install (beside `System/`, so they are easy to find and back up).
pub const SAVES: &str = "Saves";

/// Where a game keeps saves and settings: an explicit folder, else the launcher's shared folder (the game lives in
/// `<install>/Game/`, or `<install>/games/<id>/` before 0.9), else a `data/` folder next to the game itself (a
/// standalone, movable bundle). `None` means the per-user folder.
pub fn game_data(exe: &Path, explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit
        .or_else(|| {
            let p = exe.parent()?.parent()?.join(SYSTEM);
            p.is_dir().then_some(p)
        })
        .or_else(|| {
            let install = exe.parent()?.parent()?.parent()?;
            [SYSTEM, LEGACY_DATA].into_iter().map(|n| install.join(n)).find(|p| p.is_dir())
        })
        .or_else(|| {
            let p = exe.parent()?.join("data");
            p.is_dir().then_some(p)
        })
}

/// The saves folder for a data folder: `Saves/` beside a portable `System/`, else `saves/` inside it.
pub fn saves_dir(data: &Path) -> PathBuf {
    match data.parent() {
        Some(install) if data.file_name().is_some_and(|n| n == SYSTEM) => install.join(SAVES),
        _ => data.join("saves"),
    }
}

/// Moves a pre-0.9 portable install into the current layout: `data/` becomes `System/`, `data/saves/` becomes
/// `Saves/`. Best effort: if a move fails, the old folder keeps being used.
fn migrate(base: &Path) -> PathBuf {
    let (old, system) = (base.join(LEGACY_DATA), base.join(SYSTEM));
    if old.is_dir() && !system.exists() && std::fs::rename(&old, &system).is_err() {
        return old;
    }
    let (saves, new_saves) = (system.join("saves"), base.join(SAVES));
    if saves.is_dir() && !new_saves.exists() {
        let _ = std::fs::rename(&saves, &new_saves);
    }
    system
}
pub fn data_dir() -> Option<PathBuf> {
    game_data(&std::env::current_exe().ok()?, std::env::var_os("MKDS_DATA_DIR").filter(|s| !s.is_empty()).map(PathBuf::from))
}

/// Profiles: each player setup (settings with its built-in mods, controls, saves, online profile) is a folder of its
/// own, `profiles/<name>/` in the data folder. The data folder itself is the Default profile, so an install from
/// before profiles is the Default profile unchanged. The launcher stores the active one as `profile` in
/// `launcher.json`, and every way of starting the game follows it.
pub const PROFILES: &str = "profiles";
/// The name shown for the data folder itself.
pub const DEFAULT_PROFILE: &str = "Default";

/// A profile's folder (`""` or `Default`: the data folder itself).
pub fn profile_dir(data: &Path, name: &str) -> PathBuf {
    if name.is_empty() || name.eq_ignore_ascii_case(DEFAULT_PROFILE) { data.to_owned() } else { data.join(PROFILES).join(name) }
}

/// The profiles in a data folder: Default first, then the others by name.
pub fn profile_names(data: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(data.join(PROFILES))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| check_profile_name(n).is_ok())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.insert(0, DEFAULT_PROFILE.to_owned());
    names
}

/// The active profile's name (`launcher.json`'s `profile`), when its folder exists; else Default.
pub fn active_profile(data: &Path) -> String {
    let name = std::fs::read(data.join("launcher.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["profile"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if check_profile_name(&name).is_ok() && profile_dir(data, &name).is_dir() { name } else { DEFAULT_PROFILE.to_owned() }
}

/// The active profile's folder: where settings, controls and saves are.
pub fn player_dir() -> Option<PathBuf> {
    let data = data_dir()?;
    Some(profile_dir(&data, &active_profile(&data)))
}

/// A name a new profile may have: 1 to 32 letters, digits, spaces, `-` or `_`, not Default.
pub fn check_profile_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 32 || name.trim() != name {
        return Err("A profile name has 1 to 32 characters, with no space at either end.".into());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_')) {
        return Err("A profile name uses letters, digits, spaces, - and _.".into());
    }
    if name.eq_ignore_ascii_case(DEFAULT_PROFILE) {
        return Err("Default is the first profile's name.".into());
    }
    Ok(())
}
pub fn select(exe: &Path, legacy: &Path, disabled: bool) -> (PathBuf, bool) {
    // RecompLauncher passes the one folder a game may write in ({data}); everything goes there, in the same layout.
    if let Some(data) = std::env::var_os("RECOMPLAUNCHER_DATA").filter(|d| !d.is_empty()) {
        let base = PathBuf::from(data);
        if std::fs::create_dir_all(&base).is_ok() {
            return (migrate(&base), true);
        }
    }
    let Some(mut base) = exe.parent() else { return (legacy.to_owned(), false) };
    // A launcher copy inside a built game (`<install>/games/<id>/play.exe`, made by launchers before 0.9) belongs to
    // the install around it: using its own folder would start a second, empty install inside the game.
    if base.join("manifest.json").is_file() {
        let install = [base.parent().and_then(Path::parent), base.parent()]
            .into_iter()
            .flatten()
            .find(|i| i.join(SYSTEM).is_dir() || i.join(LEGACY_DATA).is_dir());
        if let Some(install) = install {
            base = install;
        }
    }
    let opted_out = |d: &Path| d.join("MKDSRUST_NOT_PORTABLE").exists();
    if disabled || opted_out(base) || opted_out(&base.join(SYSTEM)) || opted_out(&base.join(LEGACY_DATA)) {
        return (legacy.to_owned(), false);
    }
    let data = migrate(base);
    let writable = || -> std::io::Result<()> {
        let probe = tempfile::NamedTempFile::new_in(base)?;
        drop(probe);
        std::fs::create_dir_all(&data)?;
        let probe = tempfile::NamedTempFile::new_in(&data)?;
        drop(probe);
        Ok(())
    };
    if writable().is_ok() { (data, true) } else { (legacy.to_owned(), false) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn profiles_are_folders_and_default_is_the_data_folder() {
        let t = tempfile::tempdir().unwrap(); let d = t.path();
        assert_eq!(profile_dir(d, ""), d); assert_eq!(profile_dir(d, "Default"), d);
        assert_eq!(profile_dir(d, "Kid"), d.join("profiles/Kid"));
        assert_eq!(active_profile(d), DEFAULT_PROFILE, "no launcher.json");
        std::fs::write(d.join("launcher.json"), r#"{"profile":"Kid"}"#).unwrap();
        assert_eq!(active_profile(d), DEFAULT_PROFILE, "a missing folder falls back to Default");
        std::fs::create_dir_all(d.join("profiles/Kid")).unwrap();
        std::fs::create_dir_all(d.join("profiles/alpha")).unwrap();
        std::fs::create_dir_all(d.join("profiles/../bad")).unwrap();
        assert_eq!(active_profile(d), "Kid");
        assert_eq!(profile_names(d), ["Default", "alpha", "Kid"]);
        std::fs::write(d.join("launcher.json"), r#"{"profile":"../bad"}"#).unwrap();
        assert_eq!(active_profile(d), DEFAULT_PROFILE, "names never leave the profiles folder");
        assert_eq!(saves_dir(&profile_dir(d, "Kid")), d.join("profiles/Kid/saves"));
        for bad in ["", " a", "a/b", "..", "default", &"x".repeat(33)] { assert!(check_profile_name(bad).is_err(), "{bad}"); }
        assert!(check_profile_name("Player 2_b-c").is_ok());
    }
    #[test] fn portable_and_opt_out() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("MKDSrust.exe"); let old = t.path().join("old");
        assert_eq!(select(&exe, &old, false), (t.path().join(SYSTEM), true));
        assert_eq!(select(&exe, &old, true), (old.clone(), false));
        std::fs::write(t.path().join("MKDSRUST_NOT_PORTABLE"), "").unwrap();
        assert_eq!(select(&exe, &old, false), (old, false));
    }
    #[test] fn launcher_copy_inside_a_game_uses_the_install_around_it() {
        let t = tempfile::tempdir().unwrap(); let old = t.path().join("old");
        let game = t.path().join("games/MKDSrust");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("manifest.json"), "{}").unwrap();
        std::fs::create_dir(t.path().join("data")).unwrap();
        assert_eq!(select(&game.join("play.exe"), &old, false), (t.path().join(SYSTEM), true));
        // A standalone game folder (no install around it) keeps its own folder.
        let t2 = tempfile::tempdir().unwrap();
        std::fs::write(t2.path().join("manifest.json"), "{}").unwrap();
        assert_eq!(select(&t2.path().join("play.exe"), &old, false), (t2.path().join(SYSTEM), true));
    }
    #[test] fn older_installs_move_into_the_current_layout() {
        let t = tempfile::tempdir().unwrap(); let old = t.path().join("old");
        std::fs::create_dir_all(t.path().join("data/saves")).unwrap();
        std::fs::write(t.path().join("data/settings.txt"), "Vsync = Yes").unwrap();
        std::fs::write(t.path().join("data/saves/a.sav"), "save").unwrap();
        let (data, portable) = select(&t.path().join("MKDSrust.exe"), &old, false);
        assert!(portable);
        assert_eq!(data, t.path().join(SYSTEM));
        assert!(!t.path().join("data").exists());
        assert_eq!(std::fs::read_to_string(data.join("settings.txt")).unwrap(), "Vsync = Yes");
        assert_eq!(std::fs::read_to_string(t.path().join("Saves/a.sav")).unwrap(), "save");
        assert_eq!(saves_dir(&data), t.path().join(SAVES));
        assert_eq!(saves_dir(&old), old.join("saves"), "per-user folders keep saves inside");
        // A game in Game/ finds System/; one in the old games/<id>/ too.
        assert_eq!(game_data(&t.path().join("Game/game.exe"), None), Some(t.path().join(SYSTEM)));
        assert_eq!(game_data(&t.path().join("games/MKDSrust/game.exe"), None), Some(t.path().join(SYSTEM)));
        // A second start changes nothing.
        assert_eq!(select(&t.path().join("MKDSrust.exe"), &old, false), (data, true));
    }
    #[test] fn unwritable_or_missing_parent_and_game_discovery() {
        let t = tempfile::tempdir().unwrap(); let old = t.path().join("old");
        assert_eq!(select(&t.path().join("missing/app.exe"), &old, false), (old, false));
        let exe = t.path().join("games/MKDSrust/game.exe");
        assert_eq!(game_data(&exe, None), None);
        std::fs::create_dir(t.path().join("data")).unwrap();
        assert_eq!(game_data(&exe, None), Some(t.path().join("data")));
        assert_eq!(game_data(&exe, Some(t.path().join("custom"))), Some(t.path().join("custom")));
        // A standalone bundle with its own data folder; the launcher's shared folder still wins.
        let t2 = tempfile::tempdir().unwrap();
        let exe = t2.path().join("bundle/game.exe");
        std::fs::create_dir_all(t2.path().join("bundle/data")).unwrap();
        assert_eq!(game_data(&exe, None), Some(t2.path().join("bundle/data")));
        let exe = t.path().join("games/MKDSrust/game.exe");
        std::fs::create_dir_all(t.path().join("games/MKDSrust/data")).unwrap();
        assert_eq!(game_data(&exe, None), Some(t.path().join("data")));
    }
}
