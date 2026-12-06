//! Host opt-in policy, shared by both player modes and the acceptance driver.
use mkds_builder::mkds_save::{self, SaveKeys};
use std::path::PathBuf;

/// What the F10 menu's save tools need: the keys from the game's own cartridge image, the ROM's SHA-1 (which names
/// the save), the saves folder and the save this run plays. Set once at start by [`configure`].
pub struct SaveInfo {
    pub keys: Result<SaveKeys, String>,
    pub sha1: String,
    pub folder: PathBuf,
    pub active: PathBuf,
    pub test: bool,
}
pub static INFO: std::sync::OnceLock<SaveInfo> = std::sync::OnceLock::new();

/// A save chosen in F10 > System > Import, installed at the next start (the running game keeps writing its save).
pub fn pending_import(folder: &std::path::Path, sha1: &str) -> PathBuf {
    folder.join(format!("{}.import.sav", sha1.to_ascii_lowercase()))
}

/// Where F10 > System looks for saves to import, and where it exports.
pub fn import_folder(folder: &std::path::Path) -> PathBuf {
    folder.join("import")
}
pub fn export_folder(folder: &std::path::Path) -> PathBuf {
    folder.join("export")
}

/// The real save (with a pending import installed first), or the "everything unlocked" test save when the settings
/// ask for it (made from the real save the first time).
fn choose(folder: &std::path::Path, id: &str, keys: &Result<SaveKeys, String>, test: bool) -> (PathBuf, bool) {
    let real = mkds_save::save_path(folder, id);
    let pending = pending_import(folder, id);
    if let Ok(bytes) = std::fs::read(&pending) {
        match mkds_save::install(folder, id, &bytes) {
            Ok(backup) => {
                let _ = std::fs::remove_file(&pending);
                eprintln!("Save: imported{}", backup.map(|b| format!(" (previous save kept as {})", b.display())).unwrap_or_default());
            }
            Err(e) => eprintln!("Save: the import could not be installed: {e}"),
        }
    }
    if !test {
        return (real, false);
    }
    let unlocked = mkds_save::test_save_path(folder, id);
    if !unlocked.is_file() {
        let made = keys
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|k| std::fs::read(&real).map_err(|_| "no save yet: play once first".to_string()).and_then(|b| k.unlock_all(&b)))
            .and_then(|u| mkds_save::write_atomic(&unlocked, &u));
        if let Err(e) = made {
            eprintln!("Save: no test save ({e}); playing your own save");
            return (real, false);
        }
    }
    (unlocked, true)
}

pub fn configure(backup: &mut recomp::peripherals::Backup, rom: &[u8], default_id: Option<&str>, proof: bool) -> Result<(), String> {
    if proof || ["MKDS_RECORD", "MKDS_REPLAY", "MKDS_SND_REPLAY", "MKDS_PXI_LOG", "MKDS_SND_LOG"].iter().any(|k| std::env::var_os(k).is_some()) {
        return Ok(());
    }
    let path = match std::env::var_os("MKDS_SAVE") {
        Some(v) if v == "off" => return Ok(()),
        Some(v) if v.is_empty() => return Err("MKDS_SAVE needs off or a file path".into()),
        Some(v) => std::path::PathBuf::from(v),
        None => match default_id {
            None => return Ok(()),
            Some(id) => {
                if id.len() != 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("Invalid ROM SHA-1 for save path".into()); }
                let folder = mkds_builder::settings::save_folder().ok_or("Cannot locate user save directory")?;
                let test = mkds_builder::settings::default_path()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .and_then(|t| mkds_builder::settings::Settings::parse(&t).ok())
                    .is_some_and(|s| s.test_save);
                let keys = SaveKeys::from_rom(rom);
                let (active, test) = choose(&folder, id, &keys, test);
                let _ = INFO.set(SaveInfo { keys, sha1: id.to_ascii_lowercase(), folder, active: active.clone(), test });
                active
            },
        },
    };
    let import = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("save.sav");
    backup.attach_save(path, Some(&import)).map_err(|e| format!("Cannot load save: {e}"))
}

pub fn configure_couch_guest(backup: &mut recomp::peripherals::Backup, id: &str, slot:usize) -> Result<(), String> {
    if id.len()!=40 || !id.bytes().all(|b|b.is_ascii_hexdigit()) { return Err("Invalid guest save ID".into()); }
    let root = std::env::var_os("MKDS_COUCH_DATA").map(std::path::PathBuf::from).ok_or("Missing couch data path")?;
    let dir = root.join(format!("players/J{}/saves",slot+1)); // MKDS_COUCH_V10
    std::fs::create_dir_all(&dir).map_err(|e|e.to_string())?;
    let path=dir.join(format!("{}.sav",id.to_ascii_lowercase()));
    // A new player starts from a private copy of player 1's save: the same unlocks, and a profile that already
    // answered the game's first-time multiplayer questions (nickname, emblem), so joining needs no extra taps.
    // Without one, from player 2's (as in MKDSrust-Couch).
    let name=format!("{}.sav",id.to_ascii_lowercase());
    let seed=mkds_builder::settings::save_folder().map(|f|f.join(&name)).filter(|p|p.is_file())
        .or_else(|| Some(root.join("players/J2/saves").join(&name)).filter(|p|slot>1 && p.is_file()));
    if !path.exists() {
        if let Some(seed)=seed {
            std::fs::copy(&seed,&path).map_err(|e|format!("Cannot seed J{} save: {e}",slot+1))?;
        }
    }
    backup.attach_save(path,None).map_err(|e|format!("Cannot load J{} save: {e}",slot+1))
}
