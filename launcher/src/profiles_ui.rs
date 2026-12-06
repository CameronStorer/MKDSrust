//! Profiles: each one keeps its own settings (with its built-in mods), controls, saves and online profile, in
//! `System/profiles/<name>/` (the System folder itself is Default). The game, however it is started, uses the one
//! chosen here (see `mkds_builder::paths`). The game itself and the ROM copy are shared.
use super::*;
use mkds_builder::paths;

#[derive(Default)]
pub struct ProfilesState {
    /// The name typed for a new profile.
    new_name: String,
    /// "Delete" was pressed once for the active profile: the next press deletes it.
    confirm_delete: bool,
}

impl Launcher {
    /// The active profile's folder.
    pub(crate) fn pdir(&self) -> PathBuf {
        paths::profile_dir(&self.dir, &self.active_profile())
    }

    fn active_profile(&self) -> String {
        let name = &self.prefs.profile;
        if paths::check_profile_name(name).is_ok() && paths::profile_dir(&self.dir, name).is_dir() {
            name.clone()
        } else {
            paths::DEFAULT_PROFILE.to_owned()
        }
    }

    /// Makes `name` the active profile and loads its settings and controls.
    fn switch_profile(&mut self, name: &str) {
        self.prefs.profile = if name == paths::DEFAULT_PROFILE { String::new() } else { name.to_owned() };
        self.profiles.confirm_delete = false;
        self.save();
        let dir = self.pdir();
        let mut errors = Vec::new();
        self.settings = Settings::load_or_create(&dir.join("settings.txt")).unwrap_or_else(|e| {
            errors.push(e);
            Settings::default()
        });
        self.controls = Controls::load_or_create(&dir.join("controls.txt")).unwrap_or_else(|e| {
            errors.push(e);
            Controls::default()
        });
        self.saves = Default::default();
        self.message = if errors.is_empty() { format!("Profile: {}.", self.active_profile()) } else { errors.join("\n") };
    }

    /// New profile: starts with the active profile's settings, built-in mods and controls, and no saves.
    fn create_profile(&mut self) {
        let name = self.profiles.new_name.trim().to_owned();
        if let Err(e) = paths::check_profile_name(&name) {
            self.message = e;
            return;
        }
        let dir = paths::profile_dir(&self.dir, &name);
        if paths::profile_names(&self.dir).iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            self.message = format!("There is already a profile named {name}.");
            return;
        }
        let from = self.pdir();
        let result = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
            for file in ["settings.txt", "controls.txt"] {
                if from.join(file).is_file() {
                    std::fs::copy(from.join(file), dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
                }
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                self.profiles.new_name.clear();
                self.switch_profile(&name);
            }
            Err(e) => self.message = format!("Cannot create the profile: {e}"),
        }
    }

    pub(crate) fn profile_bar(&mut self, ui: &mut egui::Ui) {
        let active = self.active_profile();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Profile").strong());
            let mut chosen = None;
            egui::ComboBox::from_id_salt("profile")
                .selected_text(&active)
                .show_ui(ui, |ui| {
                    for name in paths::profile_names(&self.dir) {
                        if ui.selectable_label(name == active, &name).clicked() && name != active {
                            chosen = Some(name);
                        }
                    }
                });
            if let Some(name) = chosen {
                self.switch_profile(&name);
            }
            ui.add(egui::TextEdit::singleline(&mut self.profiles.new_name).hint_text("New profile name").desired_width(150.));
            if ui.add_enabled(!self.profiles.new_name.trim().is_empty(), egui::Button::new("New profile")).clicked() {
                self.create_profile();
            }
            if active != paths::DEFAULT_PROFILE {
                let label = if self.profiles.confirm_delete { format!("Really delete {active} and its saves?") } else { "Delete profile".into() };
                if ui.add_enabled(!self.playing, egui::Button::new(label)).clicked() {
                    if self.profiles.confirm_delete {
                        let dir = self.pdir();
                        match std::fs::remove_dir_all(&dir) {
                            Ok(()) => self.switch_profile(paths::DEFAULT_PROFILE),
                            Err(e) => self.message = format!("Cannot delete the profile: {e}"),
                        }
                    } else {
                        self.profiles.confirm_delete = true;
                    }
                }
            }
        });
        ui.small("Each profile has its own settings, built-in mods, controls, saves and online profile. The game, however you start it, uses the one chosen here.");
    }
}
