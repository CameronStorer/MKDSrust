//! Shared portable paths. Game processes only discover existing data; launchers select and create it.
use std::path::{Path, PathBuf};
/// Where a game keeps saves and settings: an explicit folder, else the launcher's shared `data/` (the game lives in
/// `<launcher>/games/<id>/`), else a `data/` folder next to the game itself (a standalone, movable bundle).
/// `None` means the per-user folder.
pub fn game_data(exe: &Path, explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit
        .or_else(|| {
            let p = exe.parent()?.parent()?.parent()?.join("data");
            p.is_dir().then_some(p)
        })
        .or_else(|| {
            let p = exe.parent()?.join("data");
            p.is_dir().then_some(p)
        })
}
pub fn data_dir() -> Option<PathBuf> {
    game_data(&std::env::current_exe().ok()?, std::env::var_os("MKDS_DATA_DIR").filter(|s| !s.is_empty()).map(PathBuf::from))
}
pub fn select(exe: &Path, legacy: &Path, disabled: bool) -> (PathBuf, bool) {
    let Some(mut base) = exe.parent() else { return (legacy.to_owned(), false) };
    // A launcher copy inside a built game (`<install>/games/<id>/play.exe`, made by launchers before 0.9) belongs to
    // the install around it: using its own folder would start a second, empty install inside the game.
    if base.join("manifest.json").is_file() {
        if let Some(install) = base.parent().and_then(Path::parent).filter(|i| i.join("data").is_dir()) {
            base = install;
        }
    }
    let data = base.join("data");
    if disabled || base.join("MKDSRUST_NOT_PORTABLE").exists() || data.join("MKDSRUST_NOT_PORTABLE").exists() {
        return (legacy.to_owned(), false);
    }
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
    #[test] fn portable_and_opt_out() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("MKDSrust.exe"); let old = t.path().join("old");
        assert_eq!(select(&exe, &old, false), (t.path().join("data"), true));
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
        assert_eq!(select(&game.join("play.exe"), &old, false), (t.path().join("data"), true));
        // A standalone game folder (no install around it) keeps its own data folder.
        let t2 = tempfile::tempdir().unwrap();
        std::fs::write(t2.path().join("manifest.json"), "{}").unwrap();
        assert_eq!(select(&t2.path().join("play.exe"), &old, false), (t2.path().join("data"), true));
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
