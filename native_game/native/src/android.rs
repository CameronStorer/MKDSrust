//! Android: the game runs inside a NativeActivity. An APK made on the player's PC carries the ripped assets; on the
//! first start (and after an update) they are copied to the app's private storage, where the game reads them like
//! any other platform. The release APK carries no game data: on its first start it takes the player's own ROM
//! (opened with "Open with" or shared to the app), checks it is the cartridge the APK was made for, keeps a copy and
//! rips the assets from it on the phone (see [`assets_from_rom`]).
//! Settings, controls and saves live in the app's private storage too (`System/` and `Saves/`).
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
pub use winit::platform::android::activity::AndroidApp;

static APP: OnceLock<AndroidApp> = OnceLock::new();

/// The activity the window opens in (set once by `android_main`).
pub fn app() -> Option<AndroidApp> {
    APP.get().cloned()
}

/// Prepares a start from `android_main`: logging to logcat, the data folders, and the assets copied out of the
/// APK. Returns the assets folder to pass to the game.
pub fn start(app: AndroidApp, assets_sha256: &str) -> Result<PathBuf, String> {
    let _ = APP.set(app.clone());
    redirect_stdio_to_logcat();
    let base = app.internal_data_path().ok_or("Android gave the app no private storage")?;
    let system = base.join(mkds_builder::paths::SYSTEM);
    std::fs::create_dir_all(&system).map_err(|e| format!("Cannot create {}: {e}", system.display()))?;
    std::fs::create_dir_all(base.join(mkds_builder::paths::SAVES)).map_err(|e| e.to_string())?;
    // SAFETY: nothing else runs yet (android_main is the first code the activity calls).
    unsafe { std::env::set_var("MKDS_DATA_DIR", &system) };
    if let Some(external) = app.external_data_path() {
        apply_env_file(&external.join("env.txt"));
    }
    let hardware = system_property(c"ro.hardware");
    if std::env::var_os("WGPU_BACKEND").is_none() && matches!(hardware.as_str(), "ranchu" | "goldfish") {
        // The Android emulator's Vulkan driver (gfxstream) crashes the process in vkQueueSubmit; its OpenGL ES
        // translator draws the game correctly. Phones keep Vulkan.
        eprintln!("Android emulator ({hardware}): drawing with OpenGL ES");
        // SAFETY: still before any other thread starts.
        unsafe { std::env::set_var("WGPU_BACKEND", "gl") };
    }
    let assets = base.join("assets");
    let stamp = assets.join(".from_apk");
    if std::fs::read_to_string(&stamp).ok().as_deref() != Some(assets_sha256) {
        if app.asset_manager().open(c"files.txt").is_some() {
            eprintln!("Copying the game's assets out of the APK (first start or update)…");
            if assets.exists() {
                std::fs::remove_dir_all(&assets).map_err(|e| format!("Cannot clear {}: {e}", assets.display()))?;
            }
            copy_apk_dir(&app, "assets", &assets)?;
        } else {
            assets_from_rom(&app, &base, &assets, assets_sha256)?;
        }
        std::fs::write(&stamp, assets_sha256).map_err(|e| e.to_string())?;
    }
    Ok(assets)
}

/// What the release APK's `assets/rom.txt` says: the SHA-256 of the cartridge it was made from, its game code
/// (`AMCE`, `AMCP`) and the version's name (`USA`, `Europe`).
struct ExpectedRom {
    sha256: String,
    game_code: String,
    region: String,
}

fn expected_rom(app: &AndroidApp) -> Result<ExpectedRom, String> {
    use std::io::Read;
    let mut a = app.asset_manager().open(c"rom.txt").ok_or("This APK has neither the game's assets nor rom.txt")?;
    let mut text = String::new();
    a.read_to_string(&mut text).map_err(|e| format!("Cannot read rom.txt: {e}"))?;
    let mut lines = text.lines().map(str::trim);
    let mut next = || lines.next().filter(|l| !l.is_empty()).map(str::to_string).ok_or("rom.txt is incomplete");
    Ok(ExpectedRom { sha256: next()?.to_ascii_lowercase(), game_code: next()?, region: next()? })
}

