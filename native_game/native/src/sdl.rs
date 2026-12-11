//! The `sdl` window, for Linux handhelds without X11 or Wayland (PortMaster: TrimUI, Anbernic, Retroid… running
//! straight on KMS/DRM, fbdev or a vendor EGL). SDL2 opens a full-screen window with an OpenGL ES context, and wgpu
//! draws through that context: the screens are drawn into a texture exactly as into a window's surface, then copied
//! to the screen and shown with `SDL_GL_SwapWindow`.
//!
//! SDL2 is loaded when the game starts (every PortMaster firmware has `libSDL2-2.0.so.0`), so building needs no SDL
//! development files. Controllers keep going through gilrs ([`crate::pad`]), as on the PC; SDL only gives the window,
//! the keyboard (when one is connected) and the request to quit.
//!
//! A child module of `window`, so the host loop drives the same [`Presenter`] and [`HostLink`] as the winit window.
use super::*;
use glow::HasContext;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::OnceLock;
use winit::dpi::PhysicalSize;

type SdlWindow = *mut c_void;

/// The SDL2 functions used, from `libSDL2-2.0.so.0`.
struct Sdl {
    init: unsafe extern "C" fn(u32) -> c_int,
    get_error: unsafe extern "C" fn() -> *const c_char,
    gl_set_attribute: unsafe extern "C" fn(c_int, c_int) -> c_int,
    create_window: unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> SdlWindow,
    destroy_window: unsafe extern "C" fn(SdlWindow),
    gl_create_context: unsafe extern "C" fn(SdlWindow) -> *mut c_void,
    gl_delete_context: unsafe extern "C" fn(*mut c_void),
    gl_make_current: unsafe extern "C" fn(SdlWindow, *mut c_void) -> c_int,
    gl_get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
    gl_set_swap_interval: unsafe extern "C" fn(c_int) -> c_int,
    gl_swap_window: unsafe extern "C" fn(SdlWindow),
    gl_get_drawable_size: unsafe extern "C" fn(SdlWindow, *mut c_int, *mut c_int),
    show_cursor: unsafe extern "C" fn(c_int) -> c_int,
    wait_event_timeout: unsafe extern "C" fn(*mut Event, c_int) -> c_int,
    poll_event: unsafe extern "C" fn(*mut Event) -> c_int,
    push_event: unsafe extern "C" fn(*mut Event) -> c_int,
    quit: unsafe extern "C" fn(),
    _lib: libloading::Library,
}

/// `SDL_Event`: a 56-byte union; only the fields read here are decoded (see [`Event::kind`]).
#[repr(C, align(8))]
struct Event([u8; 64]);

impl Event {
    fn new(kind: u32) -> Event {
        let mut e = Event([0; 64]);
        e.0[..4].copy_from_slice(&kind.to_ne_bytes());
        e
    }
    fn u32_at(&self, at: usize) -> u32 { u32::from_ne_bytes(self.0[at..at + 4].try_into().unwrap()) }
    fn kind(&self) -> u32 { self.u32_at(0) }
}

// SDL2's ABI values (SDL_events.h, SDL_video.h): stable across every SDL 2.x release.
const SDL_INIT_VIDEO: u32 = 0x20;
const SDL_INIT_EVENTS: u32 = 0x4000;
const SDL_QUIT: u32 = 0x100;
const SDL_WINDOWEVENT: u32 = 0x200;
const SDL_KEYDOWN: u32 = 0x300;
const SDL_KEYUP: u32 = 0x301;
const SDL_USEREVENT: u32 = 0x8000;
const WINDOWEVENT_SIZE_CHANGED: u8 = 6;
const WINDOWEVENT_FOCUS_GAINED: u8 = 12;
const WINDOWEVENT_FOCUS_LOST: u8 = 13;
const WINDOWEVENT_CLOSE: u8 = 14;
const SDL_WINDOW_OPENGL: u32 = 0x2;
const SDL_WINDOW_SHOWN: u32 = 0x4;
const SDL_WINDOW_RESIZABLE: u32 = 0x20;
const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x1001;
const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000;
const GL_RED_SIZE: c_int = 0;
const GL_GREEN_SIZE: c_int = 1;
const GL_BLUE_SIZE: c_int = 2;
const GL_DOUBLEBUFFER: c_int = 5;
const GL_DEPTH_SIZE: c_int = 6;
const GL_CONTEXT_MAJOR_VERSION: c_int = 17;
const GL_CONTEXT_MINOR_VERSION: c_int = 18;
const GL_CONTEXT_PROFILE_MASK: c_int = 21;
const GL_CONTEXT_PROFILE_ES: c_int = 4;

