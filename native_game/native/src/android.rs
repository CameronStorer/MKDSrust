//! Android: the game runs inside a NativeActivity. The APK carries the ripped assets; on the first start (and after
//! an update) they are copied to the app's private storage, where the game reads them like any other platform.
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
        eprintln!("Copying the game's assets out of the APK (first start or update)…");
        if assets.exists() {
            std::fs::remove_dir_all(&assets).map_err(|e| format!("Cannot clear {}: {e}", assets.display()))?;
        }
        copy_apk_dir(&app, "assets", &assets)?;
        std::fs::write(&stamp, assets_sha256).map_err(|e| e.to_string())?;
    }
    Ok(assets)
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