/// The release APK's first start: the assets come from the player's own ROM. The ROM is taken from the intent that
/// opened the app ("Open with" or share), else from a `.nds` in the app's folder on shared storage, else from the
/// copy kept by an earlier start. Without one, or with the wrong cartridge, the app explains what to do and ends.
fn assets_from_rom(app: &AndroidApp, base: &Path, assets: &Path, assets_sha256: &str) -> Result<(), String> {
    use sha2::Digest;
    let want = expected_rom(app)?;
    let kept = base.join("rom.nds");
    let mut rom = match rom_from_intent(app) {
        Ok(Some(bytes)) => Some(bytes),
        Ok(None) => None,
        Err(e) => {
            eprintln!("Could not read the file MKDSrust was opened with: {e}");
            setup_screen(app, "Could not read that file", &format!("{e}\n\n{}", how_to_add_rom(app, &want)));
            finish(0)
        }
    };
    if rom.is_none() {
        let external = app.external_data_path().and_then(|dir| std::fs::read_dir(dir).ok()).into_iter().flatten().flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("nds")));
        rom = external.or_else(|| kept.is_file().then(|| kept.clone())).and_then(|p| std::fs::read(p).ok());
    }
    let Some(rom) = rom else {
        setup_screen(app, "Add your Mario Kart DS cartridge", &how_to_add_rom(app, &want));
        finish(0)
    };
    let sha = mkds_builder::rom::hex(&sha2::Sha256::digest(&rom));
    if sha != want.sha256 {
        let code = rom.get(12..16).map(|c| String::from_utf8_lossy(c).into_owned()).unwrap_or_default();
        let what = match code.as_str() {
            "AMCE" => "the USA version of Mario Kart DS".to_string(),
            "AMCP" => "the European version of Mario Kart DS".to_string(),
            "" => "not a DS game".to_string(),
            other => format!("a different DS game (game code {other})"),
        };
        let fix = if (code == "AMCE" || code == "AMCP") && code != want.game_code {
            format!(
                "This app is the {} version. Download the MKDSrust APK for your cartridge's version from the releases page, \
                 or use a ROM of the {} cartridge.",
                want.region, want.region
            )
        } else {
            format!("This app needs a ROM of the {} cartridge, dumped from your own game card.", want.region)
        };
        setup_screen(app, "That is not the right cartridge", &format!("The file you opened is {what}.\n\n{fix}"));
        finish(0)
    }
    eprintln!("Ripping the game's assets from your ROM (first start)…");
    std::fs::write(&kept, &rom).map_err(|e| format!("Cannot keep a copy of the ROM: {e}"))?;
    let staging = base.join("rip-staging");
    let _ = std::fs::remove_dir_all(&staging);
    let ripped = mkds_builder::rip::rip(&rom, &sha, &staging, &mut |l| eprintln!("{l}")).map_err(|e| e.0)?;
    if ripped.manifest["assets_sha256"].as_str() != Some(assets_sha256) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("The assets ripped from your ROM differ from the ones this APK was made with.".into());
    }
    if assets.exists() {
        std::fs::remove_dir_all(assets).map_err(|e| format!("Cannot clear {}: {e}", assets.display()))?;
    }
    std::fs::rename(staging.join("assets"), assets).map_err(|e| format!("Cannot move the ripped assets into place: {e}"))?;
    let _ = std::fs::remove_dir_all(&staging);
    eprintln!("Ripped {} files ({} MB).", ripped.file_count, ripped.bytes / 1_000_000);
    Ok(())
}

fn how_to_add_rom(app: &AndroidApp, want: &ExpectedRom) -> String {
    let folder = app.external_data_path().map(|p| p.display().to_string()).unwrap_or_else(|| "Android/data/com.mkdsrust.game/files".into());
    format!(
        "MKDSrust plays your own copy of Mario Kart DS ({} version). It needs a ROM dumped from your game card, once.\n\n\
         1. Copy your Mario Kart DS ROM (.nds) to this phone.\n\
         2. Tap Find my ROM below (or open your Files app), tap the .nds and choose Mario Kart DS. (Sharing it to Mario Kart DS works too.)\n\n\
         MKDSrust checks the cartridge, keeps a copy in its private storage and prepares the game from it, which takes a \
         few seconds. After that it starts like any other game.\n\n\
         From a computer you can instead copy the .nds into {folder} and start the app again.",
        want.region
    )
}

