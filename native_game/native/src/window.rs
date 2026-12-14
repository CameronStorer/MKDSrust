//! Native window (block 2 stage B2.1): a `winit` window presented with `wgpu` on the main thread. The emulation runs on
//! its own thread and talks to the window only through [`HostLink`]: it reads the input state and hands over finished
//! frames; the window owns the event loop, scaling, fullscreen and the mouse-to-touch-screen mapping.
use crate::gpu::{compose::OverlayStyle, Compositor, Gpu, Renderer3d};
use recomp::machine::RenderSnapshot;
use mkds_builder::controls;
use std::collections::{HashMap, VecDeque};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
#[cfg(not(feature = "sdl"))]
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
#[cfg(not(feature = "sdl"))]
use winit::dpi::PhysicalPosition;
#[cfg(not(feature = "sdl"))]
use winit::event::{ElementState, MouseButton, WindowEvent};
#[cfg(not(feature = "sdl"))]
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, KeyCode};
use winit::window::Fullscreen;
#[cfg(not(feature = "sdl"))]
use winit::{keyboard::PhysicalKey, window::{Window, WindowId}};

/// Linux handhelds (PortMaster): an SDL2 window instead of winit's; see `sdl.rs`.
#[cfg(feature = "sdl")]
#[path = "sdl.rs"]
mod sdl;
/// The window the screens are drawn into: winit's, or (`sdl` feature) the SDL window, which offers the same calls.
#[cfg(not(feature = "sdl"))]
pub(crate) type HostWindow = Window;
#[cfg(feature = "sdl")]
pub(crate) type HostWindow = sdl::Window;

/// The cartridge's own 32 x 32 icon from the ROM banner (header word 0x68): 4 x 4 tiles of 8 x 8 pixels,
/// 4 bits per pixel (low nibble = left pixel) at banner + 0x20, 16 BGR555 colours at banner + 0x220, colour 0
/// transparent. Returns RGBA bytes, or `None` for a ROM without a usable banner.
pub fn banner_icon(rom: &[u8]) -> Option<Vec<u8>> {
    let at = u32::from_le_bytes(rom.get(0x68..0x6C)?.try_into().ok()?) as usize;
    if at == 0 {
        return None;
    }
    let bits = rom.get(at + 0x20..at + 0x220)?;
    let pal = rom.get(at + 0x220..at + 0x240)?;
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let tile = (y / 8) * 4 + x / 8;
            let byte = bits[tile * 32 + (y % 8) * 4 + (x % 8) / 2];
            let index = if x % 2 == 0 { byte & 0xF } else { byte >> 4 } as usize;
            if index == 0 {
                continue;
            }
            let c = u16::from_le_bytes([pal[index * 2], pal[index * 2 + 1]]);
            let five = |v: u16| ((v & 0x1F) as u8) << 3 | ((v & 0x1F) as u8) >> 2;
            rgba[(y * 32 + x) * 4..][..4].copy_from_slice(&[five(c), five(c >> 5), five(c >> 10), 0xFF]);
        }
    }
    rgba.iter().skip(3).step_by(4).any(|&a| a != 0).then_some(rgba)
}

/// Windows: the taskbar shows a window's large icon, and Windows 11 showed a generic one for icons built from pixels
/// (winit's). The game's exe carries the MKDSrust icon (icon group 1, embedded by the builder): load it at the size
/// the taskbar wants and make it the large icon, as the launcher's framework does. Games built before the exe had an
/// icon keep the default.
#[cfg(windows)]
fn taskbar_icon_from_exe(window: &Window) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadImageW(instance: isize, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> isize;
        fn GetSystemMetrics(index: i32) -> i32;
        fn SendMessageW(window: isize, message: u32, w: usize, l: isize) -> isize;
        fn SetClassLongPtrW(window: isize, index: i32, value: isize) -> isize;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }
    const SM_CXICON: i32 = 11;
    const IMAGE_ICON: u32 = 1;
    const WM_SETICON: u32 = 0x80;
    const ICON_BIG: usize = 1;
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    // SAFETY: plain Win32 calls on this process's module and our own window; resource id 1 as MAKEINTRESOURCE.
    unsafe {
        let size = GetSystemMetrics(SM_CXICON).max(32) * 2;
        let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as *const u16, IMAGE_ICON, size, size, 0);
        if icon != 0 {
            // Also the window class's icon: the taskbar reads that without waiting for the window, whose thread is
            // busy while the game starts (its icon request then timed out and the taskbar kept a generic icon).
            const GCLP_HICON: i32 = -14;
            SetClassLongPtrW(handle.hwnd.get(), GCLP_HICON, icon);
            SendMessageW(handle.hwnd.get(), WM_SETICON, ICON_BIG, icon);
        }
    }
}

/// The cartridge icon at `factor` times its size, pixels kept square (the icon is pixel art).
#[cfg(not(feature = "sdl"))]
fn scaled_icon(rgba: &[u8], factor: usize) -> Option<winit::window::Icon> {
    let n = 32 * factor;
    let mut out = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            out[(y * n + x) * 4..][..4].copy_from_slice(&rgba[((y / factor) * 32 + x / factor) * 4..][..4]);
        }
    }
    winit::window::Icon::from_rgba(out, n as u32, n as u32).ok()
}

/// The game window's app id (Wayland) and class (X11) on Linux.
#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(not(feature = "sdl"))]
const APP_ID: &str = "mkdsrust-game";

/// Linux: installs (or refreshes) `mkdsrust-game.desktop` and the cartridge icon at 128 x 128 in the user's data
/// folder (`~/.local/share`), so Wayland docks and task switchers show the cartridge icon for the game window. The
/// entry is hidden from menus (the launcher has the visible one). Best effort: errors only lose the icon.
#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(not(feature = "sdl"))]
fn desktop_entry(icon: Option<&[u8]>) {
    let Some(share) = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))) else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    let update = |path: std::path::PathBuf, bytes: &[u8]| {
        if std::fs::read(&path).ok().as_deref() != Some(bytes) {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, bytes);
        }
    };
    let mut icon_name = "mkdsrust";
    if let Some(rgba) = icon {
        let (n, k) = (128usize, 4usize);
        let mut big = vec![0u8; n * n * 4];
        for y in 0..n {
            for x in 0..n {
                big[(y * n + x) * 4..][..4].copy_from_slice(&rgba[((y / k) * 32 + x / k) * 4..][..4]);
            }
        }
        let mut png_bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut png_bytes, n as u32, n as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        if encoder.write_header().and_then(|mut w| w.write_image_data(&big)).is_ok() {
            update(share.join("icons/hicolor/128x128/apps/mkdsrust-game.png"), &png_bytes);
            icon_name = APP_ID;
        }
    }
    let mut exec = String::new();
    for c in exe.display().to_string().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            exec.push('\\');
        }
        exec.push(c);
    }
    let entry = [
        "[Desktop Entry]".to_string(),
        "Type=Application".into(),
        "Name=MKDSrust game".into(),
        format!("Exec=\"{exec}\""),
        format!("Icon={icon_name}"),
        "Terminal=false".into(),
        "NoDisplay=true".into(),
        format!("StartupWMClass={APP_ID}"),
        String::new(),
    ]
    .join("\n");
    update(share.join(format!("applications/{APP_ID}.desktop")), entry.as_bytes());
}

/// Decode the compile-time embedded RGBA icon; no runtime asset path is needed.
#[cfg(not(feature = "sdl"))]
fn brand_icon() -> winit::window::Icon {
    let decoder = png::Decoder::new(std::io::Cursor::new(
        include_bytes!("../../../assets/branding/icon.png").as_slice(),
    ));
    let mut reader = decoder.read_info().expect("valid embedded icon PNG");
    let mut rgba = vec![0; reader.output_buffer_size().expect("icon buffer size")];
    let info = reader.next_frame(&mut rgba).expect("decode embedded icon");
    rgba.truncate(info.buffer_size());
    winit::window::Icon::from_rgba(rgba, info.width, info.height)
        .expect("embedded icon is RGBA")
}

/// Both screens, top first: 256 x 384 pixels, `0x00RRGGBB`.
pub const W: u32 = 256;
pub const H: u32 = 384;

/// A frame for the window.
pub enum Frame {
    /// Finished screens from the software renderer: 256 x 384, `0x00RRGGBB`.
    Pixels(Vec<u32>),
    /// Raw renderer input; the window draws both 2D engines, the 3D layer and the screens on the GPU.
    Gpu(Box<GpuFrame>),
}

pub struct GpuFrame {
    pub snap: std::sync::Arc<RenderSnapshot>,
}

#[derive(Default)]
struct InputState {
    /// Held keys as `controls::KEYS` indexes, by the physical key that pressed them (so a release always matches).
    held: HashMap<KeyCode, usize>,
    touch: Option<(u8, u8)>,
    focused: bool,
    /// DS actions held on the on-screen touch controls (bit = `controls::ACTIONS` index).
    overlay: u16,
    /// Controller buttons the window reports itself (Android: key codes and the stick), bit = `controls::PAD` index.
    native_pad: u32,
}

/// What the emulation thread and the window share.
pub struct HostLink {
    pub(crate) slot: usize,
    input: Mutex<InputState>,
    pub(crate) preferences: Mutex<Option<(mkds_builder::settings::Settings, controls::Controls)>>,
    pub(crate) menu_open: AtomicBool,
    /// A title-screen demo race is playing: no map overlay over it.
    pub(crate) demo_race: AtomicBool,
    /// The game's Nintendo Wi-Fi Connection setup: 0 not open, 1 open (our popup shows instead), 2 the popup
    /// closed and the game is pressing B to leave it.
    pub(crate) wfc_setup: std::sync::atomic::AtomicU8,
    // MKDS_COUCH_V15_VISIBILITY: actual renderer zoom and overscan in one atomic.
    pub(crate) visibility_view: AtomicU32,
    /// Frames not yet shown, oldest first.
    frames: Mutex<VecDeque<Frame>>,
    closed: AtomicBool,
    finished: AtomicBool,
    proxy: Mutex<Option<EventLoopProxy<()>>>,
    gpu_2d_stats: Mutex<(std::time::Duration, u64, usize)>,
    /// The game's scene and race phase ([`crate::arrange::phase`]) for the Combined layout.
    phase: AtomicU32,
    /// Pause menu (the Quit binding, Esc by default): requested by the emulation thread, open (the game waits),
    /// the Quit binding's last state (a press opens it once), and game input held back until every button is
    /// released after the menu closes (the press that closed it must not reach the game).
    pub(crate) pause_request: AtomicBool,
    pub(crate) paused: AtomicBool,
    pub(crate) quit_held: AtomicBool,
    pub(crate) input_guard: AtomicBool,
}

impl HostLink {
    fn new() -> Arc<HostLink> { Self::new_slot(0) }
    fn new_slot(slot: usize) -> Arc<HostLink> {
        Arc::new(HostLink {
            slot,
            input: Mutex::new(InputState::default()),
            preferences: Mutex::new(None),
            menu_open: AtomicBool::new(false),
            demo_race: AtomicBool::new(false),
            wfc_setup: std::sync::atomic::AtomicU8::new(0),
            visibility_view: AtomicU32::new(0),
            frames: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            proxy: Mutex::new(None),
            gpu_2d_stats: Mutex::new(Default::default()),
            phase: AtomicU32::new(crate::arrange::UNKNOWN),
            pause_request: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            quit_held: AtomicBool::new(false),
            input_guard: AtomicBool::new(false),
        })
    }

    pub(crate) fn take_2d_stats(&self) -> (std::time::Duration, u64, usize) {
        std::mem::take(&mut *self.gpu_2d_stats.lock().unwrap())
    }

    /// False once the player closed the window.
    pub(crate) fn close(&self) { self.closed.store(true, Ordering::Release); self.wake(); }

    pub(crate) fn finished(&self) -> bool { self.finished.load(Ordering::Acquire) }

    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub fn focused(&self) -> bool {
        !self.menu_open.load(Ordering::Acquire) && self.input.lock().unwrap().focused
    }

    /// Whether any of `keys` (`controls::KEYS` indexes) is held in the focused window.
    pub fn any_down(&self, keys: &[usize]) -> bool {
        let s = self.input.lock().unwrap();
        !self.menu_open.load(Ordering::Acquire) && s.focused && s.held.values().any(|k| keys.contains(k))
    }

