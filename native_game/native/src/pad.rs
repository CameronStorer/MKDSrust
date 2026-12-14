//! Game controllers (block 2 stage B2.1) through `gilrs`: XInput / Windows.Gaming.Input on Windows, evdev on Linux,
//! IOKit on macOS. Buttons are named by position (`controls::PAD`), so the same `controls.txt` works for any pad.
use gilrs::{Axis, Button, Gilrs};
use mkds_builder::controls::PAD;

/// How far the left stick must be pushed to count as a direction.
#[cfg(test)]
const STICK: f32 = 0.5;

pub struct Pads {
    gilrs: Option<Gilrs>,
    slot: usize,
    shared: bool,
}

impl Pads {
    /// Controllers are optional: without a working controller system the game simply has none.
    pub fn new() -> Pads { Self::for_player(0) }
    pub fn for_player(slot: usize) -> Pads {
        if crate::couch_native::enabled() { return Pads { gilrs: None, slot, shared: true }; }
        match open() {
            Ok(g) => {
                for (_, pad) in g.gamepads() {
                    eprintln!("{}", describe(&pad));
                }
                Pads { gilrs: Some(g), slot, shared: false }
            }
            Err(e) => {
                // Android has no gilrs backend: its controllers arrive as Android input events instead.
                if !cfg!(target_os = "android") {
                    eprintln!("Controllers unavailable: {e}");
                }
                Pads { gilrs: None, slot: 0, shared: false }
            }
        }
    }

    /// No controllers (headless and scripted runs).
    pub fn none() -> Pads {
        Pads { gilrs: None, slot: 0, shared: false }
    }

    /// Brings the button states up to date; call once before a round of [`Pads::any_down_at`].
    pub fn poll(&mut self) {
        if let Some(g) = self.gilrs.as_mut() {
            while g.next_event().is_some() {}
        }
    }

    /// Whether any connected controller holds any of `buttons` (`controls::PAD` indexes).
    pub fn any_down_at(&self, buttons: &[usize], deadzone: f32) -> bool {
        if self.shared {
            let list = SHARED.lock().unwrap();
            let wanted = std::env::var(format!("MKDS_COUCH_PAD{}", self.slot+1)).ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(self.slot);
            return list.iter().enumerate().any(|(i,p)| {
                (!(crate::couch_native::active() || crate::couch_native::selecting()) || i == wanted) /* MKDS_COUCH_V10 */ && p.as_ref().is_some_and(|p| buttons.iter().any(|&b| p.held(b,deadzone)))
            });
        }
        let Some(g) = self.gilrs.as_ref() else { return false };
        if buttons.is_empty() {
            return false;
        }
        g.gamepads().any(|(_, pad)| buttons.iter().any(|&b| held_at(PAD[b], |x| pad.is_pressed(x), |a| pad.value(a), deadzone)))
    }
    pub fn names(&self) -> Vec<String> {
        if self.shared { return SHARED.lock().unwrap().iter().filter_map(|p|p.as_ref().map(|p|p.name.clone())).collect(); }
        self.gilrs.as_ref().map(|g| g.gamepads().map(|(_,p)| describe(&p)).collect()).unwrap_or_default()
    }
    pub fn pressed(&self, deadzone: f32) -> Vec<usize> {
        (0..PAD.len()).filter(|&i| self.any_down_at(&[i], deadzone)).collect()
    }
}

/// The player's own controller mappings: SDL `gamecontrollerdb.txt` lines, next to `controls.txt`.
pub fn mappings_path() -> Option<std::path::PathBuf> {
    mkds_builder::controls::default_path().and_then(|p| p.parent().map(|d| d.join("gamecontrollerdb.txt")))
}

