//! Touch screens: every finger is tracked on its own. A finger that lands on an on-screen DS button presses it for
//! as long as it stays there (sliding to a neighbouring button switches to it); the first other finger is the
//! stylus on the DS touch screen. The buttons show according to the `TouchControls` setting (Android: always).
//!
//! Android also reports game controllers through the window: buttons as key codes ([`android_pad_button`]) and the
//! left stick as pointer movement that never started with a touch ([`TouchInput::touch`] returns it as a stick).
use std::collections::HashMap;
use winit::event::{DeviceId, TouchPhase};

/// DS actions in `controls::ACTIONS` order.
const A: usize = 0;
const B: usize = 1;
const SELECT: usize = 2;
const START: usize = 3;
const RIGHT: usize = 4;
const LEFT: usize = 5;
const UP: usize = 6;
const DOWN: usize = 7;
const R: usize = 8;
const L: usize = 9;
const X: usize = 10;
const Y: usize = 11;
const MENU: usize = mkds_builder::controls::QUIT;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Centre and radius.
    Circle { x: f32, y: f32, r: f32 },
    /// Left, top, width, height (drawn with round ends).
    Pill { x: f32, y: f32, w: f32, h: f32 },
}

impl Shape {
    /// Whether `(px, py)` is on the shape, with `slack` extra around it (fingers are imprecise).
    fn hit(&self, px: f32, py: f32, slack: f32) -> bool {
        match *self {
            Shape::Circle { x, y, r } => (px - x).hypot(py - y) <= r * (1.0 + slack),
            Shape::Pill { x, y, w, h } => {
                let s = h * slack;
                px >= x - s && px <= x + w + s && py >= y - s && py <= y + h + s
            }
        }
    }
}

/// One on-screen control, in window pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub shape: Shape,
    pub label: &'static str,
    /// The DS action it presses (`controls::ACTIONS` index); `None` for the D-pad, which presses up to two.
    pub action: Option<usize>,
}

/// The on-screen controls for a `width` x `height` window. `size` is the TouchSize setting in percent.
/// Landscape: D-pad and L at the left, face buttons and R at the right, beside the DS screens.
/// Portrait: the same clusters under the screens, with L and R above them.
pub fn controls(width: u32, height: u32, size: u32) -> Vec<Control> {
    let (w, h) = (width as f32, height as f32);
    // One unit: a seventh of the short side at 100 %, so both clusters fit beside 4:3 screens on a 16:9 phone.
    let u = w.min(h) / 7.0 * (size.clamp(50, 200) as f32 / 100.0);
    let cy = h - 2.4 * u;
    let (left, right) = (2.0 * u, w - 2.0 * u);
    let portrait = h > w;
    let shoulder_y = if portrait { cy - 2.3 * u } else { 0.3 * u };
    let face = 0.95 * u;
    let r = 0.5 * u;
    let mut out = vec![
        Control { shape: Shape::Circle { x: left, y: cy, r: 1.35 * u }, label: "", action: None },
        Control { shape: Shape::Circle { x: right + face, y: cy, r }, label: "A", action: Some(A) },
        Control { shape: Shape::Circle { x: right, y: cy + face, r }, label: "B", action: Some(B) },
        Control { shape: Shape::Circle { x: right, y: cy - face, r }, label: "X", action: Some(X) },
        Control { shape: Shape::Circle { x: right - face, y: cy, r }, label: "Y", action: Some(Y) },
        Control { shape: Shape::Pill { x: 0.3 * u, y: shoulder_y, w: 2.2 * u, h: 0.7 * u }, label: "L", action: Some(L) },
        Control { shape: Shape::Pill { x: w - 2.5 * u, y: shoulder_y, w: 2.2 * u, h: 0.7 * u }, label: "R", action: Some(R) },
        Control { shape: Shape::Pill { x: left - 0.7 * u, y: h - 0.75 * u, w: 1.4 * u, h: 0.5 * u }, label: "SELECT", action: Some(SELECT) },
        Control { shape: Shape::Pill { x: right - 0.7 * u, y: h - 0.75 * u, w: 1.4 * u, h: 0.5 * u }, label: "START", action: Some(START) },
    ];
    // The pause menu (Resume / Settings / Quit): under R in landscape, beside it in portrait.
    let menu = if portrait {
        Shape::Pill { x: w / 2.0 - 0.6 * u, y: shoulder_y + 0.1 * u, w: 1.2 * u, h: 0.5 * u }
    } else {
        Shape::Pill { x: w - 1.7 * u, y: 1.3 * u, w: 1.4 * u, h: 0.5 * u }
    };
    out.push(Control { shape: menu, label: "MENU", action: Some(MENU) });
    out
}

