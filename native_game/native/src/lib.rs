//! Native host for the locally generated game. Call `run` with the generated lift table.
// MKDS_COUCH_NATIVE_V08
mod couch_native;
mod audio;
/// Serialises SDL_Init / SDL_InitSubSystem between the window thread and the audio output.
#[cfg(feature = "sdl")]
pub(crate) static SDL_INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
mod guest_sfx;
mod menu;
pub mod saves;
pub mod assets;
pub mod gpu;
mod pad;
mod touch;
#[cfg(target_os = "android")]
pub mod android;
pub mod window;
pub mod arrange;
mod script;
mod mods;
mod watch;
pub mod race;
mod scripting;
use mkds_builder::controls::{self, Controls};
use mkds_builder::settings::{Layout, Renderer, Settings};
use window::HostLink;
use recomp::{boot::session::Session, dispatch::Dispatcher, mem::Lifted, rt::Mem};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, mpsc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default, Debug, Clone)]
pub struct Options {
    pub save_rom_sha1: Option<String>,
    /// Explicit oracle fallback for ARM7 integration diagnostics; never enable in acceptance.
    pub diagnostic_arm7_interpreter: bool,
    pub headless: bool,
    pub mute: bool,
    pub instruction_limit: Option<u64>,
    pub frame_limit: Option<u64>,
    pub capture_dir: Option<PathBuf>,
    /// Write the renderer input (`MKSNAP01`) every `snapshot_every` frames into this folder (local diagnostics:
    /// snapshots contain game graphics).
    pub snapshots: Option<PathBuf>,
    pub snapshot_every: Option<u64>,
    /// Diagnostics: first hardware frame `--snapshots` writes (default 0).
    pub snapshot_from: u64,
    pub input_script: Option<PathBuf>,
    pub gx_trace: Option<PathBuf>,
    /// Print once per second: emulated vs wall time, frames presented/rendered, audio underruns.
    pub stats: bool,
    /// Write every button change as `wall_s,guest_frame,guest_s,buttons` (diagnoses double/missed taps).
    pub input_log: Option<PathBuf>,
    /// Keyboard controls file (default: the user's `controls.txt`, see `mkds_builder::controls`).
    pub controls: Option<PathBuf>,
    /// `--renderer software|gpu`; `None` = from `settings.txt`. Software is the block 1 CPU renderer (the GPU's reference).
    pub software_renderer: Option<bool>,
    /// `--scale N`: 3D and screen resolution as a multiple of the DS's 256x192 (GPU renderer, 1-8).
    pub scale: Option<u32>,
    /// `--race SPEC`: skip the menus and start a race (see `race.rs`).
    pub race: Option<race::RaceSpec>,
    /// `--list-courses`: print the game's course table (id and internal name) and exit.
    pub list_courses: bool,
    /// `--script FILE` (repeatable): Luau scripts to run (see `scripting.rs`), besides enabled mods' scripts.
    pub scripts: Vec<PathBuf>,
    /// Code mods compiled into this build (their ids, from the repository's `Mods/` folder), set by the generated
    /// `main`. A mod's features and settings exist only when it is listed here.
    pub mods: Vec<String>,
    /// `--widescreen off|16:10|16:9|21:9`: overrides `settings.txt` for one run (needs the Widescreen mod).
    pub widescreen: Option<mkds_builder::settings::Widescreen>,
}

impl Options {
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut result = Self::default();
        result.stats = std::env::var("MKDS_VERBOSE").as_deref() == Ok("1");
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--headless" => result.headless = true,
                "--race" => result.race = Some(race::RaceSpec::parse(&args.next().ok_or("--race needs a spec, e.g. course=1,character=0")?)?),
                "--list-courses" => result.list_courses = true,
                "--script" => result.scripts.push(args.next().ok_or("--script needs a .luau file")?.into()),
                "--widescreen" => {
                    let value = args.next().ok_or("--widescreen needs off, 16:10, 16:9 or 21:9")?;
                    result.widescreen = Some(
                        mkds_builder::settings::Widescreen::parse(&value)
                            .ok_or("--widescreen needs off, 16:10, 16:9 or 21:9")?,
                    );
                }
                "--mute" => result.mute = true,
                "--stats" => result.stats = true,
                "--diagnostic-arm7-interpreter" => result.diagnostic_arm7_interpreter = true,
                "--renderer" => match args.next().as_deref() {
                    Some("gpu") => result.software_renderer = Some(false),
                    Some("software") => result.software_renderer = Some(true),
                    _ => return Err("--renderer needs gpu or software".into()),
                },
                "--scale" => {
                    let n = positive(args.next(), "--scale")?;
                    if n > 8 {
                        return Err("--scale must be 1-8".into());
                    }
                    result.scale = Some(n as u32);
                }
                "--controls" => {
                    result.controls = Some(args.next().ok_or("--controls needs a file path")?.into())
                }
                "--input-log" => {
                    result.input_log =
                        Some(args.next().ok_or("--input-log needs a file path")?.into())
                }
                "--instructions" => {
                    result.instruction_limit = Some(positive(args.next(), "--instructions")?)
                }
                "--frames" => result.frame_limit = Some(positive(args.next(), "--frames")?),
                "--snapshots" => {
                    result.snapshots = Some(args.next().ok_or("--snapshots needs a directory")?.into())
                }
                "--snapshot-from" => {
                    result.snapshot_from = args.next().and_then(|s| s.parse().ok()).ok_or("--snapshot-from needs a frame")?
                }
                "--snapshot-every" => {
                    result.snapshot_every = Some(positive(args.next(), "--snapshot-every")?)
                }
                "--capture" => {
                    result.capture_dir =
                        Some(args.next().ok_or("--capture needs a directory")?.into())
                }
                "--input-script" => {
                    result.input_script =
                        Some(args.next().ok_or("--input-script needs a CSV path")?.into())
                }
                "--gx-trace" => {
                    result.gx_trace =
                        Some(args.next().ok_or("--gx-trace needs a file path")?.into())
                }
                _ => return Err(format!("Unknown runtime option: {arg}")),
            }
        }
        if result.headless && result.instruction_limit.is_none() {
            return Err("--headless requires --instructions as a finite diagnostic bound".into());
        }
        Ok(result)
    }
}

/// Once-per-second host pacing diagnostics (`--stats`).
struct PacingStats {
    wall_mark: Instant,
    emulated_mark: Duration,
    frame_mark: u64,
    rendered: u64,
    presented: u64,
    parity_ok: u64,
    /// Time the emulation thread spent copying render snapshots this interval.
    snapshot_time: Duration,
    render_time: Duration,
    /// 3D raster, 2D engine A (+3D layer), 2D engine B, accumulated this interval.
    parts: [Duration; 3],
    audio_mark: (u64, u64),
    /// (lifted, interpreted, overlay) ARM9 instruction counters at the last report.
    instr_mark: (u64, u64, u64),
}

impl PacingStats {
    fn new(start: Instant) -> Self {
        Self {
            wall_mark: start,
            emulated_mark: Duration::ZERO,
            frame_mark: 0,
            rendered: 0,
            presented: 0,
            parity_ok: 0,
            snapshot_time: Duration::ZERO,
            render_time: Duration::ZERO,
            parts: [Duration::ZERO; 3],
            audio_mark: (0, 0),
            instr_mark: (0, 0, 0),
        }
    }

    fn report(
        &mut self,
        emulated: Duration,
        frame: u64,
        audio: Option<(u64, u64, usize)>,
        instr: (u64, u64, u64),
        link: &window::HostLink,
    ) {
        let wall = self.wall_mark.elapsed();
        if wall < Duration::from_secs(1) {
            return;
        }
        let (gpu_2d, gpu_frames, uploaded) = link.take_2d_stats();
        if gpu_frames != 0 {
            eprintln!("[stats] GPU 2D upload + compose submission CPU {:.3} ms/frame, {:.1} KiB/frame, {} frames", avg_ms(gpu_2d, gpu_frames), uploaded as f64 / 1024.0 / gpu_frames as f64, gpu_frames);
        }
        let emu = emulated.saturating_sub(self.emulated_mark);
        let (dl, di, dov) = (
            instr.0 - self.instr_mark.0,
            instr.1 - self.instr_mark.1,
            instr.2 - self.instr_mark.2,
        );
        self.instr_mark = instr;
        let frames = frame.saturating_sub(self.frame_mark);
        let audio_text = audio.map_or(String::from("muted"), |(u, d, queued)| {
            let s = format!(
                "underruns +{} dropped +{} queued {}",
                u - self.audio_mark.0,
                d - self.audio_mark.1,
                queued
            );
            self.audio_mark = (u, d);
            s
        });
        eprintln!(
            "[stats] emulated {:.2}s in wall {:.2}s (speed {:.0}%), frames {} ({:.1}/s), presented {}, rendered {} (avg {:.1} ms: 3D {:.1}, 2D-A {:.1}, 2D-B {:.1}), audio {}, parity checks ok {}, snapshot {:.1} ms/s, ARM9 M-instr lifted {:.1} interpreted {:.2} overlay {:.2}",
            emu.as_secs_f64(),
            wall.as_secs_f64(),
            100.0 * emu.as_secs_f64() / wall.as_secs_f64(),
            frames,
            frames as f64 / wall.as_secs_f64(),
            self.presented,
            self.rendered,
            avg_ms(self.render_time, self.rendered),
            avg_ms(self.parts[0], self.rendered),
            avg_ms(self.parts[1], self.rendered),
            avg_ms(self.parts[2], self.rendered),
            audio_text,
            self.parity_ok,
            self.snapshot_time.as_secs_f64() * 1000.0 / wall.as_secs_f64(),
            dl as f64 / 1e6,
            di as f64 / 1e6,
            dov as f64 / 1e6
        );
        self.wall_mark = Instant::now();
        self.emulated_mark = emulated;
        self.frame_mark = frame;
        self.rendered = 0;
        self.presented = 0;
        self.snapshot_time = Duration::ZERO;
        self.render_time = Duration::ZERO;
        self.parts = [Duration::ZERO; 3];
    }
}

