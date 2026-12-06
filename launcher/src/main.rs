#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod browse_ui;
mod instance;
mod mods_ui;
mod catalog_ui;
mod portable;
mod protocol;
mod saves_ui;
mod profiles_ui;
mod site;
#[cfg_attr(windows, allow(dead_code))]
mod steam;
use eframe::egui::{self, Color32, RichText};
use mkds_builder::{
    build,
    controls::{self, Controls},
    rom::{self, RomInfo},
    settings::{Layout, Renderer, Settings},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, SystemTime},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    rom: PathBuf,
    output: PathBuf,
    accuracy: bool,
    fingerprint: String,
    system_toolchain: bool,
    setup_done: bool,
    last_build: String,
    verbose: bool,
    /// Mods to compile into the next build (ids from the mod repository).
    mods: Vec<String>,
    /// Copy the readable generated Rust into the game folder (`source/`, about 210 MB). Off by default: players
    /// don't need it, and it is the largest part of a build.
    readable_source: bool,
    /// Build only the readable source and the extracted assets (no compiler, no toolchain download); otherwise the
    /// playable PC game.
    source_only: bool,
    /// Play with the "everything unlocked" test save (`saves/<sha1>.unlocked.sav`) instead of the real one.
    test_save: bool,
    /// The active profile (`""`: Default). The game reads this too (`mkds_builder::paths::active_profile`).
    profile: String,
}
fn build_date(stored: &str) -> String {
    // Old launcher versions stored Debug(SystemTime). Preserve a readable migration.
    let seconds = stored.parse::<i64>().ok().or_else(|| stored.split("tv_sec: ").nth(1).and_then(|s| s.split(',').next()).and_then(|s| s.parse().ok()));
    seconds.and_then(mkds_builder::modpkg::format_timestamp).unwrap_or_else(|| "Unknown (rebuild to update)".into())
}
enum Event {
    ModInstalled(Result<String, String>),
    ModCreated(Result<PathBuf, String>),
    ModPacked(Result<String, String>),
    ModTest(Result<(String, String), String>),
    Inspected(Result<RomInfo, String>, String),
    Log(String),
    Built(Result<PathBuf, String>, String),
    Played(Result<i32, String>),
    Installed(Result<(), String>),
}
struct Launcher {
    branding: egui::TextureHandle,
    prefs: Preferences,
    dir: PathBuf,
    settings: Settings,
    controls: Controls,
    page: usize,
    /// A game started from Play is running (the launcher may close meanwhile).
    playing: bool,
    /// Asking whether to quit while a build or install runs.
    confirm_quit: bool,
    catalog: catalog_ui::Catalog,
    info: Option<RomInfo>,
    title: String,
    message: String,
    rx: Option<Receiver<Event>>,
    busy: bool,
    log: String,
    capture: Option<usize>,
    source_stamp: String,
    smoke_frame: Option<u8>,
    wizard: usize,
    mods: mods_ui::ModsState,
    /// `mkdsrust://` links (or "" = come to the front) handed over by a second launcher.
    inbox: Option<Receiver<String>>,
    saves: saves_ui::SavesState,
    profiles: profiles_ui::ProfilesState,
}
fn fingerprint() -> String {
    use sha2::{Digest, Sha256};
    mkds_builder::rom::hex(&Sha256::digest(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/source.tar.gz"
    ))))
}
const TEAL: Color32 = Color32::from_rgb(86, 210, 193);
fn card() -> egui::Frame {
    egui::Frame::none()
        .fill(Color32::from_rgb(39, 48, 57))
        .rounding(16.)
        .inner_margin(22.)
        .stroke(egui::Stroke::new(1., Color32::from_rgb(57, 69, 79)))
        .shadow(egui::epaint::Shadow {
            offset: egui::vec2(0., 4.),
            blur: 12.,
            spread: 0.,
            color: Color32::from_black_alpha(35),
        })
}
fn glyph(ui: &mut egui::Ui, kind: usize, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(20., 22.), egui::Sense::hover());
    let p = ui.painter();
    let c = r.center();
    let stroke = egui::Stroke::new(1.7, color);
    if kind == 0 {
        p.add(egui::Shape::convex_polygon(
            vec![
                c + egui::vec2(-5., -7.),
                c + egui::vec2(7., 0.),
                c + egui::vec2(-5., 7.),
            ],
            color,
            egui::Stroke::NONE,
        ));
    } else {
        match kind {
            1 => {
                p.circle_stroke(c, 7., stroke);
                p.circle_stroke(c, 2.5, stroke);
                for d in [egui::vec2(0., 9.), egui::vec2(9., 0.)] {
                    p.line_segment([c - d, c + d], stroke);
                }
            }
            2 => {
                p.rect_stroke(r.shrink(2.), 5., stroke);
                p.line_segment([c + egui::vec2(-6., 0.), c], stroke);
                p.line_segment([c + egui::vec2(-3., -3.), c + egui::vec2(-3., 3.)], stroke);
                p.circle_filled(c + egui::vec2(5., 0.), 2., color);
            }
            3 => {
                p.rect_stroke(r.shrink(3.), 2., stroke);
                p.line_segment([c + egui::vec2(-5., 0.), c + egui::vec2(5., 0.)], stroke);
                p.line_segment([c + egui::vec2(0., -5.), c + egui::vec2(0., 5.)], stroke);
            }
            4 => {
                p.line_segment([c + egui::vec2(-6., -6.), c], stroke);
                p.line_segment([c, c + egui::vec2(-6., 6.)], stroke);
                p.line_segment([c + egui::vec2(2., 6.), c + egui::vec2(7., 6.)], stroke);
            }
            5 => {
                p.circle_stroke(c, 8., stroke);
                p.circle_filled(c + egui::vec2(0., -4.), 1., color);
                p.line_segment([c, c + egui::vec2(0., 5.)], stroke);
            }
            _ => {
                p.circle_stroke(c, 8., stroke);
                p.line_segment([c + egui::vec2(-4., 0.), c + egui::vec2(-1., 4.)], stroke);
                p.line_segment([c + egui::vec2(-1., 4.), c + egui::vec2(5., -4.)], stroke);
            }
        }
    }
}
impl Launcher {
    fn new(cc: &eframe::CreationContext<'_>, instance: Option<instance::Primary>) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(12., 12.);
        style.spacing.button_padding = egui::vec2(18., 10.);
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(12.));
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(16.));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(16.));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, egui::FontId::proportional(28.));
        style.visuals.panel_fill = Color32::from_rgb(25, 32, 39);
        style.visuals.override_text_color = Some(Color32::from_rgb(226, 230, 233));
        style.visuals.window_fill = Color32::from_rgb(25, 32, 39);
        style.visuals.selection.bg_fill = Color32::from_rgb(206, 66, 43);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(240, 114, 65);
        style.visuals.widgets.inactive.rounding = egui::Rounding::same(9.);
        cc.egui_ctx.set_style(style);
        let dir = data_dir();
        let mut errors = Vec::new();
        let prefs = match std::fs::read(dir.join("launcher.json")) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                errors.push(format!("Launcher preferences: {e}"));
                Preferences::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Preferences::default(),
            Err(e) => {
                errors.push(e.to_string());
                Preferences::default()
            }
        };
        let pdir = mkds_builder::paths::profile_dir(&dir, &mkds_builder::paths::active_profile(&dir));
        let settings = Settings::load_or_create(&pdir.join("settings.txt")).unwrap_or_else(|e| {
            errors.push(e);
            Settings::default()
        });
        let controls = Controls::load_or_create(&pdir.join("controls.txt")).unwrap_or_else(|e| {
            errors.push(e);
            Controls::default()
        });
        let log = std::fs::read_to_string(dir.join("launcher-build.log")).unwrap_or_default();
        let load_texture = |name, bytes: &[u8]| {
            let image =
                eframe::icon_data::from_png_bytes(bytes).expect("valid embedded branding PNG");
            cc.egui_ctx.load_texture(
                name,
                egui::ColorImage::from_rgba_unmultiplied(
                    [image.width as usize, image.height as usize],
                    &image.rgba,
                ),
                egui::TextureOptions::LINEAR,
            )
        };
        let mut app = Self {
            branding: load_texture(
                "MKDSrust wordmark",
                include_bytes!("../../assets/branding/logo_dark.png"),
            ),
            prefs,
            dir,
            settings,
            controls,
            page: 0,
            catalog: Default::default(),
            playing: false,
            confirm_quit: false,
            info: None,
            title: String::new(),
            message: errors.join("\n"),
            rx: None,
            busy: false,
            log,
            capture: None,
            source_stamp: fingerprint(),
            smoke_frame: std::env::args().any(|a| a == "--smoke-test").then_some(0),
            wizard: 0,
            mods: Default::default(),
            saves: Default::default(),
            profiles: Default::default(),
            inbox: instance.map(|i| {
                let ctx = cc.egui_ctx.clone();
                i.watch(move || ctx.request_repaint())
            }),
        };
        if let Some(bundle) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|p| p.join("manifest.json").is_file())
        {
            app.prefs.output = bundle;
        }
        // The ROM is only needed to build. If it was moved or deleted, the launcher's own copy (kept after the first
        // build) or a .nds beside the launcher stands in, so it is never asked for again.
        if let Some(rom) = find_rom(&app.dir, &app.prefs.rom) {
            app.inspect(rom);
        }
        // mkdsrust:// links from the site's "Install with MKDSrust" button (per user, repaired if the exe moved)
        if app.smoke_frame.is_none() {
            if let Ok(exe) = std::env::current_exe() {
                if let Err(e) = protocol::register(&exe) {
                    app.message = format!("Could not register mkdsrust:// links: {e}");
                }
            }
        }
        // installed once the ROM check above is done
        app.mods.pending_link = link_arg();
        if app.mods.pending_link.is_some() {
            app.page = 3;
        }
        if app.smoke_frame.is_some() {
            if std::env::var_os("MKDS_SMOKE_BROWSE_SAMPLE").is_some() {
                app.mods.browse.sample();
            } else {
                app.mods.browse.search();
            }
        }
        app
    }
    fn save(&mut self) {
        let result = (|| -> Result<(), String> {
            std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
            std::fs::write(
                self.dir.join("launcher.json"),
                serde_json::to_vec_pretty(&self.prefs).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        })();
        if let Err(e) = result {
            self.message = e;
        }
    }
    fn inspect(&mut self, path: PathBuf) {
        self.info = None;
        self.title.clear();
        self.busy = true;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let result = rom::inspect_rom(&path).map_err(|e| e.to_string());
            // Header title is displayed only in memory, never bundled or committed.
            let title = std::fs::File::open(&path)
                .and_then(|mut f| {
                    use std::io::Read;
                    let mut b = [0; 12];
                    f.read_exact(&mut b)?;
                    Ok(String::from_utf8_lossy(&b)
                        .trim_end_matches('\0')
                        .to_owned())
                })
                .unwrap_or_default();
            let _ = tx.send(Event::Inspected(result, title));
        });
    }
    fn poll(&mut self) {
        let events: Vec<_> = self
            .rx
            .as_ref()
            .map(|r| r.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            if self.mod_event(&event) {
                continue;
            }
            match event {
                Event::Installed(result) => {
                    self.busy = false;
                    match result {
                        Ok(()) => {
                            self.wizard = 3;
                            self.message = "Toolchain ready. Continue to build your game.".into();
                        }
                        Err(e) => self.message = e,
                    }
                }
                Event::Log(line) => {
                    self.message = line.chars().take(180).collect();
                    self.log.push_str(&line);
                    self.log.push('\n');
                }
                Event::Inspected(result, title) => {
                    self.busy = false;
                    match result {
                        Ok(info) => {
                            self.prefs.rom = PathBuf::from(&info.path);
                            if self.prefs.output.as_os_str().is_empty() {
                                self.prefs.output = build::default_output(&info);
                            }
                            self.title = title;
                            self.info = Some(info);
                            self.save();
                        }
                        // A remembered ROM that was moved or deleted: say so in words (Home shows it too).
                        Err(_) if !self.prefs.rom.is_file() => {
                            self.message = "Your ROM was moved or deleted: choose it again on Home.".into()
                        }
                        Err(e) => self.message = e,
                    }
                }
                Event::Built(result, stamp) => {
                    self.busy = false;
                    match result {
                        Ok(p) => {
                            if let Some(info) = self.info.as_ref().filter(|i| i.reference_match) {
                                if let Err(e) = keep_rom(&self.dir, Path::new(&info.path)) {
                                    self.log.push_str(&format!("Could not keep a copy of your ROM: {e}\n"));
                                }
                            }
                            let source_only = build::is_source_only(&p);
                            self.prefs.output = p;
                            self.prefs.fingerprint = stamp;
                            self.prefs.last_build = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs().to_string();
                            self.wizard = 4;
                            self.message = if source_only {
                                "Source and assets ready: open them from Source code on Home."
                            } else {
                                "Build complete. Ready to play."
                            }
                            .into();
                            self.save();
                        }
                        Err(e) => {
                            self.log.push_str(&format!("\nBuild failed: {e}\n"));
                            self.message = e;
                        }
                    }
                    if let Err(e) = std::fs::write(self.dir.join("launcher-build.log"), &self.log) {
                        self.message = format!("Could not save build log: {e}");
                    }
                }
                Event::ModInstalled(_) | Event::ModCreated(_) | Event::ModPacked(_) | Event::ModTest(_) => {}
                Event::Played(result) => {
                    self.busy = false;
                    self.playing = false;
                    self.finish_test();
                    self.message = match result {
                        Ok(0) => "Game closed.".into(),
                        Ok(n) => format!("Game exited with code {n}."),
                        Err(e) => e,
                    };
                }
            }
        }
    }
    fn start_build(&mut self) {
        let Some(info) = self.info.clone() else {
            return;
        };
        let data = self.dir.clone();
        let system = self.prefs.system_toolchain;
        let source_only = self.prefs.source_only;
        let keep_source = self.prefs.readable_source || source_only;
        let output = build_folder(&self.prefs.output);
        let stamp = fingerprint();
        let mods = self.prefs.mods.clone();
        let mod_infos = self.selected_mod_infos();
        self.source_stamp = stamp.clone();
        self.log = format!(
            "Building into {}\nAn earlier build there is updated in place; your saves are kept.\n",
            output.display()
        );
        self.busy = true;
        self.message.clear();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let mut logger = |s| {
                let _ = tx.send(Event::Log(s));
            };
            let prepared = (|| {
                let source = portable::source(&data, &mut logger)?;
                // The precompiled runtime (release launchers): only the code generated from the ROM is compiled.
                let pack = if system || source_only { None } else { runtime_pack(&data, &source, &mut logger) };
                // Source and assets need no compiler: the launcher's generator does the work. Only a development
                // launcher (no generator inside) builds it, with a toolchain that is already installed.
                let toolchain = if system || (source_only && !portable::ready(&data)) {
                    None
                } else {
                    Some(portable::install(&data, pack.is_some(), &mut logger)?)
                };
                Ok::<_, String>((source, toolchain, pack))
            })();
            let (source, toolchain, pack) = match prepared {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(Event::Built(Err(e), stamp));
                    return;
                }
            };
            // Mods published after this launcher was made: add their manifests to its project copy.
            for m in &mod_infos {
                let dir = source.join(&m.path);
                if dir.join("mod.json").is_file() {
                    continue;
                }
                let written = std::fs::create_dir_all(&dir)
                    .map_err(|e| e.to_string())
                    .and_then(|_| serde_json::to_vec_pretty(m).map_err(|e| e.to_string()))
                    .and_then(|b| std::fs::write(dir.join("mod.json"), b).map_err(|e| e.to_string()));
                if let Err(e) = written {
                    let _ = tx.send(Event::Built(Err(format!("Cannot add mod {}: {e}", m.id)), stamp));
                    return;
                }
            }
            let generator = portable::generator(&data, &source);
            let opts = build::RecompileOptions {
                source,
                output,
                allow_unverified: false,
                offline: false,
                allow_incomplete: false,
                keep_source,
                mods: mods.clone(),
                with_acceptance: false,
                jobs: None,
                cache_dir: Some(build::default_cache_dir()),
                with_interpreter: false,
                generator,
                source_only,
                runtime_pack: pack,
            };
            let result = std::panic::catch_unwind(|| {
                build::recompile_with_toolchain(&info, &opts, toolchain.as_ref(), &mut |s| {
                    let _ = tx.send(Event::Log(s));
                })
            })
            .map_err(|_| "Build worker panicked.".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = tx.send(Event::Built(result, stamp));
        });
    }
    fn play(&mut self) {
        self.busy = true;
        self.playing = true;
        let output = self.prefs.output.clone();
        let accuracy = self.prefs.accuracy;
        let verbose = self.prefs.verbose;
        let save = saves_ui::active_test_save(self.prefs.test_save, &output, &mkds_builder::paths::saves_dir(&self.pdir()));
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let env = play_env(accuracy, verbose, save.as_deref());
            let _ = tx.send(Event::Played(
                build::launch_with_env(&output, &[], &borrow_env(&env)).map_err(|e| e.to_string()),
            ));
        });
    }
    fn home(&mut self, ui: &mut egui::Ui) {
        path_warning(ui);
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.branding).fit_to_exact_size(egui::vec2(220., 55.)));
            ui.vertical(|ui| {
                ui.add_space(8.);
                ui.label(RichText::new("Mario Kart DS, rebuilt natively from your own ROM.").size(17.).strong());
                ui.label(
                    RichText::new("Your ROM stays on your computer. Nothing from Nintendo is downloaded or shared.")
                        .color(Color32::GRAY),
                );
            });
        });
        ui.add_space(14.);
        let manifest = std::fs::read(self.prefs.output.join("manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let built = manifest
            .as_ref()
            .is_some_and(|m| m["executable"].as_str().is_some_and(|e| self.prefs.output.join(e).is_file()));
        // Built-in mods switch on and off in settings.txt: changing them never makes the game outdated.
        let outdated = built
            && (self.prefs.fingerprint != self.source_stamp
                || self
                    .info
                    .as_ref()
                    .is_some_and(|i| manifest.as_ref().is_none_or(|m| m["rom"]["sha256"] != i.sha256)));
        let verified = self.info.as_ref().is_some_and(|i| i.reference_match);
        let step = |ui: &mut egui::Ui, n: &str, title: &str, done: bool| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(n).size(13.).strong().color(if done {
                    TEAL
                } else {
                    Color32::from_rgb(245, 194, 74)
                }));
                ui.label(RichText::new(title).size(16.).strong());
                if done {
                    ui.label(RichText::new("✓").color(TEAL));
                }
            });
        };

        // 1. ROM
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            step(ui, "1", "Your ROM", verified);
            match &self.info {
                Some(info) => {
                    ui.label(format!("{}  ·  {}  ·  revision {}", self.title, info.game_code, info.revision));
                    let text = if verified {
                        "Verified: Mario Kart DS (USA), revision 0.".to_string()
                    } else {
                        format!("Not supported: {}", info.compatibility)
                    };
                    ui.label(RichText::new(text).color(if verified { TEAL } else { Color32::from_rgb(242, 120, 83) }));
                }
                None if self.prefs.rom.as_os_str().is_empty() => {
                    ui.label("Choose your own Mario Kart DS (USA) cartridge dump (.nds).");
                }
                None if self.busy => {
                    ui.label(RichText::new("Checking…").color(Color32::GRAY));
                }
                None => {
                    ui.label(
                        RichText::new("This ROM could not be opened. It may have moved: choose it again.")
                            .color(Color32::from_rgb(242, 120, 83)),
                    );
                }
            }
            if !self.prefs.rom.as_os_str().is_empty() {
                ui.small(self.prefs.rom.display().to_string());
            }
            let label = if self.info.is_some() { "Choose a different ROM…" } else { "Choose ROM…" };
            if ui.add_enabled(!self.busy, egui::Button::new(label)).clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Nintendo DS ROM", &["nds"]).pick_file() {
                    self.inspect(p);
                }
            }
        });
        ui.add_space(10.);

        // 2. Build
        let source_only_built = !built && build::is_source_only(&self.prefs.output);
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            step(ui, "2", "Build", (built && !outdated) || source_only_built);
            ui.add_enabled_ui(!self.busy, |ui| {
                let mut changed = ui
                    .radio_value(&mut self.prefs.source_only, true, "Source and assets (about 1 minute, no compiler)")
                    .changed();
                changed |= ui.radio_value(&mut self.prefs.source_only, false, "Playable PC game").changed();
                if changed {
                    self.save();
                }
            });
            ui.label(if outdated {
                "Your game is built, but MKDSrust, your ROM or your mod selection changed since. Rebuild to update it."
            } else if built {
                "Your game is built and ready."
            } else if source_only_built && !self.prefs.source_only {
                "Your source and assets are ready. Build the playable game to play: it compiles the source on this computer."
            } else if source_only_built {
                "Your source and assets are ready (see Source code below). Choose Playable PC game to build the game itself."
            } else if self.prefs.source_only {
                "Translates the game into readable Rust and extracts its files on this computer. Nothing is compiled and no compiler is downloaded."
            } else {
                "Translates the game into Rust and compiles it on this computer. The first build downloads a private Rust toolchain (several hundred MB) and takes several minutes; later builds are faster."
            });
            ui.horizontal(|ui| {
                let label = if self.prefs.source_only {
                    "Build source and assets"
                } else if built {
                    "Rebuild"
                } else if source_only_built {
                    "Build playable game"
                } else {
                    "Build game"
                };
                if ui.add_enabled(verified && !self.busy, egui::Button::new(label)).clicked() {
                    self.start_build();
                }
                if ui.add_enabled(!self.busy, egui::Button::new("Output folder…")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.prefs.output = p;
                        self.save();
                    }
                }
            });
            ui.small(self.prefs.output.display().to_string());
            if built && !self.prefs.last_build.is_empty() {
                ui.small(format!("Last built {}", build_date(&self.prefs.last_build)));
            }
            egui::CollapsingHeader::new("Build log")
                .default_open(self.busy)
                .show(ui, |ui| self.log_panel(ui));
        });
        ui.add_space(10.);

        // 3. Play
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            step(ui, "3", "Play", false);
            self.profile_bar(ui);
            ui.add_space(6.);
            let play = ui.add_enabled(
                built && !self.busy,
                egui::Button::new(RichText::new("▶  Play").size(26.))
                    .fill(Color32::from_rgb(206, 66, 43))
                    .rounding(12.)
                    .min_size(egui::vec2(260., 70.)),
            );
            if play.clicked() {
                self.play();
            }
            ui.small("In game, press F10 for settings: screen layout, renderer, controls and audio. You can also start the game by double-clicking Mario Kart DS.exe in the Game folder. Your saves are in the Saves folder beside it.");
        });
        ui.add_space(10.);

        // Saves
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            self.saves_card(ui);
        });
        ui.add_space(10.);

        // Source code
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Source code").size(16.).strong());
            ui.label("The readable Rust generated from your ROM: every game function, organised by area (karts, items, menus…), with the names our research found.");
            ui.label(
                RichText::new("It is derived from your game: keep it for your own use and don't share it.")
                    .color(Color32::GRAY),
            );
            let source = self.prefs.output.join("source");
            let have = (built || source_only_built) && source.is_dir();
            if !self.prefs.source_only
                && ui
                    .checkbox(&mut self.prefs.readable_source, "Include the source in my game builds (about 210 MB)")
                    .on_hover_text("Takes effect on the next build. Playing doesn't need it.")
                    .changed()
            {
                self.save();
            }
            if !have && self.prefs.source_only {
                ui.label(RichText::new("Build source and assets to create it.").color(Color32::GRAY));
            } else if !have && self.prefs.readable_source {
                ui.label(RichText::new("Rebuild to add the source to your game folder.").color(Color32::GRAY));
            }
            let open = |path: PathBuf| file_browser().arg(path).spawn().map(|_| ());
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(have, egui::Button::new("View source")).clicked() {
                    if let Err(e) = open(source.clone()) {
                        self.message = e.to_string();
                    }
                }
                if ui.add_enabled(have, egui::Button::new("How to read it")).clicked() {
                    let _ = std::process::Command::new("notepad.exe").arg(source.join("README.txt")).spawn();
                }
                if ui.add_enabled(built || source_only_built, egui::Button::new("Game folder")).clicked() {
                    if let Err(e) = open(self.prefs.output.clone()) {
                        self.message = e.to_string();
                    }
                }
            });
        });
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to("Documentation", "https://docs.mkdsrust.com");
            ui.hyperlink_to("GitHub", "https://github.com/CameronStorer/MKDSrust");
        });
    }
    fn rom_and_build(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.busy, |ui| {
            if ui.button("1. Choose .nds ROM").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("ROM", &["nds"])
                    .pick_file()
                {
                    self.inspect(p);
                }
            }
            if ui.button("Refresh status").clicked() {
                self.source_stamp = fingerprint();
                if !self.prefs.rom.as_os_str().is_empty() {
                    self.inspect(self.prefs.rom.clone());
                }
            }
            ui.label(self.prefs.rom.display().to_string());
            if let Some(info) = &self.info {
                ui.label(format!(
                    "Title: {}  |  Code: {}  |  Revision: {}",
                    self.title, info.game_code, info.revision
                ));
                let region = match info.game_code.chars().last() {
                    Some('E') => "North America",
                    Some('P') => "Europe",
                    Some('J') => "Japan",
                    _ => "Other / unknown",
                };
                ui.label(format!(
                    "Region: {region}  |  Supported dump: {}",
                    if info.reference_match { "yes" } else { "no" }
                ));
                ui.label(&info.compatibility);
            }
            if ui.button("2. Choose output folder").clicked() {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.prefs.output = p;
                    self.save();
                }
            }
            ui.label(self.prefs.output.display().to_string());
            ui.label("Rebuilds use a new sibling folder when the output is occupied.");
            if ui
                .add_enabled(
                    self.info.as_ref().is_some_and(|i| i.reference_match),
                    egui::Button::new(if self.prefs.source_only { "Build source and assets" } else { "Build game" }),
                )
                .clicked()
            {
                self.start_build();
            }
            if ui
                .add_enabled(
                    self.prefs.output.is_dir(),
                    egui::Button::new("Open game folder"),
                )
                .clicked()
            {
                if let Err(e) = file_browser()
                    .arg(&self.prefs.output)
                    .spawn()
                {
                    self.message = e.to_string();
                }
            }
        });
        egui::CollapsingHeader::new("Detailed build log").show(ui, |ui| self.log_panel(ui));
    }
    fn log_panel(&self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label("Build activity | downloads and compiler output");
        egui::ScrollArea::vertical()
            .id_salt("build_log")
            .max_height(260.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&self.log).monospace()).wrap());
            });
    }
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if cfg!(windows) {
                if ui.button("Create desktop shortcut").clicked() {
                    self.message = match create_shortcut() {
                        Ok(p) => format!("Shortcut created: {}. It starts your game directly.", p.display()),
                        Err(e) => format!("Could not create the shortcut: {e}"),
                    };
                }
                ui.small("A desktop icon that starts your built game without opening the launcher.");
            } else {
                if ui.button("Add to Steam").clicked() {
                    self.message = match add_to_steam(&self.dir) {
                        Ok(m) => m,
                        Err(e) => format!("Could not add the game to Steam: {e}"),
                    };
                }
                ui.small("Your built game in Steam's library (Gaming Mode on a Steam Deck), with Steam Input.");
            }
        });
        ui.add_space(8.);
        egui::CollapsingHeader::new("Advanced").show(ui, |ui| {
            if ui.checkbox(&mut self.prefs.verbose, "Verbose game logging (show console)").changed() { self.save(); }
            if ui.button("Open logs").clicked() {
                let logs = self.prefs.output.join("logs");
                if let Err(e) = std::fs::create_dir_all(&logs).and_then(|_| file_browser().arg(logs).spawn().map(|_| ())) { self.message = e.to_string(); }
            }
        });
        if ui.button("Open save folder").clicked() {
            {
                let folder = mkds_builder::paths::saves_dir(&self.pdir());
                let result = std::fs::create_dir_all(&folder).and_then(|_| {
                    file_browser()
                        .arg(&folder)
                        .spawn()
                        .map(|_| ())
                });
                if let Err(e) = result {
                    self.message = e.to_string();
                }
            }
        }
        self.builtin_mods(ui);
        ui.separator();
        ui.heading("Display settings");
        ui.label("Shared with the terminal launcher and game. Save before launching.");
        ui.horizontal(|ui| {
            ui.label("Renderer");
            ui.selectable_value(&mut self.settings.renderer, Renderer::Gpu, "GPU");
            ui.selectable_value(&mut self.settings.renderer, Renderer::Software, "Software");
        });
        egui::ComboBox::from_label("Internal scale")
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
        ui.horizontal(|ui| {
            ui.label("Layout");
            ui.selectable_value(&mut self.settings.layout, Layout::Stacked, "Stacked");
            ui.selectable_value(
                &mut self.settings.layout,
                Layout::SideBySide,
                "Side by side",
            );
            ui.selectable_value(&mut self.settings.layout, Layout::Combined, "Combined (Widescreen mod)");
        });
        ui.checkbox(&mut self.settings.smooth, "Smooth filtering");
        ui.checkbox(&mut self.settings.fullscreen, "Start fullscreen / borderless");
        ui.checkbox(&mut self.settings.vsync, "Vsync");
        ui.checkbox(&mut self.settings.single_screen, "Single screen");
        ui.checkbox(&mut self.settings.swap_screens, "Swap screens");
        ui.add(egui::Slider::new(&mut self.settings.gap, 0..=192).text("Screen gap"));
        ui.add(egui::Slider::new(&mut self.settings.window_size, 1..=4).text("Window size (DS multiples)"));
        ui.checkbox(&mut self.settings.fps, "Show FPS counter");
        egui::ComboBox::from_label("FPS position").selected_text(["Top left", "Top right", "Bottom left", "Bottom right"][self.settings.fps_position as usize]).show_ui(ui, |ui| {
            for (n, label) in ["Top left", "Top right", "Bottom left", "Bottom right"].iter().enumerate() { ui.selectable_value(&mut self.settings.fps_position, n as u32, *label); }
        });
        ui.checkbox(&mut self.settings.frame_limiter, "Limit game speed");
        ui.add(egui::Slider::new(&mut self.settings.speed, 25..=400).text("Speed (%)"));
        ui.add(egui::Slider::new(&mut self.settings.volume, 0..=100).text("Master volume (%)"));
        ui.checkbox(&mut self.settings.mute, "Mute");
        ui.checkbox(&mut self.settings.verbose, "Verbose performance logging");
        ui.separator();
        ui.heading("Textures & customization");
        folder(ui, "Texture pack", &mut self.settings.texture_pack);
        folder(ui, "Dump textures", &mut self.settings.dump_textures);
        if ui.button("Save display settings").clicked() {
            self.message = self
                .settings
                .save(&self.pdir().join("settings.txt"))
                .map_or_else(|e| e, |_| "Display settings saved.".into());
        }
    }
    fn controls_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("Controls");
        ui.checkbox(&mut self.settings.touch_mouse, "Left mouse button controls touch screen");
        ui.add(egui::Slider::new(&mut self.settings.deadzone, 5..=95).text("Controller deadzone (%)"));
        ui.label("Rumble: off. Controller capture wizard is available in-game with F10.");
        ui.label("Capture replaces a keyboard binding. Use the menus to add multiple keys or controller bindings.");
        if let Some(action) = self.capture {
            ui.label(format!(
                "Press a key for {} (or click Cancel).",
                controls::ACTIONS[action]
            ));
            if ui.button("Cancel capture").clicked() {
                self.capture = None;
            }
            for event in ctx.input(|i| i.events.clone()) {
                if let egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    ..
                } = event
                {
                    if let Some(index) = map_key(physical_key.unwrap_or(key)) {
                        self.controls.keys[action] = vec![index];
                        self.capture = None;
                    } else {
                        self.message = "Use the key menu for this key.".into();
                    }
                }
            }
        }
        ui.separator();
        ui.strong("Keyboard & controller bindings");
        egui::Grid::new("bindings").striped(true).show(ui, |ui| {
            ui.strong("Action");
            ui.strong("Keyboard");
            ui.strong("Controller");
            ui.end_row();
            for a in 0..controls::ACTIONS.len() {
                ui.label(format!("{}  {}", controls::ACTIONS[a], controls::ROLES[a]));
                ui.horizontal(|ui| {
                    if ui.button(self.controls.describe(a)).clicked() {
                        self.capture = Some(a);
                    }
                    ui.menu_button("Edit", |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(300.)
                            .show(ui, |ui| {
                                for (k, name) in controls::KEYS.iter().enumerate() {
                                    toggle_binding(ui, name, k, &mut self.controls.keys[a]);
                                }
                            });
                    });
                });
                ui.menu_button(self.controls.describe_pad(a), |ui| {
                    for (k, name) in controls::PAD.iter().enumerate() {
                        toggle_binding(ui, name, k, &mut self.controls.pad[a]);
                    }
                });
                ui.end_row();
            }
        });
        if ui.button("Save controls").clicked() {
            if let Err(e) = self.settings.save(&self.pdir().join("settings.txt")) { self.message = e; return; }
            self.message = self
                .controls
                .save(&self.pdir().join("controls.txt"))
                .map_or_else(|e| e, |_| "Controls saved.".into());
        }
        if ui
            .button("Reset controls to defaults (save to apply)")
            .clicked()
        {
            self.controls = Controls::default();
        }
    }
}
fn toggle_binding(ui: &mut egui::Ui, name: &str, k: usize, values: &mut Vec<usize>) {
    let mut on = values.contains(&k);
    if ui.checkbox(&mut on, name).changed() {
        if on {
            values.push(k);
        } else {
            values.retain(|&v| v != k);
        }
    }
}
fn map_key(key: egui::Key) -> Option<usize> {
    let name = format!("{key:?}");
    let mapped = match name.as_str() {
        "ArrowDown" => "Down",
        "ArrowUp" => "Up",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        "Num0" => "Key0",
        "Num1" => "Key1",
        "Num2" => "Key2",
        "Num3" => "Key3",
        "Num4" => "Key4",
        "Num5" => "Key5",
        "Num6" => "Key6",
        "Num7" => "Key7",
        "Num8" => "Key8",
        "Num9" => "Key9",
        "Equals" => "Equal",
        other => other,
    };
    controls::key_index(mapped)
}
fn folder(ui: &mut egui::Ui, label: &str, value: &mut Option<PathBuf>) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.label(
            value
                .as_ref()
                .map_or("Disabled".into(), |p| p.display().to_string()),
        );
        if ui.button("Browse").clicked() {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                *value = Some(p);
            }
        }
        if ui.button("Clear").clicked() {
            *value = None;
        }
    });
}
impl Launcher {
    fn install_toolchain(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message.clear();
        let data = self.dir.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let mut logger = |s| {
                let _ = tx.send(Event::Log(s));
            };
            // The precompiled runtime comes first: with it, Linux needs no C compiler or system packages.
            let pack = portable::source(&data, &mut logger).ok().and_then(|source| runtime_pack(&data, &source, &mut logger));
            let result = portable::install(&data, pack.is_some(), &mut logger).map(|_| ());
            let _ = tx.send(Event::Installed(result));
        });
    }
    fn setup(&mut self, ui: &mut egui::Ui) {
        path_warning(ui);
        ui.heading("Let's get you on the grid");
        ui.label("A one-time setup. Your ROM stays on your computer.");
        ui.add_space(20.);
        ui.horizontal_wrapped(|ui| {
            for (i, title) in ["Welcome", "Verify ROM", "Toolchain", "Build", "Ready"]
                .iter()
                .enumerate()
            {
                ui.label(RichText::new(format!("{}  {}", i + 1, title)).color(
                    if i == self.wizard {
                        Color32::from_rgb(245, 194, 74)
                    } else {
                        Color32::GRAY
                    },
                ));
            }
        });
        ui.add(
            egui::ProgressBar::new((self.wizard + 1) as f32 / 5.)
                .fill(TEAL)
                .desired_height(6.),
        );
        ui.add_space(18.);
        ui.spacing_mut().button_padding = egui::vec2(24., 16.);
        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::from_rgb(180, 65, 44);
        ui.visuals_mut().widgets.hovered.weak_bg_fill = Color32::from_rgb(231, 108, 64);
        card().show(ui, |ui| {
            match self.wizard {
                0 => {
                    ui.add(egui::Image::new(&self.branding).fit_to_exact_size(egui::vec2(440., 110.)));
                    ui.heading("Welcome to MKDSrust");
                    ui.label("Bring your own clean USA revision 0 cartridge dump. We'll verify it, prepare a private Rust toolchain, and build your native game here.");
                    ui.label("No Visual Studio or Rust installation required. Internet is needed for the toolchain and crate dependencies. Allow several GB of disk space.");
                    if ui.button("Get started").clicked() { self.wizard = 1; }
                }
                1 => {
                    ui.heading("Choose and verify your ROM");
                    if ui.add_enabled(!self.busy, egui::Button::new("Choose .nds ROM")).clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Nintendo DS ROM", &["nds"]).pick_file() { self.inspect(p); }
                    }
                    ui.label(self.prefs.rom.display().to_string());
                    if let Some(info) = &self.info {
                        ui.label(&info.compatibility);
                        ui.label(format!("{} | {} | revision {}", self.title, info.game_code, info.revision));
                        if info.reference_match && ui.button("Continue to toolchain").clicked() { self.wizard = 2; }
                    }
                }
                2 => {
                    ui.heading("Prepare your build tools");
                    ui.label(format!("Rust {} | {}", portable::VERSION, portable::TARGET));
                    ui.label("Official Rust archives are checked against published SHA-256 checksums. Failed downloads can be retried and resumed.");
                    ui.label("Download size: several hundred MB; exact transferred and total bytes appear in the log.");
                    if portable::ready(&self.dir) || self.prefs.system_toolchain {
                        if ui.button("Continue to build").clicked() { self.prefs.source_only = false; self.wizard = 3; }
                    } else if ui.add_enabled(!self.busy, egui::Button::new("Install portable toolchain / Retry")).clicked() { self.prefs.source_only = false; self.install_toolchain(); }
                    ui.label("Only want the readable source and the game's files? They need no compiler.");
                    if ui.add_enabled(!self.busy, egui::Button::new("Skip: source and assets only")).clicked() {
                        self.prefs.source_only = true;
                        self.save();
                        self.wizard = 3;
                    }
                }
                3 if self.prefs.source_only => { ui.heading("Generate the source and assets"); ui.label("Translates the game into readable Rust and extracts its files, in about a minute. Nothing is compiled."); self.rom_and_build(ui); }
                3 => { ui.heading("Build your native game"); ui.label("The first build downloads crates.io dependencies. Keep this window open; compilation can take a while."); self.rom_and_build(ui); }
                _ if build::is_source_only(&self.prefs.output) => {
                    ui.heading("Your source and assets are ready"); ui.label("Generated locally from your ROM. Build the playable game from Home whenever you like.");
                    if ui.button("Go to Home").clicked() { self.prefs.setup_done = true; self.save(); self.page = 0; }
                }
                _ => {
                    ui.heading("You're ready to play"); ui.label("Your game was built locally from your ROM.");
                    if ui.button("Go to Home").clicked() { self.prefs.setup_done = true; self.save(); self.page = 0; }
                }
            }
        });
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Working... progress and downloads appear below.");
            });
        }
        if self.wizard != 3 {
            egui::CollapsingHeader::new("Detailed activity log")
                .default_open(self.busy)
                .show(ui, |ui| self.log_panel(ui));
        }
    }
    fn advanced(&mut self, ui: &mut egui::Ui) {
        ui.heading("Advanced");
        ui.label("Build tools and diagnostics");
        ui.small(format!("System folder (settings, toolchain, build cache): {}", self.dir.display()));
        ui.add_space(20.);
        let mut changed = ui
            .checkbox(&mut self.prefs.accuracy, "Accuracy mode (exact hardware)")
            .changed();
        changed |= ui.checkbox(&mut self.prefs.verbose, "Verbose game logging (show console)").changed();
        changed |= ui
            .checkbox(&mut self.prefs.readable_source, "Include the readable source in builds (about 210 MB)")
            .changed();
        changed |= ui
            .checkbox(
                &mut self.prefs.system_toolchain,
                "Use system Rust instead of the portable GNU toolchain",
            )
            .changed();
        ui.label(if cfg!(windows) {
            "System Rust uses your installed default target and may require Visual Studio. Portable GNU is recommended."
        } else {
            "System Rust uses the cargo on your PATH (e.g. from rustup) instead of the copy in the System folder."
        });
        if changed {
            self.save();
        }
        if ui
            .add_enabled(
                !self.busy,
                egui::Button::new("Install / repair portable toolchain"),
            )
            .clicked()
        {
            self.install_toolchain();
        }
        if ui.add_enabled(!self.busy && self.info.as_ref().is_some_and(|i| i.reference_match), egui::Button::new("Rebuild game")).clicked() {
            self.start_build();
        }
        for (label, path) in [
            ("Open System folder", self.dir.clone()),
            ("Open Saves folder", mkds_builder::paths::saves_dir(&self.pdir())),
            ("Open build cache", build::default_cache_dir()),
            ("Open game folder", self.prefs.output.clone()),
            ("Open logs", self.prefs.output.join("logs")),
        ] {
            if ui.button(label).clicked() {
                if let Err(e) = file_browser().arg(path).spawn() {
                    self.message = e.to_string();
                }
            }
        }
        if ui.button("Content packages (older .zip mods)").clicked() {
            self.page = 7;
        }
        if ui.button("Open saved build log").clicked() {
            let _ = std::process::Command::new("notepad.exe")
                .arg(self.dir.join("launcher-build.log"))
                .spawn();
        }
        self.log_panel(ui);
    }
    fn about(&self, ui: &mut egui::Ui) {
        ui.add(egui::Image::new(&self.branding).fit_to_exact_size(egui::vec2(440., 110.)));
        ui.heading(format!("MKDSrust {}", env!("CARGO_PKG_VERSION")));
        ui.label("Licensed under GPL-3.0-or-later");
        ui.hyperlink_to(
            "Source repository",
            "https://github.com/CameronStorer/MKDSrust",
        );
        ui.hyperlink_to("Documentation", "https://docs.mkdsrust.com");
        ui.hyperlink_to("Website and mods", "https://mkdsrust.com");
        ui.add_space(24.);
        ui.heading("Licenses & acknowledgements");
        ui.hyperlink_to(
            "MKDSrust: GPL-3.0-or-later",
            "https://github.com/CameronStorer/MKDSrust/blob/main/LICENSE",
        );
        ui.label("Interface: egui / eframe (MIT or Apache-2.0). Bundled default fonts: Hack (MIT), Ubuntu (Ubuntu Font Licence), Noto Emoji (OFL). Navigation icons are original vector shapes.");
        egui::CollapsingHeader::new("Read bundled font licenses").show(ui, |ui| {
            for (name, text) in [
                (
                    "Hack",
                    include_str!("../../assets/licenses/Hack-Regular.txt"),
                ),
                ("Ubuntu", include_str!("../../assets/licenses/UFL.txt")),
                ("Noto Emoji", include_str!("../../assets/licenses/OFL.txt")),
                (
                    "Emoji icons",
                    include_str!("../../assets/licenses/emoji-icon-font-mit-license.txt"),
                ),
            ] {
                egui::CollapsingHeader::new(name).show(ui, |ui| {
                    ui.label(text);
                });
            }
        });
        ui.separator();
        ui.label("MKDSrust is an independent project and is not affiliated with or endorsed by Nintendo. Mario Kart and Nintendo DS are Nintendo trademarks. No Nintendo ROM, game assets, or translated game code are distributed. Supply your own legally obtained cartridge dump; all game builds happen locally.");
    }
    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        self.poll_browse(Some(ctx));
        let handed: Vec<String> = self.inbox.as_ref().map(|r| r.try_iter().collect()).unwrap_or_default();
        for message in handed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if message.to_ascii_lowercase().starts_with("mkdsrust:") {
                self.install_link(&message);
            }
        }
        if !self.busy {
            if let Some(link) = self.mods.pending_link.take() {
                self.install_link(&link);
            }
        }
        // a mod .zip dropped on any page installs it
        let dropped = ctx.input(|i| {
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
        });
        if let Some(path) = dropped {
            self.page = 7;
            if self.busy {
                self.message = "Busy: drop the mod again when the current task finishes.".into();
            } else {
                self.install_mod(path);
            }
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("mod-drop")));
            let rect = ctx.screen_rect();
            painter.rect_filled(rect, 0., Color32::from_black_alpha(170));
            painter.rect_stroke(rect.shrink(16.), 12., egui::Stroke::new(3., TEAL));
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Drop a mod .zip to install it", egui::FontId::proportional(30.), Color32::WHITE);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        egui::SidePanel::left("navigation")
            .exact_width(175.)
            .show(ctx, |ui| {
                ui.add_space(22.);

                ui.add(egui::Image::new(&self.branding).fit_to_exact_size(egui::vec2(153., 38.)));
                ui.label(
                    RichText::new("DESKTOP LAUNCHER")
                        .size(11.)
                        .color(Color32::from_rgb(245, 194, 74)),
                );
                ui.add_space(30.);
                for (i, title) in [
                    (0, "Home"), (1, "Settings"), (2, "Controls"), (4, "Advanced"), (5, "About"),
                ]
                .iter()
                .copied()
                {
                    if ui
                        .horizontal(|ui| {
                            let active = self.page == i;
                            let (r, _) =
                                ui.allocate_exact_size(egui::vec2(3., 26.), egui::Sense::hover());
                            if active {
                                ui.painter().rect_filled(r, 2., TEAL);
                            }
                            glyph(ui, i, if active { TEAL } else { Color32::GRAY });
                            ui.selectable_value(&mut self.page, i, title).clicked()
                        })
                        .inner
                    {
                        self.capture = None;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(Color32::GRAY),
                    );
                });
            });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                    ui.label("Working - keep this window open.");
                }
                ui.label(&self.message);
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| { egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(18.);
            let frame = if self.page == 0 { egui::Frame::none().inner_margin(12.) } else { card() };
            frame.show(ui, |ui| { ui.set_min_width(ui.available_width()); match self.page {
                0 => self.home(ui), 1 => self.settings_page(ui), 2 => self.controls_page(ui, ctx),
                3 | 7 => self.mods_page(ui),
                4 => self.advanced(ui), 5 => self.about(ui), _ => self.setup(ui),
            } });       }); });
        // A running game does not need the launcher (it writes its own log), except when its output is echoed to a
        // console (verbose) or a mod test copy must be removed afterwards.
        let blocking = self.busy && !(self.playing && !self.prefs.verbose && self.mods.dev.is_none());
        if blocking && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if self.confirm_quit && !self.busy {
            self.confirm_quit = false; // the work finished while asking: nothing to confirm any more
        }
        if self.confirm_quit {
            let text = if self.playing {
                "The game is still running from the launcher (verbose logging or a mod test). Quitting also closes the game."
            } else {
                "MKDSrust is still working (building your game or installing tools). If you quit now, it stops; your progress is kept and the next build continues from it."
            };
            egui::Window::new("Quit while working?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0., 0.))
                .show(ctx, |ui| {
                    ui.label(text);
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if ui.button("Keep working").clicked() {
                            self.confirm_quit = false;
                        }
                        if ui.button(RichText::new("Quit anyway").color(Color32::from_rgb(242, 120, 83))).clicked() {
                            self.save();
                            quit_with_children();
                        }
                    });
                });
        }
    }
}
impl eframe::App for Launcher {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_catalog();
        if self.catalog_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        for event in ctx.input(|i| i.events.clone()) {
            if let egui::Event::Screenshot { image, .. } = event {
                if let Some(frame) = self.smoke_frame {
                    let names = [
                        "home",
                        "settings",
                        "controls",
                        "mods",
                        "advanced",
                        "about",
                        "setup-welcome",
                        "setup-rom",
                        "setup-toolchain",
                        "setup-build",
                        "setup-done",
                        "mods-browse",
                        "mods-library",
                        "mods-detail",
                    ];
                    let name = names[(frame as usize / 8).min(13)];
                    let dir = std::env::var_os("MKDS_SMOKE_SHOTS")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("release_shots"));
                    let result = std::fs::create_dir_all(&dir)
                        .map_err(|e| e.to_string())
                        .and_then(|_| {
                            image::save_buffer(
                                dir.join(format!("{name}.png")),
                                &image.as_raw(),
                                image.size[0] as u32,
                                image.size[1] as u32,
                                image::ColorType::Rgba8,
                            )
                            .map_err(|e| e.to_string())
                        });
                    if let Err(e) = result {
                        self.message = e;
                    }
                }
            }
        }
        if let Some(frame) = self.smoke_frame {
            let screen = (frame as usize / 8).min(13);
            self.page = screen.min(6);
            if (6..=10).contains(&screen) {
                self.wizard = screen - 6;
            }
            self.mods.tab = browse_ui::Tab::Installed;
            if screen >= 11 {
                self.page = 7;
                self.mods.tab = if screen == 12 { browse_ui::Tab::Library } else { browse_ui::Tab::Browse };
                self.smoke_detail(screen == 13);
            }
        }
        self.draw(ctx);
        if let Some(frame) = &mut self.smoke_frame {
            *frame += 1;
            if *frame % 8 == 3 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            if *frame >= 112 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}
