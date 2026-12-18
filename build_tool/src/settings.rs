//! Display settings shared by the game window and the builder's menu: `settings.txt` beside `controls.txt` in the
//! user's settings folder. Command-line options of the game override it for one run.
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// 3D and screen composition on the graphics card (block 2).
    Gpu,
    /// The CPU renderer (block 1); also the reference the GPU renderer is tested against.
    Software,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Top screen above the bottom screen, like the console.
    Stacked,
    /// Top screen left, bottom screen right (wide monitors).
    SideBySide,
    /// Widescreen mod (GPU renderer): one widescreen picture built from both screens, rearranged per scene (menus
    /// side by side over one backdrop, races full width with the map overlay). Otherwise the same as `Stacked`.
    Combined,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub vsync: bool,
    /// Pace the game at the display's refresh rate when it is within 1% of the DS's (60 Hz, 120 Hz ...), so every
    /// frame stays up equally long: no periodic hitch. Needs Vsync and the frame limiter at 100% speed.
    pub display_sync: bool,
    pub single_screen: bool,
    pub swap_screens: bool,
    pub gap: u32,
    pub window_size: u32,
    pub fps: bool,
    pub fps_position: u32,
    pub frame_limiter: bool,
    pub speed: u32,
    pub volume: u32,
    pub mute: bool,
    pub deadzone: u32,
    pub touch_mouse: bool,
    /// The on-screen DS buttons (D-pad, A/B/X/Y, L/R, Start/Select) for touch screens. Touching the DS bottom screen
    /// always works as the stylus; this only decides whether the buttons are drawn and pressable.
    pub touch_controls: TouchControls,
    /// Size of the on-screen buttons in percent (50-200).
    pub touch_size: u32,
    /// Opacity of the on-screen buttons in percent (10-100).
    pub touch_opacity: u32,
    /// Android: which way the screen may turn (Auto follows the device).
    pub orientation: Orientation,
    pub verbose: bool,
    pub renderer: Renderer,
    /// Internal resolution as a multiple of 256x192 (1-8); `None` = the sharpest that fits the window (the default).
    /// 1 is the original look.
    pub scale: Option<u32>,
    /// Linear filtering when the screens are stretched (`false` = sharp pixels).
    pub smooth: bool,
    pub layout: Layout,
    /// Screen shape with the Widescreen mod (GPU renderer); ignored without it.
    pub widescreen: Widescreen,
    /// Widescreen mod: show the other screen (race map) small in a corner of the 3D screen. F9 toggles it.
    pub map_overlay: bool,
    /// Its height as a percentage of the screen (25-75).
    pub map_overlay_size: u32,
    /// Its opacity in percent (30-100).
    pub map_overlay_opacity: u32,
    /// `false`: the whole touch screen; `true`: only the course map's track and heads, see-through elsewhere.
    pub map_overlay_track: bool,
    /// Widescreen mod, races: the HUD's left and right parts sit against the edges of the wider screen (`false`: they
    /// stay where the DS draws them, around the middle).
    pub hud_to_edges: bool,
    pub fullscreen: bool,
    /// Folder of replacement textures (`<id>.png`).
    pub texture_pack: Option<PathBuf>,
    /// Folder to save every texture the game uses into.
    pub dump_textures: Option<PathBuf>,
    /// Built-in mods switched on (ids such as `widescreen`); `None` (no `Mods` line) = [`DEFAULT_MODS`]. F10 > Mods and the
    /// launcher's switches write this, so turning a built-in mod on or off needs no rebuild.
    pub mods: Option<Vec<String>>,
    /// Play with the separate "everything unlocked" test save (`<sha1>.unlocked.sav`); the real save is untouched.
    /// Applied at the next start.
    pub test_save: bool,
    /// A notice in the corner when an achievement is earned (F10 > Achievements).
    pub achievement_popups: bool,
    /// Exact DS hardware timing for files, the second CPU, time and sound (slower; built-in mods off). For comparing
    /// with a DS when something looks wrong. Applied at the next start.
    pub accuracy: bool,
    /// Online play: the DNS address of the Nintendo WFC replacement server the console is set to; `None` = WiiLink
    /// WFC. `MKDS_WFC_DNS` overrides it for one run.
    pub wfc_dns: Option<std::net::Ipv4Addr>,
    /// Split screen: who plays players 1-4. Each entry is `auto` (the next device to press a button), `keyboard`,
    /// `joycon-pair/N` or a controller as `<SDL GUID>/<N>` (the Nth of that model). Always four entries.
    pub player_order: Vec<String>,
    /// A Joy-Con (L) and a Joy-Con (R) together play as one controller; `false`: each is its own, held sideways.
    pub joycon_pairs: bool,
    /// The console language the game is told (the DS's own setting). The European version shows its text in English,
    /// French, German, Spanish or Italian by it; the USA version is English only. Applied at the next start.
    pub language: Language,
    /// The ROM hack to play: a patch file's name in the data folder's `romhacks/` (see [`romhacks_dir`]); `None`
    /// plays the game itself. The launcher builds the patched game once and starts it.
    pub rom_hack: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            vsync: true, display_sync: true, single_screen: false, swap_screens: false, gap: 0,
            window_size: 2, fps: false, fps_position: 0, frame_limiter: true,
            speed: 100, volume: 100, mute: false, deadzone: 50, touch_mouse: true, verbose: false,
            touch_controls: TouchControls::Auto, touch_size: 100, touch_opacity: 45, orientation: Orientation::Auto,
            renderer: Renderer::Gpu,
            scale: None,
            smooth: false,
            layout: Layout::Stacked,
            widescreen: Widescreen::Off,
            map_overlay: false,
            map_overlay_size: 45,
            map_overlay_opacity: 85,
            map_overlay_track: true,
            hud_to_edges: true,
            fullscreen: false,
            texture_pack: None,
            dump_textures: None,
            mods: None,
            test_save: false,
            achievement_popups: true,
            accuracy: false,
            wfc_dns: None,
            player_order: vec!["auto".into(); 4],
            joycon_pairs: true,
            language: Language::English,
            rom_hack: None,
        }
    }
}