/// The D-pad directions held by a finger at `(px, py)`: eight ways, with a small dead centre.
fn dpad(shape: &Shape, px: f32, py: f32) -> u16 {
    let Shape::Circle { x, y, r } = *shape else { return 0 };
    let (dx, dy) = (px - x, py - y);
    if dx.hypot(dy) < r * 0.2 {
        return 0;
    }
    // Sectors of 45 degrees centred on the four directions and the diagonals: a direction counts within 67.5
    // degrees of its axis, so diagonals press two.
    let angle = dy.atan2(dx).to_degrees(); // 0 = right, 90 = down
    let within = |centre: f32| {
        let d = (angle - centre + 540.0) % 360.0 - 180.0;
        d.abs() < 67.5
    };
    let mut bits = 0;
    for (centre, action) in [(0.0, RIGHT), (90.0, DOWN), (180.0, LEFT), (-90.0, UP)] {
        if within(centre) {
            bits |= 1 << action;
        }
    }
    bits
}

/// What a finger is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// Landed on the on-screen buttons: presses whichever it is on.
    Buttons,
    /// The stylus on the DS touch screen.
    Stylus,
    /// Neither (a second finger off the buttons): ignored until lifted.
    Ignored,
}

#[derive(Default)]
pub struct TouchInput {
    fingers: HashMap<(DeviceId, u64), (f32, f32, Role)>,
    /// A touch screen has been used in this session (`TouchControls = Auto` shows the buttons from then on).
    pub touched: bool,
    /// Android: the left stick of a game controller (-1..1, y down), from pointer movement without a touch.
    pub stick: Option<(f32, f32)>,
}

/// What a touch event changed.
#[derive(Debug, PartialEq)]
pub enum Changed {
    /// Fingers (redraw, recompute buttons and stylus).
    Fingers,
    /// The controller stick (Android).
    Stick,
}

impl TouchInput {
    /// Feeds one touch event. `controls` are the on-screen controls if they show (empty otherwise).
    pub fn touch(&mut self, device: DeviceId, id: u64, phase: TouchPhase, x: f32, y: f32, controls: &[Control]) -> Changed {
        let key = (device, id);
        match phase {
            TouchPhase::Started => {
                self.touched = true;
                let on_buttons = controls.iter().any(|c| c.shape.hit(x, y, 0.15));
                let stylus_taken = self.fingers.values().any(|f| f.2 == Role::Stylus);
                let role = if on_buttons { Role::Buttons } else if stylus_taken { Role::Ignored } else { Role::Stylus };
                self.fingers.insert(key, (x, y, role));
            }
            TouchPhase::Moved => match self.fingers.get_mut(&key) {
                Some(f) => (f.0, f.1) = (x, y),
                // A pointer that moves without ever touching: on Android, a controller's stick (axis values -1..1).
                None if cfg!(target_os = "android") && x.abs() <= 1.01 && y.abs() <= 1.01 => {
                    self.stick = Some((x, y));
                    return Changed::Stick;
                }
                None => {}
            },
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.fingers.remove(&key);
            }
        }
        Changed::Fingers
    }

    /// Every finger is lifted (the window lost focus, or a menu took over).
    pub fn clear(&mut self) {
        self.fingers.clear();
    }

    /// The DS actions held by fingers on `controls` (bit = `controls::ACTIONS` index).
    pub fn buttons(&self, controls: &[Control]) -> u16 {
        let mut bits = 0;
        for &(x, y, role) in self.fingers.values() {
            if role != Role::Buttons {
                continue;
            }
            // The nearest control under the finger, so neighbouring face buttons never both press.
            let hit = controls.iter().filter(|c| c.shape.hit(x, y, 0.15)).min_by(|a, b| {
                dist(&a.shape, x, y).total_cmp(&dist(&b.shape, x, y))
            });
            bits |= match hit {
                Some(Control { action: Some(a), .. }) => 1 << a,
                Some(c) => dpad(&c.shape, x, y),
                None => 0,
            };
        }
        bits
    }

    /// Where the stylus finger is, in window pixels.
    pub fn stylus(&self) -> Option<(f32, f32)> {
        self.fingers.values().find(|f| f.2 == Role::Stylus).map(|f| (f.0, f.1))
    }

    /// Whether any finger is down (mouse-driven touch waits until they are all lifted).
    pub fn active(&self) -> bool {
        !self.fingers.is_empty()
    }
}