impl Sdl {
    fn load() -> Result<Sdl, String> {
        let names = ["libSDL2-2.0.so.0", "libSDL2-2.0.so", "libSDL2.so"];
        // SAFETY: loading SDL2 runs only its (side-effect free) library constructors.
        let lib = names.iter().find_map(|n| unsafe { libloading::Library::new(n) }.ok())
            .ok_or("SDL2 is not installed (libSDL2-2.0.so.0 not found); the sdl window needs it")?;
        macro_rules! f {
            ($name:literal) => {
                // SAFETY: the signature matches SDL2's declaration of this function (see the struct fields).
                *unsafe { lib.get(concat!($name, "\0").as_bytes()) }.map_err(|e| format!("SDL2 lacks {}: {e}", $name))?
            };
        }
        Ok(Sdl {
            init: f!("SDL_Init"),
            get_error: f!("SDL_GetError"),
            gl_set_attribute: f!("SDL_GL_SetAttribute"),
            create_window: f!("SDL_CreateWindow"),
            destroy_window: f!("SDL_DestroyWindow"),
            gl_create_context: f!("SDL_GL_CreateContext"),
            gl_delete_context: f!("SDL_GL_DeleteContext"),
            gl_make_current: f!("SDL_GL_MakeCurrent"),
            gl_get_proc_address: f!("SDL_GL_GetProcAddress"),
            gl_set_swap_interval: f!("SDL_GL_SetSwapInterval"),
            gl_swap_window: f!("SDL_GL_SwapWindow"),
            gl_get_drawable_size: f!("SDL_GL_GetDrawableSize"),
            show_cursor: f!("SDL_ShowCursor"),
            wait_event_timeout: f!("SDL_WaitEventTimeout"),
            poll_event: f!("SDL_PollEvent"),
            push_event: f!("SDL_PushEvent"),
            quit: f!("SDL_Quit"),
            _lib: lib,
        })
    }

    fn error(&self) -> String {
        // SAFETY: SDL_GetError returns a NUL-terminated string (possibly empty), never NULL.
        unsafe { CStr::from_ptr((self.get_error)()) }.to_string_lossy().into_owned()
    }
}

/// SDL, once it is initialised: [`wake`] may be called from any thread (SDL_PushEvent is thread-safe).
static SDL: OnceLock<Sdl> = OnceLock::new();

/// Wakes the host loop (a new frame, a pause request, the game ended). Before SDL starts it does nothing: the loop
/// looks at the frame queue once it runs.
pub(super) fn wake() {
    if let Some(sdl) = SDL.get() {
        let mut e = Event::new(SDL_USEREVENT);
        // SAFETY: SDL is initialised and `e` is a valid SDL_UserEvent (type set, the rest zero).
        unsafe { (sdl.push_event)(&mut e) };
    }
}

/// The window as [`Presenter`] and the menu see it (the parts of winit's `Window` they use). SDL itself is only
/// touched by the host loop on the main thread.
pub(crate) struct Window {
    size: Mutex<PhysicalSize<u32>>,
    redraw: AtomicBool,
}

impl Window {
    pub fn inner_size(&self) -> PhysicalSize<u32> { *self.size.lock().unwrap() }
    pub fn request_redraw(&self) { self.redraw.store(true, Ordering::Release); }
    pub fn pre_present_notify(&self) {}
    /// The SDL window always fills the screen.
    pub fn set_fullscreen(&self, _: Option<Fullscreen>) {}
    pub fn request_inner_size(&self, _: LogicalSize<u32>) -> Option<PhysicalSize<u32>> { None }
    /// The menu's input for this frame (the screen; keys arrive through [`crate::menu::Menu::sdl_key`]).
    pub fn egui_input(&self) -> egui::RawInput {
        let size = self.inner_size();
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size.width as f32, size.height as f32))),
            time: Some(START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()),
            focused: true,
            ..Default::default()
        }
    }
}

static START: OnceLock<std::time::Instant> = OnceLock::new();

/// What [`Presenter`] draws into on the SDL window: a texture the size of the screen, which [`show`] copies to the
/// OpenGL ES context's own framebuffer.
pub(super) struct Screen {
    texture: Option<wgpu::Texture>,
    framebuffer: Option<wgpu::Texture>,
}