fn avg_ms(total: Duration, n: u64) -> f64 {
    if n == 0 { 0.0 } else { total.as_secs_f64() * 1000.0 / n as f64 }
}

// The core owns all rendering; the host only transports snapshots and presents pixels.

/// A finished render job: the frame for the window and its CPU cost (total; 3D, 2D-A, 2D-B).
struct Done {
    frame: window::Frame,
    took: Duration,
    parts: [Duration; 3],
}

/// Spawns the render worker. `busy` is set by the caller when it submits a job and cleared here
/// when the frame is done, so at most one frame is ever in flight (a busy worker means "skip").
fn spawn_renderer(
    busy: Arc<AtomicBool>,
    gpu: bool,
) -> (mpsc::Sender<recomp::machine::FrameJob>, mpsc::Receiver<Done>) {
    let (job_tx, job_rx) = mpsc::channel::<recomp::machine::FrameJob>();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        keep_to_cores(Role::Worker);
        let mut capture = recomp::machine::CaptureCarry::default();
        let mut background = false;
        // Engine B's screen shown small: the quarter of its records made last, once the window has a whole set.
        let (mut quarter, mut small_b) = (0, false);
        let mut texture_banks = (Vec::new(), Vec::new());
        let mut texture_memory = (0u64, Arc::new((Vec::new(), Vec::new())));
        for job in job_rx {
            // The polygon list is put in drawing order here, not on the emulation thread.
            let job = job.finish();
            let done = if gpu {
                // Ownership transfer only: raw inputs are decoded and composed by the window's GPU.
                // Where the compositor draws from CPU-made split records, they are made here, off the window thread
                // and at a lower priority than the emulation (`took` and the engine A stage cost report it).
                let request = gpu::compose::CPU_SPLITS.load(Ordering::Acquire);
                let started = std::time::Instant::now();
                small_b &= request & 5 == 5; // the window keeps no records while it does not ask for them
                // The 3D layer's triangles, where the window's renderer asks for them: made beside the records.
                let wanted = gpu::Geometry::wanted();
                let (splits, geometry) = std::thread::scope(|scope| {
                    let snap = &*job;
                    let geometry = wanted.map(|(margin, zoom)| scope.spawn(move || gpu::Geometry::of(snap, margin, zoom)));
                    let splits = (request & 1 != 0).then(|| {
                        if !std::mem::replace(&mut background, true) {
                            below_normal_priority();
                        }
                        // The emulation has a core to itself; the window thread's is shared (it is idle most of a frame,
                        // and these threads give way to it).
                        let threads = cores().saturating_sub(1).max(1);
                        // Engine B's screen shown small (bit 2): a quarter of its records a frame, into the last whole set.
                        use recomp::gfx2d::{SPLIT_BAND, SPLIT_BANDS};
                        let small = request & 4 != 0 && small_b;
                        let bands = if small {
                            quarter = (quarter + 1) % 4;
                            quarter * SPLIT_BANDS / 4..(quarter + 1) * SPLIT_BANDS / 4
                        } else {
                            0..SPLIT_BANDS
                        };
                        // The 3D renderer's texture memory, compared and assembled here instead of on the window thread
                        // (banks nothing wrote to are the same shared bytes: nothing to compare).
                        let cnt = &job.io[0x240..0x247];
                        if texture_banks.0 != cnt || texture_banks.1[..] != job.vram[..7] {
                            texture_banks = (cnt.to_vec(), job.vram[..7].to_vec());
                            texture_memory = (texture_memory.0 + 1, Arc::new(job.texture_memory()));
                        }
                        let memory = texture_memory.clone();
                        let (a, part) = job.splits_spread_engines(request & 2 != 0, threads, bands.clone());
                        small_b = request & 4 != 0 && part.is_some();
                        let b = part.map(|part| (bands.start * SPLIT_BAND, part));
                        (request & 2 != 0, a, b, memory)
                    });
                    (splits, geometry.and_then(|made| made.join().ok()))
                });
                let took = started.elapsed();
                let (splits, texture_memory) = match splits {
                    Some((spread, a, b, memory)) => (Some((spread, a, b)), Some(memory)),
                    None => (None, None),
                };
                Done { frame: window::Frame::Gpu(Box::new(window::GpuFrame { snap: job, splits, texture_memory, geometry })), took, parts: [Duration::ZERO, took, Duration::ZERO] }
            } else {
                // The SDL window's machines (handhelds: several small cores) draw the software frame on the cores the
                // emulation leaves free; MKDS_SOFT_THREADS sets the number anywhere (1 = this thread alone).
                let threads = *SOFT_THREADS.get_or_init(|| {
                    std::env::var("MKDS_SOFT_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
                        if cfg!(feature = "sdl") { std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)) } else { 1 }
                    }).max(1)
                });
                let mut done = if threads > 1 {
                    if !std::mem::replace(&mut background, true) {
                        below_normal_priority();
                    }
                    job.screens_threaded(threads)
                } else {
                    job.screens_profiled()
                };
                capture.apply(&job, &mut done.pixels);
                drop(job);
                Done { frame: window::Frame::Pixels(done.pixels), took: done.took, parts: done.parts }
            };
            let _ = done_tx.send(done);
            busy.store(false, Ordering::Release);
        }
    });
    (job_tx, done_rx)
}

/// Threads the software renderer draws a frame on.
static SOFT_THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// Lets the calling thread, and the threads it starts from now on, run only when the others leave a core free:
/// drawing must never slow the emulation (on a handheld's four small cores it did, by a tenth).
fn below_normal_priority() {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // SAFETY: a plain C library call; on Linux, PRIO_PROCESS (0) with id 0 sets the calling thread's nice value.
        // 19: at 10 a drawing thread still took a tenth of the core it shared with the emulation.
        unsafe { setpriority(0, 0, 19) };
    }
}

/// Puts the calling thread (the emulation) ahead of the others where the system allows it (a handheld's firmware
/// runs games as root): the window and drawing threads then share what it leaves, not the other way round.
pub(crate) fn above_normal_priority() {
    #[cfg(all(target_os = "linux", feature = "sdl"))]
    {
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // SAFETY: as in `below_normal_priority`; refused without the privilege, which changes nothing.
        unsafe { setpriority(0, 0, -5) };
    }
}

/// The cores of this machine, counted before any thread was kept to some of them ([`keep_to_cores`]).
pub(crate) fn cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// The threads that share a handheld's cores.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "sdl"), allow(dead_code))]
pub(crate) enum Role {
    /// The emulation: the game itself.
    Game,
    /// The window thread: the GPU driver's work.
    Window,
    /// The render worker and its helpers: the 2D records.
    Worker,
    /// The sound device's thread, which SDL starts from the game's thread (and so on its core).
    Sound,
}

/// On a handheld with four equal cores (the SDL window's machines), gives the calling thread cores of its own:
/// the game the last one, the window thread the second, the render worker and its helpers every one but the
/// game's (the first also takes the device's interrupts), the sound device's thread the first and third (it
/// inherited the game's core, and took a twentieth of it in the scenes where the game needs all of it). Left to
/// the scheduler, the three kept moving onto each other's cores and the game - the one that must keep its pace -
/// lost a sixth of its time to that; kept off its core, a race draws 52-55 frames a second where it drew 30-45.
/// `MKDS_PIN_GAME` / `MKDS_PIN_WINDOW` / `MKDS_PIN_WORKER` / `MKDS_PIN_SOUND` (a hexadecimal mask of cores,
/// 0 = any) say otherwise. Threads the caller starts afterwards inherit its cores.
pub(crate) fn keep_to_cores(role: Role) {
    let cores = cores();
    #[cfg(target_os = "linux")]
    {
        let (name, usual) = match role {
            Role::Game => ("MKDS_PIN_GAME", 8u64),
            Role::Window => ("MKDS_PIN_WINDOW", 2),
            Role::Worker => ("MKDS_PIN_WORKER", 7),
            Role::Sound => ("MKDS_PIN_SOUND", 5),
        };
        let asked = std::env::var(name).ok().and_then(|v| u64::from_str_radix(v.trim(), 16).ok());
        let mask = asked.unwrap_or(if cfg!(feature = "sdl") && cores == 4 { usual } else { 0 });
        if mask != 0 {
            unsafe extern "C" {
                fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
            }
            // SAFETY: a plain C library call with a mask of the size given; 0 = the calling thread.
            if unsafe { sched_setaffinity(0, 8, &mask) } != 0 {
                eprintln!("[cores] {name} = {mask:x} refused");
            }
        }
    }
    let _ = (role, cores);
}