fn dist(shape: &Shape, px: f32, py: f32) -> f32 {
    match *shape {
        Shape::Circle { x, y, .. } => (px - x).hypot(py - y),
        Shape::Pill { x, y, w, h } => (px - (x + w / 2.0)).hypot(py - (y + h / 2.0)),
    }
}

/// An Android game-controller key code -> the `controls::PAD` button it is (positions: `South` is A on Xbox-style
/// pads). D-pad keys arrive as arrow keys, which also count as the D-pad buttons here.
pub fn android_pad_button(code: u32) -> Option<&'static str> {
    Some(match code {
        19 => "DPadUp",
        20 => "DPadDown",
        21 => "DPadLeft",
        22 => "DPadRight",
        96 => "South",
        97 => "East",
        99 => "West",
        100 => "North",
        102 => "LB",
        103 => "RB",
        104 => "LT",
        105 => "RT",
        106 => "LeftStick",
        107 => "RightStick",
        108 => "Start",
        109 => "Select",
        110 => "Guide",
        _ => return None,
    })
}

/// Android's Back key (key code 4): opens the pause menu, like Escape.
pub const ANDROID_BACK: u32 = 4;

/// Escape, or Android's Back key: both open and close the pause menu and the settings.
pub fn is_escape(key: winit::keyboard::PhysicalKey) -> bool {
    use winit::keyboard::{KeyCode, NativeKeyCode, PhysicalKey};
    matches!(key, PhysicalKey::Code(KeyCode::Escape) | PhysicalKey::Unidentified(NativeKeyCode::Android(ANDROID_BACK)))
}