/// When the on-screen touch controls show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TouchControls {
    /// On Android always; on other systems from the first touch on a touch screen (default).
    #[default]
    Auto,
    On,
    Off,
}

impl TouchControls {
    pub const ALL: [TouchControls; 3] = [TouchControls::Auto, TouchControls::On, TouchControls::Off];
    pub fn name(self) -> &'static str {
        match self { TouchControls::Auto => "Auto", TouchControls::On => "On", TouchControls::Off => "Off" }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(value.trim()))
    }
    /// Whether the buttons show, given whether a touch screen has been used in this session.
    pub fn shown(self, touched: bool) -> bool {
        match self { TouchControls::On => true, TouchControls::Off => false, TouchControls::Auto => cfg!(target_os = "android") || touched }
    }
}

/// The DS console's language setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Language {
    Japanese,
    #[default]
    English,
    French,
    German,
    Italian,
    Spanish,
}

impl Language {
    pub const ALL: [Language; 6] = [Language::English, Language::French, Language::German, Language::Spanish, Language::Italian, Language::Japanese];
    pub fn name(self) -> &'static str {
        match self {
            Language::Japanese => "Japanese", Language::English => "English", Language::French => "French",
            Language::German => "German", Language::Italian => "Italian", Language::Spanish => "Spanish",
        }
    }
    /// The language in the game's own words, for menus.
    pub fn native_name(self) -> &'static str {
        match self {
            Language::Japanese => "日本語 (Japanese)", Language::English => "English", Language::French => "Français",
            Language::German => "Deutsch", Language::Italian => "Italiano", Language::Spanish => "Español",
        }
    }
    /// The number the DS firmware stores (user settings, offset 0x64, bits 0-2).
    pub fn code(self) -> u8 {
        match self {
            Language::Japanese => 0, Language::English => 1, Language::French => 2,
            Language::German => 3, Language::Italian => 4, Language::Spanish => 5,
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        let v = value.trim();
        Self::ALL.into_iter().find(|l| l.name().eq_ignore_ascii_case(v) || l.native_name().eq_ignore_ascii_case(v))
            .or_else(|| match v.to_ascii_lowercase().as_str() {
                "en" => Some(Language::English), "fr" => Some(Language::French), "de" => Some(Language::German),
                "es" => Some(Language::Spanish), "it" => Some(Language::Italian), "ja" | "jp" => Some(Language::Japanese),
                _ => None,
            })
    }
}

/// Android: which way the screen may turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Orientation {
    /// Follows the device: portrait or landscape (default).
    #[default]
    Auto,
    /// Upright only (screens on top, buttons below), either way up.
    Portrait,
    /// Sideways only (buttons beside the screens), either way round.
    Landscape,
}

impl Orientation {
    pub const ALL: [Orientation; 3] = [Orientation::Auto, Orientation::Portrait, Orientation::Landscape];
    pub fn name(self) -> &'static str {
        match self { Orientation::Auto => "Auto", Orientation::Portrait => "Portrait", Orientation::Landscape => "Landscape" }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.name().eq_ignore_ascii_case(value.trim()))
    }
}

