//! Combined layout (Widescreen mod): the whole game in one widescreen picture, built from both DS screens and
//! rearranged per scene. Pure CPU geometry: which part of which screen goes where in the window ("pieces"), the
//! transitions between arrangements and the mouse-to-touch-screen mapping. The window draws the pieces
//! (`window.rs`), the compositor provides the screens and the menus' live backdrop layer (`gpu/compose.rs`).
//! Presentation only: nothing here changes what the game does.

/// `g_scene_history` (u16 previous, current, next) in main RAM.
const SCENE_HISTORY: usize = 0x0216_53B8 - 0x0200_0000;
/// Pointer to the race manager; its +0x14 is the player's race state (non-zero once the player has finished).
/// The running version's offset in main RAM of a USA one (see `recomp::region`).
fn at(usa: usize) -> usize {
    (recomp::region::a(usa as u32 + 0x0200_0000) - 0x0200_0000) as usize
}
const RACE_MANAGER_PTR: usize = 0x0217_55FC - 0x0200_0000;
/// Pointer to the race setup; its +0 is the course id.
const RACE_SETUP_PTR: usize = 0x0217_59A0 - 0x0200_0000;
/// The course ids of the cup's award ceremony (`Award`) and the two endings (`StaffRoll`, `StaffRollTrue`): the
/// game plays them as races (scene 2), but they are shows on both screens, not races.
const CEREMONY_COURSES: std::ops::RangeInclusive<u32> = 52..=54;
/// [`Phase`] bit: the race is over (results on the touch screen).
pub const FINISHED: u32 = 1 << 16;
/// [`Phase`] bit: the race clock runs (from GO; not during the course flyover and the countdown).
pub const RACING: u32 = 1 << 17;
/// [`Phase`] bit, set by the game thread (see [`PauseWatch`]): the race is paused (START), its menu on the touch screen.
pub const PAUSED: u32 = 1 << 18;
/// [`Phase`] bit: the race's HUD is up (item box, place, lap): from the countdown on, not during the course flyover,
/// which shows only the course's name. Its sign is the race's 2D screen object ([`RACE_SCREEN_PTR`]).
pub const HUD: u32 = 1 << 19;
/// [`Phase`] bit, set by the game thread from the sprites ([`title_cut`]): a "Select ..." screen has something across
/// the title bar's last row (a list of racers, the course list's cup name), so it is shown whole.
pub const RACER_LIST: u32 = 1 << 20;