/// What the host loop puts on the screen after a frame is drawn.
pub(super) enum Shown {
    /// [`Screen::texture`], to copy to the window ([`show`]).
    Texture(wgpu::Texture),
    /// The frame was drawn into the window's framebuffer itself ([`Screen::framebuffer`]).
    Framebuffer,
}

impl Screen {
    pub fn new() -> Screen { Screen { texture: None, framebuffer: None } }

    /// The OpenGL ES context's own framebuffer as a texture to draw into, for frames that need no copy ([`show`]):
    /// its rows run bottom to top, so the picture has to be drawn upside down.
    pub fn framebuffer(&mut self, device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
        let fits = self.framebuffer.as_ref().is_some_and(|t| (t.width(), t.height()) == (config.width, config.height));
        if !fits {
            let framebuffer = wgpu::hal::gles::Texture::default_framebuffer(config.format);
            let descriptor = wgpu::TextureDescriptor {
                label: Some("sdl framebuffer"),
                size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            };
            // SAFETY: the device is wgpu's OpenGL ES one (the SDL window only makes that backend), and the
            // framebuffer it names is the context's own, there for as long as the device.
            self.framebuffer = Some(unsafe { device.create_texture_from_hal::<wgpu::hal::api::Gles>(framebuffer, &descriptor, wgpu::TextureUses::UNINITIALIZED) });
        }
        self.framebuffer.clone().unwrap()
    }

    /// The configuration [`Presenter`] would get from a surface: plain RGBA8 (OpenGL ES's default framebuffer is
    /// not sRGB, so the DS colours reach the screen unchanged).
    pub fn config(size: PhysicalSize<u32>, vsync: bool) -> wgpu::SurfaceConfiguration {
        wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: Vec::new(),
        }
    }

    /// The texture for this frame, made again when the size changed.
    pub fn texture(&mut self, device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
        let fits = self.texture.as_ref().is_some_and(|t| (t.width(), t.height()) == (config.width, config.height));
        if !fits {
            self.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("sdl screen"),
                size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.format,
                usage: config.usage,
                view_formats: &[],
            }));
        }
        self.texture.clone().unwrap()
    }
}

/// Copies the drawn screens to the window (flipped: wgpu keeps textures top row first, OpenGL's framebuffer bottom
/// row first). wgpu has run the frame's commands by now (its OpenGL ES backend executes them in `submit`).
pub(super) fn show(gpu: &Gpu, texture: &wgpu::Texture) {
    use wgpu::hal::{api::Gles, gles::TextureInner};
    let (w, h) = (texture.width() as i32, texture.height() as i32);
    // SAFETY: the device and texture are wgpu's OpenGL ES ones (the SDL window only makes that backend), the
    // context is current on this thread, and every binding changed here is put back before wgpu runs again.
    unsafe {
        let Some(device) = gpu.device.as_hal::<Gles>() else { return };
        let Some(hal) = texture.as_hal::<Gles>() else { return };
        let TextureInner::Texture { raw, .. } = hal.inner else { return };
        let gl = device.context().lock();
        // The framebuffer is kept while the same texture is shown: attaching a texture is slow on some mobile
        // drivers (PowerVR: over a millisecond).
        static KEPT: std::sync::Mutex<Option<(glow::Texture, glow::Framebuffer)>> = std::sync::Mutex::new(None);
        let mut kept = KEPT.lock().unwrap();
        match *kept {
            Some((texture, fbo)) if texture == raw => gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo)),
            _ => {
                if let Some((_, old)) = kept.take() { gl.delete_framebuffer(old); }
                let Ok(fbo) = gl.create_framebuffer() else { return };
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(raw), 0);
                *kept = Some((raw, fbo));
            }
        }
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
        gl.disable(glow::SCISSOR_TEST);
        gl.color_mask(true, true, true, true);
        gl.blit_framebuffer(0, 0, w, h, 0, h, w, 0, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
    }
}