/// The bytes of the file the activity was opened with: `ACTION_VIEW` ("Open with") or `ACTION_SEND` (share). `None`
/// when it was started from the home screen. Read through the ContentResolver, so it works for any file manager.
fn rom_from_intent(app: &AndroidApp) -> Result<Option<Vec<u8>>, String> {
    use jni_sys::{jobject, jvalue, JNIEnv, JavaVM, JNI_OK};
    let vm = app.vm_as_ptr() as *mut JavaVM;
    let activity = app.activity_as_ptr() as jobject;
    if vm.is_null() || activity.is_null() {
        return Ok(None);
    }
    // SAFETY: `vm` and `activity` are the live JavaVM and NativeActivity android-activity keeps for the app's
    // lifetime; the thread is attached for the calls. Every object call checks for a Java exception (cleared and
    // reported) and a null result before the result is used; a local frame frees the references.
    unsafe {
        let mut env: *mut JNIEnv = std::ptr::null_mut();
        let attach = (**vm).AttachCurrentThread.unwrap();
        if attach(vm, &mut env as *mut _ as *mut *mut std::ffi::c_void, std::ptr::null_mut()) != JNI_OK || env.is_null() {
            return Err("Cannot attach to Java".into());
        }
        let f = &**env;
        if (f.PushLocalFrame.unwrap())(env, 64) != 0 {
            return Err("Out of Java memory".into());
        }
        let failed = |what: &str| -> Option<String> {
            if (f.ExceptionCheck.unwrap())(env) != 0 {
                (f.ExceptionDescribe.unwrap())(env);
                (f.ExceptionClear.unwrap())(env);
                Some(format!("{what} failed"))
            } else {
                None
            }
        };
        let call = |obj: jobject, name: &std::ffi::CStr, sig: &std::ffi::CStr, args: &[jvalue]| -> Result<jobject, String> {
            let class = (f.GetObjectClass.unwrap())(env, obj);
            let method = (f.GetMethodID.unwrap())(env, class, name.as_ptr(), sig.as_ptr());
            if method.is_null() {
                (f.ExceptionClear.unwrap())(env);
                return Err(format!("No method {}", name.to_string_lossy()));
            }
            let result = (f.CallObjectMethodA.unwrap())(env, obj, method, args.as_ptr());
            match failed(&name.to_string_lossy()) {
                Some(e) => Err(e),
                None => Ok(result),
            }
        };
        let result = (|| -> Result<Option<Vec<u8>>, String> {
            let intent = call(activity, c"getIntent", c"()Landroid/content/Intent;", &[])?;
            if intent.is_null() {
                return Ok(None);
            }
            let mut uri = call(intent, c"getData", c"()Landroid/net/Uri;", &[])?;
            if uri.is_null() {
                let key = (f.NewStringUTF.unwrap())(env, c"android.intent.extra.STREAM".as_ptr());
                uri = call(intent, c"getParcelableExtra", c"(Ljava/lang/String;)Landroid/os/Parcelable;", &[jvalue { l: key }])?;
            }
            if uri.is_null() {
                return Ok(None);
            }
            let resolver = call(activity, c"getContentResolver", c"()Landroid/content/ContentResolver;", &[])?;
            let stream = call(resolver, c"openInputStream", c"(Landroid/net/Uri;)Ljava/io/InputStream;", &[jvalue { l: uri }])?;
            if stream.is_null() {
                return Err("The file manager gave no data".into());
            }
            let class = (f.GetObjectClass.unwrap())(env, stream);
            let read = (f.GetMethodID.unwrap())(env, class, c"read".as_ptr(), c"([B)I".as_ptr());
            let close = (f.GetMethodID.unwrap())(env, class, c"close".as_ptr(), c"()V".as_ptr());
            if read.is_null() || close.is_null() {
                (f.ExceptionClear.unwrap())(env);
                return Err("No InputStream.read".into());
            }
            const CHUNK: i32 = 1 << 20;
            let buffer = (f.NewByteArray.unwrap())(env, CHUNK);
            if buffer.is_null() {
                (f.ExceptionClear.unwrap())(env);
                return Err("Out of Java memory".into());
            }
            let mut bytes = Vec::new();
            let mut chunk = vec![0i8; CHUNK as usize];
            loop {
                let n = (f.CallIntMethodA.unwrap())(env, stream, read, [jvalue { l: buffer }].as_ptr());
                if let Some(e) = failed("Reading the file") {
                    return Err(e);
                }
                if n < 0 {
                    break;
                }
                (f.GetByteArrayRegion.unwrap())(env, buffer, 0, n, chunk.as_mut_ptr());
                bytes.extend(chunk[..n as usize].iter().map(|&b| b as u8));
                // a DS cartridge is at most 512 MB
                if bytes.len() > 512 << 20 {
                    return Err("That file is far larger than a DS cartridge".into());
                }
            }
            (f.CallVoidMethodA.unwrap())(env, stream, close, std::ptr::null());
            let _ = failed("Closing the file");
            Ok(Some(bytes))
        })();
        (f.PopLocalFrame.unwrap())(env, std::ptr::null_mut());
        result
    }
}