/// The launcher's private copy of the player's ROM (made after the first successful build, never shared).
fn kept_rom(dir: &Path) -> PathBuf {
    dir.join("rom").join("game.nds")
}

/// Copies the verified ROM to [`kept_rom`] once, so rebuilds never need the original again.
fn keep_rom(dir: &Path, rom: &Path) -> std::io::Result<()> {
    let kept = kept_rom(dir);
    if kept.is_file() || rom == kept {
        return Ok(());
    }
    std::fs::create_dir_all(kept.parent().unwrap())?;
    let partial = kept.with_extension("partial");
    std::fs::copy(rom, &partial)?;
    std::fs::rename(&partial, &kept)
}

/// The ROM to use: the remembered one, else the launcher's own copy, else a .nds beside the launcher.
fn find_rom(dir: &Path, remembered: &Path) -> Option<PathBuf> {
    if remembered.is_file() {
        return Some(remembered.to_path_buf());
    }
    let kept = kept_rom(dir);
    if kept.is_file() {
        return Some(kept);
    }
    let beside = std::env::current_exe().ok()?.parent()?.read_dir().ok()?.flatten().map(|e| e.path()).find(|p| {
        p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nds"))
    });
    beside.or_else(|| (!remembered.as_os_str().is_empty()).then(|| remembered.to_path_buf()))
}