/// The controller button (a [`mkds_builder::controls::PAD`] name) of an Android gamepad key event.
pub fn pad_key(key: winit::keyboard::PhysicalKey) -> Option<&'static str> {
    match key {
        winit::keyboard::PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Android(code)) => android_pad_button(code),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> DeviceId {
        DeviceId::dummy()
    }

    fn centre(c: &Control) -> (f32, f32) {
        match c.shape {
            Shape::Circle { x, y, .. } => (x, y),
            Shape::Pill { x, y, w, h } => (x + w / 2.0, y + h / 2.0),
        }
    }

    #[test]
    fn controls_stay_inside_the_window_and_apart() {
        for (w, h) in [(2400, 1080), (1080, 2400), (1280, 800), (800, 600)] {
            for size in [50, 100, 150] {
                let cs = controls(w, h, size);
                for c in &cs {
                    let (x, y) = centre(c);
                    assert!(x > 0.0 && x < w as f32 && y > 0.0 && y < h as f32, "{} at {w}x{h} {size}%", c.label);
                }
                // Each control's centre presses that control and nothing else.
                for c in cs.iter().filter(|c| c.action.is_some()) {
                    let mut t = TouchInput::default();
                    let (x, y) = centre(c);
                    t.touch(dev(), 1, TouchPhase::Started, x, y, &cs);
                    assert_eq!(t.buttons(&cs), 1 << c.action.unwrap(), "{} at {w}x{h} {size}%", c.label);
                }
            }
        }
    }

    #[test]
    fn dpad_presses_one_or_two_directions() {
        let cs = controls(2400, 1080, 100);
        let (x, y) = centre(&cs[0]);
        let r = match cs[0].shape { Shape::Circle { r, .. } => r, _ => unreachable!() };
        let press = |dx: f32, dy: f32| {
            let mut t = TouchInput::default();
            t.touch(dev(), 1, TouchPhase::Started, x + dx * r, y + dy * r, &cs);
            t.buttons(&cs)
        };
        assert_eq!(press(0.0, 0.0), 0, "dead centre");
        assert_eq!(press(0.8, 0.0), 1 << RIGHT);
        assert_eq!(press(-0.8, 0.0), 1 << LEFT);
        assert_eq!(press(0.0, -0.8), 1 << UP);
        assert_eq!(press(0.0, 0.8), 1 << DOWN);
        assert_eq!(press(0.6, -0.6), 1 << RIGHT | 1 << UP);
    }

    #[test]
    fn fingers_on_buttons_and_the_stylus_work_together() {
        let cs = controls(2400, 1080, 100);
        let mut t = TouchInput::default();
        let a = centre(&cs[1]);
        t.touch(dev(), 1, TouchPhase::Started, a.0, a.1, &cs);
        t.touch(dev(), 2, TouchPhase::Started, 1200.0, 800.0, &cs); // the middle: the DS screens
        t.touch(dev(), 3, TouchPhase::Started, 1250.0, 700.0, &cs); // a second finger there is ignored
        assert_eq!(t.buttons(&cs), 1 << A);
        assert_eq!(t.stylus(), Some((1200.0, 800.0)));
        // Sliding from A to B switches buttons; the stylus finger moving onto a button stays the stylus.
        let b = centre(&cs[2]);
        t.touch(dev(), 1, TouchPhase::Moved, b.0, b.1, &cs);
        t.touch(dev(), 2, TouchPhase::Moved, a.0, a.1, &cs);
        assert_eq!(t.buttons(&cs), 1 << B);
        assert_eq!(t.stylus(), Some(a));
        t.touch(dev(), 2, TouchPhase::Ended, a.0, a.1, &cs);
        t.touch(dev(), 1, TouchPhase::Cancelled, b.0, b.1, &cs);
        assert_eq!((t.buttons(&cs), t.stylus()), (0, None));
        assert!(t.active(), "finger 3 is still down");
        t.clear();
        assert!(!t.active() && t.touched);
    }

    #[test]
    fn without_buttons_every_first_finger_is_the_stylus() {
        let cs = controls(2400, 1080, 100);
        let mut t = TouchInput::default();
        let a = centre(&cs[1]);
        t.touch(dev(), 1, TouchPhase::Started, a.0, a.1, &[]);
        assert_eq!((t.buttons(&cs), t.stylus()), (0, Some(a)));
    }

    #[test]
    fn controller_keys_name_pad_buttons() {
        for code in [19, 20, 21, 22, 96, 97, 99, 100, 102, 103, 104, 105, 106, 107, 108, 109, 110] {
            let name = android_pad_button(code).unwrap();
            assert!(mkds_builder::controls::pad_index(name).is_some(), "{name}");
        }
        assert_eq!(android_pad_button(ANDROID_BACK), None);
    }

    #[test]
    fn back_is_escape_and_pad_keys_reach_the_menus() {
        use winit::keyboard::{KeyCode, NativeKeyCode, PhysicalKey};
        let android = |code| PhysicalKey::Unidentified(NativeKeyCode::Android(code));
        assert!(is_escape(PhysicalKey::Code(KeyCode::Escape)));
        assert!(is_escape(android(ANDROID_BACK)));
        assert!(!is_escape(android(97)) && !is_escape(PhysicalKey::Code(KeyCode::KeyX)));
        assert_eq!(pad_key(android(96)), Some("South"));
        assert_eq!(pad_key(android(97)), Some("East"));
        assert_eq!(pad_key(android(ANDROID_BACK)), None, "Back is not a controller button");
        assert_eq!(pad_key(PhysicalKey::Code(KeyCode::Enter)), None);
    }
}
