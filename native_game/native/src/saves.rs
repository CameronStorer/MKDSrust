//! Host opt-in policy, shared by both player modes and the acceptance driver.
pub fn configure(backup: &mut recomp::peripherals::Backup, default_id: Option<&str>, proof: bool) -> Result<(), String> {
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
                mkds_builder::settings::save_folder().ok_or("Cannot locate user save directory")?.join(format!("{}.sav", id.to_ascii_lowercase()))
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