/// Makes the wgpu adapter for the current OpenGL ES context.
fn adapter(sdl: &Sdl) -> Result<wgpu::Adapter, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    // SAFETY: the context SDL made is current on this thread, and stays current (and alive) for as long as the
    // adapter and everything made from it: the host loop drops the Presenter before the context.
    let exposed = unsafe {
        wgpu::hal::gles::Adapter::new_external(
            |name| match CString::new(name) {
                Ok(c) => {
                    let real = (sdl.gl_get_proc_address)(c.as_ptr());
                    if name == "glGetStringi" && !real.is_null() && std::env::var_os("MKDS_GL_BUFFER_STORAGE").is_none() {
                        REAL_GET_STRING_I.store(real as *mut c_void, Ordering::Release);
                        get_string_i as *const c_void
                    } else {
                        real
                    }
                }
                Err(_) => std::ptr::null(),
            },
            wgpu::GlBackendOptions::from_env_or_default(),
        )
    }
    .ok_or("This OpenGL ES driver is too old to draw the game (OpenGL ES 3.0 or newer is needed)")?;
    // SAFETY: as above.
    Ok(unsafe { instance.create_adapter_from_hal::<wgpu::hal::api::Gles>(exposed) })
}

static REAL_GET_STRING_I: std::sync::atomic::AtomicPtr<c_void> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// The driver's `glGetStringi`, without `GL_EXT_buffer_storage` in its extension list. With that extension wgpu
/// makes a new, mapped OpenGL buffer for every `Queue::write_buffer`/`write_texture` and copies from it; a handheld's
/// driver takes about a millisecond for each (a PowerVR GE8300: 15 writes a frame, half the frame's time). Without
/// it wgpu keeps the data in memory and hands it over with one `glBufferSubData`/`glTexSubImage2D`.
unsafe extern "system" fn get_string_i(name: u32, index: u32) -> *const u8 {
    // SAFETY: stored from the driver's own entry before wgpu could call this.
    let real: unsafe extern "system" fn(u32, u32) -> *const u8 = unsafe { std::mem::transmute(REAL_GET_STRING_I.load(Ordering::Acquire)) };
    let text = unsafe { real(name, index) };
    if name == glow::EXTENSIONS && !text.is_null() && unsafe { std::ffi::CStr::from_ptr(text.cast()) }.to_bytes() == b"GL_EXT_buffer_storage" {
        return c"GL_EXT_buffer_storage_unused".as_ptr().cast();
    }
    text
}

/// The SDL keyboard's scancode (USB HID usage, SDL_scancode.h) as winit's key code, so `controls.txt` key names
/// mean the same keys as on the PC.
fn key_code(scancode: u32) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
        KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ];
    const DIGITS: [KeyCode; 10] = [Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0];
    const FKEYS: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    Some(match scancode {
        4..=29 => LETTERS[scancode as usize - 4],
        30..=39 => DIGITS[scancode as usize - 30],
        40 => Enter, 41 => Escape, 42 => Backspace, 43 => Tab, 44 => Space, 45 => Minus, 46 => Equal,
        47 => BracketLeft, 48 => BracketRight, 49 => Backslash, 51 => Semicolon, 52 => Quote, 53 => Backquote,
        54 => Comma, 55 => Period, 56 => Slash,
        58..=69 => FKEYS[scancode as usize - 58],
        73 => Insert, 74 => Home, 75 => PageUp, 76 => Delete, 77 => End, 78 => PageDown,
        79 => ArrowRight, 80 => ArrowLeft, 81 => ArrowDown, 82 => ArrowUp,
        224 => ControlLeft, 225 => ShiftLeft, 226 => AltLeft, 227 => SuperLeft,
        228 => ControlRight, 229 => ShiftRight, 230 => AltRight, 231 => SuperRight,
        _ => return None,
    })
}

/// The SDL window: opens it, then shows frames until the game ends or the player quits. Runs on the main thread.
pub(super) fn run_window(link: &Arc<HostLink>, guest: &Arc<Mutex<Vec<Arc<HostLink>>>>, title: &str, display: Display) -> Result<(), String> {
    crate::keep_to_cores(crate::Role::Window);
    let sdl = Sdl::load()?;
    // SAFETY (this block and the SDL calls below): SDL is used from this thread only (apart from SDL_PushEvent,
    // which is thread-safe), with the window and context it returned, and shut down after both are gone.
    unsafe {
        // The game thread opens SDL's audio at about the same time (audio.rs).
        let _guard = crate::SDL_INIT.lock();
        // Only video and events: the handheld's controller is read through gilrs, so SDL leaves it alone.
        if (sdl.init)(SDL_INIT_VIDEO | SDL_INIT_EVENTS) != 0 {
            return Err(format!("Cannot start SDL: {}", sdl.error()));
        }
    }
    let sdl = SDL.get_or_init(|| sdl);
    let ran = open_and_run(sdl, link, guest, title, display);
    // SAFETY: the window and context are gone (open_and_run destroys them).
    unsafe { (sdl.quit)() };
    ran
}

