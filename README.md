<p align="center">
  <a href="https://mkdsrust.com"><img src="assets/branding/logo.png" alt="MKDSrust" width="640" /></a>
</p>

# MKDSrust: Mario Kart DS native PC port 

<p align="left"><a  href="https://recomplauncher.com/game/mkdsrust">
  <picture><source media="(prefers-color-scheme: dark)" srcset="https://recomplauncher.com/assets/press/launcher/badge-light.svg">
  <img alt="Get it on RecompLauncher" src="https://recomplauncher.com/assets/press/launcher/badge-dark.svg" height="30"></picture></a>
</p>

**Play Mario Kart DS natively on Windows and Linux, in widescreen, and mod it.**

MKDSrust is a static recompilation and decompilation of **Mario Kart DS** in Rust. It turns your own dumped
**Mario Kart DS (USA or Europe, revision 0)** ROM into a native Windows or Linux game. It is not an emulator: MKDSrust
translates the game's code into Rust on your PC and compiles it, with native graphics, audio and input. Races play
exactly like the DS (frame for frame with exact timing).

- **Download, choose your ROM, play.** The first time you start [MKDSrust](https://github.com/CameronStorer/MKDSrust/releases/latest)
  it asks for your ROM and builds the game (no Visual Studio, no Rust install); then the game starts. From then on
  MKDSrust starts the game directly, and it never asks for your ROM again, not even after an update.
- **Everything else is in the game's F10 menu**, and the game plays exactly like the DS, with online play switched on: graphics,
  controls, controller, audio, saves, and the built-in mods, which apply the next time you play.
  [Widescreen](Mods/widescreen): 16:10, 16:9 or 21:9, the race HUD at the screen edges, a track-and-heads map
  overlay, and the **Combined** layout that puts the whole game in one widescreen picture.
  [Online play](Mods/online) (on by default): the game's Nintendo WFC menu, through WiiLink WFC.
  [Local network play](Mods/lan): race PCs on your network as nearby DS consoles.
  [Couch](Mods/couch) (experimental): split screen for 2-4 players, one controller each.
  [Camera](Mods/camera): zoom out and hold Y for a rear view.
- **Achievements**: 30 of them, from your first trophy to three stars in every cup, read from your own save (so
  what you already earned counts) and listed in **F10 > Achievements**, with a notice when you earn one.
- **On [RecompLauncher](https://recomplauncher.com/game/mkdsrust)** too: it sets MKDSrust up from your ROM, keeps it
  updated and starts it, also in its Big Picture mode (the game then starts full screen).
- **Readable source** for reading and modding the code: `MKDSrust --readable-source <folder>` writes the Rust
  generated for your copy of the game, with real function and field names, and its assets. It is separate from the
  game's own build.

| Widescreen mod, Combined layout (16:9) | The original two screens |
|---|---|
| <img src="docs/screenshots/widescreen-race.jpg" alt="Mario Kart DS running natively on PC in 16:9 widescreen: Figure-8 Circuit with the track map overlay" width="560" /> | <img src="docs/screenshots/original-race.jpg" alt="The same race in the original stacked DS layout" width="187" /> |

Screenshots from a build of the author's own cartridge. MKDSrust ships no game data; yours is built from your own dump.

Additionally, check out [MegaManNeo's YouTube review](https://www.youtube.com/watch?v=N_28Rr3vl5U)!

## Status

| Part | Status |
|---|---|
| **Recompilation**: the whole game runs natively | ✅ Complete. All 12,736 functions translated; exact mode matches the DS frame for frame. |
| **Decompilation**: functions named and typed | ✅ Complete in scope (99.5% of 9,496 functions; ARM7 and online code excluded). |
| **MKDSrust and mods** | ✅ Released ([latest](https://github.com/CameronStorer/MKDSrust/releases/latest)). Widescreen 1.3 adds the Combined layout: the whole game in one widescreen picture. |
| **Readable Rust**: plain Rust without the simulated DS | 🟡 In progress. Since 2.4.0, one Rust file per original source file, real names throughout, and 10,149 functions as plain Rust without the simulated DS processor (4,978 in 2.2.1). Since 2.4.1, signatures take only their real parameters (r0-r3), and 5,201 pointers are typed with a struct (3,321 before). Next: stack slots as named locals, more struct types. |
| **MKDSrust Toolbox** (asset editor) | ⏸ Paused. |

Where this is going: **[the roadmap](docs/ROADMAP.md)**, MKDSrust as the complete modding tool for Mario Kart DS.

**Android, ready to play:** download `MKDSrust-android-usa.apk` or `MKDSrust-android-europe.apk` (match your cartridge's version) from the [latest release](https://github.com/CameronStorer/MKDSrust/releases/latest) and install it. It holds the game's code but none of its data: on the first start it asks for your own ROM. Tap *Find my ROM* and pick the `.nds` in your Files app (or open it there with *Open with > Mario Kart DS*, or share it to the app). It checks the cartridge and prepares the game from it in a few seconds, once.

**Android, built on your PC (experimental):** download `MKDSrust-android-builder-windows-x64.zip` (Windows) or `MKDSrust-android-builder-linux-x64.tar.gz` (Linux) from the [latest release](https://github.com/CameronStorer/MKDSrust/releases/latest), extract it, and run `build-android.bat` / `./build-android.sh` (they are also in the normal download). They make the game as an app for your own phone from your own dump, on your PC, then install it over USB or Wi-Fi: on-screen DS buttons, the touch screen as the stylus, controllers, portrait or landscape. See [docs/ANDROID.md](docs/ANDROID.md).

**Linux handhelds (experimental):** for PortMaster devices such as the TrimUI Smart Pro, `portmaster/build.sh` turns a
game folder built from your own dump into a port (aarch64, OpenGL ES through SDL2), in Docker on your PC; copy its
`ports/` to the device. See [portmaster/README.md](portmaster/README.md).

Windows and Linux both have a release; a Linux build plays the same race frame for frame as the Windows build. A macOS (Apple silicon) package is experimental and untested on a real Mac: see `README.txt` inside it.

## Quick start

1. Download `MKDSrust-windows-x64.zip` (Windows) or `MKDSrust-linux-x64.tar.gz` (Linux) from the
   [latest release](https://github.com/CameronStorer/MKDSrust/releases/latest) and extract it anywhere.
   Nothing else to install: MKDSrust downloads its own Rust compiler and its version's precompiled runtime.
   If SmartScreen or an antivirus warns about it, see [Antivirus warnings](docs/ANTIVIRUS.md) (a false positive:
   MKDSrust is not code-signed). `SHA256SUMS.txt` on the release page lets you check your download.
2. Run `MKDSrust.exe` (Linux: `./MKDSrust`) and choose your ROM (`.nds`, or a `.zip` with it), or drop it on the
   window. A `.nds` next to MKDSrust is used without asking. The first build compiles only the code generated from
   your ROM (several minutes); the game starts when it is done.
3. Press **F10** in the game for settings and the built-in mods (Mods tab). Next time, `MKDSrust` starts the game
   directly. After an update it builds again from the copy of your ROM it kept, then starts the game.

### Steam Deck

The easiest way is [RecompLauncher](https://recomplauncher.com/game/mkdsrust): it sets MKDSrust up and starts it in
its Big Picture mode, full screen, with your controller.

Without it: in Desktop Mode, extract `MKDSrust-linux-x64.tar.gz` (for example into your home folder) and run
`MKDSrust` once to build (keep the Deck on power; the first build takes a while on its four cores). Then add
`MKDSrust` to Steam (**Steam > Games > Add a Non-Steam Game to My Library**) and play it from Gaming Mode. On a Deck
the game starts with both screens side by side. Setup needs no terminal, no packages and no developer mode.

For split screen on one Deck switch on **Couch**; to race other PCs or Decks on your network switch on
**Local network play** (both in the game's F10 menu > Mods).

**ARM64 Linux handhelds (through FEX):** the x86-64 Linux build runs under FEX, but ALSA may try the host's ARM64
PipeWire plugin. From 2.0.3 the game then starts without sound instead of not starting. For sound, point ALSA at an
x86-64 PulseAudio plugin, such as Steam Runtime's (`ALSA_CONFIG_PATH`, `ALSA_PLUGIN_DIR`, `PULSE_SERVER`); see
[issue #3](https://github.com/CameronStorer/MKDSrust/issues/3) for a working setup.

## Instructions

### Requirements

| Requirement | Details |
|---|---|
| Game | Your clean, self-dumped cartridge ROM, revision **0**: USA (code **AMCE**) or Europe (code **AMCP**, since 2.5.0). Mods are made for the USA version |
| Windows | Windows 10/11 64-bit; the release prepares a private portable GNU Rust toolchain |
| Windows development | Rust 1.96.0; MSVC builds of MKDSrust require Visual Studio C++ Build Tools |
| Linux | x86_64, glibc 2.31 or newer (Ubuntu 20.04+, Debian 11+, Fedora 32+, SteamOS 3). MKDSrust installs its own Rust and the precompiled runtime; no system packages needed (without the precompiled runtime: a C compiler, pkg-config, ALSA and udev development packages). |
| Linux development | Stable Rust, C/C++ toolchain, pkg-config, ALSA, udev, X11/Wayland and xkbcommon development libraries |
| macOS | Stable native Rust toolchain and Apple command line tools; untested |
| Resources | About 5 GB free disk space (2-3 GB of it is a build cache you can clear in F10 > System; Android builds need about 3 GB more); 8 GB RAM recommended; internet for the first build |

For development builds, install Rust from [rustup.rs](https://rustup.rs), then reopen your terminal.
Build on the OS where you intend to play; generated executables are platform specific.

### MKDSrust from source

Most players should use the [release download](#quick-start). To build MKDSrust yourself:

```powershell
cargo build --release --locked --manifest-path launcher/Cargo.toml
.\launcher\target\release\MKDSrust.exe
```

`MKDSrust` is the one program players start:

| Command | What it does |
|---|---|
| `MKDSrust` (or `--play`) | Starts the game; builds it first when it is missing or from another version (asking for the ROM only when there is no copy) |
| `MKDSrust <rom.nds or .zip>` | The same, with this ROM (also what dropping a ROM on the program does) |
| `MKDSrust --prepare [--rom=<file>]` | RecompLauncher's setup step: builds without a window, printing `progress` lines; `progress 1 Already built` when nothing changed |
| `MKDSrust --readable-source <folder> [--rom=<file>]` | The readable Rust generated from your ROM and its assets, without building the game |
| `MKDSrust --export-runtime <folder>` | The precompiled runtime for this version (release CI) |

An install keeps the built game in `Game/`, your saves in `Saves/` and everything technical (settings, toolchain,
build cache, the copy of your ROM, `logs/build.log`) in `System/`. You can also start the game by double-clicking
`Mario Kart DS.exe` in `Game/` (Linux: `./game`). Rebuilding updates the game in place and keeps your saves.

Release downloads need no source checkout, Rust installation, or Visual Studio. MKDSrust embeds an allowlisted
compressed archive of `build_tool`, `native_game`, the address dictionary and `Mods/`, and extracts a versioned copy
in its data folder. No ROM, extracted assets, generated workspace or compiled game is embedded. Rust 1.96.0 GNU
components are downloaded from the official Rust distribution server and checked against its SHA-256 files;
downloads support retry and resume.

### Command-line build and play

From the repository root on Windows:

```bat
build.bat "C:\path\to\game.nds"
play.bat
```

Double-clicking `build.bat` prompts for the ROM. `mkds.bat` provides a menu for play,
building, controls and display settings.

On Linux or macOS:

```sh
sh build.sh "/path/to/game.nds"
sh play.sh
```

The default output is `builds/mkds/`: the verified `play` launcher, game executable,
extracted assets, generated source and manifest. Windows executables use `.exe`.
Pass a second argument to the build script for a custom empty output folder.
Initial compilation takes time; subsequent builds use cached results.

Normal builds use native, budget-free timing and native FS, ARM7, time and sound services.
For exact instruction timing, rebuild with `--timing exact`; set `MKDS_HW_FS`,
`MKDS_HW_ARM7`, `MKDS_HW_TIME` and `MKDS_HW_SND` to `exact` at runtime.
**F10 > System > Exact DS hardware timing** (`Accuracy = Yes`) sets those runtime switches at the next start; exact
instruction timing also needs an exact build.

### Controls and settings

| Keyboard | Action |
|---|---|
| Z / X | Accelerate or confirm / brake or back |
| S / A | Hop or drift / use item |
| Arrow keys | Steering and menus |
| C / V | DS X / Y |
| Enter / Right Shift | Start / Select |
| Left mouse on lower screen | Touch input |
| F11 | Toggle fullscreen |
| Esc | Pause menu: Resume, Settings, Quit (the game waits) |
| F10 | Settings menu (the game keeps running) |

Controllers support the D-pad or left stick, bottom/right face buttons for A/B,
left/right bumpers for item/drift, and Start/Select. Connect before launch.
Press the **right stick** in for the pause menu (Resume, Settings, Quit). The F10 menu works with a controller too:
up/down to move, A to choose, left/right to change a value, LB/RB for tabs, B to close.
Rebind in the game's F10 menu (Controls, Controller) or edit `controls.txt`.

Xbox, PlayStation (PS4, PS5 DualSense and DualSense Edge), Switch Pro and most other pads work through the SDL
controller database built into the game, over USB or Bluetooth. F10 > Controller lists each connected pad and says
whether its buttons are known, with its GUID. If a pad shows **NOT MAPPED**, make a mapping line
for it (for example with the [SDL2 Gamepad Tool](https://generalarcade.com/gamepadtool/)) and put it in a file
named `gamecontrollerdb.txt` next to `controls.txt`; the game reads it at start. The line must begin with the GUID
the game shows for that pad. If Steam is running, its Steam Input can hide or rename a PlayStation pad: turn off
PlayStation Configuration Support for the game, or add the game to Steam.

| Platform | Folder for `controls.txt` and `settings.txt` |
|---|---|
| Windows | `%APPDATA%\MKDS Native Builder\` |
| Linux | `~/.config/mkds-native-builder/` |
| macOS | `~/Library/Application Support/MKDS Native Builder/` |

| Setting | Essential options |
|---|---|
| Renderer | GPU (default) or Software |
| Scale | Auto (default, up to 4x) or 1–8; 1 keeps the original resolution |
| Filter | Sharp or Smooth |
| Layout | Stacked or SideBySide |
| Fullscreen | No or Yes |

For one launch, pass options such as `play.bat --scale 1`, `--mute` or `--stats`.
GPU texture replacement: set `DumpTextures` to a folder in `settings.txt`, play to
collect PNGs, then set `TexturePack` to your replacement folder and clear `DumpTextures`.
Keep filenames; replacement dimensions must be an integer multiple from 1–8 of the original.

### Save files

Progress saves automatically in `Saves/<original ROM sha1>.sav`. **F10 > System > Saves** shows what the save holds
(Grand Prix trophies and grades, unlocked cups, characters, karts and Mirror, missions, time trials) and can:

- **Import** a melonDS or flashcart `.sav`, a DeSmuME `.dsv` (its footer is removed) or a save from an earlier
  MKDSrust install: put it in `Saves/import/` and choose it. It is checked first, and it becomes your save the next
  time you start the game; your current save is copied to `Saves/backup/` before it is replaced. This works with a
  controller too.
- **Export** your save as a raw `.sav` that emulators and flashcarts read, into `Saves/export/`.
- **Play with everything unlocked**: a separate test save, `Saves/<sha1>.unlocked.sav`, made from yours with every
  cup in every class, Mirror, all karts and the four secret characters unlocked (`TestSave = Yes`). Records are not
  changed, and your own save is never touched: switch it off to go back.

A flat 256 KiB `save.sav` beside the executable is imported if no user save exists.
`MKDS_SAVE=off` disables saving; `MKDS_SAVE=<path>` chooses another file.
Record/replay sessions use blank in-memory saves.

## Legal

You must own the game and dump your cartridge yourself. No Nintendo code, assets or
ROMs are included or downloaded; translation and extraction happen locally.
Generated source, extracted assets and built games are for personal use only and must
not be shared, including dumped game textures.

MKDSrust is not affiliated with or endorsed by Nintendo. Nintendo, Mario Kart DS and
all other trademarks belong to their respective owners.

## Community projects

- [MKDSrust-Couch](https://github.com/vbinot100/MKDSrust-Couch) by vbinot100: local split-screen multiplayer for 2-4
  players on one screen (made for the Steam Deck), with a shared map, rear-view camera and adjustable zoom. Now
  built into MKDSrust as the Couch and Camera mods.

## Credits

- [vbinot100](https://github.com/vbinot100) ([MKDSrust-Couch](https://github.com/vbinot100/MKDSrust-Couch)): the
  Couch split-screen multiplayer (local wireless between the players' games, shared map, guests' sound, microphone
  on a button) and the Camera mod (zoom, rear view); and two generator fixes: a Thumb switch table cut short by a
  guard that was not its bound, and the missing mission 1-2 code entry point.
- [DS-Kart-Recompiled](https://github.com/AlonsoTlol/DS-Kart-Recompiled) (MIT): the protocol layouts Couch's
  wireless and microphone services follow, and the access-point design of online play
  ([notice](LICENSES/DS-Kart-Recompiled-MIT.txt)).
- [WiiLink WFC](https://wfc.wiilink.ca) ([source](https://github.com/WiiLink24/wfc-server)): the community Nintendo WFC
  replacement that online play connects to.
- [RecompLauncher](https://recomplauncher.com): installs, builds and starts MKDSrust from its catalog.

- [Wiicompiled](https://github.com/patchzyy/Wiicompiled): static recompilation and platform design inspiration.
- [Wheel Wizard](https://github.com/TeamWheelWizard/WheelWizard): launcher workflow inspiration.
- [GBATEK](https://problemkaputt.de/gbatek.htm), [melonDS](https://github.com/melonDS-emu/melonDS) and [DeSmuME](https://github.com/TASEmulators/desmume): public hardware and architecture references.
- [N64Recomp](https://github.com/N64Recomp/N64Recomp), [ultramodern / N64ModernRuntime](https://github.com/N64Recomp/N64ModernRuntime), [RT64](https://github.com/rt64/rt64) and [aurora](https://github.com/encounter/aurora): translation, native service and presentation references.
- [tylzars/mkds](https://github.com/tylzars/mkds): the matching C decompilation (MIT); function names, struct layouts and signatures were cross-checked against it. No code was copied.
- [ds-decomp](https://github.com/AetiasHax/ds-decomp) and public MKDS mapping research: research references; reference status does not grant permission to copy code.
- Rust and dependency authors, including wgpu, eframe/egui and corosensei, and dictionary and verification contributors.

## License

Project code is [GPL-3.0-or-later](LICENSE); this license does not cover Nintendo material or ROM-derived output.

## Documentation

See [the documentation](https://mkdsrust.com/docs/) for technical details,
research, verification procedures and the roadmap.

Mods: [mkdsrust.com/mods](https://mkdsrust.com/mods) and [`Mods/`](Mods/README.md) (official, and community ones reviewed through pull requests).

Portable Windows installs keep data next to MKDSrust.exe; see [README.txt](README.txt) for storage, migration and fallback details.
