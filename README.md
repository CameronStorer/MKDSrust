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
**Mario Kart DS (USA, revision 0)** ROM into a native Windows or Linux game. It is not an emulator: the launcher
translates the game's code into Rust on your PC and compiles it, with native graphics, audio and input. Races play
exactly like the DS (frame for frame in accuracy mode).

- **Download, pick your ROM, play.** The [launcher](https://github.com/CameronStorer/MKDSrust/releases/latest)
  sets everything up itself: no Visual Studio, no Rust install. After the first build your ROM is not needed again.
- **Vanilla first, mods built in.** A build plays exactly like the DS. The built-in mods ship inside the game: switch
  them on in the game's F10 menu (Mods) or the launcher, and they apply the next time you play, no rebuild.
  [Widescreen](Mods/widescreen): 16:10, 16:9 or 21:9, the race HUD at the screen edges, a track-and-heads map
  overlay, and the **Combined** layout that puts the whole game in one widescreen picture.
  [Couch](Mods/couch) (experimental): split screen for 2-4 players, one controller each.
  [Camera](Mods/camera): zoom out and hold Y for a rear view.
- **Also on [RecompLauncher](https://recomplauncher.com/game/mkdsrust):** Build and Launch MKDSrust there and it will
  update and start MKDSrust for you (`recomplauncher.json`).
- **Readable source.** Every build includes the generated Rust for your copy of the game, with real function
  and field names.

| Widescreen mod, Combined layout (16:9) | The original two screens |
|---|---|
| <img src="docs/screenshots/widescreen-race.jpg" alt="Mario Kart DS running natively on PC in 16:9 widescreen: Figure-8 Circuit with the track map overlay" width="560" /> | <img src="docs/screenshots/original-race.jpg" alt="The same race in the original stacked DS layout" width="187" /> |

<p align="center"><img src="docs/screenshots/launcher.png" alt="The MKDSrust launcher: choose your ROM, build, play" width="640" /></p>

Screenshots from a build of the author's own cartridge. MKDSrust ships no game data; yours is built from your own dump.

## Status

| Part | Status |
|---|---|
| **Recompilation**: the whole game runs natively | ✅ Complete. All 12,736 functions translated; exact mode matches the DS frame for frame. |
| **Decompilation**: functions named and typed | ✅ Complete in scope (99.5% of 9,496 functions; ARM7 and online code excluded). |
| **Launcher and mods** | ✅ Released ([latest](https://github.com/CameronStorer/MKDSrust/releases/latest)). Widescreen 1.3 adds the Combined layout: the whole game in one widescreen picture. |
| **Readable Rust**: plain Rust without the simulated DS | 🟡 In progress. 39% of functions have real parameters and 20% no longer use the simulated CPU. Now testing a route that runs converted code directly on the game's memory. |
| **MKDSrust Toolbox** (asset editor) | ⏸ Paused. |

Where this is going: **[the roadmap](docs/ROADMAP.md)**, MKDSrust as the complete modding tool for Mario Kart DS.

Windows and Linux both have a release launcher; a Linux build plays the same race frame for frame as the Windows build. macOS is untested.

## Quick start

1. Download `MKDSrust-windows-x64.zip` (Windows) or `MKDSrust-linux-x64.tar.gz` (Linux) from the
   [latest release](https://github.com/CameronStorer/MKDSrust/releases/latest) and extract it anywhere.
   Nothing else to install: the launcher downloads its own Rust compiler and its version's precompiled runtime.
   If SmartScreen or an antivirus warns about it, see [Antivirus warnings](docs/ANTIVIRUS.md) (a false positive:
   the launcher is not code-signed yet). `SHA256SUMS.txt` on the release page lets you check your download.
2. Run `MKDSrust.exe` (Linux: `./MKDSrust`) and follow **Setup**: choose your ROM, let it install its private toolchain, and build.
   The first build compiles only the code generated from your ROM (several minutes); later builds are cached.
3. Press **Play**. Switch on Widescreen under **Settings > Built-in mods**; it applies the next time you play.

### Steam Deck

1. In Desktop Mode, download `MKDSrust-linux-x64.tar.gz` from the latest release, extract it (for example into your
   home folder) and run `MKDSrust`. Setup needs no terminal, no packages and no developer mode.
2. Choose your ROM and build (keep the Deck on power; the first build takes a while on its four cores).
3. **Settings > Add to Steam** (quit Steam first: Steam menu > Exit). Back in Gaming Mode, *Mario Kart DS (MKDSrust)*
   is in your library, with Steam Input. On a Deck the game starts fullscreen with both screens side by side.

For split screen on one Deck switch on **Couch**; to race other PCs or Decks on your network switch on
**Local network play** (both in the game's F10 menu > Mods).

## Instructions

### Requirements

| Requirement | Details |
|---|---|
| Game | Your clean, self-dumped USA cartridge ROM, code **AMCE**, revision **0** |
| Windows launcher | Windows 10/11 64-bit; the release launcher prepares a private portable GNU Rust toolchain |
| Windows development | Rust 1.96.0; MSVC builds of the launcher require Visual Studio C++ Build Tools |
| Linux launcher | x86_64, glibc 2.31 or newer (Ubuntu 20.04+, Debian 11+, Fedora 32+, SteamOS 3). The launcher installs its own Rust and the precompiled runtime; no system packages needed (without the precompiled runtime: a C compiler, pkg-config, ALSA and udev development packages). |
| Linux development | Stable Rust, C/C++ toolchain, pkg-config, ALSA, udev, X11/Wayland and xkbcommon development libraries |
| macOS | Stable native Rust toolchain and Apple command line tools; untested |
| Resources | About 3 GB free disk space; 8 GB RAM recommended; internet for the first build |

For development builds, install Rust from [rustup.rs](https://rustup.rs), then reopen your terminal.
Build on the OS where you intend to play; generated executables are platform specific.

### Windows launcher from source

Most players should use the [release download](#quick-start). To build the launcher yourself:

1. Open a terminal in this checkout and build the launcher:

   ```powershell
   cargo build --release --locked --manifest-path launcher/Cargo.toml
   .\launcher\target\release\MKDSrust.exe
   ```

2. Follow **Setup**: welcome, ROM verification, portable toolchain installation, local build, then Home.
3. Keep the launcher open during building and playing. Choose **Play** when ready.
4. Use **Settings** and **Controls**, then **Save**; changes apply on the next launch.

The launcher checks ROM compatibility and verifies the bundle before play.
Rebuilding into a nonempty destination stages a sibling folder and switches only after success.

Release downloads need no source checkout, Rust installation, or Visual Studio. The launcher embeds
an allowlisted compressed archive of `build_tool`, `native_game`, the address dictionary and `Mods/`;
it extracts a versioned copy in its data folder. No ROM, extracted assets, generated workspace,
or compiled game is embedded. Rust 1.96.0 GNU components are downloaded from the official Rust
distribution server and checked against its SHA-256 files. Toolchain downloads support retry
and resume. Initial crate downloads still require internet access. A future release may provide
a separately downloadable archive of vendored lockfile dependencies for offline builds.

**Home** is the whole flow: choose your ROM, **Build**, **Play**, and **View source** (the readable Rust generated
from your ROM, a self-contained folder you can rebuild anywhere with `cargo build --release`). Each built game folder
lives in the install's `Game/` folder, next to `Saves/` (your saves) and `System/` (settings, toolchain, cache), and you
can also start it by double-clicking `Mario Kart DS.exe` (Linux: `./game`). Rebuilding updates the game in place and keeps your saves. **Settings > Built-in mods** lists the official
and community mods from [`Mods/`](Mods/README.md): every one ships inside the game, and its switch writes `Mods = ...`
in settings.txt, so no rebuild is needed (`mkds_builder --mod widescreen` chooses the ones on by default). After the
first build the launcher keeps a private copy of your ROM in `System/`, so moving or deleting the original
does not matter. **Advanced** offers system Rust, accuracy mode, rebuilding, logs, folders and the
older content packages (`.zip` mods: load order, *Create mod*, *Test in game*, *Pack*; also
`mkds_builder mod create|pack|install`). Settings and controls remain shared with the builder and game.
`MKDSrust.exe --smoke-test` saves all pages and setup stages to `release_shots/` and exits.
Keep the checkout for future builds. Logs appear in the launcher and are saved beside
`%APPDATA%\MKDS Native Builder\launcher.json` as `launcher-build.log`.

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
Launcher **Accuracy mode** sets those runtime switches; exact instruction timing also needs an exact build.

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
Rebind through the launcher or `mkds.bat`, or edit `controls.txt`.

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

Progress saves automatically in the data folder, as `saves/<original ROM sha1>.sav`.
The launcher's **Saves** card (on Home) shows what a save holds (Grand Prix trophies and grades, unlocked cups,
characters, karts and Mirror, missions, time trials) and can:

- **Import save…**: a melonDS or flashcart `.sav`, a DeSmuME `.dsv` (its footer is removed) or a save from an
  earlier MKDSrust install. It is checked first, and your current save is copied to `saves/backup/` before it is
  replaced. (New portable installs no longer copy data from the per-user folder; import your save instead.)
- **Export save…**: a raw `.sav` that emulators and flashcarts read.
- **Unlock all (for testing)**: makes a separate test save, `saves/<sha1>.unlocked.sav`, from yours with every
  cup in every class, Mirror, all karts and the four secret characters unlocked. Records are not changed, and your
  own save is never touched: switch between **My save** and **Test save** at any time.

A flat 256 KiB `save.sav` beside the executable is imported if no user save exists.
`MKDS_SAVE=off` disables saving; `MKDS_SAVE=<path>` chooses another file.
Record/replay sessions use blank in-memory saves.

**Profiles.** The **Play** card has a profile picker: each profile keeps its own settings (with its built-in mods),
controls, saves and online profile, in `System/profiles/<name>/` (the `System/` folder itself is **Default**, so
nothing moves for an existing install). A new profile starts with the current profile's settings and controls and no
saves. The game uses the chosen profile however it is started (launcher, desktop shortcut, Steam, or the game's own
program); the game itself and your ROM copy are shared.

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

See [the documentation](https://docs.mkdsrust.com) for technical details,
research, verification procedures and the roadmap.

Mods: [mkdsrust.com/mods](https://mkdsrust.com/mods) and [`Mods/`](Mods/README.md) (official, and community ones reviewed through pull requests).

Portable Windows installs keep data next to MKDSrust.exe; see [README.txt](README.txt) for storage, migration and fallback details.