    /// Whether the on-screen touch controls hold DS action `action` (`controls::ACTIONS` index).
    pub fn overlay_down(&self, action: usize) -> bool {
        let s = self.input.lock().unwrap();
        !self.menu_open.load(Ordering::Acquire) && s.focused && s.overlay & (1 << action) != 0
    }

    /// Whether a controller the window reports itself (Android) holds any of `buttons` (`controls::PAD` indexes).
    pub fn native_pad_down(&self, buttons: &[usize]) -> bool {
        let s = self.input.lock().unwrap();
        !self.menu_open.load(Ordering::Acquire) && s.focused && buttons.iter().any(|&b| s.native_pad & (1 << b) != 0)
    }

    /// The stylus position on the bottom screen while the left mouse button is held there.
    pub fn touch(&self) -> Option<(u8, u8)> {
        let s = self.input.lock().unwrap();
        s.touch.filter(|_| s.focused && !self.menu_open.load(Ordering::Acquire))
    }

    /// Queues `frame`; each screen refresh shows the next one. Frames arrive unevenly (the emulation runs in
    /// bursts), so a short queue keeps two frames that land in the same refresh from replacing each other, which
    /// showed as a dropped frame followed by a repeated one (visible stutter in the course preview videos).
    pub fn present(&self, frame: Frame) {
        let mut q = self.frames.lock().unwrap();
        q.push_back(frame);
        while q.len() > MAX_QUEUED {
            q.pop_front(); // the display fell behind: catch up rather than lag
        }
        drop(q);
        self.wake();
    }

    /// The game's current scene ([`crate::arrange::phase`]), published with each frame.
    pub fn set_phase(&self, phase: u32) {
        self.phase.store(phase, Ordering::Release);
    }

    pub(crate) fn racing(&self)->bool {
        crate::arrange::Scene::of(self.phase.load(Ordering::Acquire))==crate::arrange::Scene::Race
    }
    /// The Quit binding's state this poll: a new press asks the window for the pause menu.
    pub fn pause_key(&self, held: bool) {
        if held && !self.quit_held.swap(held, Ordering::AcqRel) {
            self.pause_request.store(true, Ordering::Release);
            self.wake();
        } else if !held {
            self.quit_held.store(false, Ordering::Release);
        }
    }

    /// The pause menu is open: the emulation waits.
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// After the pause menu closed: game input stays released until `any_held` is false once.
    pub fn guard_input(&self, any_held: bool) -> bool {
        if self.input_guard.load(Ordering::Acquire) {
            if !any_held {
                self.input_guard.store(false, Ordering::Release);
            }
            return true;
        }
        false
    }

    /// The emulation ended (normally or with an error): close the window.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Release);
        self.wake();
    }

    #[cfg(test)]
    pub(crate) fn for_tests() -> Arc<HostLink> {
        HostLink::new()
    }

    /// Test input: these `controls::KEYS` indexes held (on arbitrary physical keys), the stylus, and focus.
    #[cfg(test)]
    pub(crate) fn set_for_tests(&self, keys: &[usize], touch: Option<(u8, u8)>, focused: bool) {
        const CODES: [KeyCode; 4] = [KeyCode::F21, KeyCode::F22, KeyCode::F23, KeyCode::F24];
        let mut s = self.input.lock().unwrap();
        s.held = CODES.iter().copied().zip(keys.iter().copied()).collect();
        s.touch = touch;
        s.focused = focused;
    }

    fn wake(&self) {
        #[cfg(feature = "sdl")]
        sdl::wake();
        if let Some(p) = self.proxy.lock().unwrap().as_ref() {
            let _ = p.send_event(());
        }
    }
}

/// Frames the window may hold back: absorbs uneven arrival without adding noticeable lag (2 refreshes).
const MAX_QUEUED: usize = 2;

/// Runs the window on this (main) thread and `emulation` on a second thread until the emulation returns.
/// How the window shows the screens (from `settings.txt` and the command line).
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub settings: mkds_builder::settings::Settings,
    pub controls_path: Option<std::path::PathBuf>,
    /// GPU resolution as a multiple of 256x192 (1 = the original look); `None` (the default) = the sharpest that fits
    /// the window (up to 4x).
    pub scale: Option<u32>,
    /// Linear filtering when stretching (`false` = sharp pixels).
    pub smooth: bool,
    pub side_by_side: bool,
    pub fullscreen: bool,
    /// Replacement textures (`<id>.png`) for the GPU renderer.
    pub texture_pack: Option<std::path::PathBuf>,
    /// Save every texture the game uses into this folder.
    pub dump_textures: Option<std::path::PathBuf>,
    /// The Widescreen mod is compiled into this build: `settings.widescreen` applies (GPU renderer).
    pub widescreen_mod: bool,
    /// The built-in mods this run started with.
    pub mods_on: Vec<String>,
    /// The cartridge's 32 x 32 RGBA icon ([`banner_icon`]) for the window and taskbar; `None` = the MKDSrust logo.
    pub icon: Option<Vec<u8>>,
}

impl Display {
    /// DS pixels added on each side of the screens: the Widescreen mod's setting, with the GPU renderer only.
    pub fn margin(&self, gpu: bool) -> u32 {
        if self.widescreen_mod && gpu && self.settings.renderer == mkds_builder::settings::Renderer::Gpu {
            match self.settings.widescreen.margin() {
                // Combined is a widescreen picture: 16:9 unless another shape is chosen.
                0 if self.combined(gpu) => mkds_builder::settings::Widescreen::W16x9.margin(),
                m => m,
            }
        } else {
            0
        }
    }

    /// The Combined layout is on: Widescreen mod, GPU renderer on an adapter that runs it (`gpu`).
    pub fn combined(&self, gpu: bool) -> bool {
        self.widescreen_mod && gpu && self.settings.renderer == mkds_builder::settings::Renderer::Gpu
            && self.settings.layout == mkds_builder::settings::Layout::Combined
    }
}

/// Highest scale `Auto` picks: beyond 4x the GPU cost grows faster than the screens get sharper.
const AUTO_MAX: u32 = 4;

pub fn run<T: Send + std::fmt::Debug>(title: &str, display: Display, emulation: impl Fn(Arc<HostLink>, usize) -> T + Send + Sync) -> Result<T, String> {
    #[cfg(not(feature = "sdl"))]
    let event_loop = {
        let mut builder = EventLoop::<()>::with_user_event();
        #[cfg(target_os = "android")]
        {
            use winit::platform::android::EventLoopBuilderExtAndroid;
            builder.with_android_app(crate::android::app().ok_or("No Android activity (android_main did not call android::start)")?);
        }
        builder.build().map_err(|e| format!("Cannot start the window system: {e}"))?
    };
    let link = HostLink::new();
    let controls = display.controls_path.as_ref().map(|p| controls::Controls::load_or_create(p)).transpose()?.unwrap_or_default();
    *link.preferences.lock().unwrap() = Some((display.settings.clone(), controls));
    #[cfg(not(feature = "sdl"))]
    { *link.proxy.lock().unwrap() = Some(event_loop.create_proxy()); }
    let guest: Arc<Mutex<Vec<Arc<HostLink>>>> = Arc::new(Mutex::new(Vec::new())); // MKDS_COUCH_V10
    let emulation = &emulation;
    std::thread::scope(|scope| {
        let worker_link = Arc::clone(&link);
        let worker_guests=Arc::clone(&guest);
        let worker = std::thread::Builder::new()
            .name("emulation".into())
            .spawn_scoped(scope, move || {
                crate::above_normal_priority();
                crate::keep_to_cores(crate::Role::Game);
                // Close the window however the emulation ends, panics included.
                struct Done(Arc<HostLink>);
                impl Drop for Done {
                    fn drop(&mut self) {
                        self.0.finish();
                    }
                }
                let done = Done(worker_link);
                loop {
                    let result=emulation(Arc::clone(&done.0),0);
                    if !crate::couch_native::exit_requested() || !done.0.is_open(){break result;}
                    let guard=loop {
                        let g=worker_guests.lock().unwrap();
                        if g.is_empty() && !crate::couch_native::active(){break g;}
                        drop(g);
                        if !done.0.is_open(){break worker_guests.lock().unwrap();}
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    };
                    if !done.0.is_open(){break result;}
                    done.0.frames.lock().unwrap().clear();
                    done.0.phase.store(crate::arrange::UNKNOWN,Ordering::Release);
                    done.0.paused.store(false,Ordering::Release);
                    done.0.menu_open.store(false,Ordering::Release);
                    done.0.pause_request.store(false,Ordering::Release);
                    done.0.input_guard.store(true,Ordering::Release);
                    done.0.quit_held.store(true,Ordering::Release);
                    {let mut input=done.0.input.lock().unwrap();input.held.clear();input.touch=None;input.overlay=0;input.native_pad=0;}
                    crate::couch_native::finish_exit();
                    drop(guard);
                    done.0.wake();
                    eprintln!("[couch] returned to solo; restarting host game in the same window");
                }
            })
            .map_err(|e| format!("Cannot start the emulation thread: {e}"))?;
        if crate::couch_native::enabled() {
            let pad_host=Arc::clone(&link);
            scope.spawn(move || crate::pad::shared_poll(&pad_host));
            let host=Arc::clone(&link);
            let guests=Arc::clone(&guest);
            scope.spawn(move || {
                let mut armed=true;
                while host.is_open() && !host.finished() {
                    let open=recomp::hle7::couch_parent_open();
                    if !open { armed=true; }
                    let count=crate::couch_native::players();
                    if open && armed && !crate::couch_native::exit_requested() && (2..=4).contains(&count) {
                        armed=false;
                        let children:Vec<_>=(1..count).map(|slot|{
                            let child=HostLink::new_slot(slot);
                            *child.preferences.lock().unwrap()=host.preferences.lock().unwrap().clone();
                            *child.proxy.lock().unwrap()=host.proxy.lock().unwrap().clone();
                            child.input.lock().unwrap().focused=host.input.lock().unwrap().focused;
                            child
                        }).collect();
                        {
                            let mut shared=guests.lock().unwrap();
                            if !host.is_open() || host.finished() || crate::couch_native::exit_requested() || !recomp::hle7::couch_parent_open(){continue;}
                            crate::couch_native::set_active(true);
                            *shared=children.clone();
                        }
                        host.wake();
                        std::thread::scope(|workers| {
                            for child in &children {
                                let child=Arc::clone(child);
                                workers.spawn(move || {
                                    let slot=child.slot;
                                    eprintln!("[couch] native J{} started; one window / shared GPU",slot+1);
                                    let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||emulation(Arc::clone(&child),slot)));
                                    match result {Ok(r)=>eprintln!("[couch] J{} ended: {r:?}",slot+1),Err(_)=>eprintln!("[couch] J{} panicked",slot+1)}
                                    child.finish();child.close();
                                });
                            }
                            let mut closed_since=None;
                            loop {
                                if !host.is_open() || host.finished() || crate::couch_native::exit_requested(){break;}
                                if !recomp::hle7::couch_parent_open() {
                                    let since=closed_since.get_or_insert_with(std::time::Instant::now);
                                    if since.elapsed()>=std::time::Duration::from_secs(3){break;}
                                } else {
                                    closed_since=None;
                                    if children.iter().any(|c|c.finished()) {crate::couch_native::request_exit();break;}
                                }
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                            for child in &children {child.close();}
                        });
                        {
                            let mut shared=guests.lock().unwrap();
                            shared.clear();
                            crate::couch_native::reset_choice();
                            crate::couch_native::set_active(false);
                        }
                        host.wake();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
        }
        // A panic in the window must still stop the game thread (the scope waits for it) before it is reported.
        #[cfg(not(feature = "sdl"))]
        let mut app = App { link: Arc::clone(&link), guest:Arc::clone(&guest), title: title.to_owned(), display, window: None, gfx: None, error: None, cursor: None, mouse_down: false, touch: Default::default(), suspended: false };
        #[cfg(not(feature = "sdl"))]
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| event_loop.run_app(&mut app)));
        #[cfg(feature = "sdl")]
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sdl::run_window(&link, &guest, title, display)));
        link.closed.store(true, Ordering::Release);
        for child in guest.lock().unwrap().iter() { child.close(); }
        let ran = match ran {
            Ok(r) => r,
            Err(panic) => {
                let _ = worker.join();
                std::panic::resume_unwind(panic);
            }
        };
        // Diagnostics: `MKDS_SCREENSHOT=file.ppm` saves the last GPU screens (game graphics: keep it local).
        #[cfg(not(feature = "sdl"))]
        if let (Some(path), Some(g)) = (std::env::var_os("MKDS_SCREENSHOT"), &app.gfx) {
            if let Some((_, compositor, _)) = &g.gpu_path {
                let out = compositor.output();
                let (w, h) = (out.width(), out.height());
                let mut ppm = format!("P6
{w} {h}
255
").into_bytes();
                for p in g.gpu.read_rgba(out) {
                    ppm.extend_from_slice(&[(p >> 24) as u8, (p >> 16) as u8, (p >> 8) as u8]);
                }
                let _ = std::fs::write(path, ppm);
            }
        }
        link.closed.store(true, Ordering::Release); // the window is gone, whatever happened
        let result = worker.join().map_err(|_| "The emulation thread panicked".to_string());
        #[cfg(not(feature = "sdl"))]
        {
            ran.map_err(|e| format!("Window system error: {e}"))?;
            if let Some(e) = app.error {
                return Err(e);
            }
        }
        #[cfg(feature = "sdl")]
        ran?;
        result
    })
}