/// Screen shape with the Widescreen mod: how many DS pixels are added on each side of the 256-pixel screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Widescreen {
    #[default]
    Off,
    /// 304 x 192 (about 16:10).
    W16x10,
    /// 336 x 192 (about 16:9).
    W16x9,
    /// 448 x 192 (21:9).
    W21x9,
}

impl Widescreen {
    pub const ALL: [Widescreen; 4] = [Widescreen::Off, Widescreen::W16x10, Widescreen::W16x9, Widescreen::W21x9];
    /// DS pixels added on each side (a multiple of 8, the 3D renderer's tile size).
    pub fn margin(self) -> u32 {
        match self {
            Widescreen::Off => 0,
            Widescreen::W16x10 => 24,
            Widescreen::W16x9 => 40,
            Widescreen::W21x9 => 96,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Widescreen::Off => "Off",
            Widescreen::W16x10 => "16:10",
            Widescreen::W16x9 => "16:9",
            Widescreen::W21x9 => "21:9",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|w| w.name().eq_ignore_ascii_case(value.trim()))
    }
}

/// The built-in mods on when settings.txt has no `Mods` line: online play, so Nintendo WFC works out of the box.
pub const DEFAULT_MODS: &[&str] = &["online"];

impl Settings {
    /// The built-in mods switched on: the `Mods` line, or [`DEFAULT_MODS`] without one.
    pub fn mods_on(&self) -> Vec<String> {
        self.mods.clone().unwrap_or_else(|| DEFAULT_MODS.iter().map(|m| m.to_string()).collect())
    }
}

/// `widescreen, couch` -> ids (lowercase, sorted, deduplicated); `None` or empty -> no mods.
fn parse_mods(value: &str) -> Vec<String> {
    let mut ids: Vec<String> = value
        .split(',')
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty() && m != "none")
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn yes_no(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "on" | "true" => Some(true),
        "no" | "off" | "false" => Some(false),
        _ => None,
    }
}