/// A screen with a title, a message and a Close button, for when the game cannot start yet (no ROM, or the wrong
/// one). It uses the process's one window system, so the app ends after it (`finish`).
/// Opens the phone's file manager (its default Files app, else the system's document browser at the main storage).
/// The app cannot receive a picker's answer (it has no Java code), so the player taps the ROM there instead, which
/// opens it in this app through "Open with".
fn open_file_manager() -> Result<(), String> {
    use jni_sys::{jobject, jvalue, JNIEnv, JavaVM, JNI_OK};
    let app = app().ok_or("no app")?;
    let vm = app.vm_as_ptr() as *mut JavaVM;
    let activity = app.activity_as_ptr() as jobject;
    if vm.is_null() || activity.is_null() {
        return Err("no activity".into());
    }
    // SAFETY: as in `rom_from_intent`: the live JavaVM and activity, an attached thread, every call checked for a
    // Java exception (cleared) and null results, and a local frame that frees the references.
    unsafe {
        let mut env: *mut JNIEnv = std::ptr::null_mut();
        let attach = (**vm).AttachCurrentThread.unwrap();
        if attach(vm, &mut env as *mut _ as *mut *mut std::ffi::c_void, std::ptr::null_mut()) != JNI_OK || env.is_null() {
            return Err("Cannot attach to Java".into());
        }
        let f = &**env;
        if (f.PushLocalFrame.unwrap())(env, 32) != 0 {
            return Err("Out of Java memory".into());
        }
        let cleared = || {
            let pending = (f.ExceptionCheck.unwrap())(env) != 0;
            if pending {
                (f.ExceptionClear.unwrap())(env);
            }
            pending
        };
        let string = |s: &std::ffi::CStr| (f.NewStringUTF.unwrap())(env, s.as_ptr());
        let intent_class = (f.FindClass.unwrap())(env, c"android/content/Intent".as_ptr());
        let start = |intent: jobject| -> bool {
            if intent.is_null() {
                return false;
            }
            let class = (f.GetObjectClass.unwrap())(env, activity);
            let method = (f.GetMethodID.unwrap())(env, class, c"startActivity".as_ptr(), c"(Landroid/content/Intent;)V".as_ptr());
            if method.is_null() {
                cleared();
                return false;
            }
            let args = [jvalue { l: intent }];
            (f.CallVoidMethodA.unwrap())(env, activity, method, args.as_ptr());
            !cleared()
        };
        let result = (|| -> Result<(), String> {
            if intent_class.is_null() {
                cleared();
                return Err("no Intent class".into());
            }
            // 1. The phone's own file manager: Intent.makeMainSelectorActivity(ACTION_MAIN, CATEGORY_APP_FILES).
            let selector = (f.GetStaticMethodID.unwrap())(env, intent_class, c"makeMainSelectorActivity".as_ptr(),
                c"(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;".as_ptr());
            if !selector.is_null() {
                let args = [jvalue { l: string(c"android.intent.action.MAIN") }, jvalue { l: string(c"android.intent.category.APP_FILES") }];
                let intent = (f.CallStaticObjectMethodA.unwrap())(env, intent_class, selector, args.as_ptr());
                if !cleared() && start(intent) {
                    return Ok(());
                }
            } else {
                cleared();
            }
            // 2. The system's document browser at the main storage.
            let uri_class = (f.FindClass.unwrap())(env, c"android/net/Uri".as_ptr());
            let parse = if uri_class.is_null() { std::ptr::null_mut() } else {
                (f.GetStaticMethodID.unwrap())(env, uri_class, c"parse".as_ptr(), c"(Ljava/lang/String;)Landroid/net/Uri;".as_ptr())
            };
            let init = (f.GetMethodID.unwrap())(env, intent_class, c"<init>".as_ptr(), c"(Ljava/lang/String;)V".as_ptr());
            let set = (f.GetMethodID.unwrap())(env, intent_class, c"setDataAndType".as_ptr(),
                c"(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;".as_ptr());
            if parse.is_null() || init.is_null() || set.is_null() {
                cleared();
                return Err("no way to open a file manager".into());
            }
            let args = [jvalue { l: string(c"content://com.android.externalstorage.documents/root/primary") }];
            let uri = (f.CallStaticObjectMethodA.unwrap())(env, uri_class, parse, args.as_ptr());
            let args = [jvalue { l: string(c"android.intent.action.VIEW") }];
            let intent = (f.NewObjectA.unwrap())(env, intent_class, init, args.as_ptr());
            if cleared() || uri.is_null() || intent.is_null() {
                return Err("cannot make the intent".into());
            }
            let args = [jvalue { l: uri }, jvalue { l: string(c"vnd.android.document/root") }];
            (f.CallObjectMethodA.unwrap())(env, intent, set, args.as_ptr());
            if cleared() || !start(intent) {
                return Err("no file manager".into());
            }
            Ok(())
        })();
        (f.PopLocalFrame.unwrap())(env, std::ptr::null_mut());
        result
    }
}