#[cfg(not(feature = "sdl"))]
struct App {
    link: Arc<HostLink>,
    guest: Arc<Mutex<Vec<Arc<HostLink>>>>,
    title: String,
    display: Display,
    window: Option<Arc<Window>>,
    gfx: Option<Presenter>,
    error: Option<String>,
    cursor: Option<PhysicalPosition<f64>>,
    mouse_down: bool,
    touch: crate::touch::TouchInput,
    /// Android took the window away (the app went to the background); the game waits in the pause menu.
    suspended: bool,
}

#[cfg(not(feature = "sdl"))]
impl App {
    /// The on-screen touch controls for the current window size, if they show.
    fn touch_controls(&self) -> Vec<crate::touch::Control> {
        let (Some(w), Some(g)) = (&self.window, &self.gfx) else { return Vec::new() };
        let s = &g.menu.settings;
        if !s.touch_controls.shown(self.touch.touched) {
            return Vec::new();
        }
        let size = w.inner_size();
        crate::touch::controls(size.width, size.height, s.touch_size)
    }

    /// Fingers changed: the on-screen buttons they hold and the stylus.
    fn update_fingers(&self) {
        let controls = self.touch_controls();
        self.link.input.lock().unwrap().overlay = self.touch.buttons(&controls);
        self.update_touch();
        if let Some(w) = &self.window { w.request_redraw(); }
    }

    /// The window pixel the stylus is at: a finger on the DS screen, else the mouse while its left button is held.
    fn pointer(&self) -> Option<PhysicalPosition<f64>> {
        if self.touch.active() {
            return self.touch.stylus().map(|(x, y)| PhysicalPosition::new(x as f64, y as f64));
        }
        let mouse = self.link.preferences.lock().unwrap().as_ref().is_none_or(|(s,_)| s.touch_mouse);
        if self.mouse_down && mouse { self.cursor } else { None }
    }

    /// Android: controller buttons arrive as key codes winit does not name. Returns `Some` when the event was one
    /// (consumed); arrow keys also count as the D-pad but still reach the keyboard bindings.
    fn native_key(&mut self, event: &winit::event::KeyEvent) -> Option<bool> {
        let pressed = event.state == ElementState::Pressed;
        let code = match event.physical_key {
            PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Android(code)) => code,
            PhysicalKey::Code(KeyCode::ArrowUp) if cfg!(target_os = "android") => 19,
            PhysicalKey::Code(KeyCode::ArrowDown) if cfg!(target_os = "android") => 20,
            PhysicalKey::Code(KeyCode::ArrowLeft) if cfg!(target_os = "android") => 21,
            PhysicalKey::Code(KeyCode::ArrowRight) if cfg!(target_os = "android") => 22,
            _ => return None,
        };
        let mut s = self.link.input.lock().unwrap();
        if code == crate::touch::ANDROID_BACK {
            // Back opens the pause menu at once: the back gesture sends its press and release together, between
            // two polls of the game, so it cannot go through the held keys the game polls.
            drop(s);
            self.link.pause_key(pressed);
            return Some(pressed);
        }
        let button = crate::touch::android_pad_button(code).and_then(controls::pad_index)?;
        if pressed { s.native_pad |= 1 << button } else { s.native_pad &= !(1 << button) }
        (!(19..=22).contains(&code)).then_some(pressed)
    }

    /// Android: the controller stick moved; it holds the `Stick*` buttons past the deadzone.
    fn update_stick(&mut self) {
        let Some((x, y)) = self.touch.stick else { return };
        let dz = self.gfx.as_ref().map_or(0.5, |g| g.menu.settings.deadzone as f32 / 100.0);
        let mut bits = 0u32;
        for (name, held) in [("StickUp", y < -dz), ("StickDown", y > dz), ("StickLeft", x < -dz), ("StickRight", x > dz)] {
            if let Some(i) = controls::pad_index(name) {
                let bit = 1u32 << i;
                bits |= bit * held as u32;
                self.link.input.lock().unwrap().native_pad &= !bit;
            }
        }
        self.link.input.lock().unwrap().native_pad |= bits;
    }

    fn update_touch(&self) {
        let enabled = !self.link.menu_open.load(Ordering::Acquire);
        let pointer = self.pointer();
        let children=self.guest.lock().unwrap().clone();
        if !children.is_empty() {
            let pos=if enabled { pointer } else { None };
            let touch=|slot:usize|match (&self.gfx,pos) {
                (Some(g),Some(c))=>g.split.as_ref().and_then(|s|s.get(slot)).and_then(|v|v.touch(c.x,c.y)),
                _=>None,
            };
            self.link.input.lock().unwrap().touch=touch(0);
            for child in &children {child.input.lock().unwrap().touch=touch(child.slot);}
            return;
        }
        let touch = match (enabled && pointer.is_some(), pointer, &self.gfx) {
            (true, Some(c), Some(g)) if g.combined_active() => crate::arrange::touch(&g.shown, c.x as f32, c.y as f32)
                .or_else(|| overlay_touch(&g.display, &g.layout, g.scale, c.x, c.y)),
            (true, Some(c), Some(g)) => {
                let l = g.classic_layout();
                l.touch(c.x, c.y).or_else(|| overlay_touch(&g.display, &l, g.scale, c.x, c.y))
            }
            _ => None,
        };
        self.link.input.lock().unwrap().touch = touch;
    }
}