impl Settings {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut s = Settings::default();
        for (n, line) in text.lines().enumerate() {
            let (n, line) = (n + 1, line.split('#').next().unwrap_or("").trim());
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| format!("line {n}: expected `Name = value`"))?;
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            let bad = |what: &str| format!("line {n}: {what}, not `{value}`");
            match key.as_str() {
                "vsync" => s.vsync = yes_no(value).ok_or_else(|| bad("Vsync must be Yes or No"))?,
                "displaysync" => s.display_sync = yes_no(value).ok_or_else(|| bad("DisplaySync must be Yes or No"))?,
                "singlescreen" => s.single_screen = yes_no(value).ok_or_else(|| bad("SingleScreen must be Yes or No"))?,
                "swapscreens" => s.swap_screens = yes_no(value).ok_or_else(|| bad("SwapScreens must be Yes or No"))?,
                "fps" => s.fps = yes_no(value).ok_or_else(|| bad("FPS must be Yes or No"))?,
                "framelimiter" => s.frame_limiter = yes_no(value).ok_or_else(|| bad("FrameLimiter must be Yes or No"))?,
                "mute" => s.mute = yes_no(value).ok_or_else(|| bad("Mute must be Yes or No"))?,
                "touchmouse" => s.touch_mouse = yes_no(value).ok_or_else(|| bad("TouchMouse must be Yes or No"))?,
                "verbose" => s.verbose = yes_no(value).ok_or_else(|| bad("Verbose must be Yes or No"))?,
                "achievementpopups" => s.achievement_popups = yes_no(value).ok_or_else(|| bad("AchievementPopups must be Yes or No"))?,
                "testsave" => s.test_save = yes_no(value).ok_or_else(|| bad("TestSave must be Yes or No"))?,
                "accuracy" => s.accuracy = yes_no(value).ok_or_else(|| bad("Accuracy must be Yes or No"))?,
                "gap" | "windowsize" | "fpsposition" | "speed" | "volume" | "deadzone" => {
                    let (min,max) = match key.as_str() { "gap" => (0,192), "windowsize" => (1,4), "fpsposition" => (0,3), "speed" => (25,400), "volume" => (0,100), _ => (5,95) };
                    let n = value.parse::<u32>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| bad(&format!("{key} must be {min}-{max}")))?;
                    match key.as_str() { "gap" => s.gap=n, "windowsize" => s.window_size=n, "fpsposition" => s.fps_position=n, "speed" => s.speed=n, "volume" => s.volume=n, _ => s.deadzone=n }
                }
                "renderer" => {
                    s.renderer = match value.to_ascii_lowercase().as_str() {
                        "gpu" => Renderer::Gpu,
                        "software" => Renderer::Software,
                        _ => return Err(bad("Renderer must be GPU or Software")),
                    }
                }
                "scale" => {
                    s.scale = if value.eq_ignore_ascii_case("auto") {
                        None
                    } else {
                        Some(value.parse().ok().filter(|v| (1..=8).contains(v)).ok_or_else(|| bad("Scale must be 1-8 or Auto"))?)
                    }
                }
                "filter" => {
                    s.smooth = match value.to_ascii_lowercase().as_str() {
                        "sharp" => false,
                        "smooth" => true,
                        _ => return Err(bad("Filter must be Sharp or Smooth")),
                    }
                }
                "layout" => {
                    s.layout = match value.to_ascii_lowercase().as_str() {
                        "stacked" => Layout::Stacked,
                        "sidebyside" | "side-by-side" | "side by side" => Layout::SideBySide,
                        "combined" => Layout::Combined,
                        _ => return Err(bad("Layout must be Stacked, SideBySide or Combined")),
                    }
                }
                "widescreen" => {
                    s.widescreen = Widescreen::parse(value).ok_or_else(|| bad("Widescreen must be Off, 16:10, 16:9 or 21:9"))?
                }
                "mapoverlay" => s.map_overlay = yes_no(value).ok_or_else(|| bad("MapOverlay must be Yes or No"))?,
                "mapoverlaystyle" => {
                    s.map_overlay_track = match value.to_ascii_lowercase().as_str() {
                        "picture" => false,
                        "track" => true,
                        _ => return Err(bad("MapOverlayStyle must be Picture or Track")),
                    }
                }
                "mapoverlaysize" | "mapoverlayopacity" => {
                    let (min, max) = if key == "mapoverlaysize" { (25, 75) } else { (30, 100) };
                    let n = value.parse::<u32>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| bad(&format!("{key} must be {min}-{max}")))?;
                    if key == "mapoverlaysize" { s.map_overlay_size = n } else { s.map_overlay_opacity = n }
                }
                "touchcontrols" => s.touch_controls = TouchControls::parse(value).ok_or_else(|| bad("TouchControls must be Auto, On or Off"))?,
                "orientation" => s.orientation = Orientation::parse(value).ok_or_else(|| bad("Orientation must be Auto, Portrait or Landscape"))?,
                "touchsize" | "touchopacity" => {
                    let (min, max) = if key == "touchsize" { (50, 200) } else { (10, 100) };
                    let n = value.parse::<u32>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| bad(&format!("{key} must be {min}-{max}")))?;
                    if key == "touchsize" { s.touch_size = n } else { s.touch_opacity = n }
                }
                "fullscreen" => s.fullscreen = yes_no(value).ok_or_else(|| bad("Fullscreen must be Yes or No"))?,
                "hudtoedges" => s.hud_to_edges = yes_no(value).ok_or_else(|| bad("HudToEdges must be Yes or No"))?,
                "texturepack" => s.texture_pack = (!value.is_empty()).then(|| PathBuf::from(value)),
                "dumptextures" => s.dump_textures = (!value.is_empty()).then(|| PathBuf::from(value)),
                "mods" => s.mods = Some(parse_mods(value)),
                "wfcdns" => {
                    s.wfc_dns = if value.is_empty() || value.eq_ignore_ascii_case("wiilink") {
                        None
                    } else {
                        Some(value.parse().map_err(|_| bad("WfcDns must be empty (WiiLink WFC) or an IPv4 address such as 5.161.56.11"))?)
                    }
                }
                "playerorder" => {
                    let mut order: Vec<String> = value.split(',').map(|v| v.trim().to_ascii_lowercase()).map(|v| if v.is_empty() { "auto".into() } else { v }).collect();
                    order.resize(4, "auto".into());
                    s.player_order = order;
                }
                "joyconpairs" => s.joycon_pairs = yes_no(value).ok_or_else(|| bad("JoyConPairs must be Yes or No"))?,
                "romhack" => s.rom_hack = (!value.is_empty() && !value.eq_ignore_ascii_case("none")).then(|| value.to_string()),
                "language" => s.language = Language::parse(value).ok_or_else(|| bad("Language must be English, French, German, Spanish, Italian or Japanese"))?,
                _ => {},
            }
        }
        Ok(s)
    }

    pub fn to_text(&self) -> String {
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let mut text = format!(
            "# MKDSrust display settings\n\
             #\n\
             # By default the 3D is drawn sharper than on a DS, as sharp as your window allows; everything else looks like\n\
             # the DS: sharp pixels, top screen above the bottom one. Set Scale = 1 for the exact original look.\n\
             # Everything below only changes how the screens look, never how the game plays.\n\
             # Change a value after the `=`, save, and start the game again. Or use mkds.bat -> \"Display settings\".\n\
             # Delete this file to get the defaults back. For one run, `play.bat --scale 4` or\n\
             # `play.bat --renderer software` override this file.\n\
             \n\
             # GPU (default): the graphics card draws the 3D and the screens; smooth 60 frames per second.\n\
             # Software: the CPU draws everything, pixel for pixel like the console (can drop frames on slower PCs).\n\
             Renderer = {}\n\
             \n\
             # 3D sharpness, as a multiple of the DS's 256 x 192 (GPU renderer only).\n\
             #   Auto = the sharpest that fits the window (up to 4), recalculated when you resize it (default).\n\
             #   1    = the original look.\n\
             #   2-8  = a fixed sharpness: 2 suits a 1080p monitor, 3-4 suit 1440p / 4K. Higher numbers need a faster graphics card.\n\
             # The 2D parts (menus, map, HUD) always keep the DS's resolution.\n\
             Scale = {}\n\
             \n\
             # How the screens look when the window is bigger than the DS: Sharp keeps crisp square pixels (default),\n\
             # Smooth blurs them slightly, which some people prefer with Scale = 1.\n\
             Filter = {}\n\
             \n\
             # Stacked: top screen above the bottom screen, like the console (default).\n\
             # SideBySide: top screen on the left, touch screen on the right; better on wide monitors.\n\
             Layout = {}\n\
             \n\
             # With the Widescreen mod (GPU renderer): Off, 16:10, 16:9 or 21:9. The 3D screen shows more of the track at\n\
             # the sides; the HUD stays in the middle. Combine with SingleScreen = Yes for a full-width TV picture.\n\
             Widescreen = {}\n\
             # Widescreen mod: Yes shows the touch screen (race map) small in the bottom-right corner of the 3D screen;\n\
             # F9 switches it on and off. Size is a percentage of the screen height (25-75), opacity 30-100.\n\
             MapOverlay = {}\n\
             MapOverlaySize = {}\n\
             MapOverlayOpacity = {}\n\
             # Picture: the whole touch screen. Track: only the course map's track, heads and timer over the 3D view\n\
             # (the touch screen is kept on the game's whole-course map while it shows). F9 cycles Off, Picture, Track.\n\
             MapOverlayStyle = {}\n\
             # Widescreen mod, races: Yes puts the HUD (item box, place, laps) against the edges of the wider screen;\n\
             # No keeps it where the DS draws it, around the middle.\n\
             HudToEdges = {}\n\
             \n\
             # Yes: start in fullscreen. F11 switches between window and fullscreen at any time.\n\
             Fullscreen = {}\n\
             \n\
             # Texture packs (GPU renderer): replace the game's textures with your own PNGs, e.g. hand-made or upscaled.\n\
             # 1. Set DumpTextures to a folder and play: every texture the game shows is saved once as <id>.png.\n\
             # 2. Edit or upscale the PNGs you want (whole-number size factors 1-8, same file names).\n\
             # 3. Put them in a folder, set TexturePack to it, and empty DumpTextures again.\n\
             # Dumped textures come from your copy of the game: do not share them.\n\
             TexturePack = {}\n\
             DumpTextures = {}\n",
            if self.renderer == Renderer::Gpu { "GPU" } else { "Software" },
            self.scale.map_or("Auto".to_string(), |s| s.to_string()),
            if self.smooth { "Smooth" } else { "Sharp" },
            match self.layout { Layout::Stacked => "Stacked", Layout::SideBySide => "SideBySide", Layout::Combined => "Combined" },
            self.widescreen.name(),
            if self.map_overlay { "Yes" } else { "No" },
            self.map_overlay_size,
            self.map_overlay_opacity,
            if self.map_overlay_track { "Track" } else { "Picture" },
            if self.hud_to_edges { "Yes" } else { "No" },
            if self.fullscreen { "Yes" } else { "No" },
            path(&self.texture_pack),
            path(&self.dump_textures),
        );
        let yn = |v| if v { "Yes" } else { "No" };
        text += &format!("\nVsync = {}\nSingleScreen = {}\nSwapScreens = {}\nGap = {}\nWindowSize = {}\nFPS = {}\nFPSPosition = {}\nFrameLimiter = {}\nSpeed = {}\nVolume = {}\nMute = {}\nDeadzone = {}\nTouchMouse = {}\nVerbose = {}\n\
             # DisplaySync = Yes paces the game at a 60/120/240 Hz display's own rate (up to 1% faster), so motion is even.\n\
             DisplaySync = {}\n\
             \n# TestSave = Yes plays a separate copy of your save with everything unlocked (F10 > System); No: your save.\n\
             TestSave = {}\n\
             # AchievementPopups = No hides the notice when an achievement is earned (F10 > Achievements).\n\
             AchievementPopups = {}\n\
             # Accuracy = Yes: exact DS hardware timing (slower, built-in mods off), for comparing with a DS.\n\
             Accuracy = {}\n\
             # Online play: the DNS address of another Nintendo WFC replacement server; empty = WiiLink WFC.\n\
             WfcDns = {}\n\
             # Split screen, players 1-4: Auto (the next to press a button), Keyboard or a controller (F10 > Controller).\n\
             PlayerOrder = {}\n\
             # A Joy-Con (L) and (R) together as one controller (No: each plays alone, held sideways).\n\
             JoyConPairs = {}\n\
             # The console language: English, French, German, Spanish or Italian with the European version of the\n\
             # game (the USA version is English only). Applied the next time the game starts.\n\
             Language = {}\n\
             # ROM hack to play: a patch file (.xdelta, .bps or .ips) in the romhacks folder next to this file, or\n\
             # empty for the game itself. Starting MKDSrust builds the patched game once (several minutes).\n\
             RomHack = {}\n",
            yn(self.vsync), yn(self.single_screen), yn(self.swap_screens), self.gap, self.window_size,
            yn(self.fps), self.fps_position, yn(self.frame_limiter), self.speed, self.volume, yn(self.mute), self.deadzone, yn(self.touch_mouse), yn(self.verbose), yn(self.display_sync), yn(self.test_save), yn(self.achievement_popups), yn(self.accuracy),
            self.wfc_dns.map(|ip| ip.to_string()).unwrap_or_default(), self.player_order.join(", "), yn(self.joycon_pairs), self.language.name(), self.rom_hack.as_deref().unwrap_or(""));
        text += &format!(
            "# On-screen DS buttons for touch screens: Auto (Android always, elsewhere after the first touch), On or Off.
             # Touching the bottom DS screen is always the stylus. Size 50-200 %, opacity 10-100 %.
             TouchControls = {}
TouchSize = {}
TouchOpacity = {}
             # Android: Auto (turn with the device), Portrait or Landscape.
             Orientation = {}
",
            self.touch_controls.name(), self.touch_size, self.touch_opacity, self.orientation.name());
        if let Some(mods) = &self.mods {
            text += &format!(
                "\n# Built-in mods that are switched on, separated by commas (e.g. widescreen), or None.\n\
                 # The game's F10 menu (Mods) and the launcher set this; without the line online play is on.\n\
                 Mods = {}\n",
                if mods.is_empty() { "None".to_string() } else { mods.join(", ") }
            );
        }
        text
    }

    /// The settings a new `settings.txt` starts with: the defaults, except on a Steam Deck, where the game fills the
    /// 1280x800 screen with both DS screens side by side (2.5x, against 2.08x stacked). Presentation only.
    pub fn first_time() -> Self {
        let mut s = Self::default();
        if steam_deck() {
            s.fullscreen = true;
            s.layout = Layout::SideBySide;
        }
        s
    }

    /// Reads `path`, writing the defaults there first when it does not exist yet.
    pub fn load_or_create(path: &std::path::Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = Self::first_time();
                s.save(path)?;
                Ok(s)
            }
            Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        }
        std::fs::write(path, self.to_text()).map_err(|e| format!("Cannot write {}: {e}", path.display()))
    }
}