/// 3D on both screens (course intros): the game draws the two screens in turn, and the one it is not drawing
/// shows what display capture kept of the frame before. True for a frame whose top screen is that kept image:
/// without the frame before it drawn, it would show an older picture or none (black).
fn top_screen_is_captured(snap: &recomp::machine::RenderSnapshot) -> bool {
    snap.capture_bank().is_some() && !snap.a_top() && (2..4).any(|bank| snap.engine_b_shows(bank))
}

/// How many of the game's frames are drawn while the game itself struggles to run at full speed (slow
/// handhelds): every frame normally, every second one as soon as the game is late, and fewer still - down to
/// one in `DrawPace::MOST` - for as long as it keeps falling further behind.
#[derive(Default)]
struct DrawPace {
    /// One frame in `every + 1` is drawn while the game is late.
    every: u64,
    /// The newest frame counted, and how many were counted in this window.
    frame: u64,
    counted: u32,
    /// How late the game was when the window began; `slipped` is the lateness the clock has forgiven.
    began: Duration,
    slipped: Duration,
    calm: u32,
}

impl DrawPace {
    const MOST: u64 = 6;
    const WINDOW: u32 = 20;
    /// Lateness gained in a window that makes fewer frames drawn, and lateness from which every other frame is
    /// left out at once. Leaving a frame out saves the emulation only its own share of a drawn frame (the copy
    /// the display latch takes), so it is for a game that really falls behind: the sound has a tenth of a second
    /// queued and does not notice less. With 3 ms and 2 ms a handheld drew 30-45 frames a second of a course
    /// intro and a race's start that it runs at full speed drawing 50-60.
    const LOST: Duration = Duration::from_millis(8);
    const LATE: Duration = Duration::from_millis(6);

    /// Whether this frame is left undrawn. `since` is how many frames ago the last one was drawn.
    fn skip(&mut self, frame: u64, lag: Duration, since: u64) -> bool {
        let late = lag + self.slipped;
        if frame != self.frame {
            self.frame = frame;
            self.counted += 1;
            if self.counted >= Self::WINDOW {
                // About a third of a second: losing `LOST` in it is under 98% speed.
                if late > self.began + Self::LOST {
                    self.every = (self.every + 1).min(Self::MOST - 1);
                    self.calm = 0;
                } else {
                    self.calm += 1;
                    if self.calm >= 3 && (late <= self.began || lag <= Duration::from_millis(2)) {
                        self.every = self.every.saturating_sub(1);
                        self.calm = 0;
                    }
                }
                self.counted = 0;
                self.began = late;
            }
        }
        let every = if lag > Self::LATE { self.every.max(1) } else { self.every };
        since <= every
    }
}

fn positive(value: Option<String>, flag: &str) -> Result<u64, String> {
    value
        .and_then(|s| s.parse().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("{flag} needs a positive integer"))
}

#[derive(Debug)]
pub struct RunReport {
    pub arm7_lifted_cycles: u64,
    pub arm7_interpreted_instructions: u64,
    pub instructions: u64,
    pub lifted_instructions: u64,
    pub interpreted_instructions: u64,
    pub frames: u64,
    pub arm9_pc: u32,
    pub arm7_pc: u32,
    pub overlay_instructions: u64,
}

/// Run the exact user-ROM image with the caller's locally generated lift table.
/// The caller validates the ROM hash against generation provenance before calling.
/// Run using only verified loose assets; the source ROM is not accessed.
pub fn run_from_assets(
    path: &std::path::Path,
    expected_rom_sha256: &str,
    expected_assets_sha256: &str,
    table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    options: Options,
) -> Result<RunReport, String> {
    let assets = assets::load(path, expected_rom_sha256, expected_assets_sha256)?;
    let mut options = options;
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path.join("manifest.json")).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    options.save_rom_sha1 = Some(manifest["rom"]["sha1"].as_str().ok_or("Assets lack original ROM SHA-1; rebuild the bundle")?.to_string());
    eprintln!("Verified loose assets; manifest sha256={}", assets.manifest_sha256);
    run_with_signatures(&assets.card, &assets.arm9, table, signatures, options)
}

pub fn run(
    rom: &[u8],
    image: &[u8],
    table: &'static [Lifted],
    options: Options,
) -> Result<RunReport, String> {
    run_with_signatures(rom, image, table, &[], options)
}

/// Dual-CPU integration entry. Supply the verified cycle-charged ARM7 table.
pub fn run_from_assets_dual(
    path: &std::path::Path,
    expected_rom_sha256: &str,
    expected_assets_sha256: &str,
    table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    table7: &'static [Lifted],
    options: Options,
) -> Result<RunReport, String> {
    let assets = assets::load(path, expected_rom_sha256, expected_assets_sha256)?;
    let mut options = options;
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path.join("manifest.json")).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    options.save_rom_sha1 = Some(manifest["rom"]["sha1"].as_str().ok_or("Assets lack original ROM SHA-1; rebuild the bundle")?.to_string());
    eprintln!("Verified loose assets; manifest sha256={}", assets.manifest_sha256);
    run_with_dual_tables(&assets.card, &assets.arm9, table, signatures, table7, options)
}

pub fn run_with_dual_tables(
    rom: &[u8], image: &[u8], table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    table7: &'static [Lifted], options: Options,
) -> Result<RunReport, String> {
    if table7.is_empty() { return Err("Dual-CPU execution requires an ARM7 lift table".into()); }
    run_internal(rom, image, table, signatures, Some(table7), options)
}

/// Generated games pass their exact-ROM `lifted::SEGMENT_SIGS` to enable verified overlays.
pub fn run_with_signatures(
    rom: &[u8],
    image: &[u8],
    table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    options: Options,
) -> Result<RunReport, String> {
    run_internal(rom, image, table, signatures, None, options)
}

fn run_internal(
    rom: &[u8], image: &[u8], table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    table7: Option<&'static [Lifted]>, options: Options,
) -> Result<RunReport, String> {
    recomp::player_defaults();
    let mut options = options;
    // This runs only in the player. The independent acceptance driver never enters here.
    let mut modded_card = None;
    if mods::allowed(options.headless) {
        if let Some(game) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
            if !mkds_builder::modpkg::enabled(&game).is_empty() {
                // Saves belong to the original cartridge even when the virtual files change.
                options.save_rom_sha1.get_or_insert_with(|| mkds_builder::rom::sha1(rom));
                let mut card = rom.to_vec();
                match mods::apply(&mut card, &game, &mut |s| eprintln!("{s}")) {
                    Ok(()) => modded_card = Some(card),
                    Err(e) => eprintln!("[mods] overlay skipped: {e}"),
                }
            }
        }
    } else { eprintln!("[mods] disabled (exact timing, diagnostics, or MKDS_NO_MODS=1)"); }
    let rom = modded_card.as_deref().unwrap_or(rom);
    if options.headless && options.instruction_limit.is_none() {
        return Err("Headless diagnostics require a finite instruction limit".into());
    }
    if options.headless {
        return emulate(rom, image, table, signatures, table7, &options, None, Bindings::from(&Controls::default()));
    }
    let bindings = load_bindings(&options)?;
    let title = bindings.title.clone();
    let mut settings = load_settings()?;
    if let Some(w) = options.widescreen {
        settings.widescreen = w;
    }
    let mut options = options;
    // Built-in mods: only the ones switched on in settings.txt (F10 > Mods, or the launcher). Without that line the
    // game is vanilla, whatever was chosen at build time.
    options.mods = settings.mods.clone().unwrap_or_default();
    // F10 > System > Exact DS hardware timing: the hardware paths instead of the native ones, no built-in mods. Set
    // before the game thread starts, which reads these once.
    if settings.accuracy {
        for key in ["MKDS_HW_FS", "MKDS_HW_ARM7", "MKDS_HW_TIME", "MKDS_HW_SND"] {
            // SAFETY: still single-threaded here; nothing else reads or writes the environment yet.
            unsafe { std::env::set_var(key, "exact") };
        }
        options.mods.clear();
    }

    // Couch (split screen) arranges its players in Widescreen's Combined picture: it needs that mod.
    if options.mods.iter().any(|m| m == "couch") && !options.mods.iter().any(|m| m == "widescreen") {
        options.mods.push("widescreen".into());
    }
    if let (Some(ip), None) = (settings.wfc_dns, std::env::var_os("MKDS_WFC_DNS")) {
        // SAFETY: before any other thread exists (as in `switch_on_mods`).
        unsafe { std::env::set_var("MKDS_WFC_DNS", ip.to_string()) };
    }
    switch_on_mods(&options.mods);
    options.software_renderer = Some(options.software_renderer.unwrap_or(settings.renderer == Renderer::Software));
    let display = window::Display {
        settings: settings.clone(),
        controls_path: options.controls.clone().or_else(controls::default_path),
        scale: options.scale.or(settings.scale),
        smooth: settings.smooth,
        side_by_side: settings.layout == Layout::SideBySide,
        // RecompLauncher's Big Picture mode (couch, controller, Steam Deck) starts full screen.
        fullscreen: settings.fullscreen || std::env::var("RECOMPLAUNCHER_MODE").as_deref() == Ok("bigpicture"),
        texture_pack: settings.texture_pack.clone(),
        dump_textures: settings.dump_textures.clone(),
        widescreen_mod: options.mods.iter().any(|m| m == "widescreen"),
        mods_on: options.mods.clone(),
        icon: window::banner_icon(rom),
    };
    // The window needs the main thread; the game runs on a second one and meets it through `HostLink`.
    if couch_native::enabled() && (!display.widescreen_mod || options.software_renderer == Some(true)) {
        return Err("Couch (split screen) needs the GPU renderer: set Renderer = GPU in Settings.".into());
    }
    window::run(&title, display, move |link, slot| {
        recomp::hle7::couch_set_slot(slot as u8);
        // MKDS_COUCH_V09: guest audio goes to the host's mixer.
        let player_options = options.clone();
        emulate(rom, image, table, signatures, table7, &player_options, Some(link), bindings.clone())
    })?
}