fn setup_screen(app: &AndroidApp, title: &str, body: &str) {
    use std::sync::Arc;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::platform::android::EventLoopBuilderExtAndroid;
    use winit::window::{Window, WindowId};

    struct Gfx {
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        renderer: egui_wgpu::Renderer,
        state: egui_winit::State,
    }
    struct Screen<'a> {
        ctx: egui::Context,
        gfx: Option<Gfx>,
        title: &'a str,
        body: &'a str,
    }
    impl Screen<'_> {
        fn open(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
            let window = Arc::new(el.create_window(Window::default_attributes()).map_err(|e| e.to_string())?);
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
            let surface = instance.create_surface(Arc::clone(&window)).map_err(|e| e.to_string())?;
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            }))
            .map_err(|e| e.to_string())?;
            let gpu = crate::gpu::Gpu::from_adapter(adapter)?;
            let size = window.inner_size();
            let mut config = surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).ok_or("No surface format")?;
            config.format = config.format.remove_srgb_suffix();
            if !surface.get_capabilities(&gpu.adapter).formats.contains(&config.format) {
                config = surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).ok_or("No surface format")?;
            }
            surface.configure(&gpu.device, &config);
            let state = egui_winit::State::new(self.ctx.clone(), egui::ViewportId::ROOT, &window, Some(window.scale_factor() as f32), None, None);
            let renderer = egui_wgpu::Renderer::new(&gpu.device, config.format, egui_wgpu::RendererOptions::default());
            window.request_redraw();
            self.gfx = Some(Gfx { window, surface, device: gpu.device, queue: gpu.queue, config, renderer, state });
            Ok(())
        }
        fn draw(&mut self, el: &ActiveEventLoop) {
            let Some(g) = self.gfx.as_mut() else { return };
            let input = g.state.take_egui_input(&g.window);
            let mut close = false;
            let (title, body) = (self.title, self.body);
            let output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_space(24.0);
                        ui.heading(title);
                        ui.add_space(12.0);
                        ui.label(egui::RichText::new(body).size(16.0));
                        ui.add_space(20.0);
                        ui.horizontal(|ui| {
                            let button = |text: &str| egui::Button::new(egui::RichText::new(text).size(18.0)).min_size(egui::vec2(140.0, 48.0));
                            if ui.add(button("Find my ROM")).clicked() {
                                // The phone's file manager opens; tapping the .nds there starts the app again with
                                // it ("Open with"), which checks and prepares it as usual. This copy of the app ends,
                                // so the new start is a clean one.
                                if let Err(e) = open_file_manager() {
                                    eprintln!("Cannot open the file manager: {e}");
                                }
                                close = true;
                            }
                            ui.add_space(12.0);
                            if ui.add(button("Close")).clicked() {
                                close = true;
                            }
                        });
                    });
                });
            });
            g.state.handle_platform_output(&g.window, output.platform_output);
            let frame = match g.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    g.surface.configure(&g.device, &g.config);
                    g.window.request_redraw();
                    return;
                }
                _ => return,
            };
            for (id, deltas) in &output.textures_delta.set {
                for delta in deltas {
                    g.renderer.update_texture(&g.device, &g.queue, *id, delta);
                }
            }
            let jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [g.config.width, g.config.height], pixels_per_point: output.pixels_per_point };
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("setup screen") });
            let extra = g.renderer.update_buffers(&g.device, &g.queue, &mut encoder, &jobs, &screen);
            {
                let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("setup screen"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                g.renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
            }
            g.queue.submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
            g.queue.present(frame);
            for id in &output.textures_delta.free {
                g.renderer.free_texture(id);
            }
            if close {
                el.exit();
            } else if output.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.repaint_delay.is_zero()) {
                g.window.request_redraw();
            }
        }
    }
    impl ApplicationHandler for Screen<'_> {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.gfx.is_none() {
                if let Err(e) = self.open(el) {
                    eprintln!("Cannot show the setup screen: {e}");
                    el.exit();
                }
            }
        }
        fn suspended(&mut self, _el: &ActiveEventLoop) {
            // Android takes the window away; `resumed` makes a new one. egui sends its font texture only once, to
            // the renderer it first drew with: without a fresh context the new renderer has none, and the screen
            // came back black after leaving the app and returning.
            self.gfx = None;
            self.ctx = egui::Context::default();
            self.ctx.set_visuals(egui::Visuals::dark());
        }
        fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
            let Some(g) = self.gfx.as_mut() else { return };
            let response = g.state.on_window_event(&g.window, &event);
            match event {
                WindowEvent::CloseRequested => el.exit(),
                WindowEvent::Resized(size) => {
                    g.config.width = size.width.max(1);
                    g.config.height = size.height.max(1);
                    g.surface.configure(&g.device, &g.config);
                    g.window.request_redraw();
                }
                WindowEvent::RedrawRequested => self.draw(el),
                _ => {
                    if response.repaint {
                        g.window.request_redraw();
                    }
                }
            }
        }
    }

    eprintln!("{title}: {body}");
    let mut builder = EventLoop::<()>::with_user_event();
    builder.with_android_app(app.clone());
    let Ok(event_loop) = builder.build() else { return };
    let mut screen = Screen { ctx: egui::Context::default(), gfx: None, title, body };
    screen.ctx.set_visuals(egui::Visuals::dark());
    let _ = event_loop.run_app(&mut screen);
}

