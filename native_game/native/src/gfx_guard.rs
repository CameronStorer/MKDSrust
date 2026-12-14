//! Graphics start guard (#7): some graphics drivers crash the whole game while the GPU renderer starts, before
//! the first picture, with no error to show. A small file next to `settings.txt` remembers that a start is in
//! progress; when the next start finds it still there, the previous one died on the way and the game steps down
//! to a safer setup, keeping it once a picture shows:
//! 1. the software renderer for the game's screens,
//! 2. also another graphics backend (DirectX 12 on Windows, OpenGL elsewhere),
//! 3. also OpenGL.
//! Deleting `graphics-fallback.txt` (after a graphics driver update, say) tries the GPU again.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const FILE: &str = "graphics-fallback.txt";
const MAX_LEVEL: u32 = 3;
static PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
static LEVEL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static SHOWN: AtomicBool = AtomicBool::new(false);

/// `(level, pending)` from the file's text.
fn parse(text: &str) -> (u32, bool) {
    let mut level = 0;
    let mut pending = false;
    for line in text.lines() {
        match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
            Some(("Level", v)) => level = v.parse().unwrap_or(0),
            Some(("Starting", v)) => pending = v.eq_ignore_ascii_case("yes"),
            _ => {}
        }
    }
    (level.min(MAX_LEVEL), pending)
}

/// The level this start uses: one more than the last if the last start never showed a picture.
fn next_level(previous: Option<(u32, bool)>) -> u32 {
    match previous {
        Some((level, true)) => (level + 1).min(MAX_LEVEL),
        Some((level, false)) => level,
        None => 0,
    }
}

fn write(level: u32, starting: bool) {
    if let Some(Some(path)) = PATH.get() {
        let _ = std::fs::write(
            path,
            format!(
                "# Written by the game: it steps down to safer graphics when a start crashed before the first picture.\n\
                 # Delete this file to try the GPU renderer again (for example after a graphics driver update).\n\
                 Level = {level}\nStarting = {}\n",
                if starting { "Yes" } else { "No" }
            ),
        );
    }
}

/// Called once before the window opens. `software` is the renderer choice; `couch` keeps the GPU renderer, which
/// split screen needs (it skips straight to another backend).
pub fn start(folder: Option<PathBuf>, software: &mut bool, couch: bool) {
    let path = folder.map(|f| f.join(FILE));
    let previous = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t));
    let level = next_level(previous);
    let _ = PATH.set(path);
    LEVEL.store(level, Ordering::Relaxed);
    if level > 0 {
        let backend = std::env::var_os("WGPU_BACKEND").is_none();
        if level >= 1 && !couch && !*software {
            *software = true;
        }
        let alt = if level >= 3 || !cfg!(windows) { "gl" } else { "dx12" };
        if level >= 2 && backend {
            // SAFETY: before the window and the game thread exist (as in `switch_on_mods`).
            unsafe { std::env::set_var("WGPU_BACKEND", alt) };
        }
        eprintln!(
            "Graphics: a previous start closed before the first picture, so this one uses {}{}. Delete {} to try the GPU again.",
            if *software { "the software renderer" } else { "the GPU renderer" },
            if level >= 2 && backend { format!(" through {alt}") } else { String::new() },
            FILE
        );
    }
    write(level, true);
}

/// Called after each presented frame: the first one marks this setup as working.
pub fn presented() {
    if !SHOWN.swap(true, Ordering::Relaxed) {
        write(LEVEL.load(Ordering::Relaxed), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_down_only_after_a_start_that_never_showed_a_picture() {
        assert_eq!(next_level(None), 0);
        assert_eq!(next_level(Some(parse("Level = 0\nStarting = No\n"))), 0);
        assert_eq!(next_level(Some(parse("Level = 0\nStarting = Yes\n"))), 1);
        assert_eq!(next_level(Some(parse("Level = 1\nStarting = No\n"))), 1, "a working fallback stays");
        assert_eq!(next_level(Some(parse("Level = 2\nStarting = Yes\n"))), 3);
        assert_eq!(next_level(Some(parse("Level = 3\nStarting = Yes\n"))), 3);
    }
}