/// The built-in mods that bring game-side services switch them on here, before the window and game threads start.
/// Couch (vbinot100's split screen) reads its switches from the environment (as in MKDSrust-Couch): local
/// wireless between the players' games, the couch session, and its data folder (join traces, players' saves).
/// Camera (vbinot100's zoom and rear view) is off unless its mod is on. Local network play runs the same emulated
/// wireless over the network instead (`MKDS_LAN`); Couch, which keeps its players on this PC, takes precedence.
fn switch_on_mods(mods: &[String]) {
    let on = |id: &str| mods.iter().any(|m| m == id);
    crate::gpu::three_d::camera_zoom::set_enabled(on("camera"));
    if on("couch") {
        let data = mkds_builder::paths::data_dir()
            .or_else(|| mkds_builder::settings::default_path().and_then(|p| p.parent().map(|p| p.to_path_buf())))
            .map(|d| d.join("couch"));
        // SAFETY: called once at start-up, before the window, audio and game threads exist.
        unsafe {
            std::env::set_var("MKDS_COUCH_NATIVE", "1");
            std::env::set_var("MKDS_LOCAL_WM", "1");
            if std::env::var_os("MKDS_COUCH_DATA").is_none() {
                if let Some(d) = data {
                    std::env::set_var("MKDS_COUCH_DATA", d);
                }
            }
        }
    } else if on("lan") {
        // SAFETY: as above, before any other thread exists.
        unsafe {
            std::env::set_var("MKDS_LOCAL_WM", "1");
            std::env::set_var("MKDS_LAN", "1");
        }
        eprintln!("Local network play: groups on this network show in Multiplayer (UDP port 28471).");
    }
    if on("online") && !on("couch") {
        // The console's WFC settings and MAC, kept with the saves (WFC servers know a player by them).
        let file = mkds_builder::settings::save_folder().map(|d| d.join("wfc.bin"));
        // SAFETY: as above, before any other thread exists.
        unsafe {
            std::env::set_var("MKDS_LOCAL_WM", "1");
            std::env::set_var("MKDS_ONLINE", "1");
            if let (Some(f), None) = (file, std::env::var_os("MKDS_WFC_FILE")) { std::env::set_var("MKDS_WFC_FILE", f); }
        }
        eprintln!("Online play: Nintendo WFC through {} (DNS {}).",
            if recomp::hle7::wfc::dns() == recomp::hle7::wfc::WIILINK_DNS { "WiiLink WFC" } else { "a custom server" },
            recomp::hle7::wfc::dns());
    }
}

