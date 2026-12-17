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
            while let Some(e) = g.next_event() {
                if LOGGING.load(std::sync::atomic::Ordering::Relaxed) {
                    log_event(g, &e);
                }
            }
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
        #[cfg(windows)]
        if read_xinput(g) && xinput::pads().iter().any(|(_, p)| buttons.iter().any(|&b| p.held(b, deadzone))) {
            return true;
        }
        let mut playing = g.gamepads().filter(|(_, pad)| plays(pad, g));
        playing.any(|(_, pad)| buttons.iter().any(|&b| held_at(PAD[b], |x| pad.is_pressed(x), |a| pad.value(a), deadzone)))
    }
    /// Split screen: the keyboard is one of the shared devices (see [`shared_poll`]), not every player's.
    pub fn shared(&self) -> bool { self.shared }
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

/// Whether a connected pad's buttons count. Left out, while another pad can play: a pad whose buttons are unknown
/// (it reads as random presses), and a Steam Controller's own device when Steam Input also shows it as a virtual
/// Xbox pad (#16).
fn plays(pad: &gilrs::Gamepad<'_>, g: &Gilrs) -> bool {
    if steam_virtual(pad) { return false; }
    let known = |p: &gilrs::Gamepad<'_>| p.mapping_source() != gilrs::MappingSource::None;
    let others = g.gamepads().filter(|(id, _)| *id != pad.id()).map(|(_, p)| (known(&p), steam_raw(p.vendor_id(), p.product_id())));
    let (mut other_known, mut other_any) = (false, false);
    for (k, raw) in others { other_any |= !raw; other_known |= k && !raw; }
    keep(known(pad), steam_raw(pad.vendor_id(), pad.product_id()), other_known, other_any)
}

static LOGGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--log-controllers`: every press, release and stick movement past a quarter goes to the log, with the device it
/// came from, to find out where unwanted presses come from.
pub fn set_logging(on: bool) {
    LOGGING.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn log_event(g: &Gilrs, e: &gilrs::Event) {
    let pad = g.gamepad(e.id);
    let who = format!("{} [{:04x}:{:04x}] {}", pad.name(), pad.vendor_id().unwrap_or(0), pad.product_id().unwrap_or(0),
        if plays(&pad, g) { "plays" } else { "ignored" });
    let what = match e.event {
        gilrs::EventType::ButtonPressed(b, c) => format!("pressed {b:?} ({c})"),
        gilrs::EventType::ButtonReleased(b, c) => format!("released {b:?} ({c})"),
        gilrs::EventType::AxisChanged(a, v, c) if v.abs() >= 0.25 => format!("axis {a:?} ({c}) {v:.2}"),
        gilrs::EventType::Connected => "connected".into(),
        gilrs::EventType::Disconnected => "disconnected".into(),
        _ => return,
    };
    eprintln!("[controller] {who}: {what}");
}

/// Steam Input's virtual Xbox pad. On Windows it is read through [`xinput`], which Steam implements exactly:
/// Windows.Gaming.Input reads the new Steam Controller's (2026) virtual pad as random presses (#16).
fn steam_virtual(pad: &gilrs::Gamepad<'_>) -> bool {
    cfg!(windows) && pad.vendor_id() == Some(0x28de) && pad.product_id() == Some(0x11ff)
}

/// Whether XInput is read as well: when no pad plays through gilrs, or Steam's virtual pad is connected.
#[cfg(windows)]
fn read_xinput(g: &Gilrs) -> bool {
    g.gamepads().all(|(_, p)| !plays(&p, g)) || g.gamepads().any(|(_, p)| steam_virtual(&p))
}

/// Valve's own controller hardware: the Steam Controller (2015: USB, dongle, Bluetooth), the 2026 Steam Controller
/// (USB, Bluetooth, its dongles) and the Steam Deck. Not Steam Input's virtual pad (0x11ff), which plays.
fn steam_raw(vendor: Option<u16>, product: Option<u16>) -> bool {
    vendor == Some(0x28de) && product.is_some_and(|p| p != 0x11ff)
}

/// Whether a pad plays. Valve hardware speaks its own protocol, which only Steam (or Linux's hid-steam driver)
/// reads; on Windows its raw device reads as random presses, so it never plays there: Steam Input's virtual pad,
/// or [`xinput`] when the game only sees that, carries it (#16). Elsewhere it plays when nothing else can.
fn keep(known: bool, steam_raw: bool, other_known: bool, other_any: bool) -> bool {
    if steam_raw && cfg!(windows) { return false; }
    !(steam_raw && other_any) && (known || !other_known)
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
#[derive(Clone)]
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
    // Player slots: the ones fixed in F10 > Controller (`PlayerOrder`) first; the rest go to devices in the order
    // they first press a button, so an idle virtual pad (Steam Input, DS4Windows and the like) never takes a
    // player's place, and its mirror of a real pad never claims one (#15). The keyboard is a device like the pads.
    let mut joiner: Joiner<String> = Joiner::new();
    let mut previous = Vec::new();
    while host.is_open() && !host.finished() {
        while g.next_event().is_some() {}
        let (order, pairs, controls) = match host.preferences.lock().unwrap().as_ref() {
            Some((s, c)) => (s.player_order.clone(), s.joycon_pairs, c.clone()),
            None => (vec!["auto".into(); 4], true, mkds_builder::controls::Controls::default()),
        };
        let mut pads: Vec<(gilrs::GamepadId, String, SharedPad)> = g.gamepads().filter(|(_, p)| plays(p, &g)).map(|(id, p)| (id, sdl_guid(&p), SharedPad { name: shown_name(&p),
            buttons: PAD.iter().map(|&name| held_at(name, |b| p.is_pressed(b), |a| p.value(a), 0.5)).collect(),
            x: p.value(Axis::LeftStickX), y: p.value(Axis::LeftStickY) })).collect();
        pads.sort_by_key(|(id, _, _)| usize::from(*id));
        #[allow(unused_mut)]
        let mut pads: Vec<(String, SharedPad)> = pads.into_iter().map(|(_, guid, p)| (guid, p)).collect();
        #[cfg(windows)]
        if read_xinput(&g) { pads.extend(xinput::pads().into_iter().map(|(slot, p)| (format!("xinput{slot}"), p))); }
        let mut devices = devices_from(pads, pairs, keyboard(host, &controls));
        *DEVICES.lock().unwrap() = devices.iter().map(|d| DeviceInfo { key: d.key.clone(), name: d.pad.name.clone(), pressing: d.pad.buttons.iter().any(|&b| b) }).collect();
        // The keyboard plays with player 1, as without split screen, unless F10 > Controller gives it a player.
        if !keyboard_placed(&order) { devices.retain(|d| d.key != "keyboard"); }
        let held: Vec<_> = devices.iter().map(|d| (d.key.clone(), d.pad.buttons.clone())).collect();
        let fixed: Vec<String> = order.iter().filter(|o| *o != "auto").cloned().collect();
        joiner.poll(&held, &fixed);
        let slots = assign(&order, &joiner.order, &devices.iter().map(|d| d.key.clone()).collect::<Vec<_>>());
        let mut states: Vec<Option<SharedPad>> = Vec::new();
        let mut devices: Vec<Option<Device>> = devices.into_iter().map(Some).collect();
        for key in &slots {
            states.push(key.as_ref().and_then(|k| devices.iter_mut().find(|d| d.as_ref().is_some_and(|d| &d.key == k))).and_then(|d| d.take()).map(|d| d.pad));
        }
        let names:Vec<_>=states.iter().map(|p|p.as_ref().map(|p|p.name.clone())).collect();
        if names!=previous {
            for (i,p) in names.iter().enumerate() { eprintln!("[couch] player {}: {}", i + 1, p.as_deref().unwrap_or("(nobody yet)")); }
            for (_,p) in g.gamepads() { eprintln!("[couch] {}", describe(&p)); }
            previous=names;
        }
        *SHARED.lock().unwrap()=states;
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    SHARED.lock().unwrap().clear();
    DEVICES.lock().unwrap().clear();
}

/// A pad's name, with the Joy-Con side taken from its USB ids: on Windows both halves may report "Joy-Con (R)".
fn shown_name(p: &gilrs::Gamepad<'_>) -> String {
    match (p.vendor_id(), p.product_id()) {
        (Some(0x057e), Some(0x2006)) => "Joy-Con (L)".into(),
        (Some(0x057e), Some(0x2007)) => "Joy-Con (R)".into(),
        _ => p.name().to_owned(),
    }
}

/// A device that can play in split screen: a controller, a Joy-Con pair or the keyboard.
struct Device { key: String, pad: SharedPad }

/// What F10 > Controller lists: each device's key (as `PlayerOrder` names it), its name and whether it presses
/// something right now (so a player can tell which entry is theirs).
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo { pub key: String, pub name: String, pub pressing: bool }
static DEVICES: std::sync::Mutex<Vec<DeviceInfo>> = std::sync::Mutex::new(Vec::new());

/// Whether `PlayerOrder` gives the keyboard a player of its own.
pub fn keyboard_placed(order: &[String]) -> bool { order.iter().any(|o| o == "keyboard") }

/// The devices split screen sees now (empty outside split screen).
pub fn devices() -> Vec<DeviceInfo> { DEVICES.lock().unwrap().clone() }

/// The keyboard as a device: the DS actions its keys hold, as the controller buttons bound to the same actions.
fn keyboard(host: &crate::window::HostLink, controls: &mkds_builder::controls::Controls) -> SharedPad {
    let mut buttons = vec![false; PAD.len()];
    for (keys, pad) in controls.keys.iter().zip(&controls.pad).take(12) {
        if host.any_down(keys) {
            for &b in pad { buttons[b] = true; }
        }
    }
    let axis = |neg: &str, pos: &str| {
        let at = |n: &str| PAD.iter().position(|&p| p == n).is_some_and(|i| buttons[i]);
        (at(pos) as i32 - at(neg) as i32) as f32
    };
    let (x, y) = (axis("StickLeft", "StickRight"), axis("StickDown", "StickUp"));
    SharedPad { name: "Keyboard".into(), buttons, x, y }
}

fn joycon_side(name: &str) -> Option<bool> {
    let n = name.to_ascii_lowercase();
    if !n.contains("joy-con") && !n.contains("joycon") { return None; }
    if n.contains("(l)") || n.contains(" l)") || n.ends_with(" l") || n.contains("left") { Some(true) }
    else if n.contains("(r)") || n.contains(" r)") || n.ends_with(" r") || n.contains("right") { Some(false) }
    else { None }
}

fn pad_at(name: &str) -> usize { PAD.iter().position(|&p| p == name).unwrap() }

/// A lone Joy-Con held sideways (rail up): its buttons and stick turned a quarter so they point the way the player
/// holds it. The (L) turns clockwise, the (R) the other way.
fn sideways(left: bool, p: SharedPad) -> SharedPad {
    let from = |n: &str| p.buttons[pad_at(n)];
    let mut buttons = p.buttons.clone();
    let faces = if left {
        [("South", "DPadRight"), ("East", "DPadUp"), ("West", "DPadDown"), ("North", "DPadLeft")]
    } else {
        [("South", "West"), ("East", "South"), ("West", "North"), ("North", "East")]
    };
    let turned: Vec<(usize, bool)> = faces.iter().map(|(to, src)| (pad_at(to), from(src))).collect();
    for (i, v) in turned { buttons[i] = v; }
    if left { for n in ["DPadUp", "DPadDown", "DPadLeft", "DPadRight"] { buttons[pad_at(n)] = false; } }
    let (x, y) = if left { (p.y, -p.x) } else { (-p.y, p.x) };
    SharedPad { name: format!("{} (sideways)", p.name), buttons, x, y }
}

/// Keys for the connected controllers (`<GUID>/<n>`, the nth of that model), Joy-Cons paired or turned sideways,
/// and the keyboard last.
fn devices_from(pads: Vec<(String, SharedPad)>, pairs: bool, keyboard: SharedPad) -> Vec<Device> {
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let (mut lefts, mut rights) = (Vec::new(), Vec::new());
    for (guid, pad) in pads {
        let n = seen.iter().filter(|g| **g == guid).count();
        seen.push(guid.clone());
        let key = format!("{guid}/{n}");
        match joycon_side(&pad.name) {
            Some(true) => lefts.push((key, pad)),
            Some(false) => rights.push((key, pad)),
            None => out.push(Device { key, pad }),
        }
    }
    let paired = if pairs { lefts.len().min(rights.len()) } else { 0 };
    let mut rights = rights.into_iter();
    for (i, (key, l)) in lefts.into_iter().enumerate() {
        if i < paired {
            let (_, r) = rights.next().unwrap();
            let buttons = l.buttons.iter().zip(&r.buttons).map(|(a, b)| *a || *b).collect();
            out.push(Device { key: format!("joycon-pair/{i}"), pad: SharedPad { name: format!("Joy-Con pair {}", i + 1), buttons, x: l.x, y: l.y } });
        } else {
            out.push(Device { key, pad: sideways(true, l) });
        }
    }
    for (key, r) in rights { out.push(Device { key, pad: sideways(false, r) }); }
    out.push(Device { key: "keyboard".into(), pad: keyboard });
    out
}

/// Players 1-4 (and more if more devices joined): the device fixed for each in `order`, if connected, else the next
/// device that pressed a button (`claimed`, in order) and is not fixed elsewhere.
fn assign(order: &[String], claimed: &[String], connected: &[String]) -> Vec<Option<String>> {
    let fixed = |k: &String| order.iter().any(|o| o == k);
    let mut joined = claimed.iter().filter(|k| !fixed(k) && connected.contains(k));
    let mut slots: Vec<Option<String>> = order.iter().take(4).map(|o| {
        if o != "auto" && connected.contains(o) { Some(o.clone()) }
        else if o != "auto" { None }
        else { joined.next().cloned() }
    }).collect();
    slots.extend(joined.map(|k| Some(k.clone())));
    slots
}

/// How many polls (4 ms apart) a press may lead or trail its twin's and still be the same press: 100 ms.
const TWIN_WINDOW: u64 = 25;

/// Gives the next player slot to each device that presses a button, in order, and keeps mirrors out (#15).
///
/// A mirror is a second device for one physical pad: DS4Windows' virtual Xbox pad next to the PS4 pad it copies when
/// HidHide is off, Steam Input's pad next to the real one, and so on. Its presses start within [`TWIN_WINDOW`] of
/// its twin's, which a second player's presses almost never do. So a device that starts pressing waits out that
/// window before it joins: if another player's device (or an earlier newcomer) started a press holding the same
/// button inside the window, it is that device's mirror and joins never. A mirror that later starts a press while its
/// twin holds nothing, and its twin starts none around it, was a second player after all and is let go.
struct Joiner<K> {
    /// Devices in the order they joined.
    order: Vec<K>,
    /// `(mirror, twin, the poll it started a press of its own)`.
    mirrors: Vec<(K, K, Option<u64>)>,
    /// Newcomers waiting out the window: the device and the poll its press started.
    pending: Vec<(K, u64)>,
    /// Each device's last held buttons and the poll its last new button went down.
    last: Vec<(K, Vec<bool>, Option<u64>)>,
    tick: u64,
}

impl<K: Clone + PartialEq> Joiner<K> {
    fn new() -> Self { Joiner { order: Vec::new(), mirrors: Vec::new(), pending: Vec::new(), last: Vec::new(), tick: 0 } }

    /// One poll: `held` is every connected device's buttons, `fixed` the devices F10 > Controller gives a player.
    fn poll(&mut self, held: &[(K, Vec<bool>)], fixed: &[K]) {
        self.tick += 1;
        let t = self.tick;
        // Who started holding a new button this poll.
        for (k, b) in held {
            match self.last.iter_mut().find(|(lk, _, _)| lk == k) {
                Some((_, prev, rise)) => {
                    if b.iter().zip(prev.iter()).any(|(&now, &was)| now && !was) { *rise = Some(t); }
                    *prev = b.clone();
                }
                None => self.last.push((k.clone(), b.clone(), b.iter().any(|&x| x).then_some(t))),
            }
        }
        self.last.retain(|(k, _, _)| held.iter().any(|(h, _)| h == k));
        let rise = |k: &K| self.last.iter().find(|(lk, _, _)| lk == k).and_then(|(_, _, r)| *r);
        let near = |a: Option<u64>, b: u64| a.is_some_and(|a| a.abs_diff(b) <= TWIN_WINDOW);
        let holds = |k: &K| held.iter().find(|(h, _)| h == k).map(|(_, b)| b.clone()).unwrap_or_default();
        let shares = |a: &[bool], b: &[bool]| a.iter().zip(b).any(|(&x, &y)| x && y);
        // A mirror that starts a press while its twin holds nothing is a suspect; if its twin starts no press
        // within the window either, it is a player of its own.
        for (m, twin, suspect) in self.mirrors.iter_mut() {
            if rise(m) == Some(t) && !holds(twin).iter().any(|&x| x) { *suspect = Some(t); }
            if let Some(r) = *suspect {
                if near(rise(twin), r) { *suspect = None; }
            }
        }
        self.mirrors.retain(|(_, _, suspect)| !suspect.is_some_and(|r| t >= r + TWIN_WINDOW));
        // Newcomers: devices pressing that have not joined, are no mirror and are not waiting yet.
        for (k, b) in held {
            let known = self.order.contains(k) || fixed.contains(k) || self.mirrors.iter().any(|(m, _, _)| m == k) || self.pending.iter().any(|(p, _)| p == k);
            if !known && b.iter().any(|&x| x) { self.pending.push((k.clone(), rise(k).unwrap_or(t))); }
        }
        // A newcomer twins with a player's device, or with a newcomer ahead of it, that started holding a shared
        // button inside its window.
        let mut i = 0;
        while i < self.pending.len() {
            let (k, r) = self.pending[i].clone();
            let mine = holds(&k);
            let players = self.order.iter().chain(fixed.iter()).filter(|o| **o != k);
            let ahead = self.pending[..i].iter().map(|(p, _)| p);
            let twin = players.chain(ahead).find(|o| near(rise(o), r) && (shares(&mine, &holds(o)) || mine == holds(o))).cloned();
            if let Some(twin) = twin {
                self.pending.remove(i);
                self.mirrors.push((k, twin, None));
            } else if t >= r + TWIN_WINDOW {
                self.pending.remove(i);
                self.order.push(k);
            } else {
                i += 1;
            }
        }
        // Gone devices: a mirror whose twin left becomes a device like any other.
        self.mirrors.retain(|(m, tw, _)| held.iter().any(|(h, _)| h == m) && held.iter().any(|(h, _)| h == tw));
        self.pending.retain(|(p, _)| held.iter().any(|(h, _)| h == p));
    }
}

#[cfg(test)]
mod plays_tests {
    use super::{keep, steam_raw};

    #[test]
    fn steam_controller_and_unknown_pads() {
        assert!(steam_raw(Some(0x28de), Some(0x1142)) && !steam_raw(Some(0x28de), Some(0x11ff)) && !steam_raw(Some(0x045e), Some(0x028e)));
        // The 2026 Steam Controller, wired and through its dongle.
        assert!(steam_raw(Some(0x28de), Some(0x1302)) && steam_raw(Some(0x28de), Some(0x1304)));
        // Steam's virtual Xbox pad is there: the raw Steam Controller is left out.
        assert!(!keep(false, true, true, true));
        // Alone, it plays on Linux (hid-steam gives it a real layout), never on Windows (random presses).
        assert_eq!(keep(false, true, false, false), !cfg!(windows));
        // A pad with unknown buttons next to a known one is left out; alone it plays.
        assert!(!keep(false, false, true, true));
        assert!(keep(false, false, false, false));
        assert!(keep(true, false, true, true));
    }
}

#[cfg(test)]
mod order_tests {
    use super::*;

    fn pad(name: &str, held: &[&str], x: f32, y: f32) -> SharedPad {
        SharedPad { name: name.into(), buttons: PAD.iter().map(|p| held.contains(p)).collect(), x, y }
    }

    #[test]
    fn fixed_players_first_then_whoever_pressed() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let connected = s(&["a/0", "b/0", "keyboard"]);
        // All automatic: in press order.
        assert_eq!(assign(&s(&["auto"; 4]), &s(&["b/0", "keyboard"]), &connected), [Some("b/0".into()), Some("keyboard".into()), None, None]);
        // The keyboard fixed as player 2: the first presser is player 1, the keyboard stays 2 even if it pressed first.
        assert_eq!(assign(&s(&["auto", "keyboard", "auto", "auto"]), &s(&["keyboard", "a/0"]), &connected), [Some("a/0".into()), Some("keyboard".into()), None, None]);
        // A fixed controller that is not connected leaves its player empty.
        assert_eq!(assign(&s(&["c/0", "auto", "auto", "auto"]), &s(&["a/0"]), &connected), [None, Some("a/0".into()), None, None]);
    }

    #[test]
    fn joycons_pair_up_or_turn_sideways() {
        let kb = pad("Keyboard", &[], 0.0, 0.0);
        let pads = vec![
            ("g1".to_string(), pad("Nintendo Switch Joy-Con (L)", &["DPadRight"], 0.0, 1.0)),
            ("g2".to_string(), pad("Nintendo Switch Joy-Con (R)", &["South"], 0.0, 0.0)),
        ];
        let paired = devices_from(pads.clone(), true, kb.clone());
        assert_eq!(paired.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), ["joycon-pair/0", "keyboard"]);
        let p = &paired[0].pad;
        assert!(p.buttons[pad_at("DPadRight")] && p.buttons[pad_at("South")], "both halves' buttons");
        assert_eq!((p.x, p.y), (0.0, 1.0), "the (L) stick");
        let alone = devices_from(pads, false, kb);
        assert_eq!(alone.len(), 3);
        // The (L) turned clockwise: its right arrow is the bottom face button, its stick pushed up points right.
        let l = &alone[0].pad;
        assert!(l.buttons[pad_at("South")] && !l.buttons[pad_at("DPadRight")]);
        assert_eq!((l.x, l.y), (1.0, -0.0));
        // The (R) turned the other way: its B (South) is the right face button.
        assert!(alone[1].pad.buttons[pad_at("East")]);
    }

    #[test]
    fn two_of_the_same_model_get_their_own_keys() {
        let kb = pad("Keyboard", &[], 0.0, 0.0);
        let d = devices_from(vec![("x".into(), pad("Pad", &[], 0.0, 0.0)), ("x".into(), pad("Pad", &[], 0.0, 0.0))], true, kb);
        assert_eq!(d.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), ["x/0", "x/1", "keyboard"]);
    }
}

#[cfg(test)]
mod claim_tests {
    use super::{Joiner, TWIN_WINDOW};

    fn run(j: &mut Joiner<u32>, polls: u64, held: &[(u32, Vec<bool>)]) {
        for _ in 0..polls { j.poll(held, &[]); }
    }

    #[test]
    fn controllers_join_in_the_order_they_press_and_mirrors_never_do() {
        let (a, b, none) = (vec![true, false], vec![false, true], vec![false, false]);
        let mut j = Joiner::new();
        // An idle virtual pad first in the system's list, the real pad pressing A: it joins once the window is over.
        run(&mut j, TWIN_WINDOW + 1, &[(0, none.clone()), (1, a.clone())]);
        assert_eq!(j.order, [1]);
        run(&mut j, 5, &[(0, none.clone()), (1, none.clone())]);
        // The virtual copy of pad 1 mirrors its next press a few milliseconds late: no slot, now or later.
        j.poll(&[(0, none.clone()), (1, a.clone())], &[]);
        run(&mut j, 2, &[(0, a.clone()), (1, a.clone())]);
        run(&mut j, 3 * TWIN_WINDOW, &[(0, a.clone()), (1, a.clone())]);
        // Even when the copy reads a slightly different stick, it stays out.
        run(&mut j, 3 * TWIN_WINDOW, &[(0, vec![true, true]), (1, a.clone())]);
        assert_eq!(j.order, [1]);
        // A second real pad pressing on its own joins as player 2.
        run(&mut j, 5, &[(0, none.clone()), (1, none.clone()), (2, none.clone())]);
        run(&mut j, TWIN_WINDOW + 1, &[(0, none.clone()), (1, none.clone()), (2, b.clone())]);
        assert_eq!(j.order, [1, 2]);
    }

    #[test]
    fn a_pad_and_its_copy_pressing_first_together_give_one_player() {
        let (a, none) = (vec![true, false], vec![false, false]);
        let mut j = Joiner::new();
        // The virtual copy is listed first and its press lands in the same poll: whichever is first joins.
        run(&mut j, 2 * TWIN_WINDOW, &[(5, a.clone()), (6, a.clone())]);
        assert_eq!(j.order, [5]);
        // The copy leading by a few polls changes nothing.
        let mut j = Joiner::new();
        run(&mut j, 3, &[(5, none.clone()), (6, a.clone())]);
        run(&mut j, 2 * TWIN_WINDOW, &[(5, a.clone()), (6, a.clone())]);
        assert_eq!(j.order.len(), 1);
    }

    #[test]
    fn two_players_pressing_together_still_both_join() {
        let (a, none) = (vec![true, false], vec![false, false]);
        let mut j = Joiner::new();
        // Both press A at the same moment: the second is taken for a copy at first...
        run(&mut j, 2 * TWIN_WINDOW, &[(1, a.clone()), (2, a.clone())]);
        assert_eq!(j.order, [1]);
        // ...until it presses on its own, and joins one window later.
        run(&mut j, 5, &[(1, none.clone()), (2, none.clone())]);
        run(&mut j, 2 * TWIN_WINDOW + 2, &[(1, none.clone()), (2, a.clone())]);
        assert_eq!(j.order, [1, 2]);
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

/// XInput, read directly, for when Windows.Gaming.Input shows the game no pad that can play while XInput has one.
/// That is the case with Steam Input on some setups: Steam hooks XInput reliably, so its virtual pad for a Steam
/// Controller shows there even when Windows.Gaming.Input only shows the raw controller (#16). Only used while no
/// other pad plays, so a pad never counts twice.
#[cfg(windows)]
mod xinput {
    use super::{held_at, SharedPad, PAD};
    use gilrs::{Axis, Button};
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Gamepad { buttons: u16, left_trigger: u8, right_trigger: u8, lx: i16, ly: i16, rx: i16, ry: i16 }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct State { packet: u32, pad: Gamepad }
    type GetState = unsafe extern "system" fn(u32, *mut State) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    struct Reader { get: Option<GetState>, connected: [bool; 4], probed: Option<Instant> }
    static READER: Mutex<Option<Reader>> = Mutex::new(None);

    fn load() -> Option<GetState> {
        for dll in [&b"xinput1_4.dll\0"[..], b"xinput1_3.dll\0", b"xinput9_1_0.dll\0"] {
            // SAFETY: plain Win32 calls with NUL-terminated names; XInputGetState has this signature in every
            // XInput DLL.
            unsafe {
                let m = LoadLibraryA(dll.as_ptr());
                if m.is_null() { continue; }
                let f = GetProcAddress(m, b"XInputGetState\0".as_ptr());
                if !f.is_null() { return Some(std::mem::transmute::<*mut c_void, GetState>(f)); }
            }
        }
        None
    }

    /// Whether an XInput pad button (by its gilrs name) is held.
    fn pressed(p: &Gamepad, b: Button) -> bool {
        let bit = match b {
            Button::DPadUp => 0x0001, Button::DPadDown => 0x0002, Button::DPadLeft => 0x0004, Button::DPadRight => 0x0008,
            Button::Start => 0x0010, Button::Select => 0x0020, Button::LeftThumb => 0x0040, Button::RightThumb => 0x0080,
            Button::LeftTrigger => 0x0100, Button::RightTrigger => 0x0200,
            Button::South => 0x1000, Button::East => 0x2000, Button::West => 0x4000, Button::North => 0x8000,
            Button::LeftTrigger2 => return p.left_trigger > 30,
            Button::RightTrigger2 => return p.right_trigger > 30,
            _ => return false,
        };
        p.buttons & bit != 0
    }

    fn axis(p: &Gamepad, a: Axis) -> f32 {
        let v = match a { Axis::LeftStickX => p.lx, Axis::LeftStickY => p.ly, Axis::RightStickX => p.rx, Axis::RightStickY => p.ry, _ => 0 };
        (v as f32 / 32767.0).clamp(-1.0, 1.0)
    }

    /// The connected XInput pads, by slot. Empty slots are asked again once a second: asking an empty slot can
    /// take a millisecond.
    pub(super) fn pads() -> Vec<(usize, SharedPad)> {
        let mut guard = READER.lock().unwrap();
        let r = guard.get_or_insert_with(|| Reader { get: load(), connected: [false; 4], probed: None });
        let Some(get) = r.get else { return Vec::new() };
        let probe = r.probed.is_none_or(|t| t.elapsed() > Duration::from_secs(1));
        if probe { r.probed = Some(Instant::now()); }
        let mut out = Vec::new();
        for slot in 0..4 {
            if !r.connected[slot] && !probe { continue; }
            let mut s = State::default();
            // SAFETY: `s` is a valid XINPUT_STATE for the call to fill.
            let was = r.connected[slot];
            r.connected[slot] = unsafe { get(slot as u32, &mut s) } == 0;
            if !r.connected[slot] { continue; }
            if !was { eprintln!("Controller: XInput controller {}", slot + 1); }
            let p = s.pad;
            let buttons = PAD.iter().map(|&n| held_at(n, |b| pressed(&p, b), |a| axis(&p, a), 0.5)).collect();
            out.push((slot, SharedPad { name: format!("XInput controller {}", slot + 1), buttons, x: axis(&p, Axis::LeftStickX), y: axis(&p, Axis::LeftStickY) }));
        }
        out
    }
}