/// Running on a Steam Deck: Steam sets `SteamDeck=1` in Gaming Mode; in Desktop Mode the board says so
/// (Valve's Jupiter, LCD, and Galileo, OLED).
pub fn steam_deck() -> bool {
    if std::env::var("SteamDeck").as_deref() == Ok("1") {
        return true;
    }
    let read = |f: &str| std::fs::read_to_string(format!("/sys/devices/virtual/dmi/id/{f}")).unwrap_or_default();
    cfg!(target_os = "linux")
        && read("board_vendor").trim() == "Valve"
        && matches!(read("product_name").trim(), "Jupiter" | "Galileo")
}

/// The game's exit code for "Restart into it" (F10 > System > ROM hacks): the launcher starts the chosen game.
pub const RESTART_EXIT_CODE: i32 = 75;

/// Where ROM-hack patches go: `romhacks/` beside `settings.txt`.
pub fn romhacks_dir(settings_dir: &std::path::Path) -> PathBuf {
    settings_dir.join("romhacks")
}

/// The patch files in a `romhacks/` folder, by name.
pub fn rom_hacks(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.rsplit_once('.').is_some_and(|(_, ext)| crate::patch::EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(ext))))
        .collect();
    v.sort_by_key(|n| n.to_ascii_lowercase());
    v
}