#[allow(clippy::too_many_arguments)]
fn emulate(
    rom: &[u8], image: &[u8], table: &'static [Lifted],
    signatures: &'static [recomp::residency::SegmentSig],
    table7: Option<&'static [Lifted]>, options: &Options, window: Option<Arc<HostLink>>, bindings: Bindings,
) -> Result<RunReport, String> {
    // Never pick the first of several overlapping overlays. Until residency is tracked,
    // they execute from actual guest memory via the interpreter and count as fallback.
    let resident: Vec<_> = table
        .iter()
        .map(|l| l.segment)
        .filter(|s| *s == "arm9_main" || *s == "bios9" || s.starts_with("arm9_autoload"))
        .collect();
    let dispatcher = Dispatcher::with_loaded(table, &resident);
    dispatcher.set_natives(recomp::native::selected());
    let slot = window.as_ref().map_or(0, |w| w.slot);
    // MKDS_COUCH_V09_SFX: never touch the shared assets or J1's ROM.
    let guest_rom = if couch_native::enabled() && slot != 0 && !options.mute && !options.headless {
        match guest_sfx::silence_music(rom) {
            Ok(card) => Some(card),
            Err(e) => { eprintln!("[couch-audio] {e}; J2 audio remains muted"); None }
        }
    } else { None };
    let guest_sfx_ready = guest_rom.is_some();
    let mut session = Session::new(guest_rom.as_deref().unwrap_or(rom), image, &dispatcher)?;
    drop(guest_rom);
    let save_id = options.save_rom_sha1.clone().unwrap_or_else(|| mkds_builder::rom::sha1(rom));
    if slot == 0 {
        saves::configure(&mut session.machine.arm7.as_mut().unwrap().s.periph.backup, rom, Some(&save_id), options.input_script.is_some() || options.input_log.is_some())?;
    } else {
        saves::configure_couch_guest(&mut session.machine.arm7.as_mut().unwrap().s.periph.backup, &save_id, slot)?;
    }
    // Headless `--stats` prints a per-stage cost profile; the clock is only read when asked for.
    session.machine.profile_time = options.headless && options.stats;
    if let Some(table7) = table7 {
        session.machine.arm7.as_mut().ok_or("ARM7 missing from session")?
            .configure_lifted(table7, options.diagnostic_arm7_interpreter);
    }
    session.configure_residency(signatures)?;
    // Handhelds (the SDL window's machines) take longer slices once that changes no timing: see `Session::slice`.
    if cfg!(feature = "sdl") {
        session.slice = 128;
    }
    // Block 4A.2: the ARM9 runs in fibers (nested calls; proven identical to the flat loop over a
    // full race). MKDS_FLAT=1 restores the flat loop.
    if std::env::var_os("MKDS_FLAT").is_none() {
        session.enable_fibers();
    }
    if let Some(path) = &options.gx_trace {
        session
            .machine
            .start_gx_trace(path)
            .map_err(|e| format!("Cannot create GX trace {}: {e}", path.display()))?;
    }
    let mut scripted = options
        .input_script
        .as_ref()
        .map(|path| {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("Cannot read input script {}: {e}", path.display()))?;
            script::Script::parse(&text)
        })
        .transpose()?;
    eprintln!(
        "Runtime: {} generated functions; {} overlay signatures (unsigned overlays remain interpreted)",
        table.len(),
        signatures.len()
    );
    let bindings = Rc::new(bindings);
    let pads = Rc::new(RefCell::new(if window.is_some() { pad::Pads::for_player(slot) } else { pad::Pads::none() }));
    let mut sound = if options.mute || options.headless {
        None
    } else if couch_native::enabled() && slot != 0 {
        if !guest_sfx_ready { None } else { match audio::Output::guest(slot) {
            Ok(out) => Some(out),
            Err(e) => { eprintln!("[couch-audio] guest unavailable: {e}"); None }
        } }
    } else {
        // No sound is no reason not to play (issue #3: an x86-64 build under FEX on ARM64 found only the host's
        // ARM64 ALSA plugin). The game runs as with --mute; the log says why.
        match audio::Output::new() {
            Ok(out) => Some(out),
            Err(e) => {
                eprintln!("No sound: {e}. The game runs without it.");
                None
            }
        }
    };
    if let Some(sound) = &sound {
        // The sound unit mixes straight at the device's rate: no second resampling on the way out.
        session.machine.set_audio_rate(sound.rate());
        eprintln!("Audio: {} Hz", sound.rate());
    }
    let start = Instant::now();
    let idle_error = Rc::new(RefCell::new(None::<String>));
    if let Some(path) = &options.input_log {
        let mut log = std::io::BufWriter::new(std::fs::File::create(path)
            .map_err(|e| format!("Cannot create input log {}: {e}", path.display()))?);
        let error = Rc::clone(&idle_error);
        let mut last = u16::MAX;
        session.machine.input_observer = Some(Box::new(move |cycles, buttons| {
            if buttons == last { return; }
            use std::io::Write;
            let result = writeln!(log, "{:.3},{},{:.3},{:#06x}",
                start.elapsed().as_secs_f64(),
                cycles / recomp::boot::session::FRAME_CYCLES,
                cycles as f64 / recomp::ds_mem::BUS_HZ as f64, buttons)
                .and_then(|_| log.flush());
            if let Err(e) = result { *error.borrow_mut() = Some(format!("Input log failed: {e}")); }
            last = buttons;
        }));
    }
    // buttons a mod script holds this frame (`input.set`); they replace the player's for that frame
    let script_input: Rc<std::cell::Cell<Option<u16>>> = Rc::new(std::cell::Cell::new(None));
    // the Track-style map overlay's tap (see `arrange::WholeCourseTap`), also held through the guest's idle polls
    let injected_touch: Rc<std::cell::Cell<Option<(u8, u8)>>> = Rc::new(std::cell::Cell::new(None));
    let mut whole_course = arrange::WholeCourseTap::default();
    let mut pause_watch = arrange::PauseWatch::default();
    // The last published phase: no automatic map taps while the race is paused (they could press its menu).
    let mut paused = false;
    let mut map_gameplay = options.race.is_some();
    // MKDS_COUCH_V14_REAR: keep title demos and diagnostic flat mode unchanged.
    let camera_mod = options.mods.iter().any(|m| m == "camera");
    let rear_view_allowed = camera_mod && std::env::var("MKDS_COUCH_REAR_VIEW").as_deref()!=Ok("0") && std::env::var_os("MKDS_FLAT").is_none();
    // MKDS_COUCH_V15_VISIBILITY: independent from the rear camera toggle.
    let visibility_allowed=camera_mod && std::env::var("MKDS_COUCH_VISIBILITY").as_deref()!=Ok("0") && std::env::var_os("MKDS_FLAT").is_none();
    let mut last_input_scene = arrange::Scene::Other;
    let mut join = couch_native::JoinAssistant::new(slot);
    let auto_input = Rc::new(std::cell::Cell::new(if join.replaying(){Some((0u16,None::<(u8,u8)>))}else{None})); // MKDS_COUCH_V11
    let widescreen_mod = options.mods.iter().any(|m| m == "widescreen");
    if let Some(window) = &window {
        let w = Arc::clone(window);
        let live_input = scripted.is_none();
        let held = Rc::clone(&script_input);
        let idle_touch = Rc::clone(&injected_touch);
        let auto_input = Rc::clone(&auto_input);
        let bindings = Rc::clone(&bindings);
        let pads = Rc::clone(&pads);
        let mut last_poll = Instant::now();
        session.machine.idle_poll = Some(Box::new(move || {
            if last_poll.elapsed() < Duration::from_millis(8) {
                return None;
            }
            last_poll = Instant::now();
            let mut pads = pads.borrow_mut();
            pads.poll();
            w.pause_key((slot == 0 || auto_input.get().is_none()) && bindings.quit(&w, &pads));
            let quit = !w.is_open() || couch_native::exit_requested(); // MKDS_COUCH_V10
            let (buttons, touch) = if live_input { auto_input.get().unwrap_or_else(|| input(&w, &bindings, &pads)) } else { (0, None) };
            let touch = touch.or(idle_touch.get());
            Some(recomp::machine::IdleAction {
                quit,
                buttons: live_input.then_some(held.get().unwrap_or(buttons)),
                touch,
            })
        }));
    }
    let mut last_frame = u64::MAX;
    let mut draw_pace = DrawPace::default();
    let (mut planned_at, mut skip_now, mut skip_next) = (u64::MAX, false, false);
    let mut last_snapshot = u64::MAX;
    let mut watch = watch::Watch::from_env();
    let mut poke = watch::Poke::from_env();
    // diagnostics: `MKDS_TRACE_CALL=0xADDR[,..]` logs each call's arguments (r0-r3) and results (r0, r1)
    if let Ok(list) = std::env::var("MKDS_TRACE_CALL") {
        for a in list.split(',').filter_map(|v| u32::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()) {
            session.machine.hook_after(a, Box::new(move |args, c, hw| {
                eprintln!("[call {a:#x}] f{} args {:#x?} -> r0 {:#x} r1 {:#x}", hw.cycles / recomp::boot::session::FRAME_CYCLES, args, c.r[0], c.r[1]);
            }));
        }
    }
    let mut race = options.race.clone().map(race::Race::new);
    // mod scripts follow the same rule as mod files; `--script` files always run
    let mod_dir = mods::allowed(options.headless)
        .then(|| std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)))
        .flatten();
    let scripts = scripting::Scripts::load(&options.scripts, mod_dir.as_deref()).map(|s| Rc::new(RefCell::new(s)));
    if let Some(sc) = scripts.as_ref().filter(|s| s.borrow().wants_item_roll()) {
        // `item_roll`: after the roulette (`EVENT_ENTRIES`) returns, scripts may change the item in r0
        let sc = Rc::clone(sc);
        session.machine.hook_after(0x020F_8A04, Box::new(move |args, c, _| {
            c.r[0] = sc.borrow_mut().item_roll(args[2], c.r[0]);
        }));
    }
    if let Some(dir) = &options.snapshots {
        std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    }
    let busy = Arc::new(AtomicBool::new(false));
    let renderer = window.is_some().then(|| spawn_renderer(busy.clone(), options.software_renderer != Some(true)));
    // Presenters show what the console scans out at each display start (latched; see `Machine::render_snapshot`).
    session.machine.display_latch = window.is_some() || options.snapshots.is_some();
    // Wall-clock time spent re-anchoring the schedule after a slow stretch (no catch-up sprint).
    let mut skew = Duration::ZERO;
    let mut pace_speed = 100;
    let mut pace_limited = true;
    let mut pace_guest_anchor = Duration::ZERO;
    let mut pace_wall_anchor = Duration::ZERO;
    let mut parity: Option<Vec<u32>> = None;
    let mut jobs = 0u64;
    let mut stats = PacingStats::new(start);
    let mut arm7_stats_mark = (start, 0u64, 0u64);
    let mut next_progress = 10_000_000;
    let (mut prof_frame, mut prof_wall, mut prof_mix) = (0u64, Instant::now(), (0u64, 0u64, 0u64));
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
            loop {
                if options
                    .instruction_limit
                    .is_some_and(|n| session.stats.instructions >= n)
                    || options
                        .frame_limit
                        .is_some_and(|n| session.frame_number() >= n)
                {
                    break;
                }
                if let Some(script) = scripted.as_mut() {
                    let snapshot = script.at(session.frame_number());
                    let mut touch = snapshot.touch;
                    // The map overlay's whole-course lock holds with scripted input too (as with a player's).
                    if let Some(w) = window.as_ref() {
                        let shown = widescreen_mod && (couch_native::shared_map() || w.preferences.lock().unwrap().as_ref().is_some_and(|(s, _)| track_overlay_shown(s)));
                        let race = arrange::Scene::of(arrange::phase(&session.machine.hw.main)) == arrange::Scene::Race;
                        let tap = if shown && race && !paused { whole_course.frame(&session.machine.hw.main, true, touch) } else { whole_course = arrange::WholeCourseTap::default(); None };
                        injected_touch.set(tap);
                        touch = touch.or(tap);
                    }
                    session.machine.set_input(snapshot.buttons, touch);
                }
                if let Some(w) = window.as_ref() {
                    let mut pads = pads.borrow_mut();
                    pads.poll();
                    w.pause_key((slot == 0 || auto_input.get().is_none()) && bindings.quit(w, &pads));
                    // The pause menu (Esc): the game waits here; the pacing below absorbs the gap afterwards.
                    while w.paused() && w.is_open() && !couch_native::exit_requested() {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if !w.is_open() || couch_native::exit_requested() {
                        break;
                    }
                    if scripted.is_none() {
                        let raw = input(w, &bindings, &pads);
                        // MKDS_COUCH_V13: the automatic join is driven by the current scene and scan result.
                        let (buttons, touch) = join.sample(session.frame_number(), raw, arrange::Scene::of(arrange::phase(&session.machine.hw.main)));
                        auto_input.set(join.replaying().then_some((buttons, touch)));
                        // Widescreen mod, map overlay in Track style: keep the game's whole-course map on screen.
                        let wanted = widescreen_mod && (couch_native::shared_map() || w.preferences.lock().unwrap().as_ref().is_some_and(|(s, _)| track_overlay_shown(s)));
                        let scene = arrange::Scene::of(arrange::phase(&session.machine.hw.main));
                        match scene {
                            arrange::Scene::Title => map_gameplay = options.race.is_some(),
                            arrange::Scene::Select => map_gameplay = true,
                            _ => {},
                        }
                        let actual_race = map_gameplay || couch_native::active();
                        session.machine.rear_view.set_enabled(rear_view_allowed && actual_race && scene == arrange::Scene::Race);
                        session.machine.rear_view.set_visibility(visibility_allowed && actual_race && scene==arrange::Scene::Race, w.visibility_view.load(Ordering::Acquire));
                        let wanted = wanted && actual_race && scene == arrange::Scene::Race && !paused;
                        if scene != last_input_scene && slot == 0 && scene == arrange::Scene::Race && !actual_race {
                            eprintln!("[couch-demo] title/demo race: automatic map touches disabled");
                        }
                        last_input_scene = scene;
                        // Drop pending synthetic touches as soon as the scene changes.
                        if !wanted { whole_course = arrange::WholeCourseTap::default(); }
                        let tap = if wanted { whole_course.frame(&session.machine.hw.main, true, touch) } else { None };
                        injected_touch.set(tap);
                        session.machine.set_input(buttons, touch.or(tap));
                    }
                }
                let remaining = options.instruction_limit.map_or(16_384, |n| {
                    n.saturating_sub(session.stats.instructions).min(16_384) as u32
                });
                if let Some(b) = script_input.get() {
                    // A mod script's buttons replace the player's; the map overlay's lock tap stays.
                    session.machine.set_input(b, injected_touch.get());
                }
                // Stop at a new frame so every frame is presented: without an instruction budget one step can
                // hold a whole frame of guest work, and `advance(remaining)` then ran past frames unseen.
                let frame_before = session.frame_number();
                let mut left = remaining;
                while left > 0 && !session.machine.host_quit && session.frame_number() == frame_before {
                    left -= session.step(left)?;
                }
                if session.frame_number() != frame_before {
                    if options.list_courses && session.frame_number() >= 10 {
                        for (id, name) in race::courses(&mut session.machine) {
                            println!("{id}	{name}");
                        }
                        break;
                    }
                    if let Some(r) = race.as_mut() {
                        r.frame(session.frame_number(), &mut session.machine)?;
                    }
                    if let Some(s) = scripts.as_ref() {
                        script_input.set(s.borrow_mut().frame(session.frame_number(), &mut session.machine));
                    }
                }
                if let Some(p) = poke.as_mut() {
                    if session.frame_number() != frame_before {
                        p.apply(session.frame_number(), &mut session.machine);
                    }
                }
                if let Some(w) = watch.as_mut() {
                    if session.frame_number() != frame_before {
                        w.check(session.frame_number(), &mut session.machine);
                    }
                }
                if let Some(dir) = &options.snapshots {
                    let frame = session.frame_number();
                    if frame != last_snapshot && frame >= options.snapshot_from && frame % options.snapshot_every.unwrap_or(60) == 0 {
                        last_snapshot = frame;
                        let path = dir.join(format!("f{frame:06}.mksnap"));
                        std::fs::write(&path, session.render_snapshot().encode())
                            .map_err(|e| format!("Cannot write snapshot {}: {e}", path.display()))?;
                    }
                }
                if options.stats && arm7_stats_mark.0.elapsed() >= Duration::from_secs(1) {
                    if let Some(a) = &session.machine.arm7 {
                        eprintln!("[stats] ARM7 lifted_cycles={} interpreted_instructions={} pc={:#010x}",
                            a.lifted_cycles - arm7_stats_mark.1,
                            a.interpreted_instructions - arm7_stats_mark.2, a.pc);
                        arm7_stats_mark = (Instant::now(), a.lifted_cycles, a.interpreted_instructions);
                    }
                }
                if let Some(error) = idle_error.borrow_mut().take() {
                    return Err(error);
                }
                if session.machine.host_quit {
                    break;
                }
                if let Some(error) = session.machine.gx_trace_error() {
                    return Err(error.to_owned());
                }
                if options.headless && session.stats.instructions >= next_progress {
                    eprintln!(
                        "[{}M] frame {} ARM9 {:#010x}, ARM7 {:#010x}, GX writes {}",
                        session.stats.instructions / 1_000_000,
                        session.frame_number(),
                        session.pc,
                        session.machine.arm7.as_ref().map_or(0, |a| a.pc),
                        session.machine.gx_writes
                    );
                    next_progress = session.stats.instructions + 10_000_000;
                }
                // MKDS_CAPTURE_EVERY=N (headless, with --capture DIR): both screens every N frames, as
                // DIR/NNNNNN-top.ppm and -bottom.ppm, to follow a run that cannot be replayed (online play).
                if options.headless {
                    if let (Some(dir), Some(every)) = (&options.capture_dir, capture_every()) {
                        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                        let frame = session.frame_number();
                        if frame / every > LAST.load(Ordering::Relaxed) {
                            LAST.store(frame / every, Ordering::Relaxed);
                            capture_as(&mut session, dir, &format!("{frame:06}-"))?;
                        }
                    }
                }
                if options.headless && options.stats {
                    // Headless cost profile: wall time per ~60 guest frames (>1.0 s per guest second
                    // means slower than real time) with the instruction mix of that stretch.
                    let frame = session.frame_number();
                    if frame >= prof_frame + 60 {
                        let s = &session.stats;
                        let now = Instant::now();
                        eprintln!(
                            "[prof] ns {:?} frame {frame} wall {:.2}s/guest {:.2}s, M-instr lifted {:.2} interp {:.3} overlay {:.3}",
                            session.machine.prof_ns.map(|n| n / 1_000_000),
                            now.duration_since(prof_wall).as_secs_f64(),
                            (frame - prof_frame) as f64 / 59.8261,
                            (s.lifted_instructions - prof_mix.0) as f64 / 1e6,
                            (s.interpreted_instructions - prof_mix.1) as f64 / 1e6,
                            (s.overlay_instructions - prof_mix.2) as f64 / 1e6,
                        );
                        session.machine.prof_ns = [0; 3];
                        prof_frame = frame;
                        prof_wall = now;
                        prof_mix = (s.lifted_instructions, s.interpreted_instructions, s.overlay_instructions);
                    }
                }
                let samples = session.machine.take_audio();
                let mut lost = false;
                if let Some(sound) = &sound {
                    let gain = window.as_ref().and_then(|w| w.preferences.lock().unwrap().as_ref().map(|(s,_)| if s.mute { 0.0 } else { s.volume as f32 / 100.0 })).unwrap_or(1.0);
                    let gain = if couch_native::enabled() {
                        if slot == 0 { audio::set_master_gain(gain); gain } else { 1.0 }
                    } else { gain };
                    let samples = if gain == 1.0 { samples } else { samples.into_iter().map(|p| p.map(|x| (x as f32 * gain) as i16)).collect() };
                    if slot != 0 && couch_native::enabled() && arrange::Scene::of(arrange::phase(&session.machine.hw.main)) != arrange::Scene::Race {
                        // Guests run the original audio engine but discard menu/results SFX.
                        sound.discard()?;
                    } else if let Err(e) = sound.push(samples) {
                        // The device went away (unplugged, sound server stopped): keep playing without sound.
                        eprintln!("{e}. The game continues without sound.");
                        lost = true;
                    }
                }
                if lost {
                    sound = None;
                }
                if let Some(w) = window.as_ref() {
                    let frame = session.frame_number();
                    let guest = Duration::from_secs_f64(session.machine.hw.cycles as f64 / recomp::ds_mem::BUS_HZ as f64);
                    let (limited, speed, verbose, one_screen) = w.preferences.lock().unwrap().as_ref().map_or((true,100,false,false), |(s,_)| (s.frame_limiter,s.speed,s.verbose,s.single_screen));
                    if speed != pace_speed || limited != pace_limited {
                        pace_limited = limited;
                        pace_guest_anchor = guest;
                        pace_wall_anchor = start.elapsed().saturating_sub(skew);
                        pace_speed = speed;
                    }
                    let emulated = if pace_speed == 100 && pace_guest_anchor.is_zero() { guest } else {
                        pace_wall_anchor + guest.saturating_sub(pace_guest_anchor).mul_f64(100.0 / pace_speed as f64)
                    };
                    // A slow stretch must not turn into a catch-up sprint (that overflows audio
                    // and starves video): past 100 ms behind, move the schedule instead.
                    let lag = start.elapsed().saturating_sub(skew).saturating_sub(emulated);
                    if lag > Duration::from_millis(100) {
                        skew += lag - Duration::from_millis(20);
                        draw_pace.slipped += lag - Duration::from_millis(20);
                    }
                    // Frames drawn by the render worker arrive here; the newest is shown.
                    if let Some((_, done_rx)) = &renderer {
                        while let Ok(done) = done_rx.try_recv() {
                            stats.rendered += 1;
                            stats.render_time += done.took;
                            for (total, part) in stats.parts.iter_mut().zip(done.parts) {
                                *total += part;
                            }
                            if let (Some(expected), window::Frame::Pixels(pixels)) = (parity.take(), &done.frame) {
                                if &expected != pixels {
                                    eprintln!("[stats] RENDER PARITY MISMATCH: worker frame differs from Session::screens()");
                                } else {
                                    stats.parity_ok += 1;
                                }
                            }
                            w.present(done.frame);
                            stats.presented += 1;
                        }
                    }
                    // Every new guest frame goes to the render worker as soon as it is idle. This must not
                    // depend on the presentation timer below: the pacing wait re-presents the last image,
                    // which resets that timer, and gating submission on it starved the worker (8-34
                    // rendered frames/s at full game speed).
                    if let Some((job_tx, _)) = &renderer {
                        // A frame handed over costs the emulation time too (it copies what it then changes of the
                        // shared snapshot, and drawing competes for the same memory): when the game cannot keep
                        // up with the clock, fewer frames are drawn, so its speed and sound come first.
                        // Decided a frame ahead (below), so the emulation does not latch a frame nobody draws.
                        if frame != planned_at {
                            skip_now = skip_next;
                        }
                        let behind = skip_now;
                        let job = (frame != last_frame && !behind && !busy.load(Ordering::Acquire)).then(|| session.render_job())
                            // 3D on both screens: where frames are left out, the ones drawn are those with the top
                            // screen drawn afresh (a black flash otherwise, in the course intro). With one screen
                            // shown, the others only repeat a picture. (Asked of the snapshot: it may be of a
                            // moment before the hardware's present state.)
                            .filter(|job| !((one_screen || frame.wrapping_sub(last_frame) != 1) && top_screen_is_captured(job.peek())));
                        if let Some(job) = job {
                            busy.store(true, Ordering::Release);
                            let snap_started = Instant::now();
                            // Combined layout: which scene this frame shows (a plain RAM read).
                            let phase = pause_watch.phase(&session.machine.hw.main);
                            paused = phase & arrange::PAUSED != 0;
                            w.set_phase(phase);
                            stats.snapshot_time += snap_started.elapsed();
                            if options.stats && options.software_renderer == Some(true) && jobs % 120 == 0 {
                                parity = Some(session.screens());
                            }
                            jobs += 1;
                            if job_tx.send(job).is_err() {
                                return Err("Render worker stopped".into());
                            }
                            last_frame = frame;
                        }
                        if frame != planned_at {
                            planned_at = frame;
                            skip_next = limited && draw_pace.skip(frame + 1, lag, (frame + 1).wrapping_sub(last_frame));
                            session.machine.latch_wanted = !skip_next;
                        }
                    }
                    if options.stats || verbose {
                        stats.report(
                            emulated,
                            session.frame_number(),
                            sound.as_ref().map(|s| s.counters()),
                            (
                                session.stats.lifted_instructions,
                                session.stats.interpreted_instructions,
                                session.stats.overlay_instructions,
                            ),
                            w,
                        );
                    }
                    // Hold emulation to real time. One step can move guest time forward by many
                    // milliseconds (the guest idling on a load), so wait until the wall clock
                    // catches up instead of sleeping a fixed 2 ms per step (the window has its own thread).
                    while let Some(ahead) = limited.then(|| emulated.checked_sub(start.elapsed().saturating_sub(skew))).flatten() {
                        w.pause_key(bindings.quit(w, &pads.borrow()));
                        if ahead < Duration::from_millis(1) || !w.is_open() || w.pause_request.load(Ordering::Acquire) {
                            break;
                        }
                        std::thread::sleep(ahead.min(Duration::from_millis(4)));
                    }
                }
            }
            Ok(())
        }));
    if let Some(dir) = &options.capture_dir {
        capture(&mut session, dir)?;
    }
    session.machine.finish_gx_trace()?;
    match outcome {
        Ok(result) => result?,
        Err(e) => {
            let why = e
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| e.downcast_ref::<&str>().copied())
                .unwrap_or("unknown runtime panic");
            return Err(format!(
                "Runtime stopped at ARM9 PC {:#010x}, ARM7 PC {:#010x}: {why}",
                session.pc,
                session.machine.arm7.as_ref().map_or(0, |a| a.pc)
            ));
        }
    }
    let report = RunReport {
        arm7_lifted_cycles: session.machine.arm7.as_ref().map_or(0, |a| a.lifted_cycles),
        arm7_interpreted_instructions: session.machine.arm7.as_ref().map_or(0, |a| a.interpreted_instructions),
        instructions: session.stats.instructions,
        lifted_instructions: session.stats.lifted_instructions,
        interpreted_instructions: session.stats.interpreted_instructions,
        frames: session.frame_number(),
        arm9_pc: session.pc,
        arm7_pc: session.machine.arm7.as_ref().map_or(0, |a| a.pc),
        overlay_instructions: session.stats.overlay_instructions,
    };
    eprintln!(
        "Runtime report: {report:?}; elapsed {:?}; audio {:?}; GX writes {}",
        start.elapsed(),
        session.machine.audio_stats,
        session.machine.gx_writes
    );
    eprintln!(
        "GX: {} completed polygons, {} pending, {} swaps; VRAMCNT {:02x?}",
        session.machine.frame_polys.len(),
        session.machine.gx.polygons.len(),
        session.machine.gx.swaps,
        [
            0x240, 0x241, 0x242, 0x243, 0x244, 0x245, 0x246, 0x248, 0x249
        ]
        .map(|i| session.machine.hw.io[i])
    );
    eprintln!(
        "Display A={:#010x} B={:#010x}; PXI ARM9={:#x} ARM7={:#x}",
        session.machine.hw.r32(0x0400_0000),
        session.machine.hw.r32(0x0400_1000),
        session.machine.hw.r32(0x027f_ff88),
        session.machine.hw.r32(0x027f_ff8c)
    );
    for (service, count) in &session.machine.unhandled {
        eprintln!("ARM9 unhandled {service}: {count}");
    }
    if let Some(a) = &session.machine.arm7 {
        for (service, count) in &a.s.unhandled {
            eprintln!("ARM7 unhandled {service}: {count}");
        }
    }
    Ok(report)
}