fn open_and_run(sdl: &Sdl, link: &Arc<HostLink>, guest: &Arc<Mutex<Vec<Arc<HostLink>>>>, title: &str, mut display: Display) -> Result<(), String> {
    let title = CString::new(title).unwrap_or_default();
    // Windowed (a PC, for testing): the size the winit window would open at; full screen on a handheld.
    let (w, h) = if display.side_by_side { (W * 2, H / 2) } else { (W, H) };
    let factor = display.settings.window_size.max(1);
    let mut flags = SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE;
    if display.fullscreen {
        flags |= SDL_WINDOW_FULLSCREEN_DESKTOP;
    }
    // OpenGL ES: 3.2, else 3.1 (both run the GPU renderer's compute shaders), else 3.0 (software-finished frames).
    let mut made = None;
    for minor in [2, 1, 0] {
        unsafe {
            (sdl.gl_set_attribute)(GL_CONTEXT_PROFILE_MASK, GL_CONTEXT_PROFILE_ES);
            (sdl.gl_set_attribute)(GL_CONTEXT_MAJOR_VERSION, 3);
            (sdl.gl_set_attribute)(GL_CONTEXT_MINOR_VERSION, minor);
            (sdl.gl_set_attribute)(GL_DOUBLEBUFFER, 1);
            (sdl.gl_set_attribute)(GL_RED_SIZE, 8);
            (sdl.gl_set_attribute)(GL_GREEN_SIZE, 8);
            (sdl.gl_set_attribute)(GL_BLUE_SIZE, 8);
            (sdl.gl_set_attribute)(GL_DEPTH_SIZE, 0);
            let window = (sdl.create_window)(title.as_ptr(), SDL_WINDOWPOS_CENTERED, SDL_WINDOWPOS_CENTERED,
                (w * factor) as c_int, (h * factor) as c_int, flags);
            if window.is_null() {
                return Err(format!("Cannot open the game window: {}", sdl.error()));
            }
            let context = (sdl.gl_create_context)(window);
            if !context.is_null() && (sdl.gl_make_current)(window, context) == 0 {
                eprintln!("SDL window: OpenGL ES 3.{minor}");
                made = Some((window, context));
                break;
            }
            eprintln!("No OpenGL ES 3.{minor} context: {}", sdl.error());
            if !context.is_null() { (sdl.gl_delete_context)(context); }
            (sdl.destroy_window)(window);
        }
    }
    let (sdl_window, context) = made.ok_or("This device has no OpenGL ES 3 driver for SDL")?;
    unsafe {
        (sdl.show_cursor)(0);
        (sdl.gl_set_swap_interval)(c_int::from(display.settings.vsync));
    }
    let drawable = || {
        let (mut w, mut h) = (0, 0);
        unsafe { (sdl.gl_get_drawable_size)(sdl_window, &mut w, &mut h) };
        PhysicalSize::new(w.max(0) as u32, h.max(0) as u32)
    };
    let window = Arc::new(Window { size: Mutex::new(drawable()), redraw: AtomicBool::new(true) });
    link.input.lock().unwrap().focused = true; // a handheld's one window always has the controls
    let result = adapter(sdl).and_then(|adapter| {
        display.fullscreen = true; // nothing to switch: the menu does not offer it
        let mut gfx = Presenter::new_sdl(Arc::clone(&window), display, adapter)?;
        host_loop(sdl, sdl_window, &window, &mut gfx, link, guest, drawable)
        // `gfx` (everything wgpu made) is dropped here, while the context is still current.
    });
    unsafe {
        (sdl.gl_delete_context)(context);
        (sdl.destroy_window)(sdl_window);
    }
    result
}