/// The System folder (launcher state, toolchain, build cache; the Default profile). Profiles are inside it.
fn data_dir() -> PathBuf {
    mkds_builder::paths::data_dir()
        .or_else(|| controls::default_path().and_then(|p| p.parent().map(Path::to_path_buf)))
        .unwrap_or_else(|| PathBuf::from("."))
}
fn link_arg() -> Option<String> {
    std::env::args().find(|a| a.to_ascii_lowercase().starts_with("mkdsrust:"))
}
/// Ends the launcher and everything it started (Cargo and the compiler during a build, a game started in
/// verbose or test mode), so no build keeps running in the background and holding the build cache.
fn quit_with_children() -> ! {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &std::process::id().to_string()])
            .creation_flags(0x08000000)
            .status();
    }
    std::process::exit(0);
}

/// The game's environment for the launcher's settings (accuracy mode, verbose logging, the test save).
fn play_env(accuracy: bool, verbose: bool, save: Option<&Path>) -> Vec<(&'static str, Option<String>)> {
    let mut env: Vec<_> = ["MKDS_HW_FS", "MKDS_HW_ARM7", "MKDS_HW_TIME", "MKDS_HW_SND"]
        .into_iter()
        .filter_map(|k| accuracy.then(|| (k, Some("exact".to_string()))))
        .collect();
    env.push(("MKDS_VERBOSE", Some(if verbose { "1" } else { "0" }.to_string())));
    if accuracy {
        env.push(("MKDS_NO_MODS", Some("1".to_string())));
    }
    // The real save is the game's default; the test save is only ever chosen here.
    env.push(("MKDS_SAVE", save.map(|p| p.to_string_lossy().into_owned())));
    env
}
fn borrow_env<'a>(env: &'a [(&'static str, Option<String>)]) -> Vec<(&'static str, Option<&'a str>)> {
    env.iter().map(|(k, v)| (*k, v.as_deref())).collect()
}

/// `MKDSrust.exe --play` (the desktop shortcut): start the built game with the launcher's settings and exit, with no
/// launcher window. A problem opens the launcher instead, so it can be explained.
fn play_from_shortcut() -> bool {
    let dir = data_dir();
    let Ok(bytes) = std::fs::read(dir.join("launcher.json")) else { return false };
    let Ok(prefs) = serde_json::from_slice::<Preferences>(&bytes) else { return false };
    if prefs.output.as_os_str().is_empty() {
        return false;
    }
    let saves = mkds_builder::paths::saves_dir(&mkds_builder::paths::profile_dir(&dir, &mkds_builder::paths::active_profile(&dir)));
    let save = saves_ui::active_test_save(prefs.test_save, &prefs.output, &saves);
    let env = play_env(prefs.accuracy, false, save.as_deref());
    // Under RecompLauncher or Steam (`--wait`), stay until the game closes: they time the session, and Steam's
    // Gaming Mode returns to its library when the program it started exits.
    if std::env::var("RECOMPLAUNCHER").as_deref() == Ok("1") || std::env::args().any(|a| a == "--wait") {
        let code = build::launch_with_env(&prefs.output, &[], &borrow_env(&env)).unwrap_or_else(|e| {
            eprintln!("{e}");
            1
        });
        std::process::exit(code);
    }
    build::launch_detached(&prefs.output, &[], &borrow_env(&env)).is_ok()
}

/// RecompLauncher's setup step (`MKDSrust --prepare [--rom=<the player's .nds>]`): builds the game into the data
/// folder without a window, printing `progress <0-1> <text>` lines, and never asks anything. With no ROM given it
/// uses the copy it kept after an earlier build (`keeps_copy`). When the game is already built by this version from
/// the same ROM it prints `progress 1 Already built`. The game starts vanilla; built-in mods are in its F10 menu.
fn recomp_prepare() -> i32 {
    use std::io::Write;
    fn say(progress: f32, text: &str) {
        println!("progress {progress:.2} {text}");
        let _ = std::io::stdout().flush();
    }
    let dir = data_dir();
    let given = std::env::args().find_map(|a| a.strip_prefix("--rom=").map(PathBuf::from)).filter(|p| !p.as_os_str().is_empty());
    let Some(rom_path) = given.clone().or_else(|| Some(kept_rom(&dir)).filter(|p| p.is_file())) else {
        println!("wrong-input game No copy of the game. Choose your Mario Kart DS (USA) cartridge dump (.nds).");
        return 1;
    };
    say(0.01, "Checking your copy of the game");
    let info = match rom::inspect_rom(&rom_path) {
        Ok(i) if i.reference_match => i,
        Ok(i) => {
            println!("wrong-input game This is not the cartridge MKDSrust needs ({}). Choose a clean dump of Mario Kart DS (USA), revision 0, game code AMCE.", i.compatibility);
            return 1;
        }
        Err(e) => {
            println!("wrong-input game This file is not a Nintendo DS ROM ({e}). Choose your Mario Kart DS (USA) .nds.");
            return 1;
        }
    };
    let mut prefs: Preferences = std::fs::read(dir.join("launcher.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let output = build::default_output(&info);
    let stamp = fingerprint();
    let built_from = std::fs::read(output.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|m| m["rom"]["sha256"].as_str().map(String::from));
    if prefs.fingerprint == stamp && built_from.as_deref() == Some(info.sha256.as_str()) && prefs.output == output {
        say(1.0, "Already built");
        return 0;
    }
    // Compile progress inside step 4 (0.63-0.79): exact with a precompiled runtime ("Compiled x (k/n)"), else
    // Cargo's "Compiling x" lines against a typical first build (about 470 crates).
    let mut cargo_crates = 0u32;
    let mut log = |line: String| {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("Compiled ") {
            if let Some((name, count)) = rest.rsplit_once(" (") {
                if let Some((k, n)) = count.trim_end_matches(')').split_once('/') {
                    if let (Ok(k), Ok(n)) = (k.parse::<f32>(), n.parse::<f32>()) {
                        say(0.63 + 0.16 * (k / n.max(1.0)).min(1.0), &format!("Compiling {name} ({} of {})", k as u32, n as u32));
                        return;
                    }
                }
            }
        }
        if let Some(rest) = t.strip_prefix("Compiling ") {
            cargo_crates += 1;
            let name = rest.split_whitespace().next().unwrap_or(rest);
            say(0.63 + 0.16 * (cargo_crates as f32 / 470.0).min(0.99), &format!("Compiling {name} ({cargo_crates} crates so far)"));
            return;
        }
        // The build's own steps "[n/5] ..." move the bar; everything else is printed for the full log.
        if let Some(rest) = line.strip_prefix('[') {
            if let Some((step, text)) = rest.split_once("] ") {
                if let Some((n, total)) = step.split_once('/') {
                    if let (Ok(n), Ok(total)) = (n.parse::<f32>(), total.parse::<f32>()) {
                        say(0.15 + 0.8 * (n - 1.0) / total.max(1.0), text);
                        return;
                    }
                }
            }
        }
        println!("{line}");
        let _ = std::io::stdout().flush();
    };
    say(0.03, "Unpacking MKDSrust");
    let source = match portable::source(&dir, &mut log) {
        Ok(s) => s,
        Err(e) => {
            println!("Could not unpack MKDSrust: {e}");
            return 1;
        }
    };
    say(0.05, "Getting the precompiled runtime (first time for each version: about 250 MB)");
    let pack = runtime_pack(&dir, &source, &mut log);
    say(0.08, "Getting the Rust compiler (first time only: a few hundred MB)");
    let toolchain = match portable::install(&dir, pack.is_some(), &mut log) {
        Ok(t) => t,
        Err(e) => {
            println!("Could not set up the Rust compiler: {e}");
            return 1;
        }
    };
    let generator = portable::generator(&dir, &source);
    let opts = build::RecompileOptions {
        source,
        output: output.clone(),
        allow_unverified: false,
        offline: false,
        allow_incomplete: false,
        keep_source: false,
        mods: Vec::new(),
        with_acceptance: false,
        jobs: None,
        cache_dir: Some(build::default_cache_dir()),
        with_interpreter: false,
        generator,
        source_only: false,
        runtime_pack: pack,
    };
    say(0.12, "Building the game from your cartridge (the first build takes several minutes)");
    if let Err(e) = build::recompile_with_toolchain(&info, &opts, Some(&toolchain), &mut log) {
        println!("The build stopped: {e}");
        return 1;
    }
    if let Err(e) = keep_rom(&dir, &rom_path) {
        println!("Could not keep a copy of your ROM for later builds: {e}");
    }
    prefs.rom = given.unwrap_or(rom_path);
    prefs.output = output;
    prefs.fingerprint = stamp;
    prefs.setup_done = true;
    prefs.last_build = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs().to_string();
    if let Ok(bytes) = serde_json::to_vec_pretty(&prefs) {
        let _ = std::fs::write(dir.join("launcher.json"), bytes);
    }
    say(1.0, "Ready to play");
    0
}

/// The system's file browser: Explorer on Windows, the desktop's default (xdg-open) elsewhere.
fn file_browser() -> std::process::Command {
    std::process::Command::new(if cfg!(windows) { "explorer.exe" } else { "xdg-open" })
}

/// Linux: the game in Steam's library, started by this launcher with `--play --wait` (see `steam.rs`), with the
/// MKDSrust icon.
fn add_to_steam(data: &Path) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let icon = data.join("icon.png");
    let _ = std::fs::write(&icon, include_bytes!("../../assets/branding/icon.png"));
    steam::add_to_steam(&exe, icon.is_file().then_some(icon.as_path()))
}

/// Creates `MKDSrust.lnk` on the desktop: this launcher with `--play`, its icon, starting in its folder.
fn create_shortcut() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let quote = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "$d = [Environment]::GetFolderPath('Desktop'); $p = Join-Path $d 'MKDSrust.lnk'; \
         $s = (New-Object -ComObject WScript.Shell).CreateShortcut($p); \
         $s.TargetPath = '{exe}'; $s.Arguments = '--play'; $s.WorkingDirectory = '{dir}'; \
         $s.IconLocation = '{exe},0'; $s.Description = 'Play MKDSrust'; $s.Save(); Write-Output $p",
        exe = quote(&exe),
        dir = quote(exe.parent().unwrap_or(Path::new("."))),
    );
    let out = crate::protocol::hidden(&mut std::process::Command::new("powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .map_err(|e| format!("Could not start PowerShell: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// The precompiled runtime for this launcher's version, downloaded once (release launchers only: a development
/// launcher's source has no published pack). `None` when there is none: then everything is compiled here, as before.
/// `MKDSRUST_RUNTIME_URL` points at another pack zip (testing).
fn runtime_pack(data: &Path, source: &Path, log: &mut dyn FnMut(String)) -> Option<PathBuf> {
    let url = match std::env::var("MKDSRUST_RUNTIME_URL") {
        Ok(u) => u,
        Err(_) if portable::generator(data, source).is_some() => format!(
            "https://github.com/CameronStorer/MKDSrust/releases/download/v{}/{}",
            env!("CARGO_PKG_VERSION"),
            mkds_builder::runtime_pack::asset_name()
        ),
        Err(_) => return None,
    };
    let dir = data.join("cache/runtime").join(source.file_name()?);
    match mkds_builder::runtime_pack::fetch(&url, &dir, log) {
        Ok(d) => Some(d),
        Err(e) => {
            log(format!("Precompiled runtime not available ({e}); everything is compiled on this computer instead."));
            None
        }
    }
}

/// `MKDSrust --export-runtime DIR` (release CI): compiles this launcher's own runtime source with its own toolchain
/// into a precompiled runtime folder, the pack players of this version download.
fn export_runtime(out: &Path) -> i32 {
    let dir = data_dir();
    let mut log = |l: String| println!("{l}");
    let result = (|| {
        let source = portable::source(&dir, &mut log)?;
        let toolchain = portable::install(&dir, false, &mut log)?;
        mkds_builder::runtime_pack::export(&source, out, Some(&toolchain), &mut log).map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("Export failed: {e}");
            1
        }
    }
}

fn main() -> eframe::Result<()> {
    // Linux: rustc runs the launcher as the linker of a game built against the precompiled runtime.
    if let Some(code) = mkds_builder::runtime_pack::link_shim() {
        std::process::exit(code);
    }
    portable::initialize();
    if let Some(out) = std::env::args().skip_while(|a| a != "--export-runtime").nth(1) {
        std::process::exit(export_runtime(Path::new(&out)));
    }
    // RecompLauncher's setup step: build the game without a window (see `recomp_prepare`).
    if std::env::args().any(|a| a == "--prepare") {
        std::process::exit(recomp_prepare());
    }
    if std::env::args().any(|a| a == "--play") && play_from_shortcut() {
        return Ok(());
    }
    // one launcher per data folder: a second one (e.g. Windows opening a mkdsrust:// link) hands over and exits
    let mut primary = None;
    if !std::env::args().any(|a| a == "--smoke-test") {
        let dir = data_dir();
        match instance::acquire(&dir) {
            Ok(instance::Role::Primary(p)) => primary = Some(p),
            Ok(instance::Role::Secondary) => {
                if instance::send(&dir, &link_arg().unwrap_or_default()).is_ok() {
                    return Ok(());
                }
            }
            Err(_) => {}
        }
    }
    let smoke_size = if std::env::args().any(|a| a == "--smoke-test") {
        std::env::var("MKDS_SMOKE_SIZE").ok().and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
        })
    } else {
        None
    };
    eframe::run_native(
        "MKDSrust",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!(
                        "../../assets/branding/icon.png"
                    ))
                    .expect("valid embedded window icon"),
                )
                // Linux: matches mkdsrust.desktop (see protocol.rs), which carries the icon on Wayland
                .with_app_id("mkdsrust")
                .with_inner_size(smoke_size.unwrap_or([1280., 800.]))
                .with_min_inner_size([1024., 640.]),
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(Launcher::new(cc, primary)))),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verbose_persists_and_legacy_build_dates_remain_readable() {
        let prefs = Preferences { verbose: true, last_build: "0".into(), ..Preferences::default() };
        let restored: Preferences = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(restored.verbose); assert_eq!(build_date(&restored.last_build), "1970-01-01T00:00:00Z");
        assert_eq!(build_date("SystemTime { tv_sec: 0, tv_nsec: 123 }"), "1970-01-01T00:00:00Z");
    }
    #[test]
    fn physical_key_names_match_builder() {
        assert_eq!(map_key(egui::Key::ArrowLeft), controls::key_index("Left"));
        assert_eq!(map_key(egui::Key::Num5), controls::key_index("Key5"));
        assert_eq!(map_key(egui::Key::Z), controls::key_index("Z"));
    }
    #[test]
    fn test_save_is_chosen_only_explicitly() {
        let env = play_env(false, false, None);
        assert!(borrow_env(&env).contains(&("MKDS_SAVE", None)), "an inherited MKDS_SAVE never leaks into the game");
        let env = play_env(false, false, Some(Path::new("t.unlocked.sav")));
        assert!(borrow_env(&env).contains(&("MKDS_SAVE", Some("t.unlocked.sav"))));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saves_ui::active_test_save(true, dir.path(), dir.path()), None, "no bundle, no test save");
        assert_eq!(saves_ui::active_test_save(false, dir.path(), dir.path()), None);
    }
    #[test]
    fn accuracy_defaults_off() {
        let p: Preferences = serde_json::from_str("{}").unwrap();
        assert!(!p.accuracy);
    }

    pub(crate) fn test_launcher(ctx: &egui::Context, dir: &Path) -> Launcher {
        Launcher {
            branding: ctx.load_texture(
                "test logo",
                egui::ColorImage::new([1, 1], Color32::WHITE),
                Default::default(),
            ),
            wizard: 0,
            prefs: Preferences::default(),
            dir: dir.into(),
            settings: Settings::default(),
            controls: Controls::default(),
            page: 0,
            catalog: Default::default(),
            playing: false,
            confirm_quit: false,
            info: None,
            title: String::new(),
            message: String::new(),
            rx: None,
            busy: false,
            log: "Build output".into(),
            capture: None,
            source_stamp: String::new(),
            smoke_frame: None,
            mods: Default::default(),
            saves: Default::default(),
            profiles: Default::default(),
            inbox: None,
        }
    }

    #[test]
    fn all_pages_render_and_capture_saves_shared_controls() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = test_launcher(&ctx, dir.path());
        for page in 0..7 {
            app.page = page;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1020., 820.),
                    )),
                    ..Default::default()
                },
                |ctx| app.draw(ctx),
            );
            assert!(!output.shapes.is_empty());
        }
        app.page = 2;
        app.capture = Some(0);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Q,
                    physical_key: Some(egui::Key::Q),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.draw(ctx),
        );
        assert_eq!(app.controls.describe(0), "Q");
        app.controls.save(&dir.path().join("controls.txt")).unwrap();
        assert_eq!(
            Controls::load_or_create(&dir.path().join("controls.txt"))
                .unwrap()
                .describe(0),
            "Q"
        );
    }

    #[test]
    fn child_environment_probe() {
        if let Some(path) = std::env::var_os("LAUNCHER_TEST_PROBE") {
            let values: Vec<_> = ["MKDS_HW_FS", "MKDS_HW_ARM7", "MKDS_HW_TIME", "MKDS_HW_SND"]
                .map(|k| std::env::var(k).unwrap_or_default())
                .into();
            std::fs::write(path, values.join(",")).unwrap();
        }
    }

    #[test]
    fn launch_overrides_only_child_environment() {
        let dir = tempfile::tempdir().unwrap();
        let exe = if cfg!(windows) { "probe.exe" } else { "probe" };
        std::fs::copy(std::env::current_exe().unwrap(), dir.path().join(exe)).unwrap();
        let manifest = serde_json::json!({"rom": {"path": "unused"}, "executable": exe, "launch_args": ["--exact", "tests::child_environment_probe", "--nocapture"]});
        std::fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
        let output = dir.path().join("result.txt");
        let output = output.to_str().unwrap();
        let before = std::env::var_os("MKDS_HW_FS");
        assert_eq!(
            build::launch_with_env(
                dir.path(),
                &[],
                &[
                    ("LAUNCHER_TEST_PROBE", Some(output)),
                    ("MKDS_HW_FS", Some("native")),
                    ("MKDS_HW_ARM7", None),
                    ("MKDS_HW_TIME", Some("native")),
                    ("MKDS_HW_SND", Some("exact")),
                ]
            )
            .unwrap(),
            0
        );
        assert_eq!(
            std::fs::read_to_string(output).unwrap(),
            "native,,native,exact"
        );
        assert_eq!(std::env::var_os("MKDS_HW_FS"), before);
    }
}

