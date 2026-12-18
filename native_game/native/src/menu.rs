//! Host-only overlay. No guest memory or emulation state is accessed here.
use crate::{
    gpu::Gpu,
    pad::Pads,
    window::{Display, HostLink},
};
use mkds_builder::{
    achievements,
    controls::{self, Controls},
    settings::{self, Layout, Settings},
};
use std::{path::PathBuf, sync::atomic::Ordering, time::Instant};
use winit::keyboard::{Key, KeyCode, PhysicalKey};
#[cfg(not(feature = "sdl"))]
use winit::{
    event::{KeyEvent, WindowEvent},
    window::Window,
};
use crate::window::HostWindow;
// Only the winit window reads its input through egui-winit; the dependency stays unconditional so the `sdl`
// feature does not change what the PC build links.
#[cfg(feature = "sdl")]
use egui_winit as _;

pub struct Menu {
    pub open: bool,
    /// Pause menu (Esc / the Quit binding): Resume, Settings, Quit. The game waits while it is open.
    pub pause: bool,
    pause_choice: usize,
    pause_was: bool,
    quit: bool,
    pad_held: Vec<usize>,
    pub settings: Settings,
    controls: Controls,
    controls_path: Option<PathBuf>,
    ctx: egui::Context,
    #[cfg(not(feature = "sdl"))]
    state: Option<egui_winit::State>,
    renderer: egui_wgpu::Renderer,
    output: Option<egui::FullOutput>,
    tab: usize,
    capture: Option<(bool, usize)>,
    wizard: bool,
    armed: bool,
    pads: Pads,
    status: String,
    saved_settings: Settings,
    saved_controls: Controls,
    fps_start: Instant,
    frames: u32,
    fps: f32,
    /// The Widescreen mod is part of this build: show its setting.
    widescreen_mod: bool,
    /// The built-in mods this run started with (the Mods tab says what changes at the next start).
    running_mods: Vec<String>,
    /// System tab: the summary of the save in play, for the modification time it was read at.
    save_summary: Option<(Option<std::time::SystemTime>, Result<Vec<String>, String>)>,
    /// System tab: what TestSave and Accuracy were when this run started.
    started_test_save: bool,
    started_accuracy: bool,
    started_language: mkds_builder::settings::Language,
    started_rom_hack: Option<String>,
    /// Until the F10 menu has been opened once: a hint at the top of the window for the first seconds of a start.
    hint_until: Option<Instant>,
    /// The online server field as typed (F10 > Mods); `settings.wfc_dns` follows it when it is valid.
    wfc_dns_text: String,
    /// The Nintendo Wi-Fi Connection popup shows (the game opened its connection setup).
    wfc_popup: bool,
    /// Its Done was chosen: the game leaves its setup screen.
    wfc_done: bool,
    /// Key events made from controller presses while the F10 window is open (see `menu_pad`).
    pad_events: Vec<egui::Event>,
    /// The on-screen touch controls to draw (empty when they are hidden) and the DS actions they hold.
    pub touch_overlay: Vec<crate::touch::Control>,
    pub touch_held: u16,
    ach: AchievementWatch,
    cache: CacheTool,
}

const GOLD: egui::Color32 = egui::Color32::from_rgb(255, 210, 31);

/// An achievement's mark, drawn (the menu font has no trophy glyph): a gold disc with a tick, or a grey ring.
fn achievement_mark(ui: &mut egui::Ui, earned: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    if earned {
        p.circle_filled(c, 10.0, GOLD);
        let ink = egui::Stroke::new(2.2, egui::Color32::from_rgb(40, 30, 0));
        p.line_segment([c + egui::vec2(-5.0, 0.5), c + egui::vec2(-1.5, 4.0)], ink);
        p.line_segment([c + egui::vec2(-1.5, 4.0), c + egui::vec2(5.0, -4.0)], ink);
    } else {
        p.circle_stroke(c, 9.0, egui::Stroke::new(1.5, egui::Color32::GRAY));
    }
}

/// The F10 tabs, in order (LB/RB cycle through them).
const TABS: [&str; 8] = ["Graphics", "Performance", "Controls", "Controller", "Audio", "System", "Mods", "Achievements"];
const ACHIEVEMENTS_TAB: usize = 7;

/// F10 > System > Free up space: the build cache's size, measured and cleared on a thread of its own so the game
/// never waits for the disk.
#[derive(Default)]
struct CacheTool {
    job: Option<std::sync::mpsc::Receiver<CacheResult>>,
    size: Option<u64>,
    confirm: bool,
    status: String,
}

enum CacheResult {
    Size(u64),
    Cleared(Result<u64, String>),
}

fn megabytes(b: u64) -> String {
    if b >= 1_000_000_000 { format!("{:.1} GB", b as f64 / 1e9) } else { format!("{} MB", b / 1_000_000) }
}

/// Achievements: read from the player's own save (never the test save) when its file changes, checked every two
/// seconds. Nothing in the game is watched, so they cannot change a race.
#[derive(Default)]
struct AchievementWatch {
    next_check: Option<Instant>,
    /// The save's modification time when it was last read.
    modified: Option<std::time::SystemTime>,
    summary: Option<mkds_builder::mkds_save::Summary>,
    earned: achievements::Earned,
    error: Option<String>,
    /// Notices to show (title, line), one at a time, and until when the current one shows.
    toasts: std::collections::VecDeque<(String, String)>,
    toast_until: Option<Instant>,
}

/// Written the first time the F10 menu opens: the start hint is not shown again.
fn hint_seen_marker() -> Option<PathBuf> {
    settings::default_path().map(|p| p.with_file_name("f10-hint-seen"))
}

/// Opens a folder in the system's file browser.
fn open_folder(path: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    std::process::Command::new(if cfg!(windows) { "explorer.exe" } else { "xdg-open" })
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Cannot open {}: {e}", path.display()))
}
const PAUSE: [&str; 3] = ["Resume", "Settings (F10)", "Quit game"];
// MKDS_COUCH_V10
const COUCH_PAUSE:[&str;4]=["Resume","Settings (F10)","Return to solo","Quit game"];
const COUNT:[&str;4]=["2 players","3 players","4 players","Cancel"];

/// Built-in mods the F10 menu can switch (id, name, what it does). The game starts vanilla: none is on until chosen.
const BUILT_IN_MODS: [(&str, &str, &str); 5] = [
    ("widescreen", "Widescreen", "16:10, 16:9 or 21:9 races, the map in the corner, the Combined layout and the HUD at the screen edges."),
    ("couch", "Couch (split screen)", "2-4 players on one screen, one controller each. Switches Widescreen on. By vbinot100."),
    ("camera", "Camera", "Zoom the race camera out and hold Y for a rear view. By vbinot100."),
    ("lan", "Local network play", "Multiplayer with PCs on the same network, as nearby DS consoles. Off while Couch is on."),
    ("online", "Online play (Nintendo WFC)", "The game's Nintendo WFC menu, through WiiLink WFC. Off while Couch is on."),
];