/// A real D-pad cannot press opposite directions; a keyboard can (fast steering rolls Left+Right).
/// Resolve each opposing pair to the most recently pressed direction ("last input wins"), so the game
/// only ever sees inputs the hardware can produce. `state` = (previous raw, previous resolved).
fn dpad_resolve(raw: u16, state: &mut (u16, u16)) -> u16 {
    const RIGHT: u16 = 1 << 4;
    const LEFT: u16 = 1 << 5;
    const UP: u16 = 1 << 6;
    const DOWN: u16 = 1 << 7;
    let (prev_raw, prev_out) = *state;
    let mut out = raw;
    for (a, b) in [(RIGHT, LEFT), (UP, DOWN)] {
        if raw & (a | b) != a | b {
            continue;
        }
        let keep = if prev_raw & (a | b) == a {
            b // `b` was pressed while `a` was held
        } else if prev_raw & (a | b) == b {
            a
        } else if prev_out & (a | b) != 0 {
            prev_out & (a | b) // both held already: keep the previous choice
        } else {
            a
        };
        out = (out & !(a | b)) | keep;
    }
    *state = (raw, out);
    out
}

thread_local! {
    static DPAD: std::cell::Cell<(u16, u16)> = const { std::cell::Cell::new((0, 0)) };
}