#[cfg(not(feature = "sdl"))]
impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let combined = self.display.settings.layout == mkds_builder::settings::Layout::Combined && self.display.widescreen_mod;
        let (w, h) = if combined { ((256 + 2 * self.display.margin(true)) * 3 / 2, 288) } else if self.display.side_by_side { (W * 2, H / 2) } else { (W, H) };
        let factor = self.display.settings.window_size;
        // The cartridge's icon when the ROM has one (the MKDSrust logo otherwise). Windows shrinks the title-bar icon
        // to 16-24 pixels, so it gets the original 32 x 32; X11 docks show large icons, so they get 128 x 128.
        let icon = |factor: usize| self.display.icon.as_deref().and_then(|i| scaled_icon(i, factor)).unwrap_or_else(brand_icon);
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_window_icon(Some(icon(if cfg!(windows) { 1 } else { 4 })))
            .with_inner_size(LogicalSize::new(w * factor, h * factor))
            .with_min_inner_size(LogicalSize::new(w / 2, h / 2))
            .with_fullscreen(self.display.fullscreen.then_some(Fullscreen::Borderless(None)));
        // Wayland has no window icons: the compositor takes the icon of the .desktop file named like the app id,
        // which `desktop_entry` installs. X11 gets the same class name.
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
        let attrs = {
            desktop_entry(self.display.icon.as_deref());
            let attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, APP_ID, APP_ID);
            winit::platform::x11::WindowAttributesExtX11::with_name(attrs, APP_ID, APP_ID)
        };
        let made = event_loop.create_window(attrs).map_err(|e| format!("Cannot open game window: {e}")).and_then(|w| {
            #[cfg(windows)]
            taskbar_icon_from_exe(&w);
            let w = Arc::new(w);
            Presenter::new(Arc::clone(&w), self.display.clone()).map(|p| (w, p))
        });
        match made {
            Ok((w, mut p)) => {
                if std::mem::take(&mut self.suspended) {
                    p.menu.pause = true; // back from the background: the game waits until Resume
                }
                self.link.input.lock().unwrap().focused = w.has_focus();
                self.window = Some(w);
                self.gfx = Some(p);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    /// Android destroys the window's surface whenever the app leaves the screen: pause the game and drop the
    /// window; `resumed` opens a new one. Other systems never suspend.
    fn suspended(&mut self, _: &ActiveEventLoop) {
        if !cfg!(target_os = "android") || self.window.is_none() {
            return;
        }
        if let Some(g) = &self.gfx {
            self.display.settings = g.menu.settings.clone(); // keep this session's changes for the new window
        }
        self.link.paused.store(true, Ordering::Release);
        self.link.menu_open.store(true, Ordering::Release);
        {
            let mut input = self.link.input.lock().unwrap();
            input.held.clear(); input.touch = None; input.overlay = 0; input.native_pad = 0; input.focused = false;
        }
        self.touch.clear();
        self.mouse_down = false;
        self.gfx = None;
        self.window = None;
        self.suspended = true;
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _: ()) {
        if self.link.finished.load(Ordering::Acquire) {
            event_loop.exit();
        } else if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let (Some(g), Some(w)) = (&mut self.gfx, &self.window) {
            g.menu.event(w, &event);
            if let WindowEvent::KeyboardInput { event, .. } = &event {
                if event.state == ElementState::Pressed && !event.repeat {
                    if event.physical_key == PhysicalKey::Code(KeyCode::F10) {
                        g.menu.open = !g.menu.open;
                        g.menu.cancel_capture();
                        self.mouse_down = false;
                        let mut input = self.link.input.lock().unwrap();
                        input.held.clear(); input.touch = None; input.overlay = 0; input.native_pad = 0;
                        w.request_redraw();
                        self.link.menu_open.store(g.menu.open || g.menu.pause, Ordering::Release);
                        return;
                    } else if g.menu.open || g.menu.pause {
                        let was_paused = g.menu.pause;
                        g.menu.key(event);
                        if crate::touch::is_escape(event.physical_key) || (was_paused && !g.menu.pause) {
                            self.link.quit_held.store(true, Ordering::Release); // Esc closed it: wait for the release
                        }
                        if was_paused && !g.menu.pause {
                            self.link.input_guard.store(true, Ordering::Release);
                            self.link.input.lock().unwrap().held.clear();
                        }
                        self.link.menu_open.store(g.menu.open || g.menu.pause, Ordering::Release);
                        w.request_redraw();
                        return;
                    }
                }
            }
            self.link.menu_open.store(g.menu.open || g.menu.pause, Ordering::Release);
            if g.menu.open || g.menu.pause {
                match &event {
                    WindowEvent::KeyboardInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::Touch(_) => {
                        self.touch.clear();
                        w.request_redraw();
                        return;
                    }
                    _ => {}
                }
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                self.link.closed.store(true, Ordering::Release);
            }
            WindowEvent::Focused(focused) => {
                for child in self.guest.lock().unwrap().iter() {
                    let mut input=child.input.lock().unwrap();
                    input.focused=focused;
                    if !focused {input.held.clear();input.touch=None;input.overlay=0;input.native_pad=0;}
                }
                if !focused {self.mouse_down=false;self.touch.clear();}
                let mut s = self.link.input.lock().unwrap();
                s.focused = focused;
                if !focused {
                    s.held.clear(); // an inactive window releases every key (keys released elsewhere never arrive)
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.native_key(&event).is_some() {
                    return;
                }
                let PhysicalKey::Code(code) = event.physical_key else { return };
                if event.state == ElementState::Pressed && !event.repeat && code == KeyCode::F9 && self.display.widescreen_mod {
                    if let Some(g) = &mut self.gfx {
                        // Off -> Picture -> Track -> Off; Combined always shows the map in races: Picture <-> Track
                        let combined = g.combined_active();
                        let s = &mut g.menu.settings;
                        (s.map_overlay, s.map_overlay_track) = match (s.map_overlay || combined, s.map_overlay_track) {
                            (false, _) => (true, false),
                            (true, false) => (true, true),
                            (true, true) => (combined, false),
                        };
                    }
                    if let Some(w) = &self.window { w.request_redraw(); }
                    return;
                }
                if event.state == ElementState::Pressed && !event.repeat && code == KeyCode::F11 {
                    if let Some(w) = &self.window {
                        if let Some(g) = &mut self.gfx { g.menu.settings.fullscreen = w.fullscreen().is_none(); }
                        w.request_redraw();
                    }
                }
                let mut s = self.link.input.lock().unwrap();
                match event.state {
                    ElementState::Pressed => {
                        if let Some(k) = key_index(code, &event.logical_key) {
                            s.held.insert(code, k);
                        }
                    }
                    ElementState::Released => {
                        s.held.remove(&code);
                    }
                }
            }
            WindowEvent::Touch(t) => {
                let controls = self.touch_controls();
                let (x, y) = (t.location.x as f32, t.location.y as f32);
                match self.touch.touch(t.device_id, t.id, t.phase, x, y, &controls) {
                    crate::touch::Changed::Fingers => self.update_fingers(),
                    crate::touch::Changed::Stick => self.update_stick(),
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some(position);
                if self.mouse_down {
                    self.update_touch();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.update_touch();
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                self.mouse_down = state == ElementState::Pressed;
                self.update_touch();
            }
            WindowEvent::Resized(size) => {
                if let Some(g) = &mut self.gfx {
                    g.resize(size);
                }
            }
            WindowEvent::RedrawRequested => {
                let guests=self.guest.lock().unwrap().clone();
                let touch_controls = self.touch_controls();
                if SCREENS_AT_TOP.swap(!touch_controls.is_empty(), Ordering::Relaxed) != !touch_controls.is_empty() {
                    if let Some(g) = &mut self.gfx { let size = g.window.inner_size(); g.resize(size); }
                }
                let Some(g) = &mut self.gfx else { return };
                g.menu.touch_held = self.touch.buttons(&touch_controls);
                g.menu.touch_overlay = touch_controls;
                match draw_queued(&self.link, &guests, g) {
                    Ok(true) => if let Some(w) = &self.window {
                        w.request_redraw(); // the next queued frame at the next refresh
                    },
                    Ok(false) => {}
                    Err(e) => {
                        self.error = Some(e);
                        self.link.closed.store(true, Ordering::Release);
                        event_loop.exit();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Shows the next queued frame (and the couch players' latest ones), keeping the couch players' pause state in step
/// with the host's menu. Returns whether to draw again at the next refresh: more frames are queued, or the pause
/// menu is open (it stops the frames, so it keeps itself drawn).
fn draw_queued(link: &HostLink, guests: &[Arc<HostLink>], g: &mut Presenter) -> Result<bool, String> {
    let focused=link.input.lock().unwrap().focused;
    let guest_frames:Vec<_>=guests.iter().map(|child|{
        child.input.lock().unwrap().focused=focused;
        let mut q=child.frames.lock().unwrap();let f=q.pop_back();q.clear();(&**child,f)
    }).collect();
    // MKDS_COUCH_V11: guest pause requests feed the one window/host menu.
    let was_paused=link.paused();
    for child in guests {
        if child.pause_request.swap(false,Ordering::AcqRel) && !was_paused && !link.menu_open.load(Ordering::Acquire) {
            link.pause_request.store(true,Ordering::Release);
        }
    }
    let (frame, more) = {
        let mut q = link.frames.lock().unwrap();
        let f = q.pop_front();
        (f, !q.is_empty())
    };
    g.draw(frame, link, guest_frames)?;
    for child in guests {
        let paused=link.paused();
        if was_paused && !paused {
            child.input_guard.store(true,Ordering::Release);
            child.quit_held.store(true,Ordering::Release);
            child.pause_request.store(false,Ordering::Release);
        }
        child.menu_open.store(link.menu_open.load(Ordering::Acquire),Ordering::Release);
        child.paused.store(paused,Ordering::Release);
    }
    Ok(more || g.menu.pause)
}

/// The `controls.txt` key for a key event: letters by what the key types (so `Z` means the key labelled Z on any
/// layout), everything else by its position.
pub fn key_index(code: KeyCode, logical: &Key) -> Option<usize> {
    if let Key::Character(s) = logical {
        let mut chars = s.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if c.is_ascii_alphabetic() && !physical_is_numpad(code) {
                return controls::key_index(&c.to_ascii_uppercase().to_string());
            }
        }
    }
    controls::key_index(physical_name(code)?)
}

fn physical_is_numpad(code: KeyCode) -> bool {
    physical_name(code).is_some_and(|n| n.starts_with("NumPad"))
}

fn physical_name(code: KeyCode) -> Option<&'static str> {
    use KeyCode::*;
    Some(match code {
        KeyA => "A", KeyB => "B", KeyC => "C", KeyD => "D", KeyE => "E", KeyF => "F", KeyG => "G", KeyH => "H",
        KeyI => "I", KeyJ => "J", KeyK => "K", KeyL => "L", KeyM => "M", KeyN => "N", KeyO => "O", KeyP => "P",
        KeyQ => "Q", KeyR => "R", KeyS => "S", KeyT => "T", KeyU => "U", KeyV => "V", KeyW => "W", KeyX => "X",
        KeyY => "Y", KeyZ => "Z",
        Digit0 => "Key0", Digit1 => "Key1", Digit2 => "Key2", Digit3 => "Key3", Digit4 => "Key4",
        Digit5 => "Key5", Digit6 => "Key6", Digit7 => "Key7", Digit8 => "Key8", Digit9 => "Key9",
        F1 => "F1", F2 => "F2", F3 => "F3", F4 => "F4", F5 => "F5", F6 => "F6", F7 => "F7", F8 => "F8",
        F9 => "F9", F10 => "F10", F11 => "F11", F12 => "F12", F13 => "F13", F14 => "F14", F15 => "F15",
        ArrowDown => "Down", ArrowLeft => "Left", ArrowRight => "Right", ArrowUp => "Up",
        Quote => "Apostrophe", Backquote => "Backquote", Backslash => "Backslash", Comma => "Comma", Equal => "Equal",
        BracketLeft => "LeftBracket", Minus => "Minus", Period => "Period", BracketRight => "RightBracket",
        Semicolon => "Semicolon", Slash => "Slash",
        Backspace => "Backspace", Delete => "Delete", End => "End", Enter => "Enter", Escape => "Escape",
        Home => "Home", Insert => "Insert", ContextMenu => "Menu", PageDown => "PageDown", PageUp => "PageUp",
        Pause => "Pause", Space => "Space", Tab => "Tab", NumLock => "NumLock", CapsLock => "CapsLock",
        ScrollLock => "ScrollLock",
        ShiftLeft => "LeftShift", ShiftRight => "RightShift", ControlLeft => "LeftCtrl", ControlRight => "RightCtrl",
        Numpad0 => "NumPad0", Numpad1 => "NumPad1", Numpad2 => "NumPad2", Numpad3 => "NumPad3", Numpad4 => "NumPad4",
        Numpad5 => "NumPad5", Numpad6 => "NumPad6", Numpad7 => "NumPad7", Numpad8 => "NumPad8", Numpad9 => "NumPad9",
        NumpadDecimal => "NumPadDot", NumpadDivide => "NumPadSlash", NumpadMultiply => "NumPadAsterisk",
        NumpadSubtract => "NumPadMinus", NumpadAdd => "NumPadPlus", NumpadEnter => "NumPadEnter",
        AltLeft => "LeftAlt", AltRight => "RightAlt", SuperLeft => "LeftSuper", SuperRight => "RightSuper",
        _ => return None,
    })
}

/// The map overlay's rectangle (compositor output pixels of the 3D screen at `scale`, bottom-right with a small
/// inset), opacity 0-255 and style, when the Widescreen mod's MapOverlay is on.
/// `force`: the Combined layout's race, which always shows it.
///
/// Pixel-exact: when the chosen size reaches one output pixel per touch-screen pixel, the overlay snaps to the nearest
/// whole multiple (every touch-screen pixel the same number of output pixels, none dropped or doubled). Smaller
/// overlays (low scales) have to shrink the touch screen and keep the chosen size.
pub fn map_overlay(display: &Display, margin: u32, force: bool, scale: u32) -> Option<([u32; 4], u32, OverlayStyle)> {
    let s = &display.settings;
    if !display.widescreen_mod || !(s.map_overlay || force) {
        return None;
    }
    let style = if s.map_overlay_track { OverlayStyle::Track } else { OverlayStyle::Picture };
    let scale = scale.max(1);
    let cols = style.source_columns().1;
    let screen_h = 192 * scale;
    let want = screen_h * s.map_overlay_size.clamp(25, 75) / 100;
    let (w, h) = if want >= 192 {
        let k = ((want + 96) / 192).clamp(1, scale);
        (cols * k, 192 * k)
    } else {
        (want * cols / 192, want)
    };
    let inset = (4 * scale).min(screen_h - h);
    let width = (256 + 2 * margin) * scale;
    Some(([width - w - inset, screen_h - h - inset, w, h], s.map_overlay_opacity.clamp(30, 100) * 255 / 100, style))
}

/// Window pixel inside the map overlay -> the touch-screen pixel it shows (clicking the overlay taps the map).
#[cfg_attr(feature = "sdl", allow(dead_code))]
fn overlay_touch(display: &Display, layout: &Layout, scale: u32, px: f64, py: f64) -> Option<(u8, u8)> {
    let (r, _, style) = map_overlay(display, layout.margin, layout.force_overlay, scale)?;
    let t = layout.top;
    let s = scale.max(1) as f64;
    let sw = (256.0 + 2.0 * layout.margin as f64) * s;
    let (x, y) = ((px - t.x) / t.w * sw, (py - t.y) / t.h * 192.0 * s);
    let (rx, ry, rw, rh) = (r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64);
    if t.w <= 0.0 || x < rx || x >= rx + rw || y < ry || y >= ry + rh {
        return None;
    }
    let (x0, cols) = style.source_columns();
    Some(((x0 as f64 + (x - rx) / rw * cols as f64).min(255.0) as u8, ((y - ry) / rh * 192.0).min(191.0) as u8))
}

/// A screen's rectangle in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Where the two screens sit in the window: the largest arrangement that fits (stacked 256x384 or side by side
/// 512x192), centred, keeping the DS's pixel shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub top: Rect,
    pub bottom: Rect,
    pub side_by_side: bool,
    /// Widescreen DS pixels on each side of both screens.
    pub margin: u32,
    /// Combined layout in a race: the map overlay shows whatever the MapOverlay setting says.
    pub force_overlay: bool,
}

/// The on-screen touch controls show: portrait windows put the screens at the top to leave room for them.
static SCREENS_AT_TOP: AtomicBool = AtomicBool::new(false);

impl Layout {
    pub fn fit(width: u32, height: u32, side_by_side: bool) -> Layout {
        let (cw, ch) = if side_by_side { (512.0, 192.0) } else { (256.0, 384.0) };
        let s = (width as f64 / cw).min(height as f64 / ch).max(0.0);
        let (x, y) = ((width as f64 - cw * s) / 2.0, (height as f64 - ch * s) / 2.0);
        let (w, h) = (256.0 * s, 192.0 * s);
        let top = Rect { x, y, w, h };
        let bottom = if side_by_side { Rect { x: x + w, y, w, h } } else { Rect { x, y: y + h, w, h } };
        Layout { top, bottom, side_by_side, margin: 0, force_overlay: false }
    }

    /// `margin`: widescreen DS pixels on each side of both screens (0 = the DS's 256 columns).
    fn configured(width: u32, height: u32, settings: &mkds_builder::settings::Settings, margin: u32) -> Layout {
        let side = settings.layout == mkds_builder::settings::Layout::SideBySide;
        let gap = settings.gap as f64;
        let sw = 256.0 + 2.0 * margin as f64;
        let (cw,ch) = if settings.single_screen { (sw,192.0) } else if side { (2.0*sw+gap,192.0) } else { (sw,384.0+gap) };
        let scale = (width as f64 / cw).min(height as f64 / ch);
        // Portrait with the on-screen buttons: the screens at the top, the buttons below them (like a DS).
        let top = height > width && SCREENS_AT_TOP.load(Ordering::Relaxed);
        let first = Rect { x: (width as f64-cw*scale)/2.0, y: if top { 0.0 } else { (height as f64-ch*scale)/2.0 }, w: sw*scale, h: 192.0*scale };
        let second = if settings.single_screen { Rect { w: 0.0, h: 0.0, ..first } } else if side { Rect { x: first.x+(sw+gap)*scale, ..first } } else { Rect { y: first.y+(192.0+gap)*scale, ..first } };
        let (top,bottom) = if settings.swap_screens { (second,first) } else { (first,second) };
        Layout { top,bottom,side_by_side: side, margin, force_overlay: false }
    }

    /// Combined layout: `top` is where the race's wide 3D screen goes (the arrangement draws the rest).
    fn combined(width: u32, height: u32, margin: u32, race: bool) -> Layout {
        let pieces = crate::arrange::arrange(crate::arrange::Scene::Race, width as f32, height as f32, margin);
        let [x, y, w, h] = pieces[0].dst.map(|v| v as f64);
        Layout { top: Rect { x, y, w, h }, bottom: Rect { x, y, w: 0.0, h: 0.0 }, side_by_side: false, margin, force_overlay: race }
    }

    /// Window pixel -> bottom-screen pixel, if it lies on the bottom screen (outside a widescreen side bar).
    pub fn touch(&self, px: f64, py: f64) -> Option<(u8, u8)> {
        let r = self.bottom;
        if r.w <= 0.0 {
            return None;
        }
        let x = (px - r.x) / r.w * (256.0 + 2.0 * self.margin as f64) - self.margin as f64;
        let y = (py - r.y) / r.h * 192.0;
        ((0.0..256.0).contains(&x) && (0.0..192.0).contains(&y)).then(|| (x as u8, y as u8))
    }

    /// The scale `Auto` uses: enough GPU pixels for every window pixel of a screen, 1 to [`AUTO_MAX`].
    pub fn auto_scale(&self) -> u32 {
        ((self.top.h.max(self.bottom.h) / 192.0).ceil() as u32).clamp(1, AUTO_MAX)
    }
}

const PRESENT_WGSL: &str = r#"
@group(0) @binding(0) var screens: texture_2d<f32>;
@group(0) @binding(1) var nearest: sampler;
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) @interpolate(flat) soft: u32 };
// Instance 0: the whole texture (stacked screens); 1: its top half; 2: its bottom half (side by side).
// Instances 3-5: the same with the Smooth filter. Instances 6-11: all of these upside down, for a target whose
// rows run bottom to top (an OpenGL ES window's own framebuffer).
@vertex fn vs(@builtin(vertex_index) i: u32, @builtin(instance_index) instance: u32) -> Out {
    let part = instance % 3u;
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Out;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    let v = select(1.0 - p.y, p.y, instance >= 6u);
    o.uv = vec2<f32>(p.x, select(select(0.5 + v * 0.5, v * 0.5, part == 1u), v, part == 0u));
    o.soft = (instance / 3u) % 2u;
    return o;
}
// Sharp (default): sharp bilinear. Every texel covers the same width on screen at any window size, crisp inside and
// blended over one screen pixel at its edges, so no pixel is dropped or drawn wider than its neighbours.
@fragment fn fs(o: Out) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(screens));
    let t = o.uv * size;
    let per_texel = 1.0 / max(fwidth(t), vec2<f32>(1e-5)); // screen pixels per texel
    if o.soft != 0u { return textureSampleLevel(screens, nearest, o.uv, 0.0); }
    let q = t - 0.5;
    let f = clamp((fract(q) - 0.5) * max(per_texel, vec2<f32>(1.0)) + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSampleLevel(screens, nearest, (floor(q) + f + 0.5) / size, 0.0);
}
"#;

/// Uploads the frame and draws it into the window, scaled to fit.
struct Presenter {
    window: Arc<HostWindow>,
    gpu: Gpu,
    surface: Target,
    config: wgpu::SurfaceConfiguration,
    screens: wgpu::Texture,
    bind: wgpu::BindGroup,
    bind_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    layout: Layout,
    rgba: Vec<u8>,
    /// The GPU renderer, created with the first GPU frame, and the bind group showing its output.
    gpu_path: Option<(Renderer3d, Compositor, wgpu::BindGroup)>,
    /// `gpu_path` no longer matches the window (new scale or width): rebuilt with the next game frame. Until then
    /// the old one keeps showing the last picture, so a paused game stays visible when the screen turns.
    gpu_path_stale: bool,
    scale: u32,
    display: Display,
    showing_gpu: bool,
    /// The adapter can run the GPU renderer (compute shaders, writable RGBA8 storage textures); otherwise GPU frames
    /// are finished on the CPU.
    compute_ok: bool,
    menu: crate::menu::Menu,
    /// Combined layout: the pass that draws the arrangement, the pieces shown last (touch maps through them), the
    /// arrangement a transition started from, the scene arranged for and when it changed.
    pieces: Option<crate::gpu::pieces::PiecesPass>,
    pub(crate) shown: Vec<crate::arrange::Piece>,
    from: Vec<crate::arrange::Piece>,
    scene: Option<crate::arrange::Scene>,
    since: std::time::Instant,
    a_top: bool,
    split: Option<Vec<SplitView>>,
    /// When display sync last looked at the display's refresh rate.
    #[cfg(not(feature = "sdl"))]
    since_sync: std::time::Instant,
    /// `sdl`: the texture drawn last, for the host loop to put on the screen.
    #[cfg(feature = "sdl")]
    shown_texture: Option<sdl::Shown>,
}

/// Where [`Presenter`] draws: the window's wgpu surface, or (`sdl`) a texture the SDL window copies to the screen.
enum Target {
    #[cfg(not(feature = "sdl"))]
    Surface(wgpu::Surface<'static>),
    #[cfg(feature = "sdl")]
    Sdl(sdl::Screen),
}

/// The texture one frame is drawn into ([`Presenter::acquire`]).
enum Acquired {
    #[cfg(not(feature = "sdl"))]
    Surface(wgpu::SurfaceTexture),
    #[cfg(feature = "sdl")]
    Sdl(wgpu::Texture),
    /// The window's own framebuffer ([`sdl::Screen::framebuffer`]): its rows run bottom to top.
    #[cfg(feature = "sdl")]
    SdlFramebuffer(wgpu::Texture),
}

impl Acquired {
    fn texture(&self) -> &wgpu::Texture {
        match self {
            #[cfg(not(feature = "sdl"))]
            Acquired::Surface(t) => &t.texture,
            #[cfg(feature = "sdl")]
            Acquired::Sdl(t) | Acquired::SdlFramebuffer(t) => t,
        }
    }

    /// The target's rows run bottom to top: what is drawn into it is drawn upside down.
    fn bottom_up(&self) -> bool {
        match self {
            #[cfg(feature = "sdl")]
            Acquired::SdlFramebuffer(_) => true,
            _ => false,
        }
    }
}

impl Target {
    fn configure(&mut self, device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) {
        match self {
            #[cfg(not(feature = "sdl"))]
            Target::Surface(s) => s.configure(device, config),
            #[cfg(feature = "sdl")]
            Target::Sdl(s) => { s.texture(device, config); }
        }
    }
}

impl Presenter {
    /// The texture to draw this frame into; `None` when there is none to draw into this time (the window is asked to
    /// draw again). `what` names the display in an error.
    fn acquire(&mut self, what: &str) -> Result<Option<Acquired>, String> {
        self.acquire_for(what, false)
    }

    /// [`Presenter::acquire`]; `plain`: only the screens are drawn this frame, by the present pipeline, which can
    /// draw upside down - so (`sdl`) straight into the window's framebuffer, sparing the copy of a whole screen.
    #[cfg_attr(feature = "sdl", allow(unused_variables))]
    fn acquire_for(&mut self, what: &str, plain: bool) -> Result<Option<Acquired>, String> {
        #[cfg(not(feature = "sdl"))]
        let _ = plain;
        let acquired = match &mut self.surface {
            #[cfg(not(feature = "sdl"))]
            Target::Surface(surface) => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Acquired::Surface(t),
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Ok(None),
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    surface.configure(&self.gpu.device, &self.config);
                    self.window.request_redraw();
                    return Ok(None);
                }
                other => return Err(format!("{what} failed: {other:?}")),
            },
            #[cfg(feature = "sdl")]
            Target::Sdl(screen) if plain => Acquired::SdlFramebuffer(screen.framebuffer(&self.gpu.device, &self.config)),
            #[cfg(feature = "sdl")]
            Target::Sdl(screen) => Acquired::Sdl(screen.texture(&self.gpu.device, &self.config)),
        };
        let t = acquired.texture();
        if (t.width(), t.height()) != (self.config.width, self.config.height) {
            drop(acquired);
            self.resize(self.window.inner_size());
            self.window.request_redraw();
            return Ok(None);
        }
        Ok(Some(acquired))
    }

    /// Shows a frame drawn into [`Presenter::acquire`]'s texture (its commands are submitted).
    fn present(&mut self, acquired: Acquired) {
        self.window.pre_present_notify();
        match acquired {
            #[cfg(not(feature = "sdl"))]
            Acquired::Surface(t) => self.gpu.queue.present(t),
            #[cfg(feature = "sdl")]
            Acquired::Sdl(t) => self.shown_texture = Some(sdl::Shown::Texture(t)),
            #[cfg(feature = "sdl")]
            Acquired::SdlFramebuffer(_) => self.shown_texture = Some(sdl::Shown::Framebuffer),
        }
    }

    #[cfg(not(feature = "sdl"))]
    fn new(window: Arc<Window>, display: Display) -> Result<Presenter, String> {
        #[cfg(target_os = "android")]
        if display.settings.orientation != mkds_builder::settings::Orientation::Auto {
            crate::android::set_orientation(display.settings.orientation); // the manifest starts it at Auto
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance.create_surface(Arc::clone(&window)).map_err(|e| format!("Cannot draw into the window: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| format!("No graphics adapter for the window: {e}"))?;
        let gpu = Gpu::from_adapter(adapter)?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .ok_or("The graphics adapter cannot draw into this window")?;
        if gpu.srgb_view_formats().is_empty() && config.format.is_srgb() {
            // No sRGB views of the screens texture: draw into the surface's plain format (same colours).
            let plain = config.format.remove_srgb_suffix();
            if surface.get_capabilities(&gpu.adapter).formats.contains(&plain) {
                config.format = plain;
            }
        }
        config.present_mode = if display.settings.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        Presenter::with_target(window, display, gpu, Target::Surface(surface), config)
    }

    /// `sdl`: draws through the SDL window's OpenGL ES context (`adapter` comes from it).
    #[cfg(feature = "sdl")]
    fn new_sdl(window: Arc<HostWindow>, display: Display, adapter: wgpu::Adapter) -> Result<Presenter, String> {
        let gpu = Gpu::from_adapter(adapter)?;
        let config = sdl::Screen::config(window.inner_size(), display.settings.vsync);
        Presenter::with_target(window, display, gpu, Target::Sdl(sdl::Screen::new()), config)
    }

    fn with_target(window: Arc<HostWindow>, display: Display, gpu: Gpu, mut surface: Target, config: wgpu::SurfaceConfiguration) -> Result<Presenter, String> {
        surface.configure(&gpu.device, &config);
        let screens = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screens"),
            size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Same encoding as the window, so the DS colours reach the screen unchanged.
            format: if config.format.is_srgb() { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Linear for both filters: Sharp is sharp bilinear in the shader (see `PRESENT_WGSL`).
        let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present"),
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&screens.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let shader = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(PRESENT_WGSL.into()),
        });
        let pipeline_layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: config.format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let downlevel = gpu.adapter.get_downlevel_capabilities();
        let storage = gpu.adapter.get_texture_format_features(wgpu::TextureFormat::Rgba8Unorm).allowed_usages;
        let compute_ok = downlevel.flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && storage.contains(wgpu::TextureUsages::STORAGE_BINDING);
        if !compute_ok { crate::couch_native::set_no_compute(); }
        if !compute_ok {
            eprintln!("This graphics adapter cannot run the GPU renderer; the CPU finishes each frame (as --renderer software).");
        }
        let layout = Presenter::layout_for(config.width, config.height, &display, compute_ok, false);
        let scale = display.scale.unwrap_or_else(|| layout.auto_scale());
        eprintln!("Display: {} renderer at {scale}x, {}", gpu.adapter.get_info().name, if display.scale.is_none() { "Auto" } else { "fixed" });
        let menu = crate::menu::Menu::new(&window, &gpu, config.format, &display);
        Ok(Presenter {
            window, gpu, surface, config, screens, bind, bind_layout, sampler, pipeline, layout,
            rgba: vec![0; (W * H * 4) as usize], gpu_path: None, gpu_path_stale: false, scale, display, showing_gpu: false, compute_ok, menu,
            pieces: None, shown: Vec::new(), from: Vec::new(), scene: None, since: std::time::Instant::now(), a_top: true, split: None,
            #[cfg(not(feature = "sdl"))]
            since_sync: std::time::Instant::now() - std::time::Duration::from_secs(2),
            #[cfg(feature = "sdl")]
            shown_texture: None,
        })
    }

    fn layout_for(width: u32, height: u32, display: &Display, compute_ok: bool, race: bool) -> Layout {
        let margin = display.margin(compute_ok);
        if display.combined(compute_ok) {
            Layout::combined(width, height, margin, race)
        } else {
            Layout::configured(width, height, &display.settings, margin)
        }
    }

    /// The layout for frames the Combined layout does not draw (software frames keep the classic layouts).
    fn classic_layout(&self) -> Layout {
        if self.display.combined(self.compute_ok) {
            Layout::configured(self.config.width, self.config.height, &self.display.settings, 0)
        } else {
            self.layout
        }
    }

    /// The Combined layout is drawing this frame (GPU frames; software frames keep the classic layouts).
    pub(crate) fn combined_active(&self) -> bool {
        self.display.combined(self.compute_ok) && self.showing_gpu
    }

    fn apply_settings(&mut self) {
        let settings = self.menu.settings.clone();
        let old = self.display.settings.clone();
        if settings == old { return; }
        #[cfg(target_os = "android")]
        if settings.orientation != old.orientation { crate::android::set_orientation(settings.orientation); }
        self.display.scale = settings.scale;
        self.display.smooth = settings.smooth;
        self.display.side_by_side = settings.layout == mkds_builder::settings::Layout::SideBySide;
        if settings.fullscreen != old.fullscreen {
            self.window.set_fullscreen(settings.fullscreen.then_some(Fullscreen::Borderless(None)));
        }
        if settings.window_size != old.window_size {
            let (w,h) = if self.display.side_by_side { (512,192) } else { (256,384) };
            let _ = self.window.request_inner_size(LogicalSize::new(w * settings.window_size, h * settings.window_size));
        }
        self.config.present_mode = if settings.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        // (Sharp or Smooth is chosen per draw, see `PRESENT_WGSL`; the sampler stays linear.)
        self.display.settings = settings;
        self.resize(self.window.inner_size());
        let scale = self.display.scale.unwrap_or_else(|| self.layout.auto_scale());
        if scale != self.scale { self.scale = scale; self.gpu_path_stale = true; }
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return; // minimised
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.gpu.device, &self.config);
        self.layout = Presenter::layout_for(size.width, size.height, &self.display, self.compute_ok, self.scene == Some(crate::arrange::Scene::Race));
        if self.gpu_path.as_ref().is_some_and(|(r, _, _)| r.margin() != self.layout.margin) {
            self.gpu_path_stale = true; // rebuilt at the new width with the next frame
        }
        if self.display.scale.is_none() && self.layout.auto_scale() != self.scale {
            self.scale = self.layout.auto_scale();
            self.gpu_path_stale = true; // rebuilt at the new scale with the next frame
        }
    }

    fn bind_texture(&self, texture: &wgpu::Texture, srgb_view: bool) -> wgpu::BindGroup {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: srgb_view.then_some(wgpu::TextureFormat::Rgba8UnormSrgb),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING), // sRGB views cannot be storage
            ..Default::default()
        });
        self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    fn draw(&mut self, frame: Option<Frame>, link: &HostLink, guests: Vec<(&HostLink,Option<Frame>)>) -> Result<(), String> {
        let game_frame = frame.is_some();
        self.menu.prepare(&self.window, link, frame.is_some());
        self.apply_settings();
        // Display sync: the refresh rate of the display the window is on (it can be dragged to another).
        #[cfg(not(feature = "sdl"))]
        if self.since_sync.elapsed() >= std::time::Duration::from_secs(1) {
            self.since_sync = std::time::Instant::now();
            let s = &self.display.settings;
            let on = s.display_sync && s.vsync && s.frame_limiter && s.speed == 100;
            crate::pace::set_display(self.window.current_monitor().and_then(|m| m.refresh_rate_millihertz()), on);
        }
        let size=self.window.inner_size();
        if size.width==0 || size.height==0 { return Ok(()); }
        if (size.width,size.height)!=(self.config.width,self.config.height) { self.resize(size); }
        if !guests.is_empty() {
            return self.draw_split(frame,link,guests);
        }
        if self.split.take().is_some() { self.gpu_path=None; self.scene=None; self.shown.clear(); }
        let frame = match frame {
            // Adapters without compute keep the complete software renderer.
            Some(Frame::Gpu(f)) if !self.compute_ok => Some(Frame::Pixels(f.snap.screens())),
            other => other,
        };
        if let Some(Frame::Gpu(f)) = &frame {
            if std::mem::take(&mut self.gpu_path_stale) {
                self.gpu_path = None;
            }
            if self.gpu_path.is_none() {
                let mut renderer = Renderer3d::new_wide(&self.gpu, self.scale, self.layout.margin);
                renderer.set_texture_dump(self.display.dump_textures.clone());
                if let Some(pack) = &self.display.texture_pack {
                    match renderer.set_texture_pack(Some(pack.clone())) {
                        Ok(n) => eprintln!("Texture pack: {} ({n} replacements)", pack.display()),
                        Err(e) => eprintln!("Texture pack not used: {e}"),
                    }
                }
                let mut compositor = Compositor::new_wide(&self.gpu, self.scale, self.layout.margin);
                compositor.set_combined(&self.gpu, self.display.combined(self.compute_ok));
                let bind = self.bind_texture(compositor.output(), self.config.format.is_srgb());
                self.gpu_path = Some((renderer, compositor, bind));
            }
            let combined = self.display.combined(self.compute_ok);
            let scene = crate::arrange::Scene::of(link.phase.load(Ordering::Acquire));
            let demo = link.demo_race.load(Ordering::Acquire);
            self.layout.force_overlay = combined && scene == crate::arrange::Scene::Race && !demo;
            self.a_top = f.snap.a_top();
            let (renderer, compositor, _) = self.gpu_path.as_mut().unwrap();
            compositor.set_combined(&self.gpu, combined);
            let overlay = map_overlay(&self.display, self.layout.margin, self.layout.force_overlay, compositor.scale());
            compositor.set_overlay(if demo || (combined && scene != crate::arrange::Scene::Race) { None } else { overlay });
            // Widescreen races: the HUD's left and right parts move against the edges of the wider screen, from the
            // countdown on (the HUD is up); the course flyover's name banner before it stays whole.
            let racing = link.phase.load(Ordering::Acquire) & (crate::arrange::RACING | crate::arrange::HUD) != 0;
            compositor.set_hud_spread(scene == crate::arrange::Scene::Race && racing && self.display.settings.hud_to_edges);
            // MKDS_COUCH_V12_ZOOM: solo race only; leave menus/results unchanged.
            let zoom=if scene==crate::arrange::Scene::Race {
                crate::gpu::three_d::camera_zoom::current(false)
            } else {100};
            renderer.set_race_zoom(zoom);
            link.visibility_view.store(if scene==crate::arrange::Scene::Race {
                zoom | (renderer.margin()<<8)
            } else {0},Ordering::Release);
            let layer = renderer.render(&self.gpu, &f.snap);
            let start = std::time::Instant::now();
            compositor.render_raw(&self.gpu, &f.snap, layer);
            let took = start.elapsed();
            let mut stats = link.gpu_2d_stats.lock().unwrap();
            stats.0 += took;
            stats.1 += 1;
            stats.2 += compositor.uploaded_2d();
            self.showing_gpu = true;
        }
        if let Some(Frame::Pixels(pixels)) = &frame {
            self.showing_gpu = false;
            for (out, p) in self.rgba.chunks_exact_mut(4).zip(pixels) {
                out.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]);
            }
            self.gpu.queue.write_texture(
                self.screens.as_image_copy(),
                &self.rgba,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) },
                self.screens.size(),
            );
        }
        let plain = !self.combined_active() && self.menu.paints_nothing();
        let Some(surface_texture) = self.acquire_for("Display", plain)? else { return Ok(()) };
        let target_size=[surface_texture.texture().width(),surface_texture.texture().height()];
        // Upside down in a bottom-up target: the rows of the picture, and where each screen goes.
        let (upside_down, height) = (6 * surface_texture.bottom_up() as u32, target_size[1] as f64);
        let place = |r: Rect| if upside_down != 0 { Rect { y: height - r.y - r.h, ..r } } else { r };
        let view = surface_texture.texture().create_view(&Default::default());
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            let l = self.classic_layout();
            if self.combined_active() {
                self.draw_combined(&mut pass, link);
            } else if l.top.w >= 1.0 || l.bottom.w >= 1.0 {
                pass.set_pipeline(&self.pipeline);
                let bind = match (&self.gpu_path, self.showing_gpu) {
                    (Some((_, _, gpu_bind)), true) => gpu_bind,
                    _ => &self.bind,
                };
                pass.set_bind_group(0, bind, &[]);
                for (part, r) in [(1u32, l.top), (2, l.bottom)] {
                    if r.w < 1.0 || r.h < 1.0 { continue; }
                    let r = place(r);
                    pass.set_viewport(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 0.0, 1.0);
                    let instance = part + 3 * self.display.smooth as u32 + upside_down;
                    pass.draw(0..3, instance..instance + 1);
                }
            }
        }
        self.menu.paint(&self.gpu, &self.window, &view, &mut encoder,target_size);
        self.gpu.queue.submit([encoder.finish()]);
        self.present(surface_texture);
        // The game's own picture is up: these graphics settings work (see `gfx_guard`).
        #[cfg(not(target_os = "android"))]
        if game_frame { crate::gfx_guard::presented(); }
        Ok(())
    }
}

