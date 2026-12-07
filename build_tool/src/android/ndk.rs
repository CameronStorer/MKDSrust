//! The Android NDK, downloaded once from Google when you agree to its license (the launcher's Android page, or
//! `mkds_builder android --accept-android-sdk-license`). It is the only Android tool an APK needs: its clang links
//! the game and compiles Luau's C++. Pinned release, checked against the SHA-256 of Google's archive.
use mkds_builder::rom::{BuildError, err};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const RELEASE: &str = "r28c";
/// The terms you agree to before the download (Google's Android SDK License Agreement covers the NDK).
pub const LICENSE_URL: &str = "https://developer.android.com/studio/terms";

/// Google's archive for this computer: (file, size in bytes, SHA-256).
fn archive() -> Option<(&'static str, u64, &'static str)> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some(("android-ndk-r28c-windows.zip", 748_118_221, WINDOWS_SHA256))
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(("android-ndk-r28c-linux.zip", 722_261_334, LINUX_SHA256))
    } else {
        None
    }
}
const WINDOWS_SHA256: &str = "6bec98ac2354d8a919760889a1a41d020132e5e8cfa1b1fe51610a72c36a466b";
const LINUX_SHA256: &str = "dfb20d396df28ca02a8c708314b814a4d961dc9074f9a161932746f815aa552f";

/// Where the downloaded NDK lives: next to the build cache, shared by the launcher and the command line.
pub fn home() -> PathBuf {
    crate::build::default_cache_dir().join("android").join("ndk")
}

/// The downloaded NDK, when it is complete.
pub fn installed() -> Option<PathBuf> {
    let dir = home().join(format!("android-ndk-{RELEASE}"));
    (std::fs::read_to_string(home().join("complete")).ok()?.trim() == RELEASE && dir.join("toolchains").is_dir()).then_some(dir)
}

/// The download size in MB, for the consent text.
pub fn download_mb() -> Option<u64> {
    archive().map(|(_, size, _)| size / 1_000_000)
}

/// Downloads, checks and unpacks the NDK (once). The caller has shown [`LICENSE_URL`] and the player agreed.
pub fn install(log: &mut dyn FnMut(String)) -> Result<PathBuf, BuildError> {
    if let Some(dir) = installed() {
        return Ok(dir);
    }
    let Some((file, size, sha256)) = archive() else {
        return err("The Android NDK download is for Windows and Linux PCs (x86_64). Install the NDK yourself and pass --ndk.");
    };
    let home = home();
    std::fs::create_dir_all(&home)?;
    let zip_path = home.join(file);
    let url = format!("https://dl.google.com/android/repository/{file}");
    if std::fs::metadata(&zip_path).map_or(0, |m| m.len()) != size {
        log(format!("Downloading the Android NDK {RELEASE} from Google ({} MB, once): {url}", size / 1_000_000));
        let mut child = Command::new(super::system_tool("curl"))
            .args(["--fail", "--location", "--retry", "5", "--continue-at", "-", "--silent", "--show-error", "--output"])
            .arg(&zip_path)
            .arg(&url)
            .spawn()
            .map_err(|e| BuildError(format!("Cannot run curl: {e}")))?;
        let mut shown = 0;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            let have = std::fs::metadata(&zip_path).map_or(0, |m| m.len());
            let pct = have * 100 / size;
            if pct >= shown + 5 {
                shown = pct - pct % 5;
                log(format!("Android NDK: {pct}% ({} / {} MB)", have / 1_000_000, size / 1_000_000));
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        };
        if !status.success() {
            return err(format!("The NDK download stopped ({url}). Check the internet connection and try again; it resumes."));
        }
    }
    log("Checking the NDK download.".into());
    let mut hasher = Sha256::new();
    let mut f = std::fs::File::open(&zip_path)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    drop(f);
    if mkds_builder::rom::hex(&hasher.finalize()) != sha256 {
        let _ = std::fs::remove_file(&zip_path);
        return err("The NDK download does not match Google's published archive; it was removed. Try again.");
    }
    log("Unpacking the Android NDK (a few minutes).".into());
    let partial = home.join("unpacking");
    let _ = std::fs::remove_dir_all(&partial);
    unpack(&zip_path, &partial, log)?;
    let dir = home.join(format!("android-ndk-{RELEASE}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(partial.join(format!("android-ndk-{RELEASE}")), &dir)?;
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::write(home.join("complete"), RELEASE)?;
    let _ = std::fs::remove_file(&zip_path);
    log(format!("Android NDK ready: {}", dir.display()));
    Ok(dir)
}

/// Unpacks a zip, keeping Unix permissions and symbolic links (the Linux NDK has both).
fn unpack(zip_path: &Path, dest: &Path, log: &mut dyn FnMut(String)) -> Result<(), BuildError> {
    let e = |x: zip::result::ZipError| BuildError(format!("{}: {x}", zip_path.display()));
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(zip_path)?)).map_err(e)?;
    let total = z.len();
    for i in 0..total {
        if i % 2000 == 0 && i > 0 {
            log(format!("Unpacking: {}%", i * 100 / total));
        }
        let mut entry = z.by_index(i).map_err(e)?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let path = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if entry.is_symlink() {
            let mut target = String::new();
            entry.read_to_string(&mut target)?;
            #[cfg(unix)]
            {
                let _ = std::fs::remove_file(&path);
                std::os::unix::fs::symlink(&target, &path)?;
            }
            #[cfg(not(unix))]
            {
                // The Windows NDK has none; should one appear, copy what it points at once everything is out.
                let _ = target;
            }
            continue;
        }
        let mut out = std::fs::File::create(&path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Downloads (or reuses the archive), checks and unpacks the real NDK: `cargo test -- --ignored ndk_installs`.
    #[test]
    #[ignore]
    fn ndk_installs() {
        let dir = super::install(&mut |l| eprintln!("{l}")).unwrap();
        assert_eq!(super::installed().as_deref(), Some(dir.as_path()));
        assert!(dir.join("toolchains/llvm/prebuilt").is_dir());
    }
}