/// `controls.txt` keys (`controls::KEYS` indexes) for the DS buttons (bit order A B Select Start Right Left Up Down
/// R L X Y) and for Quit.
#[derive(Clone)]
struct Bindings {
    buttons: [Vec<usize>; 12],
    quit_keys: Vec<usize>,
    /// Controller buttons (`controls::PAD` indexes) per DS button, and for Quit.
    pad: [Vec<usize>; 12],
    quit_pad: Vec<usize>,
    title: String,
}

impl From<&Controls> for Bindings {
    fn from(c: &Controls) -> Self {
        Self {
            buttons: std::array::from_fn(|a| c.keys[a].clone()),
            quit_keys: c.keys[controls::QUIT].clone(),
            pad: std::array::from_fn(|a| c.pad[a].clone()),
            quit_pad: c.pad[controls::QUIT].clone(),
            // Controls are listed in the F10 menu; the title stays short.
            title: "MKDSrust".into(),
        }
    }
}

impl Bindings {
    fn quit(&self, window: &HostLink, pads: &pad::Pads) -> bool {
        if !window.focused() || (window.slot != 0 && !couch_native::active()) { return false; }
        let live = window.preferences.lock().unwrap();
        let keys = live.as_ref().map_or(&self.quit_keys, |(_,c)| &c.keys[controls::QUIT]);
        let buttons = live.as_ref().map_or(&self.quit_pad, |(_,c)| &c.pad[controls::QUIT]);
        let deadzone=live.as_ref().map_or(0.5, |(s,_)| s.deadzone as f32 / 100.0);
        let couch_r3=couch_native::enabled() && controls::PAD.iter().position(|&b|b=="RightStick").is_some_and(|i|pads.any_down_at(&[i],deadzone));
        let couch_start=couch_native::active() && window.racing() && controls::PAD.iter().position(|&b|b=="Start").is_some_and(|i|pads.any_down_at(&[i],deadzone));
        window.any_down(keys) || pads.any_down_at(buttons,deadzone) || window.overlay_down(controls::QUIT) || window.native_pad_down(buttons) || couch_r3 || couch_start
    }
}