/// Opens the controller system with the player's `gamecontrollerdb.txt`, the SDL mappings bundled with gilrs and
/// `SDL_GAMECONTROLLERCONFIG`. The player's file teaches the game pads it doesn't know, without a new release; for a
/// pad whose bundled mapping is wrong, `SDL_GAMECONTROLLERCONFIG` wins over both.
fn open() -> Result<Gilrs, gilrs::Error> {
    let mut b = gilrs::GilrsBuilder::new();
    if let Some(path) = mappings_path() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let lines = text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).count();
            eprintln!("Controller mappings: {lines} from {}", path.display());
            b = b.add_mappings(&text);
        }
    }
    b.build()
}

/// SDL's controller GUID for a pad, the key of a `gamecontrollerdb.txt` line.
fn sdl_guid(pad: &gilrs::Gamepad<'_>) -> String {
    pad.uuid().iter().map(|b| format!("{b:02x}")).collect()
}

/// A pad's name, its USB ids and whether its buttons are known; for the log and the Controller settings.
fn describe(pad: &gilrs::Gamepad<'_>) -> String {
    let ids = match (pad.vendor_id(), pad.product_id()) {
        (Some(v), Some(p)) => format!(" [{v:04x}:{p:04x}]"),
        _ => String::new(),
    };
    let how = match pad.mapping_source() {
        gilrs::MappingSource::SdlMappings => "mapped".to_owned(),
        gilrs::MappingSource::Driver => "standard layout".to_owned(),
        gilrs::MappingSource::None => format!(
            "NOT MAPPED: its buttons are unknown. Add an SDL mapping line for GUID {} to {}",
            sdl_guid(pad),
            mappings_path().map(|p| p.display().to_string()).unwrap_or_else(|| "gamecontrollerdb.txt".into())
        ),
    };
    format!("Controller: {}{ids}, {how}", pad.name())
}

/// Whether the controller button `name` is held, given the pad's button and axis readers.
#[cfg(test)]
fn held(name: &str, pressed: impl Fn(Button) -> bool, axis: impl Fn(Axis) -> f32) -> bool {
    held_at(name, pressed, axis, STICK)
}