/// Ends the app once the game has ended (Quit, or an error): Android keeps an idle process around and would
/// otherwise call `android_main` again in it, where the window system cannot start a second time.
pub fn finish(code: i32) -> ! {
    std::thread::sleep(std::time::Duration::from_millis(300)); // let the last log lines reach logcat
    std::process::exit(code)
}

/// Lets the screen turn as the `Orientation` setting says (Activity.setRequestedOrientation). Safe to call
/// repeatedly; Android ignores a request that changes nothing.
pub fn set_orientation(orientation: mkds_builder::settings::Orientation) {
    use jni_sys::{jint, jvalue, JNIEnv, JavaVM, JNI_OK};
    use mkds_builder::settings::Orientation;
    // ActivityInfo.SCREEN_ORIENTATION_*: FULL_SENSOR 10, SENSOR_PORTRAIT 7, SENSOR_LANDSCAPE 6.
    let value: jint = match orientation { Orientation::Auto => 10, Orientation::Portrait => 7, Orientation::Landscape => 6 };
    let Some(app) = app() else { return };
    let vm = app.vm_as_ptr() as *mut JavaVM;
    let activity = app.activity_as_ptr() as jni_sys::jobject;
    if vm.is_null() || activity.is_null() { return; }
    // SAFETY: `vm` and `activity` are the live JavaVM and NativeActivity object android-activity keeps for the
    // app's lifetime. The thread is attached for the call (attaching an attached thread is a no-op) and the
    // local class reference is freed; a pending Java exception is cleared so the thread stays usable.
    unsafe {
        let mut env: *mut JNIEnv = std::ptr::null_mut();
        let attach = (**vm).AttachCurrentThread.unwrap();
        if attach(vm, &mut env as *mut _ as *mut *mut std::ffi::c_void, std::ptr::null_mut()) != JNI_OK || env.is_null() { return; }
        let f = &**env;
        let class = (f.GetObjectClass.unwrap())(env, activity);
        let method = (f.GetMethodID.unwrap())(env, class, c"setRequestedOrientation".as_ptr(), c"(I)V".as_ptr());
        if !method.is_null() {
            let args = [jvalue { i: value }];
            (f.CallVoidMethodA.unwrap())(env, activity, method, args.as_ptr());
        }
        if (f.ExceptionCheck.unwrap())(env) != 0 {
            (f.ExceptionClear.unwrap())(env);
            eprintln!("Could not set the screen orientation to {}", orientation.name());
        }
        (f.DeleteLocalRef.unwrap())(env, class);
    }
}