fn host_loop(
    sdl: &Sdl,
    sdl_window: SdlWindow,
    window: &Window,
    gfx: &mut Presenter,
    link: &Arc<HostLink>,
    guest: &Arc<Mutex<Vec<Arc<HostLink>>>>,
    drawable: impl Fn() -> PhysicalSize<u32>,
) -> Result<(), String> {
    let mut event = Event::new(0);
    loop {
        // Wait for the next frame or input (at most a refresh, so a stalled game still shows the menus); with a
        // frame already due, only take the events that are there (the swap below waits for the refresh).
        let due = window.redraw.load(Ordering::Acquire) || !link.frames.lock().unwrap().is_empty();
        let mut got = unsafe { (sdl.wait_event_timeout)(&mut event, if due { 0 } else { 16 }) } == 1;
        while got {
            match event.kind() {
                SDL_QUIT => link.closed.store(true, Ordering::Release),
                SDL_WINDOWEVENT => match event.0[12] {
                    WINDOWEVENT_SIZE_CHANGED => {
                        *window.size.lock().unwrap() = drawable();
                        window.request_redraw();
                    }
                    WINDOWEVENT_FOCUS_GAINED => link.input.lock().unwrap().focused = true,
                    WINDOWEVENT_FOCUS_LOST => {
                        let mut s = link.input.lock().unwrap();
                        s.focused = false;
                        s.held.clear();
                    }
                    WINDOWEVENT_CLOSE => link.closed.store(true, Ordering::Release),
                    _ => {}
                },
                kind @ (SDL_KEYDOWN | SDL_KEYUP) => key(gfx, link, kind == SDL_KEYDOWN, event.0[13] != 0, event.u32_at(16)),
                SDL_USEREVENT => window.request_redraw(),
                _ => {}
            }
            got = unsafe { (sdl.poll_event)(&mut event) } == 1;
        }
        if link.finished() || !link.is_open() {
            return Ok(());
        }
        if !window.redraw.swap(false, Ordering::AcqRel) && link.frames.lock().unwrap().is_empty() {
            continue;
        }
        if gfx.menu.open || gfx.menu.pause {
            window.request_redraw(); // the menus animate and read the controller every refresh
        }
        let guests = guest.lock().unwrap().clone();
        let again = draw_queued(link, &guests, gfx)?;
        if let Some(shown) = gfx.shown_texture.take() {
            if let Shown::Texture(texture) = &shown {
                show(&gfx.gpu, texture);
            }
            unsafe { (sdl.gl_swap_window)(sdl_window) };
        }
        if again {
            window.request_redraw();
        }
    }
}

/// A keyboard key: F10 opens the settings, an open menu takes the keys, everything else goes to the game.
fn key(gfx: &mut Presenter, link: &HostLink, pressed: bool, repeat: bool, scancode: u32) {
    let Some(code) = key_code(scancode) else { return };
    if pressed && !repeat && code == KeyCode::F10 {
        gfx.menu.open = !gfx.menu.open;
        gfx.menu.cancel_capture();
        let mut input = link.input.lock().unwrap();
        input.held.clear(); input.touch = None; input.overlay = 0; input.native_pad = 0;
        link.menu_open.store(gfx.menu.open || gfx.menu.pause, Ordering::Release);
        gfx.window.request_redraw();
        return;
    }
    if gfx.menu.open || gfx.menu.pause {
        // As the winit window does: a menu takes the keys, and the press that closes the pause menu never reaches
        // the game.
        let was_paused = gfx.menu.pause;
        gfx.menu.sdl_key(code, pressed, repeat);
        if pressed && (code == KeyCode::Escape || (was_paused && !gfx.menu.pause)) {
            link.quit_held.store(true, Ordering::Release);
        }
        if was_paused && !gfx.menu.pause {
            link.input_guard.store(true, Ordering::Release);
            link.input.lock().unwrap().held.clear();
        }
        link.menu_open.store(gfx.menu.open || gfx.menu.pause, Ordering::Release);
        gfx.window.request_redraw();
        return;
    }
    let mut s = link.input.lock().unwrap();
    if pressed {
        if let Some(k) = key_index(code, &Key::Unidentified(winit::keyboard::NativeKey::Unidentified)) {
            s.held.insert(code, k);
        }
    } else {
        s.held.remove(&code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancodes_name_the_same_keys_as_the_pc() {
        let name = |sc| key_code(sc).and_then(|c| key_index(c, &Key::Unidentified(winit::keyboard::NativeKey::Unidentified)));
        assert_eq!(name(29), controls::key_index("Z")); // SDL_SCANCODE_Z
        assert_eq!(name(27), controls::key_index("X"));
        assert_eq!(name(40), controls::key_index("Enter"));
        assert_eq!(name(82), controls::key_index("Up"));
        assert_eq!(name(229), controls::key_index("RightShift"));
        assert_eq!(key_code(0), None);
    }
}
