//! The one window MKDSrust shows: the first start (choose the ROM, build) and the build after an update (from the
//! kept copy, without asking). It closes when the game is ready, and the game starts.
use crate::{build_game, Failure, Hack};
use eframe::egui::{self, Color32, RichText};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::Instant,
};

enum Msg {
    Step(f32, String),
    Log(String),
    Done(Result<PathBuf, Failure>),
}

enum Phase {
    /// Waiting for the ROM (with why the last one was refused).
    Choose(Option<String>),
    Building { rx: Receiver<Msg>, progress: f32, text: String, started: Instant },
    Failed { text: String, rom: PathBuf },
    /// A ROM hack could not be applied or built; the game itself still can.
    HackFailed(String),
    /// Built: the window closes and the game starts.
    Ready,
}

struct Setup {
    dir: PathBuf,
    phase: Phase,
    log: Vec<String>,
    logo: egui::TextureHandle,
    /// The built game, once ready: the window closes and `run` returns it.
    ready: std::rc::Rc<std::cell::RefCell<Option<PathBuf>>>,
    /// Rebuilding from the kept copy after an update (the window says so).
    update: bool,
    /// Building a ROM hack (F10 > System > ROM hacks) from the kept copy.
    hack: Option<Hack>,
}

const ORANGE: Color32 = Color32::from_rgb(242, 120, 83);
const TEAL: Color32 = Color32::from_rgb(86, 210, 193);

impl Setup {
    fn start(&mut self, rom: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let dir = self.dir.clone();
        let hack = self.hack.clone();
        self.log.clear();
        let log_file = dir.join("logs").join("build.log");
        let _ = std::fs::create_dir_all(log_file.parent().unwrap());
        std::thread::spawn(move || {
            let mut file = std::fs::File::create(&log_file).ok();
            let mut write = |line: &str| {
                if let Some(f) = &mut file {
                    let _ = std::io::Write::write_all(f, format!("{line}\n").as_bytes());
                }
            };
            let (step_tx, log_tx) = (tx.clone(), tx.clone());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                build_game(
                    &dir,
                    &rom,
                    hack.as_ref(),
                    &mut |p, t| {
                        let _ = step_tx.send(Msg::Step(p, t.to_string()));
                    },
                    &mut |l| {
                        write(&l);
                        let _ = log_tx.send(Msg::Log(l));
                    },
                )
            }))
            .unwrap_or_else(|_| Err(Failure::Stopped("The build stopped unexpectedly.".into())));
            let _ = tx.send(Msg::Done(result));
        });
        self.phase = Phase::Building { rx, progress: 0.0, text: "Starting".into(), started: Instant::now() };
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Phase::Building { rx, progress, text, .. } = &mut self.phase else { return };
        let mut done = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Step(p, t) => (*progress, *text) = (p.max(*progress), t),
                Msg::Log(l) => {
                    self.log.push(l);
                    if self.log.len() > 400 {
                        self.log.drain(..100);
                    }
                }
                Msg::Done(r) => done = Some(r),
            }
        }
        match done {
            Some(Ok(game)) => {
                *self.ready.borrow_mut() = Some(game);
                self.phase = Phase::Ready;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(Err(Failure::WrongRom(why))) if self.hack.is_none() => self.phase = Phase::Choose(Some(why)),
            Some(Err(Failure::WrongRom(why) | Failure::Hack(why))) => self.phase = Phase::HackFailed(why),
            Some(Err(Failure::Stopped(why))) => {
                let rom = crate::kept_rom(&self.dir);
                self.phase = Phase::Failed { text: why, rom };
            }
            None => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
        }
    }

    /// Back to the game itself: the choice in settings goes, and the game plays (built first when it must be).
    fn without_hack(&mut self, ctx: &egui::Context) {
        if let Some(path) = mkds_builder::settings::default_path() {
            if let Ok(mut s) = mkds_builder::settings::Settings::load_or_create(&path) {
                s.rom_hack = None;
                let _ = std::fs::write(&path, s.to_text());
            }
        }
        self.hack = None;
        if let Some(game) = crate::built_game(&self.dir) {
            *self.ready.borrow_mut() = Some(game);
            self.phase = Phase::Ready;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.start(crate::kept_rom(&self.dir));
        }
    }

    fn choose_rom(&mut self) {
        if let Some(rom) = rfd::FileDialog::new()
            .set_title("Your Mario Kart DS (USA or Europe) ROM")
            .add_filter("Nintendo DS ROM", &["nds", "zip"])
            .pick_file()
        {
            self.start(rom);
        }
    }

    fn details(&self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Details").show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(160.).stick_to_bottom(true).show(ui, |ui| {
                for line in &self.log {
                    ui.label(RichText::new(line).monospace().size(11.));
                }
            });
            if ui.button("Copy details").clicked() {
                ui.ctx().copy_text(self.log.join("\n"));
            }
        });
    }
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        // A ROM dropped on the window.
        if matches!(self.phase, Phase::Choose(_) | Phase::Failed { .. }) {
            if let Some(path) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone())) {
                self.start(path);
            }
        }
        // Closing during a build stops it, with everything it started.
        if matches!(self.phase, Phase::Building { .. }) && ctx.input(|i| i.viewport().close_requested()) {
            quit_with_children();
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(176., 44.)));
                ui.vertical(|ui| {
                    ui.add_space(4.);
                    ui.label(RichText::new("Mario Kart DS, rebuilt natively from your own ROM.").size(16.).strong());
                    ui.label(RichText::new("Your ROM stays on your computer. Nothing from Nintendo is downloaded or shared.").color(Color32::GRAY));
                });
            });
            ui.add_space(18.);
            let mut choose = false;
            let mut retry = None;
            let mut play_original = false;
            match &self.phase {
                Phase::Choose(why) => {
                    ui.label(RichText::new("Choose your Mario Kart DS (USA or Europe) ROM").size(18.).strong());
                    ui.add_space(4.);
                    ui.label("MKDSrust builds the game from your own cartridge dump (.nds, or a .zip with it; game code AMCE or AMCP, revision 0), once. \
                        The first build downloads a Rust compiler (a few hundred MB) and takes several minutes. \
                        After that, MKDSrust starts the game directly, and it never asks for your ROM again.");
                    if let Some(why) = why {
                        ui.add_space(6.);
                        ui.label(RichText::new(why).color(ORANGE));
                    }
                    ui.add_space(10.);
                    choose = ui.add(egui::Button::new(RichText::new("Choose ROM…").size(16.)).min_size(egui::vec2(180., 36.))).clicked();
                    ui.label(RichText::new("or drop it on this window").color(Color32::GRAY));
                }
                Phase::Building { progress, text, started, .. } => {
                    let title = match &self.hack {
                        Some(h) => format!("Building {}", h.name),
                        None if self.update => "Updating the game".into(),
                        None => "Building the game".into(),
                    };
                    ui.label(RichText::new(title).size(18.).strong());
                    ui.add_space(4.);
                    ui.label(if self.hack.is_some() {
                        "The ROM hack is applied to the copy of your ROM MKDSrust kept, then built like the game, once. It starts when it is done."
                    } else if self.update {
                        "This version of MKDSrust builds the game again, from the copy of your ROM it kept. The game starts when it is done."
                    } else {
                        "The game starts when it is done. You can keep using your computer."
                    });
                    ui.add_space(10.);
                    ui.add(egui::ProgressBar::new(*progress).show_percentage());
                    let secs = started.elapsed().as_secs();
                    ui.label(format!("{text} ({}:{:02})", secs / 60, secs % 60));
                    ui.add_space(6.);
                    ui.label(RichText::new("Closing this window stops the build.").color(Color32::GRAY));
                    self.details(ui);
                }
                Phase::HackFailed(why) => {
                    ui.label(RichText::new("The ROM hack can't be played").size(18.).strong().color(ORANGE));
                    ui.add_space(4.);
                    ui.label(why);
                    ui.label("ROM hacks that change the game's code a lot may not build yet. The game itself is unchanged.");
                    ui.add_space(10.);
                    play_original = ui.add(egui::Button::new(RichText::new("Play the game without it").size(16.)).min_size(egui::vec2(220., 36.))).clicked();
                    ui.label(RichText::new(format!("The full log is in {}.", self.dir.join("logs").join("build.log").display())).color(Color32::GRAY));
                    self.details(ui);
                }
                Phase::Ready => {
                    ui.label(RichText::new("Starting the game…").size(18.).strong());
                }
                Phase::Failed { text, rom } => {
                    ui.label(RichText::new("The build stopped").size(18.).strong().color(ORANGE));
                    ui.add_space(4.);
                    ui.label(text);
                    ui.add_space(10.);
                    ui.horizontal(|ui| {
                        if rom.is_file() && ui.button("Try again").clicked() {
                            retry = Some(rom.clone());
                        }
                        choose = ui.button("Choose another ROM…").clicked();
                    });
                    ui.label(RichText::new(format!("The full log is in {}.", self.dir.join("logs").join("build.log").display())).color(Color32::GRAY));
                    self.details(ui);
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.label(RichText::new(format!("MKDSrust {}", env!("CARGO_PKG_VERSION"))).small().color(TEAL));
            });
            if play_original {
                self.without_hack(ctx);
            } else if let Some(rom) = retry {
                self.start(rom);
            } else if choose {
                self.choose_rom();
            }
        });
    }
}