fn held_at(name: &str, pressed: impl Fn(Button) -> bool, axis: impl Fn(Axis) -> f32, deadzone: f32) -> bool {
    match name {
        "South" => pressed(Button::South),
        "East" => pressed(Button::East),
        "North" => pressed(Button::North),
        "West" => pressed(Button::West),
        "LB" => pressed(Button::LeftTrigger),
        "RB" => pressed(Button::RightTrigger),
        "LT" => pressed(Button::LeftTrigger2),
        "RT" => pressed(Button::RightTrigger2),
        "Select" => pressed(Button::Select),
        "Start" => pressed(Button::Start),
        "DPadUp" => pressed(Button::DPadUp),
        "DPadDown" => pressed(Button::DPadDown),
        "DPadLeft" => pressed(Button::DPadLeft),
        "DPadRight" => pressed(Button::DPadRight),
        "StickUp" => axis(Axis::LeftStickY) > deadzone,
        "StickDown" => axis(Axis::LeftStickY) < -deadzone,
        "StickLeft" => axis(Axis::LeftStickX) < -deadzone,
        "StickRight" => axis(Axis::LeftStickX) > deadzone,
        "LeftStick" => pressed(Button::LeftThumb),
        "RightStick" => pressed(Button::RightThumb),
        "Guide" => pressed(Button::Mode),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_deadzone_applies_without_changing_digital_buttons() {
        let off = |_: Button| false;
        let axis = |_: Axis| 0.3;
        assert!(held_at("StickUp",off,axis,0.2));
        assert!(!held_at("StickUp",off,axis,0.5));
        assert!(held_at("South",|b| b == Button::South,axis,0.95));
    }

    #[test]
    fn every_controls_name_reads_a_button_or_the_stick() {
        for name in PAD {
            let any = |_: Button| true;
            let full = |_: Axis| 1.0;
            let none = |_: Axis| -1.0;
            assert!(held(name, any, full) || held(name, any, none) || name.starts_with("Stick"), "{name} is never held");
        }
        let stick = |x: f32, y: f32| move |a: Axis| if a == Axis::LeftStickX { x } else { y };
        let off = |_: Button| false;
        assert!(held("StickUp", off, stick(0.0, 0.8)) && !held("StickUp", off, stick(0.0, 0.3)));
        assert!(held("StickLeft", off, stick(-0.9, 0.0)) && !held("StickRight", off, stick(-0.9, 0.0)));
        assert!(held("RT", |b| b == Button::RightTrigger2, stick(0.0, 0.0)));
        assert!(!held("RB", |b| b == Button::RightTrigger2, stick(0.0, 0.0)));
    }
}

// One evdev reader and a stable slot table for both emulations.
struct SharedPad { name: String, buttons: Vec<bool>, x: f32, y: f32 }
impl SharedPad {
    fn held(&self, b: usize, d: f32) -> bool {
        match PAD[b] { "StickUp" => self.y > d, "StickDown" => self.y < -d,
            "StickLeft" => self.x < -d, "StickRight" => self.x > d, _ => self.buttons[b] }
    }
}
static SHARED: std::sync::Mutex<Vec<Option<SharedPad>>> = std::sync::Mutex::new(Vec::new());
pub(crate) fn shared_poll(host: &crate::window::HostLink) {
    #[cfg(target_os = "linux")]
    if steam_joydev::run_if_available(host) { return; }
    let mut g = match open() { Ok(g)=>g, Err(e)=>{eprintln!("[couch] controllers unavailable: {e}");return;} };
    // Player slots go to controllers in the order they first press a button, so an idle virtual pad (Steam Input,
    // DS4Windows and the like) never takes a player's place, and its mirror of a real pad never claims one (#15).
    let mut ids = Vec::new();
    let mut previous = Vec::new();
    while host.is_open() && !host.finished() {
        while g.next_event().is_some() {}
        let now: Vec<(gilrs::GamepadId, SharedPad)> = g.gamepads().map(|(id, p)| (id, SharedPad { name: p.name().to_owned(),
            buttons: PAD.iter().map(|&name| held_at(name, |b| p.is_pressed(b), |a| p.value(a), 0.5)).collect(),
            x: p.value(Axis::LeftStickX), y: p.value(Axis::LeftStickY) })).collect();
        let held: Vec<_> = now.iter().map(|(id, p)| (*id, p.buttons.clone())).collect();
        claim(&mut ids, &held);
        let mut states: Vec<Option<SharedPad>> = (0..ids.len()).map(|_| None).collect();
        for (id, p) in now {
            if let Some(i) = ids.iter().position(|&x| x == id) { states[i] = Some(p); }
        }
        let names:Vec<_>=states.iter().map(|p|p.as_ref().map(|p|p.name.clone())).collect();
        if names!=previous {
            for (i,p) in names.iter().enumerate() { eprintln!("[couch] controller slot {i}: {p:?}"); }
            for (_,p) in g.gamepads() { eprintln!("[couch] {}", describe(&p)); }
            previous=names;
        }
        *SHARED.lock().unwrap()=states;
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    SHARED.lock().unwrap().clear();
}

/// Gives the next player slot to each controller that presses a button, in order. A controller pressing exactly
/// what an already-claimed one holds is its mirror (a virtual copy of the same pad) and claims nothing.
fn claim<K: Copy + PartialEq>(order: &mut Vec<K>, held: &[(K, Vec<bool>)]) {
    for (id, buttons) in held {
        if order.contains(id) || !buttons.iter().any(|&b| b) {
            continue;
        }
        let mirror = held.iter().any(|(other, b)| order.contains(other) && b == buttons);
        if !mirror {
            order.push(*id);
        }
    }
}

#[cfg(test)]
mod claim_tests {
    use super::claim;

    #[test]
    fn controllers_join_in_the_order_they_press_and_mirrors_never_do() {
        let (a, none) = (vec![true, false], vec![false, false]);
        let mut order = Vec::new();
        // An idle virtual pad first in the system's list, the real pad pressing A.
        claim(&mut order, &[(0, none.clone()), (1, a.clone())]);
        assert_eq!(order, [1]);
        // The virtual copy of pad 1 mirrors its press: no slot.
        claim(&mut order, &[(0, a.clone()), (1, a.clone())]);
        assert_eq!(order, [1]);
        // A second real pad pressing something else joins as player 2.
        claim(&mut order, &[(0, none.clone()), (1, none.clone()), (2, vec![false, true])]);
        assert_eq!(order, [1, 2]);
    }
}


// MKDS_COUCH_V081_JOYDEV
// Use the numbered virtual Xbox pads exposed by Steam Input, not both a
// physical controller and its virtual duplicate. No udev enumeration needed.
#[cfg(target_os = "linux")]
mod steam_joydev {
    use super::{SharedPad, SHARED, PAD};
    use std::{fs::{self, File, OpenOptions}, io::{self, Read},
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt}, path::PathBuf,
        time::{Duration, Instant}};
    use std::ffi::{c_int, c_ulong};

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }
    const O_NONBLOCK: i32 = 0x800; // Linux x86_64 (Steam Deck)
    const JSIOCGAXMAP: c_ulong = 0x80406a32;
    const JSIOCGBTNMAP: c_ulong = 0x84006a34;
    const MAX_PADS: usize = 4;

    struct Joy {
        path: PathBuf,
        name: String,
        file: File,
        axmap: [u8; 64],
        btnmap: [u16; 512],
        axes: [i16; 64],
        keys: [bool; 768],
    }
    impl Joy {
        fn open(path: PathBuf, name: String) -> io::Result<Self> {
            let file = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&path)?;
            let mut axmap = [0u8; 64];
            let mut btnmap = [0u16; 512];
            // SAFETY: Linux joydev writes at most the encoded size of each buffer.
            if unsafe { ioctl(file.as_raw_fd(), JSIOCGAXMAP, axmap.as_mut_ptr()) } < 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { ioctl(file.as_raw_fd(), JSIOCGBTNMAP, btnmap.as_mut_ptr()) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {path, name, file, axmap, btnmap, axes:[0;64], keys:[false;768]})
        }
        fn poll(&mut self) -> io::Result<()> {
            let mut b = [0u8; 8];
            for _ in 0..256 {
                match self.file.read(&mut b) {
                    Ok(8) => {
                        let v = i16::from_ne_bytes([b[4], b[5]]);
                        let i = b[7] as usize;
                        match b[6] & 0x7f { // include initial-state events
                            1 => if let Some(&code) = self.btnmap.get(i) {
                                if let Some(k) = self.keys.get_mut(code as usize) { *k = v != 0; }
                            },
                            2 => if let Some(&code) = self.axmap.get(i) {
                                if let Some(a) = self.axes.get_mut(code as usize) { *a = v; }
                            },
                            _ => {},
                        }
                    },
                    Ok(_) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "joydev event")),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
        fn state(&self) -> SharedPad {
            let k = |i: usize| self.keys[i];
            let a = |i: usize| self.axes[i];
            let buttons = PAD.iter().map(|&name| match name {
                "South" => k(0x130), "East" => k(0x131),
                // Xbox/xpad reports BTN_X (0x133) and BTN_Y (0x134).
                "West" => k(0x133), "North" => k(0x134),
                "LB" => k(0x136), "RB" => k(0x137),
                "LT" => k(0x138) || a(2) > 16384,
                "RT" => k(0x139) || a(5) > 16384,
                "Select" => k(0x13a), "Start" => k(0x13b),
                "Guide" => k(0x13c), "LeftStick" => k(0x13d), "RightStick" => k(0x13e),
                "DPadUp" => k(0x220) || a(0x11) < -16384 || k(0x2c2),
                "DPadDown" => k(0x221) || a(0x11) > 16384 || k(0x2c3),
                "DPadLeft" => k(0x222) || a(0x10) < -16384 || k(0x2c0),
                "DPadRight" => k(0x223) || a(0x10) > 16384 || k(0x2c1),
                _ => false,
            }).collect();
            SharedPad { name:self.name.clone(), buttons,
                x:(a(0) as f32 / 32767.0).clamp(-1.0,1.0),
                y:(-(a(1) as f32) / 32767.0).clamp(-1.0,1.0) }
        }
    }
    fn devices() -> Vec<Option<(PathBuf,String)>> {
        let mut found = vec![None; MAX_PADS];
        let Ok(entries) = fs::read_dir("/sys/class/input") else { return found; };
        for entry in entries.flatten() {
            let filename = entry.file_name();
            let Some(node) = filename.to_str() else { continue; };
            if !node.strip_prefix("js").is_some_and(|s| !s.is_empty() && s.bytes().all(|b|b.is_ascii_digit())) { continue; }
            let Ok(name) = fs::read_to_string(entry.path().join("device/name")) else {continue;};
            let name = name.trim();
            let Some(slot) = name.strip_prefix("Microsoft X-Box 360 pad ").and_then(|s|s.parse::<usize>().ok()) else { continue; };
            if slot < MAX_PADS { found[slot]=Some((PathBuf::from("/dev/input").join(node),name.to_owned())); }
        }
        found
    }
    pub(super) fn run_if_available(host: &crate::window::HostLink) -> bool {
        if std::env::var_os("MKDS_COUCH_DISABLE_JOYDEV").is_some() { return false; }
        let first = devices();
        if first.iter().all(Option::is_none) { return false; }
        let mut pads: Vec<Option<Joy>> = (0..MAX_PADS).map(|_|None).collect();
        let mut errors = vec![String::new();MAX_PADS];
        let mut last_scan: Option<Instant> = None;
        let mut initial = true;
        let mut previous: Vec<Option<String>> = Vec::new();
        eprintln!("[couch] Steam joydev reader active");
        while host.is_open() && !host.finished() {
            if last_scan.is_none_or(|t|t.elapsed() >= Duration::from_millis(250)) {
                let found = devices();
                for (i, device) in found.into_iter().enumerate() {
                    if let Some((path,name)) = device {
                        if pads[i].as_ref().is_some_and(|p|p.path==path && p.name==name) { continue; }
                        match Joy::open(path.clone(),name) {
                            Ok(p) => { eprintln!("[couch] joydev J{}: {} opened",i+1,path.display()); pads[i]=Some(p); errors[i].clear(); },
                            Err(e) => { pads[i]=None; let msg=format!("{}: {e}",path.display());
                                if errors[i]!=msg { eprintln!("[couch] joydev J{} failed: {}",i+1,msg); errors[i]=msg; }
                            }
                        }
                    } else { pads[i]=None; errors[i].clear(); }
                }
                last_scan=Some(Instant::now());
            }
            for (i, p) in pads.iter_mut().enumerate() {
                if let Some(j) = p.as_mut() {
                    if let Err(e) = j.poll() { eprintln!("[couch] joydev J{} disconnected: {e}",i+1); *p=None; }
                }
            }
            let states:Vec<_> = pads.iter().map(|p|p.as_ref().map(Joy::state)).collect();
            let names:Vec<_> = states.iter().map(|p|p.as_ref().map(|s|s.name.clone())).collect();
            if names!=previous {
                for (i,n) in names.iter().enumerate() { eprintln!("[couch] controller slot {i}: {n:?}"); }
                previous=names;
            }
            // If not even the first controller is readable, retain the original
            // Gilrs reader rather than leaving the entire game uncontrollable.
            if initial && states[0].is_none() {
                eprintln!("[couch] no readable virtual joystick; falling back to Gilrs");
                return false;
            }
            initial = false;
            *SHARED.lock().unwrap()=states;
            std::thread::sleep(Duration::from_millis(4));
        }
        SHARED.lock().unwrap().clear();
        true
    }
}