/// The map overlay shows in Track style: on by MapOverlay, or always in races with the Combined layout (GPU renderer).
fn track_overlay_shown(s: &Settings) -> bool {
    s.map_overlay_track && s.renderer == Renderer::Gpu
        && (s.map_overlay || s.layout == Layout::Combined)
}

fn load_settings() -> Result<Settings, String> {
    let Some(path) = mkds_builder::settings::default_path() else {
        return Ok(Settings::default());
    };
    let s = Settings::load_or_create(&path)
        .map_err(|e| format!("Settings file problem: {e}
Fix it, or delete it to get the default settings back."))?;
    eprintln!("Settings: {}", path.display());
    Ok(s)
}

fn load_bindings(options: &Options) -> Result<Bindings, String> {
    let Some(path) = options.controls.clone().or_else(controls::default_path) else {
        eprintln!("Controls: defaults (no settings folder found)");
        return Ok(Bindings::from(&Controls::default()));
    };
    let c = Controls::load_or_create(&path)
        .map_err(|e| format!("Controls file problem: {e}
Fix it, or delete it to get the default controls back."))?;
    eprintln!("Controls: {}", path.display());
    Ok(Bindings::from(&c))
}

fn input(window: &HostLink, bindings: &Bindings, pads: &pad::Pads) -> (u16, Option<(u8, u8)>) {
    let live = window.preferences.lock().unwrap();
    if !window.focused() {
        return (0, None); // an inactive window releases all guest input
    }
    let buttons = (0..12).fold(0, |bits, i| {
        let keys = live.as_ref().map_or(&bindings.buttons[i], |(_,c)| &c.keys[i]);
        let buttons = live.as_ref().map_or(&bindings.pad[i], |(_,c)| &c.pad[i]);
        let held = window.any_down(keys) || window.overlay_down(i) || window.native_pad_down(buttons)
            || pads.any_down_at(buttons, live.as_ref().map_or(0.5, |(s,_)| s.deadzone as f32 / 100.0));
        bits | if held { 1 << i } else { 0 }
    });
    let buttons = DPAD.with(|d| {
        let mut state = d.get();
        let out = dpad_resolve(buttons, &mut state);
        d.set(state);
        out
    });
    if window.guard_input(buttons != 0 || window.touch().is_some()) {
        return (0, None); // the button that closed the pause menu is still held
    }
    // During couch races, Start opens the common host pause menu, not a local DS pause.
    let buttons=if couch_native::active() && window.racing(){buttons & !(1u16<<3)}else{buttons};
    (buttons, window.touch())
}

fn capture_every() -> Option<u64> {
    std::env::var("MKDS_CAPTURE_EVERY").ok()?.trim().parse().ok().filter(|&n| n > 0)
}

/// Both screens as DIR/{prefix}top.ppm and {prefix}bottom.ppm.
fn capture_as(session: &mut Session<'_>, dir: &std::path::Path, prefix: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create capture directory: {e}"))?;
    let pixels = session.screens();
    for (name, screen) in ["top.ppm", "bottom.ppm"].into_iter().zip(pixels.chunks(256 * 192)) {
        let rgba: Vec<_> = screen.iter().map(|p| (p << 8) | 255).collect();
        std::fs::write(dir.join(format!("{prefix}{name}")), recomp::gfx2d::to_ppm(&rgba))
            .map_err(|e| format!("Cannot write capture: {e}"))?;
    }
    Ok(())
}

fn capture(session: &mut Session<'_>, dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create capture directory: {e}"))?;
    let pixels = session.screens();
    for (name, screen) in ["top.ppm", "bottom.ppm"]
        .into_iter()
        .zip(pixels.chunks(256 * 192))
    {
        let rgba: Vec<_> = screen.iter().map(|p| (p << 8) | 255).collect();
        std::fs::write(dir.join(name), recomp::gfx2d::to_ppm(&rgba))
            .map_err(|e| format!("Cannot write capture: {e}"))?;
    }
    // Private local renderer evidence, never part of a distributable tool bundle.
    for (name, bytes) in [
        ("io.bin", &session.machine.hw.io),
        ("palette.bin", &session.machine.hw.palette),
        ("oam.bin", &session.machine.hw.oam),
    ] {
        std::fs::write(dir.join(name), bytes).map_err(|e| format!("Cannot write snapshot: {e}"))?;
    }
    for (i, bytes) in session.machine.hw.vram.iter().enumerate() {
        std::fs::write(dir.join(format!("vram_{i}.bin")), bytes)
            .map_err(|e| format!("Cannot write snapshot: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_bindings_and_overlay_suppression_reach_guest_input() {
        let w = HostLink::for_tests();
        let mut c = Controls::default();
        let q = controls::key_index("Q").unwrap();
        c.keys[0] = vec![q];
        c.keys[controls::QUIT] = vec![q];
        *w.preferences.lock().unwrap() = Some((Settings::default(),c));
        w.set_for_tests(&[q], Some((9,12)), true);
        let defaults = Bindings::from(&Controls::default());
        let pads = pad::Pads::none();
        assert_eq!(input(&w,&defaults,&pads),(1,Some((9,12))));
        assert!(defaults.quit(&w,&pads));
        w.menu_open.store(true, Ordering::Release);
        assert_eq!(input(&w,&defaults,&pads),(0,None));
        assert!(!defaults.quit(&w,&pads));
    }

    #[test]
    fn default_bindings_read_the_documented_keys_through_the_window_link() {
        let key = |n: &str| controls::key_index(n).unwrap();
        let b = Bindings::from(&Controls::default());
        assert_eq!(b.buttons[9], [key("A")], "L (use item) is keyboard A");
        let link = HostLink::for_tests();
        let pads = pad::Pads::none();
        link.set_for_tests(&[key("Z"), key("Left"), key("A")], Some((10, 20)), true);
        assert_eq!(input(&link, &b, &pads), (1 | 32 | 1 << 9, Some((10, 20))));
        assert!(!b.quit(&link, &pads));
        link.set_for_tests(&[key("Z"), key("Escape")], Some((10, 20)), false);
        assert_eq!(input(&link, &b, &pads), (0, None), "inactive window releases all guest input");
        assert!(!b.quit(&link, &pads), "keys of an inactive window do not count");
        link.set_for_tests(&[key("Escape")], None, true);
        assert!(b.quit(&link, &pads));
    }

    #[test]
    fn headless_diagnostics_must_be_bounded_and_options_must_be_valid() {
        let parse = |s: &str| Options::from_args(s.split_whitespace().map(str::to_owned));
        assert!(parse("--headless").is_err());
        assert!(parse("--instructions 0").is_err());
        assert!(parse("--frames nope").is_err());
        assert!(parse("--unknown").is_err());
        assert_eq!(
            parse("--headless --instructions 123 --frames 2")
                .unwrap()
                .instruction_limit,
            Some(123)
        );
    }
}

#[cfg(test)]
mod dpad_tests {
    use super::dpad_resolve;
    const R: u16 = 1 << 4;
    const L: u16 = 1 << 5;
    const U: u16 = 1 << 6;
    const D: u16 = 1 << 7;
    const A: u16 = 1;

    #[test]
    fn opposite_directions_resolve_to_the_latest_press() {
        let mut s = (0, 0);
        assert_eq!(dpad_resolve(L | A, &mut s), L | A);
        assert_eq!(dpad_resolve(L | R | A, &mut s), R | A, "right pressed while left held");
        assert_eq!(dpad_resolve(L | R | A, &mut s), R | A, "still both: keep right");
        assert_eq!(dpad_resolve(L | A, &mut s), L | A, "right released: left again");
        assert_eq!(dpad_resolve(U | D, &mut (D, D)), U);
    }

    #[test]
    fn diagonals_and_single_directions_pass_through() {
        let mut s = (0, 0);
        assert_eq!(dpad_resolve(U | R, &mut s), U | R);
        assert_eq!(dpad_resolve(D, &mut s), D);
        assert_eq!(dpad_resolve(0, &mut s), 0);
    }
}