/// `settings.txt` in the same folder as `controls.txt`.
pub fn default_path() -> Option<PathBuf> {
    crate::controls::default_path().map(|p| p.with_file_name("settings.txt"))
}

/// Use the same platform directory selection as controls/settings, under the game name.
pub fn save_folder() -> Option<PathBuf> {
    default_path()?.parent().map(crate::paths::saves_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widescreen_round_trips() {
        for w in Widescreen::ALL {
            let s = Settings { widescreen: w, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_text()).unwrap().widescreen, w);
            assert_eq!(w.margin() % 8, 0);
        }
        assert_eq!(Settings::parse("Widescreen = 16:9").unwrap().widescreen.margin(), 40);
        assert!(Settings::parse("Widescreen = 4:3").is_err());
        assert_eq!(Settings::default().widescreen, Widescreen::Off);
        let s = Settings { map_overlay: true, map_overlay_size: 60, map_overlay_opacity: 70, ..Settings::default() };
        let back = Settings::parse(&s.to_text()).unwrap();
        assert_eq!((back.map_overlay, back.map_overlay_size, back.map_overlay_opacity), (true, 60, 70));
        let t = Settings { map_overlay_track: true, ..Settings::default() };
        assert!(Settings::parse(&t.to_text()).unwrap().map_overlay_track);
        let w = Settings { wfc_dns: Some("10.1.2.3".parse().unwrap()), ..Settings::default() };
        assert_eq!(Settings::parse(&w.to_text()).unwrap().wfc_dns, w.wfc_dns);
        assert_eq!(Settings::parse(&Settings::default().to_text()).unwrap().wfc_dns, None, "WiiLink WFC by default");
        let o = Settings { player_order: vec!["keyboard".into(), "auto".into(), "030000005e040000e002000000000000/1".into(), "joycon-pair/0".into()], joycon_pairs: false, ..Settings::default() };
        assert_eq!(Settings::parse(&o.to_text()).unwrap(), o);
        assert_eq!(Settings::parse("PlayerOrder = Keyboard").unwrap().player_order, ["keyboard", "auto", "auto", "auto"]);
        assert!(Settings::parse("WfcDns = nonsense").is_err());
        assert!(Settings::default().hud_to_edges, "the HUD goes to the edges by default");
        let h = Settings { hud_to_edges: false, ..Settings::default() };
        assert!(!Settings::parse(&h.to_text()).unwrap().hud_to_edges);
        assert!(Settings::parse("MapOverlaySize = 90").is_err());
    }

    #[test]
    fn defaults_round_trip_and_values_parse() {
        let d = Settings::default();
        assert_eq!(Settings::parse(&d.to_text()).unwrap(), d);
        let s = Settings::parse("renderer = software\nScale=3\nfilter = SMOOTH\nLayout = SideBySide\nFullscreen = yes\nTexturePack = C:\\packs\\hd\n").unwrap();
        assert_eq!(s.renderer, Renderer::Software);
        assert_eq!(s.scale, Some(3));
        assert!(s.smooth && s.fullscreen);
        assert_eq!(s.layout, Layout::SideBySide);
        let c = Settings { layout: Layout::Combined, ..Settings::default() };
        assert_eq!(Settings::parse(&c.to_text()).unwrap().layout, Layout::Combined);
        assert_eq!(Settings::parse("Layout = combined").unwrap().layout, Layout::Combined);
        assert_eq!(s.texture_pack, Some(PathBuf::from("C:\\packs\\hd")));
        assert_eq!(Settings::parse(&s.to_text()).unwrap(), s);
        assert_eq!(Settings::parse("Scale = auto").unwrap().scale, None);
        assert_eq!(Settings::default().scale, None, "the default is the sharpest that fits the window");
        assert_eq!(Settings::parse("").unwrap(), Settings::default(), "an empty file means the defaults");
    }

    #[test]
    fn language_round_trips() {
        assert_eq!(Settings::default().language, Language::English);
        for l in Language::ALL {
            let s = Settings { language: l, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_text()).unwrap().language, l);
        }
        assert_eq!(Settings::parse("Language = français").unwrap().language, Language::French);
        assert_eq!(Settings::parse("Language = de").unwrap().language, Language::German);
        assert!(Settings::parse("Language = Klingon").is_err());
        assert_eq!(Language::Spanish.code(), 5);
        let h = Settings { rom_hack: Some("CTGP Nitro 1.0.xdelta".into()), ..Settings::default() };
        assert_eq!(Settings::parse(&h.to_text()).unwrap().rom_hack, h.rom_hack);
        assert_eq!(Settings::parse("RomHack = ").unwrap().rom_hack, None);
    }

    #[test]
    fn overlay_values_round_trip_and_unknown_keys_are_ignored() {
        let text = "Vsync=off\nSingleScreen=yes\nSwapScreens=yes\nGap=32\nWindowSize=3\nFPS=yes\nFPSPosition=3\nFrameLimiter=no\nSpeed=200\nVolume=42\nMute=yes\nDeadzone=25\nTouchMouse=no\nVerbose=yes\nFuturePreference=1";
        let s = Settings::parse(text).unwrap();
        assert!(!s.vsync && s.single_screen && s.swap_screens && s.fps && s.mute && s.verbose);
        assert!(!s.frame_limiter && !s.touch_mouse);
        assert_eq!((s.gap,s.window_size,s.fps_position,s.speed,s.volume,s.deadzone),(32,3,3,200,42,25));
        assert_eq!(Settings::parse(&s.to_text()).unwrap(),s);
        for text in ["Speed=0", "Volume=101", "Deadzone=100", "Gap=193", "WindowSize=0", "FPSPosition=4"] { assert!(Settings::parse(text).is_err(), "{text}"); }
        assert!(!Settings::default().fps);
    }

    #[test]
    fn touch_controls_round_trip() {
        let s = Settings { touch_controls: TouchControls::On, touch_size: 150, touch_opacity: 60, ..Settings::default() };
        assert_eq!(Settings::parse(&s.to_text()).unwrap(), s);
        assert_eq!(Settings::parse("TouchControls = off").unwrap().touch_controls, TouchControls::Off);
        assert_eq!(Settings::parse("Orientation = landscape").unwrap().orientation, Orientation::Landscape);
        assert!(Settings::parse("Orientation = sideways").is_err());
        let o = Settings { orientation: Orientation::Portrait, ..Settings::default() };
        assert_eq!(Settings::parse(&o.to_text()).unwrap(), o);
        for text in ["TouchControls = maybe", "TouchSize = 10", "TouchOpacity = 0"] { assert!(Settings::parse(text).is_err(), "{text}"); }
        assert!(TouchControls::On.shown(false) && !TouchControls::Off.shown(true) && TouchControls::Auto.shown(true));
        assert_eq!(TouchControls::Auto.shown(false), cfg!(target_os = "android"));
    }

    #[test]
    fn mods_round_trip_and_default_to_the_build() {
        assert_eq!(Settings::default().mods, None);
        assert_eq!(Settings::default().mods_on(), vec!["online".to_string()]);
        assert!(Settings::parse("Mods = None").unwrap().mods_on().is_empty());
        assert!(Settings::default().map_overlay_track);
        assert_eq!(Settings::parse(&Settings::default().to_text()).unwrap().mods, None, "no line: the build's mods");
        assert_eq!(Settings::parse("Mods = Widescreen, couch,widescreen").unwrap().mods, Some(vec!["couch".into(), "widescreen".into()]));
        assert_eq!(Settings::parse("Mods = None").unwrap().mods, Some(vec![]));
        assert_eq!(Settings::parse("Mods =").unwrap().mods, Some(vec![]));
        for mods in [vec![], vec!["widescreen".to_string()]] {
            let s = Settings { mods: Some(mods), ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_text()).unwrap(), s);
        }
    }

    #[test]
    fn mistakes_name_the_line() {
        for (text, expect) in [
            ("Scale = 9", "line 1: Scale must be 1-8 or Auto"),
            ("Renderer = gpu\nRenderer = vulkan", "line 2: Renderer must be GPU or Software"),

            ("Fullscreen", "line 1: expected"),
        ] {
            let e = Settings::parse(text).unwrap_err();
            assert!(e.starts_with(expect), "{e}");
        }
    }
}