/// Where a build goes. An empty or new folder is used as is, and an earlier build is updated in place (its saves,
/// logs and mods are kept). A folder that holds other files (e.g. the Desktop) gets an `MKDSrust` subfolder; if
/// that name is taken by something else, " (2)", " (3)", ...
fn build_folder(chosen: &Path) -> PathBuf {
    let free = |p: &Path| std::fs::read_dir(p).map_or(true, |mut i| i.next().is_none());
    let is_build = |p: &Path| p.join("manifest.json").is_file();
    let base = if free(chosen) || is_build(chosen) {
        chosen.to_path_buf()
    } else {
        chosen.join("MKDSrust")
    };
    if free(&base) || is_build(&base) {
        return base;
    }
    let name = base.file_name().unwrap_or_default().to_string_lossy().into_owned();
    (2..)
        .map(|n| base.with_file_name(format!("{name} ({n})")))
        .find(|p| free(p))
        .unwrap()
}

#[cfg(test)]
mod rom_tests {
    use super::*;

    #[test]
    fn kept_copy_stands_in_for_a_moved_rom() {
        let d = tempfile::tempdir().unwrap();
        let original = d.path().join("Mario Kart DS.nds");
        std::fs::write(&original, b"rom").unwrap();
        assert_eq!(find_rom(d.path(), &original), Some(original.clone()));
        keep_rom(d.path(), &original).unwrap();
        keep_rom(d.path(), &original).unwrap(); // a second build keeps the first copy
        std::fs::remove_file(&original).unwrap();
        assert_eq!(find_rom(d.path(), &original), Some(kept_rom(d.path())));
        assert_eq!(std::fs::read(kept_rom(d.path())).unwrap(), b"rom");
        assert!(!kept_rom(d.path()).with_extension("partial").exists());
    }
}