/// An Android system property (`getprop`), empty when unset.
fn system_property(name: &std::ffi::CStr) -> String {
    unsafe extern "C" {
        fn __system_property_get(name: *const std::ffi::c_char, value: *mut std::ffi::c_char) -> i32;
    }
    let mut value = [0 as std::ffi::c_char; 92]; // PROP_VALUE_MAX
    // SAFETY: `value` has the PROP_VALUE_MAX bytes bionic writes at most, NUL included.
    let len = unsafe { __system_property_get(name.as_ptr(), value.as_mut_ptr()) };
    let bytes: Vec<u8> = value[..len.clamp(0, 91) as usize].iter().map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Diagnostics: `KEY=VALUE` lines in `Android/data/com.mkdsrust.game/files/env.txt` (writable over USB without
/// root) become environment variables, as `WGPU_BACKEND=gl` or `MKDS_*` switches would on a PC. Only `MKDS_`,
/// `WGPU_` and `RUST_` names are taken.
fn apply_env_file(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if ["MKDS_", "WGPU_", "RUST_"].iter().any(|p| key.starts_with(p)) {
            eprintln!("env.txt: {key}={}", value.trim());
            // SAFETY: still before any other thread starts.
            unsafe { std::env::set_var(key, value.trim()) };
        }
    }
}

/// Copies the APK's `assets/<dir>` tree to `out`. Android's asset manager cannot list folders reliably, so the
/// builder writes `assets/files.txt` (one relative path per line).
fn copy_apk_dir(app: &AndroidApp, dir: &str, out: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::io::Read;
    let manager = app.asset_manager();
    let open = |name: &str| -> Result<Vec<u8>, String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        let mut a = manager.open(&c).ok_or_else(|| format!("The APK has no asset {name}"))?;
        let mut bytes = Vec::new();
        a.read_to_end(&mut bytes).map_err(|e| format!("Cannot read {name} from the APK: {e}"))?;
        Ok(bytes)
    };
    let list = String::from_utf8(open("files.txt")?).map_err(|e| e.to_string())?;
    for rel in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if rel.split('/').any(|part| part == ".." || part.is_empty()) {
            return Err(format!("Bad asset path in files.txt: {rel}"));
        }
        let target = out.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, open(&format!("{dir}/{rel}"))?).map_err(|e| format!("Cannot write {}: {e}", target.display()))?;
    }
    Ok(())
}

/// stdout and stderr go nowhere on Android: send them to logcat (tag `MKDSrust`) so `adb logcat` shows the game's
/// messages.
fn redirect_stdio_to_logcat() {
    use std::io::{BufRead, BufReader};
    use std::os::fd::FromRawFd;
    unsafe extern "C" {
        fn pipe(fds: *mut i32) -> i32;
        fn dup2(old: i32, new: i32) -> i32;
    }
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(prio: i32, tag: *const std::ffi::c_char, text: *const std::ffi::c_char) -> i32;
    }
    let mut fds = [0i32; 2];
    // SAFETY: plain POSIX calls on descriptors this function owns.
    unsafe {
        if pipe(fds.as_mut_ptr()) != 0 {
            return;
        }
        dup2(fds[1], 1);
        dup2(fds[1], 2);
    }
    let read = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let _ = std::thread::Builder::new().name("logcat".into()).spawn(move || {
        let tag = c"MKDSrust";
        for line in BufReader::new(read).lines().map_while(Result::ok) {
            if let Ok(text) = std::ffi::CString::new(line) {
                // SAFETY: both strings are NUL-terminated and outlive the call. 4 = ANDROID_LOG_INFO.
                unsafe { __android_log_write(4, tag.as_ptr(), text.as_ptr()) };
            }
        }
    });
}