/// Ends this program and everything it started (Cargo and the compiler during a build), so no build keeps running
/// in the background and holding the build cache.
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

/// Shows the window: builds from `rom` right away when there is one, else asks for it. Returns the built game, or
/// `None` when the window was closed first.
pub fn run(dir: PathBuf, rom: Option<PathBuf>) -> Option<PathBuf> {
    window(dir, rom, None)
}

/// Builds `hack` from the kept copy of the ROM, in the same window. Returns its built game (or the game itself, when
/// the player chose to play without it), or `None` when the window was closed first.
pub fn run_hack(dir: PathBuf, hack: Hack) -> Option<PathBuf> {
    let rom = crate::kept_rom(&dir);
    window(dir, Some(rom), Some(hack))
}

fn window(dir: PathBuf, rom: Option<PathBuf>, hack: Option<Hack>) -> Option<PathBuf> {
    let ready = std::rc::Rc::new(std::cell::RefCell::new(None));
    let result = ready.clone();
    // A game built by an earlier version is there: this is the build after an update.
    let update = hack.is_none() && crate::kept_rom(&dir).is_file() && rom.as_deref() == Some(crate::kept_rom(&dir).as_path());
    let _ = eframe::run_native(
        "MKDSrust",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../assets/branding/icon.png")).expect("valid embedded icon"))
                .with_app_id("mkdsrust")
                .with_inner_size([720., 460.])
                .with_min_inner_size([560., 380.])
                .with_drag_and_drop(true),
            ..Default::default()
        },
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let image = image::load_from_memory(include_bytes!("../../assets/branding/logo_dark.png")).expect("valid logo").to_rgba8();
            let logo = cc.egui_ctx.load_texture(
                "MKDSrust logo",
                egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], &image),
                egui::TextureOptions::LINEAR,
            );
            let mut app = Setup { dir, phase: Phase::Choose(None), log: Vec::new(), logo, ready, update, hack };
            if let Some(rom) = rom {
                app.start(rom);
            }
            Ok(Box::new(app))
        }),
    );
    result.borrow_mut().take()
}