#[cfg(test)]
mod build_folder_tests {
    use super::build_folder;

    #[test]
    fn picks_readable_folders() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        assert_eq!(build_folder(&root.join("new")), root.join("new"));
        std::fs::write(root.join("note.txt"), "x").unwrap();
        assert_eq!(build_folder(root), root.join("MKDSrust"));
        std::fs::create_dir(root.join("MKDSrust")).unwrap();
        std::fs::write(root.join("MKDSrust/manifest.json"), "{}").unwrap();
        assert_eq!(build_folder(root), root.join("MKDSrust"), "an earlier build is updated in place");
        assert_eq!(build_folder(&root.join("MKDSrust")), root.join("MKDSrust"));
        std::fs::remove_file(root.join("MKDSrust/manifest.json")).unwrap();
        std::fs::write(root.join("MKDSrust/notes.txt"), "not a build").unwrap();
        assert_eq!(build_folder(root), root.join("MKDSrust (2)"));
    }
}

fn path_warning(ui: &mut egui::Ui) {
    if cfg!(windows) && std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_string_lossy().chars().count() > 60)).unwrap_or(false) {
        ui.colored_label(Color32::YELLOW, "Long install path: move MKDSrust to a shorter folder like C:\\Games\\MKDSrust to avoid Windows path limits.");
    }
}