impl Presenter {
    /// Combined layout: the scene's arrangement (sliding from the previous one for [`crate::arrange::TRANSITION`]).
    fn draw_combined(&mut self, pass: &mut wgpu::RenderPass<'_>, link: &HostLink) {
        use crate::arrange;
        let Some((_, compositor, _)) = &self.gpu_path else { return };
        let Some(backdrop) = compositor.backdrop() else { return };
        let scene = arrange::Scene::of(link.phase.load(Ordering::Acquire));
        let (w, h) = (self.config.width, self.config.height);
        let target = arrange::arrange(scene, w as f32, h as f32, self.layout.margin);
        let now = std::time::Instant::now();
        if self.scene != Some(scene) {
            self.from = if self.scene.is_some() { std::mem::take(&mut self.shown) } else { target.clone() };
            self.since = now;
            self.scene = Some(scene);
        }
        let t = now.duration_since(self.since).as_secs_f32() / arrange::TRANSITION;
        self.shown = if t >= 1.0 { target } else { arrange::blend(&self.from, &target, t) };
        if t < 1.0 {
            self.window.request_redraw();
        }
        let out = compositor.output();
        let view = out.create_view(&wgpu::TextureViewDescriptor {
            format: self.config.format.is_srgb().then_some(wgpu::TextureFormat::Rgba8UnormSrgb),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let layer3d = compositor.mask().create_view(&wgpu::TextureViewDescriptor {
            format: self.config.format.is_srgb().then_some(wgpu::TextureFormat::Rgba8UnormSrgb),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let inputs = crate::gpu::pieces::Inputs {
            layer3d: &layer3d,
            screens: &view,
            size: (out.width(), out.height()),
            scale: compositor.scale(),
            margin: compositor.margin(),
            backdrop,
            a_top: self.a_top,
            smooth: self.display.smooth,
        };
        let pieces = self.pieces.get_or_insert_with(|| crate::gpu::pieces::PiecesPass::new(&self.gpu, self.config.format));
        pieces.draw(&self.gpu, pass, &inputs, &self.shown, w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window's own shaders compile (an invalid one panics when its module is created, i.e. only at start-up).
    #[test]
    fn present_and_combined_shaders_compile() {
        let gpu = crate::gpu::Gpu::headless().expect("GPU required for shader validation");
        let _ = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(PRESENT_WGSL.into()),
        });
        crate::gpu::pieces::PiecesPass::new(&gpu, wgpu::TextureFormat::Bgra8Unorm);
    }

    #[test]
    fn overlay_blocks_all_input_until_closed() {
        let link = HostLink::for_tests();
        link.set_for_tests(&[0], Some((42,64)), true);
        assert!(link.any_down(&[0]) && link.focused());
        link.menu_open.store(true, Ordering::Release);
        assert!(!link.any_down(&[0]) && !link.focused());
        assert_eq!(link.touch(), None);
        link.menu_open.store(false, Ordering::Release);
        assert_eq!(link.touch(), Some((42,64)));
    }

    #[test]
    fn gap_swap_and_single_screen_keep_touch_on_the_visible_bottom_screen() {
        let mut s = mkds_builder::settings::Settings::default();
        assert_eq!(Layout::configured(512,768,&s,0), Layout::fit(512,768,false));
        // Widescreen 16:9 (40 extra DS pixels per side): a 1920x1080 single screen fills the height, 336:192 wide.
        let single = mkds_builder::settings::Settings { single_screen: true, ..s.clone() };
        let w = Layout::configured(1920,1080,&single,40);
        assert_eq!((w.top.w, w.top.h), (336.0 * 5.625, 1080.0));
        // Touch lands on the bottom screen's centred 256 columns; the side bars are not the touch screen.
        let w = Layout::configured(336,384,&s,40);
        assert_eq!(w.touch(40.0,192.0),Some((0,0)));
        assert_eq!(w.touch(295.0,192.0),Some((255,0)));
        assert_eq!(w.touch(20.0,192.0),None);
        // Clicking the map overlay taps the touch screen: single 16:9 screen, overlay at 50% height, Track style.
        let settings = mkds_builder::settings::Settings { single_screen: true, map_overlay: true, map_overlay_size: 50, map_overlay_track: true, ..s.clone() };
        let display = Display { settings: settings.clone(), controls_path: None, scale: None, smooth: false, side_by_side: false, fullscreen: false, texture_pack: None, dump_textures: None, widescreen_mod: true, icon: None, mods_on: Vec::new() };
        let l = Layout::configured(336,192,&settings,40);
        let (r, _, _) = map_overlay(&display, 40, false, 1).unwrap();
        assert_eq!(r, [336 - 70 - 4, 192 - 96 - 4, 70, 96], "scale 1: smaller than 1:1, the chosen size");
        assert_eq!(overlay_touch(&display, &l, 1, (r[0] + 35) as f64, (r[1] + 48) as f64), Some((116 + 70, 96)));
        assert_eq!(overlay_touch(&display, &l, 1, 10.0, 10.0), None);
        // Scale 4: 50% of 768 rows is 384 = 2 output pixels per touch-screen pixel, exactly.
        let (r, _, _) = map_overlay(&display, 40, false, 4).unwrap();
        assert_eq!((r[2], r[3]), (140 * 2, 192 * 2));
        // 45% (345 rows) snaps to the same whole multiple; 70% (537) to 3.
        let d45 = Display { settings: mkds_builder::settings::Settings { map_overlay_size: 45, ..settings.clone() }, ..display.clone() };
        assert_eq!(map_overlay(&d45, 40, false, 4).unwrap().0[3], 384);
        let d70 = Display { settings: mkds_builder::settings::Settings { map_overlay_size: 70, ..settings.clone() }, ..display.clone() };
        assert_eq!(map_overlay(&d70, 40, false, 4).unwrap().0[3], 576);
        // A click maps through the snapped rectangle (the window shows the scale-4 output 1:1 here).
        let l4 = Layout::configured(336 * 4, 192 * 4, &settings, 40);
        let (r, _, _) = map_overlay(&display, 40, false, 4).unwrap();
        assert_eq!(overlay_touch(&display, &l4, 4, (r[0] + 140) as f64, (r[1] + 192) as f64), Some((116 + 70, 96)));
        s.gap = 32;
        let l = Layout::configured(256,416,&s,0);
        assert_eq!(l.touch(128.0,200.0),None);
        assert_eq!(l.touch(128.0,224.0),Some((128,0)));
        s.swap_screens = true;
        assert_eq!(Layout::configured(256,416,&s,0).touch(128.0,0.0),Some((128,0)));
        s.single_screen = true;
        let l = Layout::configured(512,384,&s,0);
        assert_eq!(l.touch(256.0,192.0),Some((128,96)));
        assert_eq!(l.auto_scale(),2);
        s.swap_screens = false;
        assert_eq!(Layout::configured(512,384,&s,0).touch(256.0,192.0),None);
    }

    #[test]
    fn esc_asks_for_the_pause_menu_once_per_press_and_the_closing_press_never_reaches_the_game() {
        let link = HostLink::for_tests();
        link.pause_key(true);
        assert!(link.pause_request.swap(false, Ordering::AcqRel), "a press asks once");
        link.pause_key(true);
        assert!(!link.pause_request.load(Ordering::Acquire), "holding does not ask again");
        link.pause_key(false);
        link.pause_key(true);
        assert!(link.pause_request.swap(false, Ordering::AcqRel), "the next press asks again");
        // The menu closed with the key still down: no new request until it is released.
        link.quit_held.store(true, Ordering::Release);
        link.pause_key(true);
        assert!(!link.pause_request.load(Ordering::Acquire));
        // Game input stays released until nothing is held once.
        assert!(!link.guard_input(true));
        link.input_guard.store(true, Ordering::Release);
        assert!(link.guard_input(true) && link.guard_input(false));
        assert!(!link.guard_input(true), "released once: input flows again");
    }

    #[test]
    fn letters_follow_the_label_other_keys_their_position() {
        let name = |code, logical: Key| key_index(code, &logical).map(|k| controls::KEYS[k]);
        let ch = |s: &str| Key::Character(s.into());
        assert_eq!(name(KeyCode::KeyZ, ch("z")), Some("Z"));
        assert_eq!(name(KeyCode::KeyW, ch("z")), Some("Z"), "AZERTY: the key labelled Z");
        assert_eq!(name(KeyCode::KeyA, ch("Q")), Some("Q"), "shifted letters too");
        assert_eq!(name(KeyCode::KeyQ, ch("й")), Some("Q"), "non-Latin layouts fall back to the position");
        assert_eq!(name(KeyCode::Digit1, ch("&")), Some("Key1"));
        assert_eq!(name(KeyCode::Numpad7, ch("7")), Some("NumPad7"));
        assert_eq!(name(KeyCode::ShiftRight, Key::Named(winit::keyboard::NamedKey::Shift)), Some("RightShift"));
        assert_eq!(name(KeyCode::Enter, Key::Named(winit::keyboard::NamedKey::Enter)), Some("Enter"));
        assert_eq!(name(KeyCode::F20, Key::Named(winit::keyboard::NamedKey::F20)), None);
    }

    #[test]
    fn the_screens_keep_their_shape_and_touch_maps_to_the_bottom_screen() {
        let l = Layout::fit(512, 768, false);
        assert_eq!(l.top, Rect { x: 0.0, y: 0.0, w: 512.0, h: 384.0 });
        assert_eq!(l.bottom, Rect { x: 0.0, y: 384.0, w: 512.0, h: 384.0 });
        assert_eq!(l.touch(0.0, 384.0), Some((0, 0)));
        assert_eq!(l.touch(511.0, 767.0), Some((255, 191)));
        assert_eq!(l.touch(100.0, 383.0), None, "top screen is not touchable");
        assert_eq!(l.auto_scale(), 2);
        let wide = Layout::fit(1920, 1080, false);
        assert_eq!((wide.top.w, wide.top.h, wide.top.x, wide.top.y), (720.0, 540.0, 600.0, 0.0));
        assert_eq!(wide.touch(599.0, 900.0), None, "black bars");
        assert_eq!(wide.touch(600.0 + 360.0, 540.0 + 270.0), Some((128, 96)));
        assert_eq!(wide.auto_scale(), 3, "540 window pixels per screen need 3x");
        let side = Layout::fit(1920, 1080, true);
        assert_eq!(side.top, Rect { x: 0.0, y: 180.0, w: 960.0, h: 720.0 });
        assert_eq!(side.bottom.x, 960.0);
        assert_eq!(side.touch(960.0 + 480.0, 180.0 + 360.0), Some((128, 96)));
        assert_eq!(side.touch(480.0, 540.0), None, "left is the top screen");
        assert_eq!(Layout::fit(3840, 2160, false).auto_scale(), AUTO_MAX);
    }
}

/// Per-player GPU state. Each player owns renderer, compositor and uniforms; neither owns a window.
/// A split-screen view's scene: a player who has finished (not paused) while `hold_race` keeps the race view.
fn split_scene(phase:u32,hold_race:bool)->crate::arrange::Scene {
    use crate::arrange::{Scene,FINISHED,PAUSED};
    match Scene::of(phase) {
        Scene::Results if hold_race && phase&FINISHED!=0 && phase&PAUSED==0 => Scene::Race,
        s => s,
    }
}

/// Everyone has finished: the players' tiles on the left (2 players: one above the other; 3-4: two by two) and the
/// shared results panel, a 4:3 touch screen centred on the right in a third of the width (3-4 players: a quarter,
/// so their two-by-two tiles stay wide).
pub fn results_split(w:u32,h:u32,count:usize)->(Vec<[u32;4]>,[u32;4]) {
    let pw=(if count<=2 {w/3} else {w/4}).min(h*4/3).max(1);
    let lw=w-pw;
    let cols=if count<=2 {1}else{2};
    let rows=count.div_ceil(cols) as u32;
    let tiles=(0..count as u32).map(|s| {
        let (col,row)=(s%cols as u32,s/cols as u32);
        let (x,y)=(lw*col/cols as u32,h*row/rows);
        [x,y,lw*(col+1)/cols as u32-x,h*(row+1)/rows-y]
    }).collect();
    let ph=pw*3/4;
    (tiles,[lw,(h-ph.min(h))/2,pw,ph.min(h)])
}

struct SplitView {
    renderer: Renderer3d,
    compositor: Compositor,
    pieces: crate::gpu::pieces::PiecesPass,
    // Separate uniforms: two draws in one render pass must not overwrite each other's buffer.
    map_pieces: crate::gpu::pieces::PiecesPass,
    shown: Vec<crate::arrange::Piece>,
    scene:crate::arrange::Scene,
    /// The player is still racing (not finished): their touch screen shows the live map.
    racing:bool,
    rect:[u32;4],
    a_top:bool,
    ready:bool,
    /// Everyone has finished: this player's touch screen, drawn in the shared results panel (player 1 only).
    panel:Vec<crate::arrange::Piece>,
}
impl SplitView {
    fn new(gpu:&Gpu,format:wgpu::TextureFormat,margin:u32,scale:u32)->Self {
        let renderer=Renderer3d::new_wide(gpu,scale,margin);
        let mut compositor=Compositor::new_wide(gpu,scale,margin);
        compositor.set_combined(gpu,true);
        Self { renderer,compositor,pieces:crate::gpu::pieces::PiecesPass::new(gpu,format),map_pieces:crate::gpu::pieces::PiecesPass::new(gpu,format),shown:Vec::new(),scene:crate::arrange::Scene::Other,racing:false,rect:[0;4],a_top:true,ready:false,panel:Vec::new() }
    }
    /// `hold_race`: another player still races, so a player who has finished keeps the race view (no results
    /// layout, which would halve their screen) until everyone is done.
    /// `results`: everyone has finished, so the tile shows only this player's top screen; `panel` (player 1): where
    /// its touch screen goes, the shared results panel.
    fn prepare(&mut self,gpu:&Gpu,display:&Display,frame:Option<Frame>,link:&HostLink,rect:[u32;4],hold_race:bool,results:bool,panel:Option<[u32;4]>) {
        self.rect=rect;
        let [x,y,w,h]=rect;
        let phase=link.phase.load(Ordering::Acquire);
        let scene=split_scene(phase,hold_race);

        if let Some(Frame::Gpu(f))=frame {
            self.a_top=f.snap.a_top();
            self.scene=scene;
            self.racing=crate::arrange::Scene::of(phase)==crate::arrange::Scene::Race;
            let margin=self.compositor.margin();
            let mut overlay=if scene==crate::arrange::Scene::Race && !crate::couch_native::shared_map() { map_overlay(display,margin,true,self.compositor.scale()) } else { None };
            // Keep the map inside the exact visible width, not the padded GPU texture.
            if let Some((r,_,_))=overlay.as_mut() {
                let visible=(192.0*w as f64/h.max(1) as f64).max(256.0);
                let pad=((256.0+2.0*margin as f64-visible)/2.0).max(0.0).ceil() as u32*self.compositor.scale(); // output pixels
                r[0]=r[0].saturating_sub(pad);
            }
            self.compositor.set_overlay(overlay);
            let zoom=if scene==crate::arrange::Scene::Race {
                crate::gpu::three_d::camera_zoom::current(true)
            } else {100};
            self.renderer.set_race_zoom(zoom);
            link.visibility_view.store(if scene==crate::arrange::Scene::Race || results {
                zoom | (self.renderer.margin()<<8)
            } else {0},Ordering::Release);
            let layer=self.renderer.render(gpu,&f.snap);
            self.compositor.render_raw(gpu,&f.snap,layer);
            self.ready=true;
        }
        let arranged=if results {crate::arrange::Scene::Race} else {scene};
        self.shown=crate::arrange::arrange_couch(arranged,w as f32,h as f32,self.compositor.margin());
        for p in &mut self.shown {p.dst[0]+=x as f32;p.dst[1]+=y as f32;}
        self.panel=panel.map(|r|crate::arrange::results_panel(r.map(|v|v as f32))).unwrap_or_default();
    }
    #[cfg_attr(feature = "sdl", allow(dead_code))]
    fn touch(&self,x:f64,y:f64)->Option<(u8,u8)> {
        if !self.panel.is_empty() {
            return crate::arrange::touch(&self.panel,x as f32,y as f32);
        }
        let [a,b,w,h]=self.rect;
        if x<a as f64 || y<b as f64 || x>=(a+w) as f64 || y>=(b+h) as f64 {return None;}
        crate::arrange::touch(&self.shown,x as f32,y as f32)
    }
    fn draw(&self,gpu:&Gpu,pass:&mut wgpu::RenderPass<'_>,format:wgpu::TextureFormat,w:u32,h:u32) {
        if !self.ready {return;}
        let [x,y,rw,rh]=self.rect;
        if rw==0 || rh==0 {return;}
        let Some(backdrop)=self.compositor.backdrop() else {return;};
        let out=self.compositor.output();
        let desc=wgpu::TextureViewDescriptor {format:format.is_srgb().then_some(wgpu::TextureFormat::Rgba8UnormSrgb),usage:Some(wgpu::TextureUsages::TEXTURE_BINDING),..Default::default()};
        let view=out.create_view(&desc);
        let mask=self.compositor.mask().create_view(&desc);
        let inputs=crate::gpu::pieces::Inputs {layer3d:&mask,screens:&view,size:(out.width(),out.height()),scale:self.compositor.scale(),margin:self.compositor.margin(),backdrop,a_top:self.a_top,smooth:false};
        // Destination rectangles are relative to the *single* surface. The scissor prevents overlap.
        pass.set_viewport(0.0,0.0,w as f32,h as f32,0.0,1.0);
        pass.set_scissor_rect(x,y,rw,rh);
        self.pieces.draw(gpu,pass,&inputs,&self.shown,w,h);
        if !self.panel.is_empty() {
            // The shared results panel lies outside this player's tile.
            pass.set_scissor_rect(0,0,w,h);
            self.map_pieces.draw(gpu,pass,&inputs,&self.panel,w,h);
        }
    }
    fn draw_shared_map(&self,gpu:&Gpu,pass:&mut wgpu::RenderPass<'_>,format:wgpu::TextureFormat,w:u32,h:u32,count:usize,settings:&mkds_builder::settings::Settings) {
        use crate::arrange::{Piece,Key,Source,Mask};
        if !self.ready || self.scene!=crate::arrange::Scene::Race {return;}
        let Some(backdrop)=self.compositor.backdrop() else {return;};
        let out=self.compositor.output();
        let desc=wgpu::TextureViewDescriptor {format:format.is_srgb().then_some(wgpu::TextureFormat::Rgba8UnormSrgb),usage:Some(wgpu::TextureUsages::TEXTURE_BINDING),..Default::default()};
        let view=out.create_view(&desc);
        let mask=self.compositor.mask().create_view(&desc);
        let inputs=crate::gpu::pieces::Inputs {layer3d:&mask,screens:&view,size:(out.width(),out.height()),scale:self.compositor.scale(),margin:self.compositor.margin(),backdrop,a_top:self.a_top,smooth:false};
        let (x0,cols)=OverlayStyle::Track.source_columns();
        let size=settings.map_overlay_size.clamp(25,75) as f32;
        let [x,y,mw,mh]=shared_map_rect(w,h,count,size,cols);
        let pad=(h as f32*0.012).min(x).min(y).min((w as f32-x-mw).max(0.0)).min((h as f32-y-mh).max(0.0));
        let alpha=settings.map_overlay_opacity.clamp(30,100) as f32/100.0;
        let pieces=[
            Piece{key:Key::Shadow,source:Source::Solid(0x101820),src:[0.0;4],wrap:None,dst:[x-pad,y-pad,mw+2.0*pad,mh+2.0*pad],fade:[pad;4],alpha:if count==3 {0.92}else{0.42*alpha},see_through:false,mask:Mask::None},
            Piece{key:Key::Bottom,source:Source::Screen{bottom:true},src:[x0 as f32,0.0,cols as f32,192.0],wrap:None,dst:[x,y,mw,mh],fade:[0.0;4],alpha,see_through:true,mask:Mask::None},
        ];
        // Sample the original DS map from the full-size bottom screen after every viewport is drawn.
        pass.set_viewport(0.0,0.0,w as f32,h as f32,0.0,1.0);
        pass.set_scissor_rect(0,0,w,h);
        self.map_pieces.draw(gpu,pass,&inputs,&pieces,w,h);
    }
}

/// Shared map in surface coordinates, without stretching the original DS map.
fn shared_map_rect(w:u32,h:u32,count:usize,size:f32,cols:u32)->[f32;4] {
    let (w,h)=(w as f32,h as f32);
    let ratio=cols as f32/192.0;
    let (cx,cy,maxw,maxh,nominal)=match count {
        2=>(w*0.88,h*0.50,w*0.22,h*0.76,h*0.54),
        3=>(w*0.75,h*0.75,w*0.46,h*0.46,h*0.44),
        _=>(w*0.50,h*0.50,w*0.25,h*0.56,h*0.36),
    };
    let mh=(nominal*size.clamp(25.0,75.0)/50.0).min(maxh).min(maxw/ratio);
    let mw=mh*ratio;
    [cx-mw/2.0,cy-mh/2.0,mw,mh]
}

impl Presenter {
    fn draw_split(&mut self,frame:Option<Frame>,link:&HostLink,guests:Vec<(&HostLink,Option<Frame>)>)->Result<(),String> {
        if !self.compute_ok || !self.display.widescreen_mod {return Err("Couch mode requires GPU compute and Widescreen".into());}
        let (w,h)=(self.config.width,self.config.height);
        if w<2 || h<4 {return Ok(());}
        let mut display=self.display.clone();
        display.settings.layout=mkds_builder::settings::Layout::Combined;
        display.settings.widescreen=mkds_builder::settings::Widescreen::parse("21:9").unwrap_or(display.settings.widescreen);
        display.settings.renderer=mkds_builder::settings::Renderer::Gpu;
        // MKDS_COUCH_V09: calculate overscan from the actual render surface, not 21:9.
        // Round up to an 8-column tile and display only the exact visible width.
        let count=1+guests.len();
        let cols=if count==2 {1}else{2};
        let half=(h/2).max(1);
        let cell_w=(w/cols).max(1);
        let wanted=((192.0*cell_w as f64/half as f64-256.0)/2.0).max(0.0).ceil() as u32;
        let margin=std::env::var("MKDS_COUCH_MARGIN").ok().and_then(|v|v.parse::<u32>().ok())
            .unwrap_or(wanted).min(256).next_multiple_of(8);
        let scale=std::env::var("MKDS_COUCH_SCALE").ok().and_then(|s|s.parse::<u32>().ok()).unwrap_or(2).clamp(1,4);
        let format=self.config.format;
        if self.split.as_ref().is_none_or(|s|s.len()!=count || s[0].compositor.margin()!=margin || s[0].compositor.scale()!=scale) {
            self.gpu_path=None;
            self.split=Some((0..count).map(|_|SplitView::new(&self.gpu,format,margin,scale)).collect());
            eprintln!("[couch] single surface {w}x{h}; players={count}, rows=2 cols={cols}, GPU scale {scale}, margin {margin}");
        }
        let views=self.split.as_mut().unwrap();
        let rect=|slot:usize|-> [u32;4] {
            let col=(slot as u32)%cols;let row=(slot as u32)/cols;
            let x=w*col/cols;let y=h*row/2;
            [x,y,w*(col+1)/cols-x,h*(row+1)/2-y]
        };
        // Someone still racing: everyone keeps the wide race view until the race is over for all.
        let racing=|l:&HostLink| crate::arrange::Scene::of(l.phase.load(Ordering::Acquire))==crate::arrange::Scene::Race;
        let hold_race=racing(link) || guests.iter().any(|(l,_)|racing(l));
        // Everyone has finished: each player's own top screen stays in a tile on the left, and one results panel
        // (player 1's touch screen, the same standings for all) fills the right.
        let on_results=|l:&HostLink| crate::arrange::Scene::of(l.phase.load(Ordering::Acquire))==crate::arrange::Scene::Results;
        let all_done=!hold_race && on_results(link) && guests.iter().all(|(l,_)|on_results(l));
        let (panel,rect)=if all_done {
            let (tiles,panel)=results_split(w,h,count);
            (Some(panel),tiles)
        } else {
            (None,(0..count).map(rect).collect())
        };
        views[0].prepare(&self.gpu,&display,frame,link,rect[0],hold_race,all_done,panel);
        for (i,(child,f)) in guests.into_iter().enumerate(){views[i+1].prepare(&self.gpu,&display,f,child,rect[i+1],hold_race,all_done,None);}
        let Some(texture)=self.acquire("Couch display")? else {return Ok(())};
        let views=self.split.as_ref().unwrap();
        let view=texture.texture().create_view(&Default::default());
        let mut encoder=self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass=encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label:Some("couch: one surface, up to four views"),
                color_attachments:&[Some(wgpu::RenderPassColorAttachment {view:&view,depth_slice:None,resolve_target:None,ops:wgpu::Operations {load:wgpu::LoadOp::Clear(wgpu::Color::BLACK),store:wgpu::StoreOp::Store}})],
                ..Default::default()
            });
            for v in views.iter() {v.draw(&self.gpu,&mut pass,format,w,h);}
            if crate::couch_native::shared_map() {
                // Prefer J1; if J1 has finished, use the next racing player's live map.
                if let Some(v)=views.iter().find(|v|v.ready && v.racing) {
                    v.draw_shared_map(&self.gpu,&mut pass,format,w,h,count,&display.settings);
                }
            }
        }
        self.menu.paint(&self.gpu,&self.window,&view,&mut encoder,[w,h]);
        self.gpu.queue.submit([encoder.finish()]);
        self.present(texture);
        Ok(())
    }
}