impl Menu {
    /// Mods tab: switches for the built-in mods, saved in settings.txt (`Mods`), applied at the next start.
    fn mods_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Built-in mods");
        ui.label("Online play is on to begin with; everything else starts like the DS. Switch mods on or off here; they apply the next time you start the game.");
        ui.add_space(6.0);
        let mut on = self.settings.mods_on();
        let mut changed = false;
        for (id, name, about) in BUILT_IN_MODS {
            let mut checked = on.iter().any(|m| m == id);
            if ui.checkbox(&mut checked, egui::RichText::new(name).strong()).changed() {
                if checked { on.push(id.to_string()); } else { on.retain(|m| m != id); }
                changed = true;
            }
            ui.label(egui::RichText::new(about).small());
            let running = self.running_mods.iter().any(|m| m == id);
            if running != checked {
                ui.colored_label(egui::Color32::YELLOW, if checked { "On after a restart." } else { "Off after a restart." });
            }
            ui.add_space(4.0);
        }
        if on.iter().any(|m| m == "online") {
            ui.separator();
            ui.label(egui::RichText::new("Online server").strong());
            self.server_box(ui);
        }
        if changed {
            on.sort();
            on.dedup();
            self.settings.mods = Some(on);
        }
    }

    /// Re-reads the player's own save when it changed (at most every two seconds) and records what it has earned.
    fn watch_achievements(&mut self) {
        let now = Instant::now();
        if self.ach.next_check.is_some_and(|t| now < t) {
            return;
        }
        self.ach.next_check = Some(now + std::time::Duration::from_secs(2));
        let Some(info) = crate::saves::INFO.get() else { return };
        let Ok(keys) = &info.keys else { return };
        // The player's own save, also while the test save is played (that one would earn everything at once).
        let save = mkds_builder::mkds_save::save_path(&info.folder, &info.sha1);
        let record = achievements::record_path(&info.folder, &info.sha1);
        let modified = std::fs::metadata(&save).and_then(|m| m.modified()).ok();
        if self.ach.summary.is_some() && modified == self.ach.modified {
            return;
        }
        let Some(modified) = modified else {
            // No save yet: show what an earlier save earned.
            if self.ach.summary.is_none() {
                self.ach.earned = achievements::load(&record).unwrap_or_default();
                self.ach.summary = Some(Default::default());
            }
            return;
        };
        let summary = match std::fs::read(&save).map_err(|e| e.to_string()).and_then(|b| keys.summary(&b)) {
            Ok(s) => s,
            Err(e) => {
                // Possibly read while the game was writing it: try again at the next check.
                self.ach.error = Some(e);
                return;
            }
        };
        self.ach.modified = Some(modified);
        match achievements::update(&record, &summary, &achievements::today()) {
            Ok(u) => {
                if u.first {
                    if !u.new.is_empty() {
                        let n = u.new.len();
                        self.ach.toasts.push_back((
                            format!("{n} achievement{} from your save", if n == 1 { "" } else { "s" }),
                            "See them in F10 > Achievements.".into(),
                        ));
                    }
                } else {
                    for a in &u.new {
                        self.ach.toasts.push_back((format!("Achievement: {}", a.name), a.about.into()));
                    }
                }
                self.ach.earned = u.earned;
                self.ach.error = None;
            }
            Err(e) => self.ach.error = Some(format!("Achievements cannot be saved: {e}")),
        }
        self.ach.summary = Some(summary);
    }

    /// The corner notice for a newly earned achievement, five seconds each.
    fn draw_achievement_notice(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.ach.toast_until.is_some_and(|t| now >= t) {
            self.ach.toasts.pop_front();
            self.ach.toast_until = None;
        }
        if !self.settings.achievement_popups {
            self.ach.toasts.clear();
            return;
        }
        let Some((title, line)) = self.ach.toasts.front() else { return };
        let until = *self.ach.toast_until.get_or_insert(now + std::time::Duration::from_secs(5));
        egui::Area::new(egui::Id::new("achievement notice"))
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-12.0, 40.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        achievement_mark(ui, true);
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(title).size(16.0).strong().color(GOLD));
                            ui.label(line);
                        });
                    });
                });
            });
        ctx.request_repaint_after(until.saturating_duration_since(now));
    }

    /// Achievements tab: every achievement, earned ones with their date, the others with progress.
    fn achievements_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Achievements");
        let total = achievements::all().count();
        ui.label(format!("{} of {total} earned. They come from your own save: cups, ranks, unlocks, missions and time trials.", self.ach.earned.count()));
        ui.checkbox(&mut self.settings.achievement_popups, "Show a notice when you earn one");
        if crate::saves::INFO.get().is_some_and(|i| i.test) {
            ui.colored_label(egui::Color32::YELLOW, "You are playing the test save (everything unlocked): it earns nothing. Switch it off in System to earn achievements.");
        }
        if let Some(e) = &self.ach.error {
            ui.colored_label(egui::Color32::YELLOW, e);
        }
        ui.separator();
        let empty = mkds_builder::mkds_save::Summary::default();
        let summary = self.ach.summary.as_ref().unwrap_or(&empty);
        for a in achievements::all() {
            let date = self.ach.earned.date(a.id);
            ui.horizontal(|ui| {
                achievement_mark(ui, date.is_some());
                ui.vertical(|ui| {
                    let name = egui::RichText::new(a.name).strong();
                    ui.label(if date.is_some() { name } else { name.color(egui::Color32::GRAY) });
                    ui.label(egui::RichText::new(a.about).small());
                    if let Some(d) = date {
                        ui.label(egui::RichText::new(format!("Earned {d}")).small().weak());
                    } else {
                        let (done, goal) = achievements::progress(a, summary, &self.ach.earned);
                        if goal > 1 {
                            ui.add(egui::ProgressBar::new(done as f32 / goal as f32).desired_width(220.0).text(format!("{done} / {goal}")));
                        }
                    }
                });
            });
            ui.add_space(2.0);
        }
    }

    /// System tab: the save in play, the "everything unlocked" test save, importing and exporting.
    fn cache_section(&mut self, ui: &mut egui::Ui) {
        use mkds_builder::build;
        ui.heading("Free up space");
        let t = &mut self.cache;
        if let Some(rx) = &t.job {
            match rx.try_recv() {
                Ok(CacheResult::Size(n)) => { t.size = Some(n); t.job = None; }
                Ok(CacheResult::Cleared(r)) => {
                    t.status = match r {
                        Ok(n) => format!("Freed {}.", megabytes(n)),
                        Err(e) => format!("Not cleared: {e}"),
                    };
                    t.size = None;
                    t.job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => { ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)); }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => t.job = None,
            }
        }
        let dir = build::install_cache_dir();
        if t.size.is_none() && t.job.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let d = dir.clone();
            std::thread::spawn(move || { let _ = tx.send(CacheResult::Size(build::build_cache_size(&d))); });
            t.job = Some(rx);
        }
        ui.label("The build cache keeps the compiled game code so that rebuilds after an MKDSrust update are quick. The game does not need it to run.");
        let busy = t.job.is_some();
        match t.size {
            _ if busy && t.size.is_some() => { ui.label("Clearing…"); }
            None => { ui.label("Measuring…"); }
            Some(0) => { ui.label("The build cache is empty."); }
            Some(n) => {
                ui.label(format!("Build cache: {}", megabytes(n)));
                if !t.confirm {
                    if ui.button("Clear the build cache…").clicked() { t.confirm = true; t.status.clear(); }
                } else {
                    ui.colored_label(egui::Color32::YELLOW, "Warning: the next build (after an MKDSrust update) will take much longer, as long as the very first one, because everything is compiled again. Your game, saves and settings are not touched, and nothing is downloaded again.");
                    ui.horizontal(|ui| {
                        if ui.button("Clear it").clicked() {
                            let (tx, rx) = std::sync::mpsc::channel();
                            let d = dir.clone();
                            std::thread::spawn(move || { let _ = tx.send(CacheResult::Cleared(build::clear_build_cache(&d).map_err(|e| e.to_string()))); });
                            t.job = Some(rx);
                            t.confirm = false;
                        }
                        if ui.button("Cancel").clicked() { t.confirm = false; }
                    });
                }
            }
        }
        if !t.status.is_empty() { ui.label(&t.status); }
    }

    /// ROM hacks: patch files (.xdelta, .bps, .ips) in `romhacks/` beside settings.txt, one of them or the game itself
    /// chosen to play. Returns whether the player asked to restart into the choice now.
    fn rom_hacks_section(&mut self, ui: &mut egui::Ui) -> bool {
        ui.heading("ROM hacks");
        let Some(dir) = mkds_builder::settings::default_path().and_then(|p| p.parent().map(mkds_builder::settings::romhacks_dir)) else {
            ui.label("ROM hacks need the game's settings folder.");
            return false;
        };
        let _ = std::fs::create_dir_all(&dir);
        ui.label(format!(
            "Put a ROM hack's patch file (.xdelta, .bps or .ips, such as CTGP Nitro or Ermii Kart) in {} and choose it here. \
             MKDSrust applies it to your own ROM and builds the hacked game once (several minutes), then starts it. Each hack keeps its own save.",
            dir.display()
        ));
        if self.settings.rom_hack.is_some() {
            ui.label(egui::RichText::new("Hacks that change the game's code a lot may not build yet, and built-in mods may not work in them.").small());
        }
        ui.radio_value(&mut self.settings.rom_hack, None, "The game itself (no hack)");
        for name in mkds_builder::settings::rom_hacks(&dir) {
            ui.radio_value(&mut self.settings.rom_hack, Some(name.clone()), name);
        }
        if self.settings.rom_hack != self.started_rom_hack {
            return ui.button("Restart into it").on_hover_text("Closes the game; MKDSrust builds the choice if it needs to and starts it.").clicked();
        }
        false
    }

    fn saves_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Saves");
        let Some(info) = crate::saves::INFO.get() else {
            ui.label("Save tools are available once the game has started with its save.");
            return;
        };
        let keys = match &info.keys {
            Ok(k) => k,
            Err(e) => {
                ui.colored_label(egui::Color32::YELLOW, format!("Save tools are not available: {e}"));
                return;
            }
        };
        ui.label(if info.test { "Playing the test save (everything unlocked). Your own save is untouched." } else { "Playing your save." });
        let modified = std::fs::metadata(&info.active).and_then(|m| m.modified()).ok();
        if self.save_summary.as_ref().is_none_or(|(m, _)| *m != modified) {
            let summary = std::fs::read(&info.active).map_err(|_| "No save yet: the game makes one the first time it saves.".to_string()).and_then(|b| keys.summary(&b)).map(|s| s.lines());
            self.save_summary = Some((modified, summary));
        }
        match &self.save_summary.as_ref().unwrap().1 {
            Ok(lines) => lines.iter().for_each(|l| { ui.label(egui::RichText::new(l).small()); }),
            Err(e) => { ui.label(egui::RichText::new(e).small()); }
        }
        ui.add_space(4.0);
        ui.checkbox(&mut self.settings.test_save, "Play with everything unlocked (a separate test save)")
            .on_hover_text("Every cup, class, character and kart unlocked, in a copy of your save. Your own save is not changed. Switch it off to go back to your save.");
        if self.settings.test_save != self.started_test_save {
            ui.colored_label(egui::Color32::YELLOW, "Applies the next time you start the game.");
        }
        ui.add_space(4.0);
        let imports = crate::saves::import_folder(&info.folder);
        ui.label(format!(
            "Import: put a save from melonDS, DeSmuME (.sav, .dsv) or a flashcart in {} and choose it here. Your current save is backed up first.",
            imports.display()
        ));
        let mut files: Vec<_> = std::fs::read_dir(&imports)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| ["sav", "dsv", "bin"].iter().any(|x| e.eq_ignore_ascii_case(x))))
            .collect();
        files.sort();
        for file in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if ui.button(format!("Use {name}")).clicked() {
                self.status = match mkds_builder::mkds_save::read_import(keys, &file)
                    .and_then(|(save, _)| mkds_builder::mkds_save::write_atomic(&crate::saves::pending_import(&info.folder, &info.sha1), &save))
                {
                    Ok(()) => {
                        self.settings.test_save = false;
                        format!("{name} becomes your save the next time you start the game.")
                    }
                    Err(e) => format!("{name} cannot be used: {e}"),
                };
            }
        }
        if crate::saves::pending_import(&info.folder, &info.sha1).is_file() {
            ui.colored_label(egui::Color32::YELLOW, "An imported save is waiting: it is used the next time you start the game.");
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open import folder").clicked() {
                if let Err(e) = open_folder(&imports) { self.status = e; }
            }
            if ui.add_enabled(info.active.is_file(), egui::Button::new("Export save")).on_hover_text("A raw .sav that emulators and flashcarts read.").clicked() {
                let dir = crate::saves::export_folder(&info.folder);
                let target = dir.join(if info.test { "Mario Kart DS (unlocked).sav" } else { "Mario Kart DS.sav" });
                self.status = std::fs::create_dir_all(&dir)
                    .and_then(|_| std::fs::copy(&info.active, &target))
                    .map_or_else(|e| format!("Could not export the save: {e}"), |_| format!("Save exported to {}.", target.display()));
            }
            if ui.button("Open saves folder").clicked() {
                if let Err(e) = open_folder(&info.folder) { self.status = e; }
            }
        });
    }

    /// The online server's DNS address with a reset, kept in settings.txt and used from the next connection on.
    fn server_box(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("DNS address");
            ui.add(egui::TextEdit::singleline(&mut self.wfc_dns_text).hint_text("WiiLink WFC").desired_width(140.0));
            if ui.button("Reset to default").on_hover_text("WiiLink WFC, the default server").clicked() {
                self.wfc_dns_text.clear();
            }
        });
        let text = self.wfc_dns_text.trim();
        if text.is_empty() {
            self.settings.wfc_dns = None;
            recomp::hle7::wfc::set_dns(recomp::hle7::wfc::WIILINK_DNS);
            ui.label(egui::RichText::new("WiiLink WFC (wfc.wiilink.ca), the default.").small());
        } else if let Ok(ip) = text.parse() {
            self.settings.wfc_dns = Some(ip);
            recomp::hle7::wfc::set_dns(ip);
            ui.label(egui::RichText::new("Another Nintendo WFC replacement server: its DNS address, as a DS owner types it into the console. Play by its rules.").small());
        } else {
            ui.colored_label(egui::Color32::YELLOW, "Not an address: type four numbers such as 5.161.56.11, or leave it empty for WiiLink WFC.");
        }
        ui.label(egui::RichText::new("Used from the next connection on.").small());
    }

    /// Split screen: who plays players 1-4 (Auto, the keyboard or a controller), and how Joy-Cons play.
    fn players_box(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(egui::RichText::new("Split-screen players").strong());
        let devices = crate::pad::devices();
        if devices.is_empty() {
            ui.label(egui::RichText::new("Your controllers show here while split screen is on. Auto: the next controller to press a button.").small());
        } else {
            ui.label(egui::RichText::new("Press a button to see which entry is yours (it shows a dot).").small());
            for d in devices.iter().filter(|d| d.key != "keyboard") {
                ui.label(if d.pressing { format!("\u{25CF} {}", d.name) } else { format!("   {}", d.name) });
            }
        }
        let name = |key: &str| -> String {
            match key {
                "auto" => "Auto (next to press a button)".into(),
                "keyboard" => "Keyboard".into(),
                k => devices.iter().find(|d| d.key == k).map(|d| d.name.clone()).unwrap_or_else(|| "A controller that is not connected".into()),
            }
        };
        self.settings.player_order.resize(4, "auto".into());
        for p in 0..4 {
            let before = self.settings.player_order[p].clone();
            egui::ComboBox::from_label(format!("Player {}", p + 1)).width(280.0).selected_text(name(&before)).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.settings.player_order[p], "auto".to_string(), name("auto"));
                ui.selectable_value(&mut self.settings.player_order[p], "keyboard".to_string(), "Keyboard");
                for d in devices.iter().filter(|d| d.key != "keyboard") {
                    ui.selectable_value(&mut self.settings.player_order[p], d.key.clone(), d.name.clone());
                }
            });
            let now = self.settings.player_order[p].clone();
            if now != before && now != "auto" {
                // One player per device: it leaves the player it had.
                for (q, o) in self.settings.player_order.iter_mut().enumerate() {
                    if q != p && *o == now { *o = "auto".into(); }
                }
            }
        }
        ui.label(egui::RichText::new("The keyboard plays with player 1 unless you give it a player here.").small());
        if ui.button("All on Auto").clicked() {
            self.settings.player_order = vec!["auto".into(); 4];
        }
        ui.checkbox(&mut self.settings.joycon_pairs, "Joy-Con (L) and (R) together as one controller");
        ui.label(egui::RichText::new("Off: each Joy-Con is its own player, held sideways.").small());
    }

    /// In place of the DS's Nintendo Wi-Fi Connection setup: the port's own connection settings.
    fn wfc_window(&mut self, ctx: &egui::Context) {
        let screen = ctx.content_rect();
        ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("wfc dim")))
            .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
        egui::Window::new("Nintendo Wi-Fi Connection").anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .resizable(false).collapsible(false).show(ctx, |ui| {
            ui.label("MKDSrust connects through this computer's internet connection: there is nothing to set up on the DS.");
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Online server").strong());
            self.server_box(ui);
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                let done = ui.add(egui::Button::new(egui::RichText::new("Done").size(18.0)).min_size(egui::vec2(220.0, 36.0)));
                if done.clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Escape)) {
                    self.wfc_done = true;
                }
                ui.small("Enter / Esc, or A / B on a controller: done");
            });
        });
    }

    fn choices(&self)->&'static [&'static str] {
        if crate::couch_native::selecting() {&COUNT}
        else if crate::couch_native::active() || (crate::couch_native::enabled() && recomp::hle7::couch_parent_open()) {&COUCH_PAUSE}
        else {&PAUSE}
    }
    fn cancel_pause(&mut self) {
        if crate::couch_native::selecting() {crate::couch_native::request_exit();}
        self.pause=false;
    }
    pub fn new(window: &HostWindow, gpu: &Gpu, format: wgpu::TextureFormat, display: &Display) -> Self {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        #[cfg(feature = "sdl")]
        let _ = window;
        #[cfg(not(feature = "sdl"))]
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let controls = display
            .controls_path
            .as_ref()
            .and_then(|p| Controls::load_or_create(p).ok())
            .unwrap_or_default();
        let mut settings = display.settings.clone();
        settings.scale = display.scale;
        settings.smooth = display.smooth;
        settings.fullscreen = display.fullscreen;
        Self {
            widescreen_mod: display.widescreen_mod,
            running_mods: display.mods_on.clone(),
            save_summary: None,
            started_test_save: display.settings.test_save,
            started_accuracy: display.settings.accuracy,
            started_language: display.settings.language,
            started_rom_hack: display.settings.rom_hack.clone(),
            pad_events: Vec::new(),
            wfc_dns_text: settings.wfc_dns.map(|ip| ip.to_string()).unwrap_or_default(),
            wfc_popup: false,
            wfc_done: false,
            hint_until: hint_seen_marker().filter(|m| !m.exists()).map(|_| Instant::now() + std::time::Duration::from_secs(10)),
            touch_overlay: Vec::new(),
            touch_held: 0,
            ach: AchievementWatch::default(),
            cache: CacheTool::default(),
            open: false,
            pause: false,
            pause_choice: 0,
            pause_was: false,
            quit: false,
            pad_held: Vec::new(),
            saved_settings: settings.clone(),
            settings,
            saved_controls: controls.clone(),
            controls,
            controls_path: display.controls_path.clone(),
            ctx,
            #[cfg(not(feature = "sdl"))]
            state: Some(state),
            renderer: egui_wgpu::Renderer::new(&gpu.device, format, egui_wgpu::RendererOptions::default()),
            output: None,
            tab: 0,
            capture: None,
            wizard: false,
            armed: false,
            pads: Pads::new(),
            status: String::new(),
            fps_start: Instant::now(),
            frames: 0,
            fps: 0.0,
        }
    }
    #[cfg(not(feature = "sdl"))]
    pub fn event(&mut self, window: &Window, event: &WindowEvent) {
        // A captured Enter/Space must not also activate the currently focused UI button.
        if self.capture.is_some() && matches!(event, WindowEvent::KeyboardInput { .. }) {
            return;
        }
        let _ = self.state.as_mut().unwrap().on_window_event(window, event);
        if matches!(event, WindowEvent::Focused(false)) {
            self.cancel_capture();
        }
    }
    pub fn cancel_capture(&mut self) {
        self.capture = None;
        self.wizard = false;
    }
    #[cfg(not(feature = "sdl"))]
    pub fn key(&mut self, event: &KeyEvent) {
        // Android gamepads arrive as key events: bind them while waiting for a controller button, and in the pause
        // menu South confirms and East or Start resumes (as `pause_pad` does for controllers read through gilrs).
        if let Some(button) = crate::touch::pad_key(event.physical_key) {
            if let (Some((true, action)), Some(index)) = (self.capture, controls::pad_index(button)) {
                self.controls.pad[action] = vec![index];
                self.next(true, action);
            } else if self.pause && !self.open {
                match button {
                    "South" => self.choose(self.pause_choice),
                    "East" | "Start" => self.cancel_pause(),
                    _ => {}
                }
            }
            return;
        }
        self.key_press(event.physical_key, &event.logical_key);
    }
    /// A key pressed while a menu is open (not a controller's): Esc closes, the pause menu's arrows and Enter, and the
    /// key a Controls binding waits for.
    fn key_press(&mut self, physical_key: PhysicalKey, logical_key: &Key) {
        if crate::touch::is_escape(physical_key) {
            if self.capture.is_some() {
                self.cancel_capture();
            } else if self.open {
                self.open = false;
            } else {
                self.cancel_pause();
            }
            return;
        }
        if self.pause && !self.open {
            match physical_key {
                PhysicalKey::Code(KeyCode::ArrowUp) => self.pause_choice = (self.pause_choice + self.choices().len() - 1) % self.choices().len(),
                PhysicalKey::Code(KeyCode::ArrowDown | KeyCode::Tab) => self.pause_choice = (self.pause_choice + 1) % self.choices().len(),
                PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space) => self.choose(self.pause_choice),
                _ => {}
            }
            return;
        }
        if let Some((false, action)) = self.capture {
            if let PhysicalKey::Code(code) = physical_key {
                if code == KeyCode::F11 || (code == KeyCode::F9 && self.widescreen_mod) {
                    self.status = "F9, F10 and F11 are reserved (map overlay, menu, fullscreen).".into();
                    return;
                }
                if let Some(key) = crate::window::key_index(code, logical_key) {
                    self.controls.keys[action] = vec![key];
                    self.next(false, action);
                } else {
                    self.status = "That key is not supported; choose another key.".into();
                }
            }
        }
    }
    /// `sdl`: a keyboard key while a menu is open. Settings widgets get it as egui input (winit's window passes
    /// them through egui-winit); the rest is handled as on the PC.
    #[cfg(feature = "sdl")]
    pub(crate) fn sdl_key(&mut self, code: KeyCode, pressed: bool, repeat: bool) {
        let widget = self.open && self.capture.is_none() && code != KeyCode::Escape;
        let key = match code {
            KeyCode::ArrowUp => Some(egui::Key::ArrowUp),
            KeyCode::ArrowDown => Some(egui::Key::ArrowDown),
            KeyCode::ArrowLeft => Some(egui::Key::ArrowLeft),
            KeyCode::ArrowRight => Some(egui::Key::ArrowRight),
            KeyCode::Enter => Some(egui::Key::Enter),
            KeyCode::Space => Some(egui::Key::Space),
            KeyCode::Tab => Some(egui::Key::Tab),
            _ => None,
        };
        if widget {
            if let Some(key) = key {
                self.pad_events.push(egui::Event::Key { key, physical_key: None, pressed, repeat, modifiers: Default::default() });
            }
        } else if pressed && !repeat {
            self.key_press(PhysicalKey::Code(code), &Key::Unidentified(winit::keyboard::NativeKey::Unidentified));
        }
    }
    /// The pause menu over the dimmed game.
    /// The on-screen DS buttons, translucent, brighter while held.
    fn draw_touch_controls(&self, ctx: &egui::Context) {
        use crate::touch::Shape;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("touch controls")));
        let ppp = ctx.pixels_per_point();
        let alpha = (self.settings.touch_opacity.clamp(10, 100) as f32 * 2.55) as u8;
        let fill = |held: bool| if held { egui::Color32::from_white_alpha(alpha) } else { egui::Color32::from_black_alpha(alpha) };
        let ink = egui::Color32::from_white_alpha(alpha.saturating_add(60));
        let stroke = egui::Stroke::new(2.0, ink);
        for c in &self.touch_overlay {
            match (c.shape, c.action) {
                (Shape::Circle { x, y, r }, None) => {
                    // The D-pad: a round base with a cross, each arm lit while held.
                    let centre = egui::pos2(x / ppp, y / ppp);
                    let r = r / ppp;
                    painter.circle(centre, r, egui::Color32::from_black_alpha(alpha / 2), stroke);
                    let arm = r * 0.36;
                    for (action, dx, dy) in [(4usize, 1.0, 0.0), (5, -1.0, 0.0), (6, 0.0, -1.0), (7, 0.0, 1.0)] {
                        let held = self.touch_held & (1 << action) != 0;
                        let mid = centre + egui::vec2(dx * r * 0.55, dy * r * 0.55);
                        let rect = egui::Rect::from_center_size(mid, egui::vec2(if dx != 0.0 { r * 0.75 } else { arm }, if dy != 0.0 { r * 0.75 } else { arm }));
                        painter.rect(rect, 4.0, fill(held), stroke, egui::StrokeKind::Inside);
                    }
                }
                (Shape::Circle { x, y, r }, Some(a)) => {
                    let centre = egui::pos2(x / ppp, y / ppp);
                    painter.circle(centre, r / ppp, fill(self.touch_held & (1 << a) != 0), stroke);
                    painter.text(centre, egui::Align2::CENTER_CENTER, c.label, egui::FontId::proportional(r / ppp * 0.8), ink);
                }
                (Shape::Pill { x, y, w, h }, a) => {
                    let rect = egui::Rect::from_min_size(egui::pos2(x / ppp, y / ppp), egui::vec2(w / ppp, h / ppp));
                    let held = a.is_some_and(|a| self.touch_held & (1 << a) != 0);
                    painter.rect(rect, h / ppp / 2.0, fill(held), stroke, egui::StrokeKind::Inside);
                    painter.text(rect.center(), egui::Align2::CENTER_CENTER, c.label, egui::FontId::proportional(h / ppp * 0.5), ink);
                }
            }
        }
    }

    fn pause_window(&mut self, ctx: &egui::Context) {
        // Dim the game, then a small centred menu.
        let screen = ctx.content_rect();
        ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("pause dim")))
            .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
        egui::Window::new(if crate::couch_native::selecting(){"Couch: how many players?"}else{"MKDSrust • Paused"}).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .resizable(false).collapsible(false).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                for (i, label) in self.choices().iter().enumerate() {
                    let button = egui::Button::new(egui::RichText::new(*label).size(18.0)).min_size(egui::vec2(220.0, 36.0)).selected(i == self.pause_choice);
                    let r = ui.add(button);
                    if r.hovered() { self.pause_choice = i; }
                    if r.clicked() { self.choose(i); }
                }
                ui.add_space(4.0);
                ui.small("Esc / B: resume   Arrows + Enter / A: choose");
                // MKDS_COUCH_V12_ZOOM: direct adjustment from the couch, no mouse needed.
                if !crate::couch_native::selecting() && crate::gpu::three_d::camera_zoom::enabled() {
                    ui.separator();
                    let multi=crate::couch_native::active();
                    let mut percent=crate::gpu::three_d::camera_zoom::current(multi);
                    ui.label(if multi {"Camera zoom (split screen)"} else {"Camera zoom"});
                    // MKDS_COUCH_V141_ZOOM
                    let minimum=crate::gpu::three_d::camera_zoom::minimum(multi);
                    if ui.add(egui::Slider::new(&mut percent,minimum..=100).suffix(" %")).changed() {
                        self.set_camera_zoom(multi,percent);
                    }
                    ui.small("D-pad left/right: zoom -/+ (5%) | 100%: original");
                    if !self.status.is_empty() {ui.small(&self.status);}
                }
            });
        });
    }
    /// A pause menu entry: 0 Resume, 1 Settings (the F10 menu), 2 Quit.
    fn choose(&mut self, choice: usize) {
        if crate::couch_native::selecting() {
            if choice<3 {crate::couch_native::choose_players(choice+2);}else{crate::couch_native::request_exit();}
            self.pause=false;return;
        }
        if self.choices().len()==4 && choice==2 {
            crate::couch_native::request_exit();self.pause=false;self.open=false;return;
        }
        match choice {
            0 => self.pause = false,
            1 => { self.open = true; self.cancel_capture(); }
            _ => self.quit = true,
        }
    }
    /// Controller in the pause menu: up/down choose, A (South) confirms, B (East) or Start resumes.
    // MKDS_COUCH_V11: every participating controller may navigate/resume a common pause.
    // The player-count picker remains under J1 control.
    fn pause_pressed(&self)->Vec<usize> {
        let d=self.settings.deadzone as f32 / 100.0;
        let mut pressed=self.pads.pressed(d);
        if crate::couch_native::active() && !crate::couch_native::selecting() {
            for slot in 1..crate::couch_native::players().min(4) {
                pressed.extend(Pads::for_player(slot).pressed(d));
            }
        }
        pressed.sort_unstable();pressed.dedup();pressed
    }
    fn set_camera_zoom(&mut self,multi:bool,percent:u32) {
        if let Err(e)=crate::gpu::three_d::camera_zoom::set(multi,percent) {
            self.status=format!("Camera setting not saved: {e}");
        }
    }
    fn pause_pad(&mut self) {
        let pressed = self.pause_pressed();
        let new: Vec<usize> = pressed.iter().copied().filter(|b| !self.pad_held.contains(b)).collect();
        self.pad_held = pressed;
        if !self.pause || self.open {
            return;
        }
        let is = |name: &str| new.iter().any(|&b| controls::PAD[b] == name);
        if !crate::couch_native::selecting() {
            let multi=crate::couch_native::active();
            let old=crate::gpu::three_d::camera_zoom::current(multi);
            if is("DPadLeft") || is("StickLeft") {
                self.set_camera_zoom(multi,old.saturating_sub(5));
            } else if is("DPadRight") || is("StickRight") {
                self.set_camera_zoom(multi,old.saturating_add(5));
            }
        }
        if is("DPadUp") || is("StickUp") { self.pause_choice = (self.pause_choice + self.choices().len() - 1) % self.choices().len(); }
        if is("DPadDown") || is("StickDown") { self.pause_choice = (self.pause_choice + 1) % self.choices().len(); }
        if is("South") { self.choose(self.pause_choice); } else if is("East") || is("Start") { self.cancel_pause(); }
    }
    /// The F10 window with a controller: up/down move between controls (egui's keyboard focus), A presses the one in
    /// focus, left/right change a slider or choice, LB/RB switch tabs, B closes the window. Not while a Controls
    /// binding waits for its button.
    fn menu_pad(&mut self) {
        let pressed = self.pause_pressed();
        let new: Vec<usize> = pressed.iter().copied().filter(|b| !self.pad_held.contains(b)).collect();
        self.pad_held = pressed;
        if !self.open || self.capture.is_some() {
            return;
        }
        let is = |name: &str| new.iter().any(|&b| controls::PAD[b] == name);
        let mut key = |key: egui::Key, shift: bool| {
            let modifiers = egui::Modifiers { shift, ..Default::default() };
            for pressed in [true, false] {
                self.pad_events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
            }
        };
        if is("DPadDown") || is("StickDown") { key(egui::Key::Tab, false); }
        if is("DPadUp") || is("StickUp") { key(egui::Key::Tab, true); }
        if is("DPadLeft") || is("StickLeft") { key(egui::Key::ArrowLeft, false); }
        if is("DPadRight") || is("StickRight") { key(egui::Key::ArrowRight, false); }
        if is("South") { key(egui::Key::Enter, false); }
        if is("East") { self.open = false; self.cancel_capture(); }
        if is("LB") { self.tab = (self.tab + TABS.len() - 1) % TABS.len(); self.cancel_capture(); }
        if is("RB") { self.tab = (self.tab + 1) % TABS.len(); self.cancel_capture(); }
    }
    fn next(&mut self, pad: bool, action: usize) {
        self.capture = if self.wizard && action < 11 {
            Some((pad, action + 1))
        } else {
            None
        };
        self.armed = false;
    }
    pub fn prepare(&mut self, window: &HostWindow, link: &HostLink, frame: bool) {
        let was = self.wfc_popup;
        self.wfc_popup = link.wfc_setup.load(Ordering::Acquire) == 1;
        if self.wfc_popup && !self.open && !self.pause {
            // A controller closes the popup too (A, B or Start): new presses only, not the one that opened it.
            self.pads.poll();
            let pressed = self.pause_pressed();
            let new: Vec<usize> = pressed.iter().copied().filter(|b| was && !self.pad_held.contains(b)).collect();
            self.pad_held = pressed;
            if new.iter().any(|&b| matches!(controls::PAD[b], "South" | "East" | "Start")) {
                self.wfc_done = true;
            }
        }
        self.frames += u32::from(frame);
        if self.fps_start.elapsed().as_secs_f32() >= 1.0 {
            self.fps = self.frames as f32 / self.fps_start.elapsed().as_secs_f32();
            self.frames = 0;
            self.fps_start = Instant::now();
        }
        if crate::couch_native::selecting() && !self.pause {
            self.pause=true;self.open=false;self.pause_choice=0;
            self.pads.poll();self.pad_held=self.pads.pressed(self.settings.deadzone as f32 / 100.0);
        }
        self.pause_choice=self.pause_choice.min(self.choices().len()-1);
        if link.pause_request.swap(false, Ordering::AcqRel) && !self.pause && !self.open {
            self.pause = true;
            self.pause_choice = 0;
            // Do not immediately resume on the same Start press which opened the pause.
            self.pads.poll();self.pad_held=self.pause_pressed();
        }
        if self.open || self.pause || self.pause_was {
            self.pads.poll();
            if self.open { self.menu_pad(); } else { self.pause_pad(); }
        }
        if self.open {
            if let Some((true, action)) = self.capture {
                let pressed = self.pads.pressed(self.settings.deadzone as f32 / 100.0);
                if pressed.is_empty() {
                    self.armed = true;
                } else if self.armed {
                    self.controls.pad[action] = vec![pressed[0]];
                    self.next(true, action);
                }
            }
        }
        self.watch_achievements();
        let ctx = self.ctx.clone();
        #[cfg(not(feature = "sdl"))]
        let mut input = self.state.as_mut().unwrap().take_egui_input(window);
        #[cfg(feature = "sdl")]
        let mut input = window.egui_input();
        input.events.append(&mut self.pad_events);
        let output = ctx.run_pass(input, |ctx| {
            if self.settings.fps {
                let anchors = [egui::Align2::LEFT_TOP, egui::Align2::RIGHT_TOP, egui::Align2::LEFT_BOTTOM, egui::Align2::RIGHT_BOTTOM];
                egui::Area::new(egui::Id::unique("fps")).anchor(anchors[self.settings.fps_position as usize], egui::Vec2::ZERO).interactable(false).show(ctx, |ui| {
                    egui::Frame::dark_canvas(ui.style()).show(ui, |ui| { ui.label(format!("{:.1} FPS", self.fps)); });
                });
            }
            if !self.pause && !self.open && !self.touch_overlay.is_empty() {
                self.draw_touch_controls(ctx);
            }
            self.draw_achievement_notice(ctx);
            if self.pause && !self.open {
                self.pause_window(ctx);
            } else if self.wfc_popup && !self.open {
                self.wfc_window(ctx);
            }
            if self.open && self.hint_until.take().is_some() {
                if let Some(marker) = hint_seen_marker() {
                    let _ = std::fs::write(marker, "The F10 menu was opened: no start hint.\n");
                }
            }
            if let Some(until) = self.hint_until.filter(|u| Instant::now() < *u && !self.pause) {
                egui::Area::new(egui::Id::new("f10 hint")).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 12.0)).interactable(false).show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(egui::RichText::new("Press F10 for settings, saves and mods").size(17.0).strong());
                        ui.label("Or the pause menu: Esc, or press the right stick in on a controller.");
                    });
                });
                ctx.request_repaint_after(until.saturating_duration_since(Instant::now()));
            }
            if self.open {
                // Fits small screens (a phone in landscape is about 360 points tall): never larger than the screen.
                let room = ctx.content_rect().size() - egui::vec2(16.0, 16.0);
                egui::Window::new("MKDSrust • Settings")
                    .default_width(610.0_f32.min(room.x)).default_height(490.0_f32.min(room.y))
                    .max_size(room).constrain(true).resizable(true).collapsible(false).show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (i, name) in TABS.iter().enumerate() {
                            if ui.selectable_label(self.tab == i, *name).clicked() { self.tab = i; self.cancel_capture(); }
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().max_height((room.y - 210.0).clamp(80.0, 540.0)).show(ui, |ui| self.page(ui, link));
                    ui.separator();
                    ui.label("Changes apply immediately and save automatically. The game keeps running.");
                    ui.label(egui::RichText::new("Controller: up/down to move, A to choose, left/right to change, LB/RB for tabs, B to close.").small());
                    if !self.status.is_empty() { ui.colored_label(egui::Color32::YELLOW, &self.status); }
                    if ui.button("Return to game (F10)").clicked() { self.open = false; self.cancel_capture(); }
                });
            }
        });
        // A surface can be unavailable for a frame. Preserve font/texture deltas until painted.
        if let Some(pending) = &mut self.output {
            pending.append(output);
        } else {
            self.output = Some(output);
        }
        if self.settings != self.saved_settings {
            match settings::default_path()
                .ok_or("No settings folder available".to_string())
                .and_then(|p| self.settings.save(&p))
            {
                Ok(()) => {
                    self.saved_settings = self.settings.clone();
                    self.status = "Settings saved.".into();
                }
                Err(e) => self.status = e,
            }
        }
        if self.controls != self.saved_controls {
            match self
                .controls_path
                .as_ref()
                .ok_or("No controls folder available".to_string())
                .and_then(|p| self.controls.save(p))
            {
                Ok(()) => {
                    self.saved_controls = self.controls.clone();
                    self.status = "Controls saved.".into();
                }
                Err(e) => self.status = e,
            }
        }
        *link.preferences.lock().unwrap() = Some((self.settings.clone(), self.controls.clone()));
        if self.quit {
            link.close();
        }
        if self.pause_was && !self.pause {
            // Whatever closed the menu must not reach the game, and must not reopen it.
            link.input_guard.store(true, Ordering::Release);
            link.quit_held.store(true, Ordering::Release);
        }
        self.pause_was = self.pause;
        link.paused.store(self.pause, Ordering::Release);
        if std::mem::take(&mut self.wfc_done) {
            link.wfc_setup.store(2, Ordering::Release);
        }
        link.menu_open.store(self.open || self.pause || self.wfc_popup, Ordering::Release);
    }
    fn page(&mut self, ui: &mut egui::Ui, link: &HostLink) {
        if self.tab == 6 {
            self.mods_page(ui);
            return;
        }
        if self.tab == ACHIEVEMENTS_TAB {
            self.achievements_page(ui);
            return;
        }
        match self.tab {
            0 => {
                ui.heading("Graphics");
                egui::ComboBox::from_label("Internal resolution")
                    .selected_text(
                        self.settings
                            .scale
                            .map_or("Auto".into(), |n| format!("{n}x")),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.settings.scale, None, "Auto");
                        for n in 1..=8 {
                            ui.selectable_value(&mut self.settings.scale, Some(n), format!("{n}x"));
                        }
                    });
                ui.checkbox(
                    &mut self.settings.smooth,
                    "Linear filtering (off = nearest)",
                );
                ui.checkbox(&mut self.settings.vsync, "Vsync");
                ui.checkbox(&mut self.settings.display_sync, "Match the display's refresh rate (smoother motion)")
                    .on_hover_text("On a 60, 120 or 240 Hz display the game runs up to 1% faster so every frame stays up equally long.");
                // Android: the game always fills the screen, so there is no window to size.
                if !cfg!(target_os = "android") {
                    ui.checkbox(&mut self.settings.fullscreen, "Fullscreen / borderless");
                    ui.horizontal(|ui| {
                        ui.label("Window size");
                        for n in 1..=4 {
                            ui.selectable_value(&mut self.settings.window_size, n, format!("{n}x"));
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Screen layout");
                    ui.selectable_value(&mut self.settings.layout, Layout::Stacked, "Stacked");
                    ui.selectable_value(
                        &mut self.settings.layout,
                        Layout::SideBySide,
                        "Side by side",
                    );
                    if self.widescreen_mod {
                        ui.selectable_value(&mut self.settings.layout, Layout::Combined, "Combined (mod)");
                    }
                });
                if self.settings.layout == Layout::Combined {
                    if !self.widescreen_mod {
                        ui.small("Combined needs the Widescreen mod; showing Stacked.");
                    } else if self.settings.renderer != settings::Renderer::Gpu {
                        ui.small("Combined needs the GPU renderer; showing Stacked.");
                    } else {
                        ui.small("One widescreen picture from both screens: menus side by side, races full width with the map (F9: Picture or Track). Single screen, swap and gap do not apply.");
                    }
                }
                if self.widescreen_mod {
                    ui.horizontal(|ui| {
                        ui.label("Widescreen (mod)");
                        for w in settings::Widescreen::ALL {
                            ui.selectable_value(&mut self.settings.widescreen, w, w.name());
                        }
                    });
                    if self.settings.widescreen != settings::Widescreen::Off
                        && self.settings.renderer != settings::Renderer::Gpu
                    {
                        ui.small("Widescreen needs the GPU renderer.");
                    }
                    ui.checkbox(&mut self.settings.hud_to_edges, "Race HUD against the screen edges");
                    ui.checkbox(&mut self.settings.map_overlay, "Map in the corner of the 3D screen (F9)");
                    if self.settings.map_overlay {
                        ui.horizontal(|ui| {
                            ui.label("Show");
                            ui.selectable_value(&mut self.settings.map_overlay_track, false, "Whole touch screen");
                            ui.selectable_value(&mut self.settings.map_overlay_track, true, "Track and heads only");
                        });
                        if self.settings.map_overlay_track {
                            ui.small("The touch screen stays on the game's whole-course map while this style shows.");
                        }
                        ui.add(egui::Slider::new(&mut self.settings.map_overlay_size, 25..=75).text("Map size %"));
                        ui.add(egui::Slider::new(&mut self.settings.map_overlay_opacity, 30..=100).text("Map opacity %"));
                    }
                }
                ui.checkbox(&mut self.settings.single_screen, "Single screen");
                ui.checkbox(
                    &mut self.settings.swap_screens,
                    "Swap screens (single: show touch screen)",
                );
                ui.add(egui::Slider::new(&mut self.settings.gap, 0..=192).text("Screen gap"));
            }
            1 => {
                ui.heading("Performance");
                ui.checkbox(&mut self.settings.fps, "Show FPS counter");
                egui::ComboBox::from_label("FPS position")
                    .selected_text(
                        ["Top left", "Top right", "Bottom left", "Bottom right"]
                            [self.settings.fps_position as usize],
                    )
                    .show_ui(ui, |ui| {
                        for (n, label) in ["Top left", "Top right", "Bottom left", "Bottom right"]
                            .iter()
                            .enumerate()
                        {
                            ui.selectable_value(&mut self.settings.fps_position, n as u32, *label);
                        }
                    });
                ui.checkbox(&mut self.settings.frame_limiter, "Limit game speed");
                ui.add(egui::Slider::new(&mut self.settings.speed, 25..=400).text("Speed (%)"));
            }
            2 | 3 => {
                let pad = self.tab == 3;
                ui.heading(if pad {
                    "Controller"
                } else {
                    "Keyboard & touch"
                });
                if pad {
                    let names = self.pads.names();
                    if names.is_empty() {
                        ui.label("No controller connected. Connect one to begin mapping.");
                    }
                    for name in names {
                        ui.label(name);
                    }
                    ui.add(
                        egui::Slider::new(&mut self.settings.deadzone, 5..=95)
                            .text("Analog deadzone (%)"),
                    );
                    ui.label("Rumble: off");
                    self.players_box(ui);
                } else {
                    if !cfg!(target_os = "android") {
                        ui.checkbox(&mut self.settings.touch_mouse, "Left mouse button controls touch screen");
                    }
                    egui::ComboBox::from_label("On-screen buttons (touch screens)")
                        .selected_text(self.settings.touch_controls.name())
                        .show_ui(ui, |ui| {
                            for t in settings::TouchControls::ALL {
                                ui.selectable_value(&mut self.settings.touch_controls, t, t.name());
                            }
                        });
                    ui.label(egui::RichText::new("Auto: always on Android; elsewhere after the first touch. Touching the bottom DS screen is always the stylus.").small());
                    ui.add(egui::Slider::new(&mut self.settings.touch_size, 50..=200).text("Button size %"));
                    ui.add(egui::Slider::new(&mut self.settings.touch_opacity, 10..=100).text("Button opacity %"));
                    if cfg!(target_os = "android") {
                        egui::ComboBox::from_label("Screen orientation")
                            .selected_text(self.settings.orientation.name())
                            .show_ui(ui, |ui| {
                                for o in settings::Orientation::ALL {
                                    ui.selectable_value(&mut self.settings.orientation, o, o.name());
                                }
                            });
                        ui.label(egui::RichText::new("Auto turns with the device. Portrait puts the buttons under the screens; Landscape puts them beside.").small());
                    }
                }
                if let Some((_, a)) = self.capture {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        format!(
                            "{} for {}. Escape cancels.",
                            if pad {
                                "Release all buttons, then press a button / stick direction"
                            } else {
                                "Press a key"
                            },
                            controls::ACTIONS[a]
                        ),
                    );
                    if ui.button("Cancel capture").clicked() {
                        self.cancel_capture();
                    }
                }
                if ui.button("Map all DS buttons…").clicked() {
                    self.capture = Some((pad, 0));
                    self.wizard = true;
                    self.armed = false;
                }
                egui::Grid::new("bindings").striped(true).show(ui, |ui| {
                    for a in 0..controls::ACTIONS.len() {
                        ui.label(controls::ACTIONS[a]);
                        if ui
                            .button(if pad {
                                self.controls.describe_pad(a)
                            } else {
                                self.controls.describe(a)
                            })
                            .clicked()
                        {
                            self.capture = Some((pad, a));
                            self.wizard = false;
                            self.armed = false;
                        }
                        if ui.small_button("Clear").clicked() {
                            if pad {
                                self.controls.pad[a].clear();
                            } else {
                                self.controls.keys[a].clear();
                            }
                        }
                        ui.end_row();
                    }
                });
                if ui.button("Reset to defaults").clicked() {
                    if pad {
                        self.controls.pad = Controls::default().pad;
                        self.settings.deadzone = 50;
                    } else {
                        self.controls.keys = Controls::default().keys;
                        self.settings.touch_mouse = true;
                    }
                    self.cancel_capture();
                }
            }
            4 => {
                ui.heading("Audio");
                ui.add(
                    egui::Slider::new(&mut self.settings.volume, 0..=100).text("Master volume (%)"),
                );
                ui.checkbox(&mut self.settings.mute, "Mute");
                ui.label("If started with --mute, restart without that option to enable audio.");
            }
            _ => {
                ui.heading("System");
                egui::ComboBox::from_label("Console language")
                    .selected_text(self.settings.language.native_name())
                    .show_ui(ui, |ui| {
                        for l in mkds_builder::settings::Language::ALL {
                            ui.selectable_value(&mut self.settings.language, l, l.native_name());
                        }
                    })
                    .response
                    .on_hover_text("The DS's own language setting. The European version of the game shows its text in English, French, German, Spanish or Italian by it; the USA version is English only.");
                if self.settings.language != self.started_language {
                    ui.colored_label(egui::Color32::YELLOW, "Applies the next time you start the game.");
                }
                ui.separator();
                ui.checkbox(&mut self.settings.verbose, "Verbose performance logging");
                ui.checkbox(&mut self.settings.accuracy, "Exact DS hardware timing (slower; built-in mods off)")
                    .on_hover_text("For comparing with a DS when something looks wrong. Applies the next time you start the game.");
                if self.settings.accuracy != self.started_accuracy {
                    ui.colored_label(egui::Color32::YELLOW, "Applies the next time you start the game.");
                }
                ui.separator();
                if !cfg!(target_os = "android") {
                    if self.rom_hacks_section(ui) {
                        crate::ask_restart();
                        link.close();
                    }
                    ui.separator();
                }
                self.saves_section(ui);
                ui.separator();
                self.cache_section(ui);
                ui.separator();
                if ui.button("Quit game").clicked() {
                    link.close();
                }
            }
        }
    }
    /// Nothing of the overlay shows this frame: [`Menu::paint`] would draw nothing.
    pub fn paints_nothing(&self) -> bool {
        self.output.as_ref().is_none_or(|output| output.shapes.is_empty())
    }

    pub fn paint(
        &mut self,
        gpu: &Gpu,
        window: &HostWindow,
        view: &wgpu::TextureView,
        encoder: &mut wgpu::CommandEncoder,
        target_size: [u32;2],
    ) {
        let Some(output) = self.output.take() else {
            return;
        };
        #[cfg(not(feature = "sdl"))]
        self.state
            .as_mut()
            .unwrap()
            .handle_platform_output(window, output.platform_output);
        #[cfg(feature = "sdl")]
        let _ = window;
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
            }
        }
        let jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: target_size,
            pixels_per_point: output.pixels_per_point,
        };
        let buffers =
            self.renderer
                .update_buffers(&gpu.device, &gpu.queue, encoder, &jobs, &screen);
        // This UI has no custom paint callbacks, so it never returns auxiliary command buffers.
        debug_assert!(buffers.is_empty());
        // Nothing to draw (the overlay is closed and shows no notice): no pass.
        if !jobs.is_empty() {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("F10 overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer
                .render(&mut pass.forget_lifetime(), &jobs, &screen);
        }
        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Opt-in visual proof using the real overlay UI, egui tessellation and wgpu renderer, with no ROM.
    #[test]
    #[ignore = "writes menu screenshots; set MKDS_F10_SHOTS and run explicitly"]
    fn render_menu_tabs() {
        let gpu = Gpu::headless().unwrap();
        let dir = PathBuf::from(std::env::var_os("MKDS_F10_SHOTS").expect("MKDS_F10_SHOTS"));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        // the online mod on, so the Mods tab shows its server field
        let settings = Settings { mods: Some(vec!["online".into()]), ..Settings::default() };
        let controls = Controls::default();
        let mut menu = Menu {
            touch_overlay: Vec::new(),
            touch_held: 0,
            widescreen_mod: false,
            running_mods: Vec::new(),
            open: true,
            pause: false,
            pause_choice: 0,
            pause_was: false,
            quit: false,
            pad_held: Vec::new(),
            settings: settings.clone(),
            saved_settings: settings,
            controls: controls.clone(),
            saved_controls: controls,
            controls_path: None,
            ctx: ctx.clone(),
            #[cfg(not(feature = "sdl"))]
            state: None,
            renderer: egui_wgpu::Renderer::new(
                &gpu.device,
                wgpu::TextureFormat::Rgba8Unorm,
                egui_wgpu::RendererOptions::default(),
            ),
            output: None,
            tab: 0,
            capture: None,
            wizard: false,
            armed: false,
            pads: Pads::none(),
            status: String::new(),
            fps_start: Instant::now(),
            frames: 0,
            fps: 0.0,
            save_summary: None,
            started_test_save: false,
            started_accuracy: false,
            started_language: Default::default(),
            started_rom_hack: None,
            hint_until: None,
            wfc_dns_text: String::new(),
            wfc_popup: false,
            wfc_done: false,
            pad_events: Vec::new(),
            ach: AchievementWatch::default(),
            cache: CacheTool::default(),
        };
        let link = HostLink::for_tests();
        // With MKDS_ROM and MKDS_F10_SAVES (a saves folder), the System tab shows real save tools.
        if let (Some(rom), Some(folder)) = (std::env::var_os("MKDS_ROM"), std::env::var_os("MKDS_F10_SAVES")) {
            let bytes = std::fs::read(rom).unwrap();
            let sha1 = mkds_builder::rom::sha1(&bytes);
            let folder = PathBuf::from(folder);
            let active = mkds_builder::mkds_save::save_path(&folder, &sha1);
            let keys = mkds_builder::mkds_save::SaveKeys::from_rom(&bytes);
            let _ = crate::saves::INFO.set(crate::saves::SaveInfo { keys, sha1, folder, active, test: false });
        }
        {
            // The pause menu (Esc), over a plain background.
            menu.pause = true;
            menu.open = false;
            let mut output = None;
            for i in 0..30 {
                // Enough passes for the window's fade-in to finish.
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))), time: Some(i as f64 * 0.05), ..Default::default() };
                let current = ctx.run_pass(raw, |ctx| menu.pause_window(ctx));
                for (id, deltas) in &current.textures_delta.set {
                    for delta in deltas {
                        menu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                    }
                }
                if let Some(mut old) = output.replace(current) { old.textures_delta.clear(); }
            }
            shot(&gpu, &mut menu.renderer, &ctx, output.unwrap(), &dir.join("pause.png"));
            menu.pause = false;
            menu.open = true;
        }
        {
            // A controller in the F10 window: down (Tab) reaches the System tab's first checkbox, A (Enter) ticks it.
            menu.tab = 5;
            let before = menu.settings.verbose;
            for presses in [vec![], vec![egui::Key::Tab], vec![egui::Key::Enter], vec![]] {
                let events = presses.iter().flat_map(|&key| [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() })).collect();
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))), events, ..Default::default() };
                let mut out = ctx.run_ui(raw, |ui| { egui::CentralPanel::default().show(ui, |ui| menu.page(ui, &link)); });
                for (id, deltas) in &out.textures_delta.set {
                    for delta in deltas {
                        menu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                    }
                }
                out.textures_delta.clear();
            }
            assert_ne!(menu.settings.verbose, before, "down then A should tick the first System checkbox");
            menu.settings.verbose = before;
            // The on-screen touch controls, landscape (a 20:9 phone) and portrait, A and right held, over grey
            // boxes where the DS screens go.
            menu.open = false;
            for (name, w, h) in [("touch_landscape", 800u32, 360u32), ("touch_portrait", 330, 700)] {
                menu.touch_overlay = crate::touch::controls(w, h, 100);
                menu.touch_held = 1 << 0 | 1 << 4;
                let screens = crate::window::Layout::fit(w, h, false);
                let screens = if h > w { crate::window::Layout { top: crate::window::Rect { y: 0.0, ..screens.top }, bottom: crate::window::Rect { y: screens.top.h, ..screens.bottom }, ..screens } } else { screens };
                let mut output = None;
                for i in 0..2 {
                    let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))), time: Some(i as f64), ..Default::default() };
                    let current = ctx.run_pass(raw, |ctx| {
                        let p = ctx.layer_painter(egui::LayerId::background());
                        p.rect_filled(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32)), 0.0, egui::Color32::from_rgb(40, 60, 90));
                        for r in [screens.top, screens.bottom] {
                            p.rect_filled(egui::Rect::from_min_size(egui::pos2(r.x as f32, r.y as f32), egui::vec2(r.w as f32, r.h as f32)), 0.0, egui::Color32::from_rgb(120, 150, 110));
                        }
                        menu.draw_touch_controls(ctx);
                    });
                    for (id, deltas) in &current.textures_delta.set {
                        for delta in deltas {
                            menu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                        }
                    }
                    if let Some(mut old) = output.replace(current) { old.textures_delta.clear(); }
                }
                shot(&gpu, &mut menu.renderer, &ctx, output.unwrap(), &dir.join(format!("{name}.png")));
            }
            menu.touch_overlay.clear();
            menu.open = true;
        }
        // Achievements from the saves folder's record and save (the watcher the game runs every two seconds).
        menu.watch_achievements();
        {
            // The corner notice for a new achievement, over a plain background.
            menu.open = false;
            menu.ach.toasts.push_back(("Achievement: Gold!".into(), "Win a gold trophy.".into()));
            let mut output = None;
            for i in 0..2 {
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))), time: Some(i as f64), ..Default::default() };
                let current = ctx.run_pass(raw, |ctx| {
                    ctx.layer_painter(egui::LayerId::background()).rect_filled(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0)), 0.0, egui::Color32::from_rgb(40, 60, 90));
                    menu.draw_achievement_notice(ctx);
                });
                for (id, deltas) in &current.textures_delta.set {
                    for delta in deltas {
                        menu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                    }
                }
                if let Some(mut old) = output.replace(current) { old.textures_delta.clear(); }
            }
            shot(&gpu, &mut menu.renderer, &ctx, output.unwrap(), &dir.join("achievement_notice.png"));
            menu.ach.toasts.clear();
            menu.open = true;
        }
        for (tab, name) in [
            "graphics",
            "performance",
            "controls",
            "controller",
            "audio",
            "system",
            "mods",
            "achievements",
        ]
        .into_iter()
        .enumerate()
        .chain([(5, "system_clear")])
        {
            if name == "system_clear" {
                // the warning shown before the build cache is cleared
                menu.cache = CacheTool { size: Some(5_500_000_000), confirm: true, ..CacheTool::default() };
            }
            menu.tab = tab;
            let mut output = None;
            for _ in 0..2 {
                let current = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0,700.0))), ..Default::default() }, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.heading("MKDSrust • F10 settings");
                        ui.horizontal_wrapped(|ui| { for (i,label) in TABS.iter().enumerate() { let _ = ui.selectable_label(tab==i,*label); } });
                        ui.separator(); menu.page(ui, &link);
                        ui.separator(); ui.label("Changes apply immediately and save automatically. F10 returns to game.");
                    });
                });
                // First layout can be discarded, but texture updates must always be uploaded.
                for (id, deltas) in &current.textures_delta.set {
                    for delta in deltas {
                        menu.renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                    }
                }
                if let Some(mut old) = output.replace(current) { old.textures_delta.clear(); }
            }
            let mut output: egui::FullOutput = output.unwrap();
            output.textures_delta.clear();
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ROM-free F10 screenshot"),
                size: wgpu::Extent3d {
                    width: 800,
                    height: 700,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [800, 700],
                pixels_per_point: output.pixels_per_point,
            };
            assert!(
                menu.renderer
                    .update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen)
                    .is_empty()
            );
            {
                let view = texture.create_view(&Default::default());
                let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                menu.renderer
                    .render(&mut pass.forget_lifetime(), &jobs, &screen);
            }
            gpu.queue.submit([encoder.finish()]);
            let pixels = gpu.read_rgba(&texture);
            assert!(
                pixels.windows(2).any(|w| w[0] != w[1]),
                "menu must contain rendered content"
            );
            let bytes: Vec<u8> = pixels.into_iter().flat_map(u32::to_be_bytes).collect();
            let file = std::fs::File::create(dir.join(format!("f10_{name}.png"))).unwrap();
            let mut png = png::Encoder::new(file, 800, 700);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .unwrap()
                .write_image_data(&bytes)
                .unwrap();
        }
    }

    /// Renders one egui output at 800x700 into a PNG (tests only).
    fn shot(gpu: &Gpu, renderer: &mut egui_wgpu::Renderer, ctx: &egui::Context, mut output: egui::FullOutput, path: &std::path::Path) {
        // The deltas were applied by the caller; egui panics when unapplied-looking deltas are dropped.
        output.textures_delta.clear();
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ROM-free overlay screenshot"),
            size: wgpu::Extent3d { width: 800, height: 700, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [800, 700], pixels_per_point: output.pixels_per_point };
        assert!(renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen).is_empty());
        {
            let view = texture.create_view(&Default::default());
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view, resolve_target: None, depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.2, g: 0.35, b: 0.6, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
        }
        gpu.queue.submit([encoder.finish()]);
        let bytes: Vec<u8> = gpu.read_rgba(&texture).into_iter().flat_map(u32::to_be_bytes).collect();
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), 800, 700);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}
