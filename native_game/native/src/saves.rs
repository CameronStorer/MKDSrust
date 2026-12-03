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
    // New players start from a private copy of the already initialized J2 profile.
    let seed=root.join("players/J2/saves").join(format!("{}.sav",id.to_ascii_lowercase()));
    if slot>1 && !path.exists() && seed.is_file() {
        std::fs::copy(&seed,&path).map_err(|e|format!("Cannot seed J{} save: {e}",slot+1))?;
    }
    backup.attach_save(path,None).map_err(|e|format!("Cannot load J{} save: {e}",slot+1))
}