/// The race clock in frames (0 until GO), or `None` outside a race.
pub fn race_clock(main: &[u8]) -> Option<u32> {
    let r32 = |a: usize| main.get(a..a + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let race = r32(at(RACE_MANAGER_PTR))?;
    (0x0200_0000..0x0240_0000 - 0x500).contains(&race).then(|| r32(race as usize - 0x0200_0000 + 0x18)).flatten()
}

/// Notices the game's pause: the race has started but its clock stands still.
#[derive(Default)]
pub struct PauseWatch {
    last: Option<u32>,
    still: u32,
}

impl PauseWatch {
    /// `phase` from [`phase`] plus [`PAUSED`] while the race clock has not moved for a few looks.
    pub fn phase(&mut self, main: &[u8]) -> u32 {
        let p = phase(main);
        let clock = race_clock(main);
        if p & RACING != 0 && clock.is_some() && clock == self.last {
            self.still += 1;
        } else {
            self.still = 0;
        }
        self.last = clock;
        if self.still >= 3 { p | PAUSED } else { p }
    }
}
/// No scene known yet.
pub const UNKNOWN: u32 = 0xFFFF;
/// The overlay of the Nintendo Wi-Fi Connection setup and the WFC menus (in place of the main menu's).
pub const WFC_OVERLAY: &str = "ov9_000";

/// The current scene id and [`FINISHED`], read from main RAM (no side effects).
pub fn phase(main: &[u8]) -> u32 {
    let r16 = |a: usize| main.get(a..a + 2).map_or(0xFFFF, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let r32 = |a: usize| main.get(a..a + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let scene = r16(SCENE_HISTORY + 2);
    let race = r32(at(RACE_MANAGER_PTR));
    let valid = scene == 2 && (0x0200_0000..0x0240_0000 - 0x500).contains(&race);
    let finished = valid && r32(race as usize - 0x0200_0000 + 0x14) != 0;
    // +0x18: the race clock in frames, 0 until GO.
    let racing = valid && !finished && r32(race as usize - 0x0200_0000 + 0x18) != 0;
    let hud = valid && !finished && (0x0200_0000..0x0240_0000 - 0x1000).contains(&r32(at(RACE_SCREEN_PTR)));
    // The award ceremony and the ending: shown like the results (both whole screens side by side), with no race
    // HUD, map or race view.
    let setup = r32(at(RACE_SETUP_PTR));
    if scene == 2 && (0x0200_0000..0x0240_0000 - 4).contains(&setup) && CEREMONY_COURSES.contains(&r32(setup as usize - 0x0200_0000)) {
        return scene | FINISHED;
    }
    scene | if finished { FINISHED } else { 0 } | if racing { RACING } else { 0 } | if hud { HUD } else { 0 }
}

/// Pointer to the race's 2D screen object; its +0x828 is the touch-screen map's view (1 close-up with the
/// positions list, 0 the whole course). A tap on the touch screen switches it.
const RACE_SCREEN_PTR: usize = 0x0217_B330 - 0x0200_0000;
const MAP_VIEW: u32 = 0x828;

/// The touch-screen map shows its close-up view (`Some(false)`), the whole course (`Some(true)`), or no race map.
pub fn whole_course_map(main: &[u8]) -> Option<bool> {
    let r32 = |a: usize| main.get(a..a + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if phase(main) & !(RACING | HUD) != 2 {
        return None; // not racing, or finished (results)
    }
    let p = r32(at(RACE_SCREEN_PTR))?;
    if !(0x0200_0000..0x0240_0000 - 0x1000).contains(&p) {
        return None;
    }
    match r32(p as usize - 0x0200_0000 + MAP_VIEW as usize)? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Map overlay, Track style: keeps the touch-screen map in its whole-course view by tapping it the way the player
/// would (the game's own toggle), only while the style is shown. Off, it never touches anything.
#[derive(Default)]
pub struct WholeCourseTap {
    /// Frames left of the current tap, then frames to wait before checking again.
    press: u32,
    wait: u32,
}

impl WholeCourseTap {
    /// Where to touch this frame, if anywhere. `wanted`: the Track style is on; `player`: the player's own touch.
    pub fn frame(&mut self, main: &[u8], wanted: bool, player: Option<(u8, u8)>) -> Option<(u8, u8)> {
        if self.press > 0 {
            self.press -= 1;
            return Some((184, 96)); // on the map, away from the positions list
        }
        if self.wait > 0 {
            self.wait -= 1;
            return None;
        }
        if wanted && player.is_none() && whole_course_map(main) == Some(false) {
            self.press = 4;
            self.wait = 30;
        }
        None
    }
}

/// What kind of picture a scene shows, which decides its arrangement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// Title screen and main menu (scene 0): logo picture and its buttons.
    Title,
    /// Every "Select ..." screen (scene 1): title bar, preview, buttons.
    Select,
    /// A "Select ..." screen with the racers listed down the top screen's left edge (VS, Battle): both whole screens
    /// side by side, since the enlarged title bar would cut the list in two.
    SelectList,
    /// The race (scene 2): the wide 3D screen with the map overlay.
    Race,
    /// After the finish (scene 2, results on the touch screen).
    Results,
    /// The boot splash (scene 9: Nintendo logo, ESRB notice): both screens stacked on black, as on the DS.
    Splash,
    /// First-time setup dialogs (scene 11) and anything else: both screens side by side.
    Other,
}

impl Scene {
    pub fn of(phase: u32) -> Scene {
        match (phase & 0xFFFF, phase & FINISHED != 0) {
            (0, _) => Scene::Title,
            (1, _) if phase & RACER_LIST != 0 => Scene::SelectList,
            (1, _) => Scene::Select,
            // Paused: the race and its menu on the touch screen side by side, as for the results.
            (2, false) if phase & PAUSED != 0 => Scene::Results,
            (2, false) => Scene::Race,
            (2, true) => Scene::Results,
            (9, _) => Scene::Splash,
            _ => Scene::Other,
        }
    }
}

/// Where a piece's pixels come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// A composed screen (`bottom` = the touch screen). `src` is in DS pixels of that screen; x may reach into the
    /// widescreen columns (-margin .. 256 + margin).
    Screen { bottom: bool },
    /// The screen's background layer alone, wrapping (BG maps repeat), in DS pixels of that screen.
    Backdrop { bottom: bool },
    /// A plain colour (0xRRGGBB).
    Solid(u32),
}

/// How a screen piece treats the 3D layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mask {
    None,
    /// Above this source row only the 3D layer shows (a model that reaches past the piece's cut).
    ThreeDAbove(f32),
    /// The 3D layer is left out where it is in front (another piece shows it).
    Hide3D,
}

/// Identity of a piece across arrangements, so a change of scene can slide it to its new place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Backdrop,
    Shadow,
    Title,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub key: Key,
    pub source: Source,
    /// Source rectangle: x, y, width, height (DS pixels).
    pub src: [f32; 4],
    /// Horizontal tiling: source x repeats inside [start, end) (title bar ends); `None` = no tiling.
    pub wrap: Option<[f32; 2]>,
    /// Destination rectangle in window pixels: x, y, width, height.
    pub dst: [f32; 4],
    /// Soft edges, window pixels: left, right, top, bottom (0 = hard edge).
    pub fade: [f32; 4],
    pub alpha: f32,
    /// Use the screen's alpha (0 where it shows only its backdrop), so the shared backdrop shows through.
    pub see_through: bool,
    pub mask: Mask,
}

/// Rows of the top screen's title bar on the "Select ..." screens.
pub const TITLE_ROWS: f32 = 38.0;

/// The top screen's visible sprites as (x, y, width, height) in screen pixels (affine sprites at their drawn size).
pub fn top_sprites(io: &[u8], oam: &[u8]) -> Vec<(i32, i32, i32, i32)> {
    const SIZES: [[(i32, i32); 4]; 3] = [
        [(8, 8), (16, 16), (32, 32), (64, 64)],
        [(16, 8), (32, 8), (32, 16), (64, 32)],
        [(8, 16), (8, 32), (16, 32), (32, 64)],
    ];
    let a_top = io.get(0x305).is_some_and(|b| b & 0x80 != 0);
    let (dispcnt, base) = if a_top { (0, 0) } else { (0x1000, 0x400) };
    let r16 = |s: &[u8], o: usize| s.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    if r16(io, dispcnt) & 0x1000 == 0 {
        return Vec::new(); // sprites off
    }
    (0..128)
        .filter_map(|i| {
            let (a0, a1) = (r16(oam, base + i * 8), r16(oam, base + i * 8 + 2));
            let affine = a0 & 0x100 != 0;
            let shape = ((a0 >> 14) & 3) as usize;
            if (!affine && a0 & 0x200 != 0) || shape == 3 || (a0 >> 10) & 3 == 2 {
                return None; // hidden, invalid, or an OBJ window
            }
            let (w, h) = SIZES[shape][((a1 >> 14) & 3) as usize];
            let k = if affine && a0 & 0x200 != 0 { 2 } else { 1 };
            let y = (a0 & 0xFF) as i32;
            let y = if y + h * k > 256 { y - 256 } else { y };
            let x = ((a1 & 0x1FF) as i32) << 23 >> 23;
            (y < 192 && y + h * k > 0 && x < 256 && x + w * k > 0).then_some((x, y, w * k, h * k))
        })
        .collect()
}

/// Something on the top screen straddles the title bar's last row by more than a few pixels (the course list's cup
/// name, a list of racers), so an enlarged title bar would cut it in two: the screen is shown whole instead.
pub fn title_cut(io: &[u8], oam: &[u8]) -> bool {
    let t = TITLE_ROWS as i32;
    racer_list(io, oam) || top_sprites(io, oam).iter().any(|&(_, y, _, h)| y <= t - 4 && y + h >= t + 4)
}

/// The top screen lists the racers in a column (VS and Battle: "Player", "CPU1" ... down the left edge, or with Teams
/// on, in a blue and a red panel): a column of sprites at one x from the title bar's rows to well below them, so an
/// enlarged title bar would cut the list in two.
pub fn racer_list(io: &[u8], oam: &[u8]) -> bool {
    // Name tags are rows of 16-pixel-high sprites; panels and titles are built from larger blocks.
    let sprites: Vec<_> = top_sprites(io, oam).into_iter().filter(|&(_, _, w, h)| h == 16 && w <= 32).collect();
    let t = TITLE_ROWS as i32;
    sprites.iter().filter(|&&(x, y, _, _)| x < 200 && y < t).any(|&(x0, _, _, _)| {
        let mut ys: Vec<i32> = sprites.iter().filter(|s| s.0 == x0).map(|s| s.1).collect();
        ys.sort_unstable();
        ys.dedup();
        ys.len() >= 3 && ys.last().is_some_and(|&y| y > 100)
    })
}

/// The arrangement of `scene` in a `width` x `height` window. `margin`: widescreen DS columns on each side of the
/// 3D screen. Pieces are drawn in order (back to front).
pub fn arrange(scene: Scene, width: f32, height: f32, margin: u32) -> Vec<Piece> {
    arrange_inner(scene, width, height, margin, false)
}

// MKDS_COUCH_V09: exact aspect in races and a readable selection header.
pub fn arrange_couch(scene: Scene, width: f32, height: f32, margin: u32) -> Vec<Piece> {
    arrange_inner(scene, width, height, margin, true)
}

fn arrange_inner(scene: Scene, width: f32, height: f32, margin: u32, couch: bool) -> Vec<Piece> {
    let u = height / 192.0; // window pixels per canvas unit; the canvas is 192 units tall
    let cw = width / u; // canvas width in units
    let soft = |k: f32| 5.0 * k * u; // edge fade: 5 DS pixels
    let rect = |x: f32, y: f32, w: f32, h: f32| [x * u, y * u, w * u, h * u];
    let screen = |key, bottom, src: [f32; 4], x: f32, y: f32, k: f32, fade: [f32; 4], see_through| Piece {
        key,
        source: Source::Screen { bottom },
        src,
        wrap: None,
        dst: rect(x, y, src[2] * k, src[3] * k),
        fade: fade.map(|f| f * soft(k)),
        alpha: 1.0,
        see_through,
        mask: Mask::None,
    };
    // The screen's background picture (its furthest-back layer, live: it scrolls and fades with the game) behind
    // everything, scaled to the window width (only narrow windows wrap it beyond 256 columns), top-aligned so
    // only the bottom of the picture is cut. Returns the piece and (scale, source x at canvas x = 0).
    let backdrop = |bottom| {
        let kb = (cw / 256.0).max(1.0); // cover: the picture spans the width, no repeat seams
        let sw = cw / kb;
        let sx = (256.0 - sw) / 2.0;
        let piece = Piece {
            key: Key::Backdrop,
            source: Source::Backdrop { bottom },
            src: [sx, 0.0, sw, 192.0 / kb],
            wrap: None,
            dst: [0.0, 0.0, width, height],
            fade: [0.0; 4],
            alpha: 1.0,
            see_through: false,
            mask: Mask::None,
        };
        (piece, kb, sx)
    };
    // Both whole screens side by side at the largest common scale, centred.
    let side_by_side = |top_opaque: bool, bottom_opaque: bool, back_bottom: bool| {
        let k = (cw / 512.0).min(1.0);
        let (x, y) = ((cw - 512.0 * k) / 2.0, (192.0 - 192.0 * k) / 2.0);
        vec![
            backdrop(back_bottom).0,
            screen(Key::Top, false, [0.0, 0.0, 256.0, 192.0], x, y, k, [1.0; 4], !top_opaque),
            screen(Key::Bottom, true, [0.0, 0.0, 256.0, 192.0], x + 256.0 * k, y, k, [1.0; 4], !bottom_opaque),
        ]
    };
    match scene {
        Scene::Race => {
            // The wide 3D screen, as large as fits, centred (the map overlay is drawn into it).
            let sw = 256.0 + 2.0 * margin as f32;
            if couch && cw >= 256.0 && cw <= sw + 0.001 {
                let visible = cw.min(sw);
                return vec![screen(Key::Top, false, [(256.0-visible)/2.0, 0.0, visible, 192.0], 0.0, 0.0, 1.0, [0.0;4], false)];
            }
            let k = (cw / sw).min(1.0);
            let (x, y) = ((cw - sw * k) / 2.0, (192.0 - 192.0 * k) / 2.0);
            vec![screen(Key::Top, false, [-(margin as f32), 0.0, sw, 192.0], x, y, k, [0.0; 4], false)]
        }
        Scene::SelectList => side_by_side(false, false, false),
        Scene::Select if couch => {
            // Split screen: the multiplayer menus list every racer's name tag at the top of the top screen, across
            // the title bar's rows, so an enlarged title bar cut them in two. Both whole screens side by side.
            side_by_side(false, false, false)
        }
        Scene::Select => {
            // The top screen's background picture across the window with its title bar on it, at the same scale;
            // under it the top screen's preview (left) and the whole touch screen (right).
            let t = TITLE_ROWS;
            let (back, kb, sx) = backdrop(false);
            let (kb, title_x) = if couch && cw >= 512.0 {
                // The old header grew with ultrawide aspect, squeezing the character/buttons.
                (1.0, (cw - 256.0) / 2.0)
            } else { (kb, -sx * kb) };
            let below = t * kb;
            let k = (cw / 512.0).min((192.0 - below) / 192.0);
            let x = (cw - 512.0 * k) / 2.0;
            let yb = below + (192.0 - below - 192.0 * k) / 2.0; // touch screen, centred under the title
            let yt = (yb + 192.0 * k - (192.0 - t) * k).min(yb + 8.0 * k).max(below);
            let fade_x = |left: bool| if (left && title_x > 0.5) || (!left && title_x + 256.0 * kb < cw - 0.5) { 1.0 } else { 0.0 };
            vec![
                back,
                Piece {
                    fade: [fade_x(true), fade_x(false), 0.0, 0.0].map(|f| f * soft(kb)),
                    mask: Mask::Hide3D,
                    ..screen(Key::Title, false, [0.0, 0.0, 256.0, t], title_x, 0.0, kb, [0.0; 4], true)
                },
                // The preview from the screen's top row: above the title bar's rows only its 3D model shows (a tall
                // character's head reaches over the title), below it everything.
                Piece {
                    mask: Mask::ThreeDAbove(t),
                    ..screen(Key::Top, false, [0.0, 0.0, 256.0, 192.0], x, yt - t * k, k, [1.0, 1.0, 0.0, 1.0], true)
                },
                screen(Key::Bottom, true, [0.0, 0.0, 256.0, 192.0], x + 256.0 * k, yb, k, [1.0, 1.0, 1.0, 0.6], true),
            ]
        }
        Scene::Title => {
            // The logo picture as a clean card with a soft shadow on the left, the menu's buttons on the right running
            // off the window's edge as they run off the DS screen's, both the same size and centred in height.
            let (back, _, _) = backdrop(true);
            let (margin_l, gap) = (10.0, 6.0);
            let k = ((cw - margin_l - gap) / 512.0).min(1.0);
            let free = cw - 512.0 * k - gap; // only on very wide windows: split it around the card
            let (x, y) = (if free > margin_l { free / 2.0 } else { margin_l }, (192.0 - 192.0 * k) / 2.0);
            let card = screen(Key::Top, false, [0.0, 0.0, 256.0, 192.0], x, y, k, [0.0; 4], false);
            let spread = 6.0 * u;
            let shadow = Piece {
                key: Key::Shadow,
                source: Source::Solid(0x0a1a40),
                src: [0.0; 4],
                wrap: None,
                dst: [card.dst[0] - spread + 2.0 * u, card.dst[1] - spread + 3.0 * u, card.dst[2] + 2.0 * spread, card.dst[3] + 2.0 * spread],
                fade: [spread * 1.6; 4],
                alpha: 0.55,
                see_through: false,
                mask: Mask::None,
            };
            let buttons = screen(Key::Bottom, true, [0.0, 0.0, 256.0, 192.0], (cw - 256.0 * k).min(x + 256.0 * k + gap + free / 2.0), y, k, [1.0, 0.0, 1.0, 1.0], true);
            vec![back, shadow, card, buttons]
        }
        Scene::Results => {
            let mut v = side_by_side(true, true, true);
            v[0] = Piece { source: Source::Solid(0x10182c), ..v[0] };
            v
        }
        Scene::Splash => {
            // Its pictures are white on black, so the screens' black edges vanish into a black window; stacked at
            // half height they read like the DS's own splash. (Its backdrop layer is the notice text itself.)
            let k = 0.5;
            let x = (cw - 256.0 * k) / 2.0;
            let black = Piece { key: Key::Backdrop, source: Source::Solid(0), src: [0.0; 4], wrap: None, dst: [0.0, 0.0, width, height], fade: [0.0; 4], alpha: 1.0, see_through: false, mask: Mask::None };
            vec![
                black,
                screen(Key::Top, false, [0.0, 0.0, 256.0, 192.0], x, 0.0, k, [0.0; 4], false),
                screen(Key::Bottom, true, [0.0, 0.0, 256.0, 192.0], x, 96.0, k, [0.0; 4], false),
            ]
        }
        Scene::Other => side_by_side(false, false, true),
    }
}

/// Split screen once everyone has finished: the shared results panel, player 1's whole touch screen filling `dst`
/// (window pixels, 4:3) on the results' dark blue.
pub fn results_panel(dst: [f32; 4]) -> Vec<Piece> {
    let pad = dst[3] * 0.04;
    vec![
        Piece { key: Key::Backdrop, source: Source::Solid(0x10182c), src: [0.0; 4], wrap: None, dst: [dst[0], 0.0, dst[2], dst[1] * 2.0 + dst[3]], fade: [0.0; 4], alpha: 1.0, see_through: false, mask: Mask::None },
        Piece { key: Key::Bottom, source: Source::Screen { bottom: true }, src: [0.0, 0.0, 256.0, 192.0], wrap: None, dst: [dst[0] + pad, dst[1] + pad * 0.75, dst[2] - 2.0 * pad, dst[3] - 1.5 * pad], fade: [0.0; 4], alpha: 1.0, see_through: false, mask: Mask::None },
    ]
}

/// Window pixel -> touch-screen pixel, if it lies on the visible touch-screen piece.
pub fn touch(pieces: &[Piece], px: f32, py: f32) -> Option<(u8, u8)> {
    let p = pieces.iter().rev().find(|p| p.source == Source::Screen { bottom: true } && p.alpha >= 0.5)?;
    let [dx, dy, dw, dh] = p.dst;
    if dw <= 0.0 || dh <= 0.0 || px < dx || py < dy || px >= dx + dw || py >= dy + dh {
        return None;
    }
    let x = p.src[0] + (px - dx) / dw * p.src[2];
    let y = p.src[1] + (py - dy) / dh * p.src[3];
    ((0.0..256.0).contains(&x) && (0.0..192.0).contains(&y)).then(|| (x as u8, y as u8))
}

/// Transition length when the arrangement changes.
pub const TRANSITION: f32 = 0.22;

/// Blends from one arrangement to the next: pieces with the same key slide, the others fade.
pub fn blend(from: &[Piece], to: &[Piece], t: f32) -> Vec<Piece> {
    let t = t.clamp(0.0, 1.0);
    let e = t * t * (3.0 - 2.0 * t); // ease in and out
    let lerp = |a: [f32; 4], b: [f32; 4]| [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * e);
    let mut out = Vec::new();
    // Pieces only in the old arrangement fade out underneath.
    for f in from.iter().filter(|f| !to.iter().any(|p| p.key == f.key)) {
        out.push(Piece { alpha: f.alpha * (1.0 - e), ..*f });
    }
    for p in to {
        match from.iter().find(|f| f.key == p.key) {
            Some(f) if f.source == p.source && f.wrap == p.wrap => out.push(Piece {
                src: lerp(f.src, p.src),
                dst: lerp(f.dst, p.dst),
                fade: lerp(f.fade, p.fade),
                alpha: f.alpha + (p.alpha - f.alpha) * e,
                ..*p
            }),
            Some(f) => {
                out.push(Piece { alpha: f.alpha * (1.0 - e), ..*f });
                out.push(Piece { alpha: p.alpha * e, ..*p });
            }
            None => out.push(Piece { alpha: p.alpha * e, ..*p }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Top-screen sprites (engine A on top, sprites on) as 32x16 tags at these positions.
    fn tags(at: &[(u16, u16)]) -> (Vec<u8>, Vec<u8>) {
        let mut io = vec![0; 0x1100];
        io[0x305] = 0x80;
        io[1] = 0x10; // DISPCNT_A: sprites on
        let mut oam = vec![0; 0x800];
        for i in 0..128 {
            oam[i * 8..i * 8 + 2].copy_from_slice(&0x200u16.to_le_bytes()); // hidden
        }
        for (i, &(x, y)) in at.iter().enumerate() {
            oam[i * 8..i * 8 + 2].copy_from_slice(&(y | 1 << 14).to_le_bytes());
            oam[i * 8 + 2..i * 8 + 4].copy_from_slice(&(x | 2 << 14).to_le_bytes());
        }
        (io, oam)
    }

    #[test]
    fn racer_list_is_a_column_through_the_title_bar() {
        let vs: Vec<_> = (0..8).map(|i| (29, 8 + 23 * i)).collect();
        let (io, oam) = tags(&vs);
        assert!(racer_list(&io, &oam), "VS: Player, CPU1 .. CPU7 down the left edge");
        assert_eq!(Scene::of(1 | RACER_LIST), Scene::SelectList);
        let (io, oam) = tags(&[(5, 75), (5, 95), (5, 115), (5, 135), (0, 32)]);
        assert!(!racer_list(&io, &oam), "a list that starts below the title bar is not cut");
        let (io, oam) = tags(&[(0, 32), (16, 104), (48, 104)]);
        assert!(!racer_list(&io, &oam), "a band under the title is not a list");
        let (io, oam) = tags(&[(12, 8), (12, 75), (12, 98), (12, 121), (170, 31), (170, 54), (170, 146), (170, 169)]);
        assert!(racer_list(&io, &oam), "Teams: a blue and a red panel");
        let (io, oam) = tags(&[(48, 30)]);
        assert!(title_cut(&io, &oam), "the course list's cup name across the title's last row");
        let (io, oam) = tags(&[(48, 60)]);
        assert!(!title_cut(&io, &oam), "below the title bar");
        let mut io = io;
        io[1] = 0;
        let (_, oam) = tags(&vs);
        assert!(!racer_list(&io, &oam), "sprites off");
    }

    #[test]
    fn scene_phase_reads_ram_without_a_race() {
        let mut ram = vec![0u8; 0x40_0000];
        ram[SCENE_HISTORY + 2..SCENE_HISTORY + 4].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(Scene::of(phase(&ram)), Scene::Select);
        ram[SCENE_HISTORY + 2] = 2;
        assert_eq!(Scene::of(phase(&ram)), Scene::Race, "no race manager yet");
        ram[RACE_MANAGER_PTR..RACE_MANAGER_PTR + 4].copy_from_slice(&0x0210_0000u32.to_le_bytes());
        ram[0x10_0014] = 1;
        assert_eq!(Scene::of(phase(&ram)), Scene::Results);
        assert_eq!(Scene::of(UNKNOWN), Scene::Other);
        // The award ceremony and the ending are races to the game, the results' arrangement here.
        ram[0x10_0014] = 0;
        ram[0x10_0018] = 200; // its clock runs
        ram[RACE_SETUP_PTR..RACE_SETUP_PTR + 4].copy_from_slice(&0x0211_0000u32.to_le_bytes());
        for (course, scene) in [(1u32, Scene::Race), (52, Scene::Results), (53, Scene::Results), (54, Scene::Results)] {
            ram[0x11_0000..0x11_0004].copy_from_slice(&course.to_le_bytes());
            assert_eq!(Scene::of(phase(&ram)), scene, "course {course}");
        }
        assert_eq!(phase(&ram) & (RACING | HUD), 0, "no race HUD or map in the ceremony");
        assert_eq!(Scene::of(phase(&[])), Scene::Other);
    }

    #[test]
    fn split_screen_menus_keep_the_name_tags_whole() {
        // The racers' name tags cross the title bar's rows: in split screen nothing is cut at the title.
        let pieces = arrange_couch(Scene::Select, 960.0, 540.0, 48);
        assert!(pieces.iter().all(|p| p.key != Key::Title));
        let top = pieces.iter().find(|p| p.source == Source::Screen { bottom: false }).unwrap();
        assert_eq!(top.src, [0.0, 0.0, 256.0, 192.0]);
        assert!(arrange(Scene::Select, 1920.0, 1080.0, 48).iter().any(|p| p.key == Key::Title), "one player keeps the big title");
    }

    #[test]
    fn the_hud_is_up_from_the_countdown_not_during_the_flyover() {
        let mut ram = vec![0u8; 0x40_0000];
        ram[SCENE_HISTORY + 2] = 2;
        ram[RACE_MANAGER_PTR..RACE_MANAGER_PTR + 4].copy_from_slice(&0x0210_0000u32.to_le_bytes());
        assert_eq!(phase(&ram) & (HUD | RACING), 0, "flyover: no race screen yet, clock at 0");
        ram[RACE_SCREEN_PTR..RACE_SCREEN_PTR + 4].copy_from_slice(&0x0220_0000u32.to_le_bytes());
        assert_eq!(phase(&ram) & (HUD | RACING), HUD, "countdown");
        assert_eq!(Scene::of(phase(&ram)), Scene::Race);
        assert!(whole_course_map(&ram).is_some());
        ram[0x10_0018] = 1;
        assert_eq!(phase(&ram) & (HUD | RACING), HUD | RACING, "after GO");
        ram[0x10_0014] = 1;
        assert_eq!(phase(&ram) & (HUD | RACING), 0, "finished");
    }

    #[test]
    fn the_whole_course_tap_presses_once_while_the_close_up_map_shows() {
        let mut ram = vec![0u8; 0x40_0000];
        ram[SCENE_HISTORY + 2] = 2;
        ram[RACE_SCREEN_PTR..RACE_SCREEN_PTR + 4].copy_from_slice(&0x0220_0000u32.to_le_bytes());
        ram[0x20_0000 + MAP_VIEW as usize] = 1;
        assert_eq!(whole_course_map(&ram), Some(false));
        let mut tap = WholeCourseTap::default();
        assert_eq!(tap.frame(&ram, false, None), None, "off: never touches");
        assert_eq!(tap.frame(&ram, true, Some((1, 1))), None, "the player is touching");
        assert_eq!(tap.frame(&ram, true, None), None);
        let presses = (0..34).filter(|_| tap.frame(&ram, true, None).is_some()).count();
        assert_eq!(presses, 4, "one 4-frame tap, then a 30-frame pause");
        assert!(tap.frame(&ram, true, None).is_none() && tap.frame(&ram, true, None).is_some(), "still close-up: tap again");
        ram[0x20_0000 + MAP_VIEW as usize] = 0;
        assert_eq!(whole_course_map(&ram), Some(true));
        for _ in 0..40 {
            tap.frame(&ram, true, None); // the tap in progress ends
        }
        assert!((0..100).all(|_| tap.frame(&ram, true, None).is_none()), "already the whole course");
    }

    #[test]
    fn every_arrangement_fits_and_touch_inverts_the_touch_screen_piece() {
        for scene in [Scene::Title, Scene::Select, Scene::Race, Scene::Results, Scene::Other] {
            for (w, h) in [(1920.0, 1080.0), (1920.0, 1200.0), (2560.0, 1080.0), (1024.0, 768.0)] {
                let pieces = arrange(scene, w, h, 40);
                for p in &pieces {
                    let [x, y, pw, ph] = p.dst;
                    assert!(x >= -0.01 && y >= -0.01 && x + pw <= w + 0.01 && y + ph <= h + 0.01, "{scene:?} {w}x{h} {p:?}");
                }
                let bottom = pieces.iter().find(|p| p.key == Key::Bottom);
                assert_eq!(bottom.is_some(), scene != Scene::Race);
                if let Some(b) = bottom {
                    let [x, y, pw, ph] = b.dst;
                    assert_eq!(touch(&pieces, x + 0.5, y + 0.5), Some((0, 0)));
                    assert_eq!(touch(&pieces, x + pw - 0.5, y + ph - 0.5), Some((255, 191)));
                    assert_eq!(touch(&pieces, x - 1.0, y + 1.0), None);
                }
            }
        }
        // 16:9 select screens: the two panels share the width exactly.
        let s = arrange(Scene::Select, 1920.0, 1080.0, 40);
        let top = s.iter().find(|p| p.key == Key::Top).unwrap();
        let bottom = s.iter().find(|p| p.key == Key::Bottom).unwrap();
        assert!((top.dst[0]).abs() < 0.01 && (bottom.dst[0] + bottom.dst[2] - 1920.0).abs() < 0.01);
    }

    #[test]
    fn transitions_slide_shared_pieces_and_fade_the_rest() {
        let a = arrange(Scene::Race, 1920.0, 1080.0, 40);
        let b = arrange(Scene::Results, 1920.0, 1080.0, 40);
        assert_eq!(blend(&a, &b, 1.0).iter().filter(|p| p.alpha > 0.0).count(), b.len());
        let mid = blend(&a, &b, 0.5);
        let top = mid.iter().find(|p| p.key == Key::Top).unwrap();
        assert!(top.dst[2] < 1920.0 && top.dst[2] > 1920.0 / 2.0);
        assert!(blend(&a, &b, 0.0).iter().filter(|p| p.key != Key::Top).all(|p| p.alpha == 0.0));
    }
}

#[cfg(test)]
mod couch_v09_geometry_tests {
    use super::*;
    #[test]
    fn fills_deck_and_tv_with_equal_pixel_scale() {
        for (w,h,m) in [(1280.0,400.0,184),(1920.0,540.0,216),(3840.0,1080.0,216)] {
            let p = arrange_couch(Scene::Race,w,h,m)[0];
            assert!((p.dst[2]-w).abs()<0.01 && (p.dst[3]-h).abs()<0.01);
            assert!((p.dst[2]/p.src[2]-p.dst[3]/p.src[3]).abs()<0.001);
            assert!(p.src[0]>= -(m as f32)-0.001);
        }
    }
    #[test]
    fn split_selection_keeps_touch_target_inside() {
        let p=arrange_couch(Scene::Select,1280.0,400.0,184);
        let b=p.iter().find(|p|p.key==Key::Bottom).unwrap();
        assert!(b.dst[0]>=0.0 && b.dst[1]>=0.0 && b.dst[0]+b.dst[2]<=1280.01 && b.dst[1]+b.dst[3]<=400.01);
        // The centre of the touch screen (within a pixel: the exact middle can round either way).
        let (x,y)=touch(&p,b.dst[0]+b.dst[2]*0.5,b.dst[1]+b.dst[3]*0.5).unwrap();
        assert!((127..=128).contains(&x) && (95..=96).contains(&y), "{x},{y}");
    }
}
