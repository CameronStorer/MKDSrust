# MKDSrust roadmap

**MKDSrust is the ultimate modding tool for Mario Kart DS.** Point it at your own cartridge dump and it builds, on your
computer: readable Rust source of the whole game, its assets in editable form, a native PC game, and mods that run on
PC and, where possible, back on a real DS, DSi or 3DS.

MKDSrust is a build script, not a distribution. It ships only its own code. Nintendo's code and assets never leave
your computer: everything game-derived is generated locally from your ROM.

_Status: draft of 2026-11-11, based on four research reports in [docs/research/](research/):
[community tools](research/community.md), [DS code injection](research/ds_injection.md),
[recompilation projects and their mod systems](research/recomp_mods.md), [app architecture and format libraries](research/tauri_formats.md)._

## Current focus (2026-12-06)

**A seamless native PC game, set up and started the same way everywhere, including through
[RecompLauncher](https://recomplauncher.com/game/mkdsrust).** Since 2.0.0 there is no launcher window: `MKDSrust`
asks for the ROM once, builds and starts the game, and from then on starts the game directly (after an update it
rebuilds from the copy of the ROM it kept, never asking again). Everything else is in the game's F10 menu, vanilla by
default. No paid services: code signing only through a free program.

**Then performance, before readability (2.0.1 onward).** Four-player split screen runs four copies of the game, so
the cost of the runtime around the generated code multiplies. 2.0.1 halves it (bus accesses, the geometry engine,
dispatch, the mixer, frame copies), with identical races. Next: generated code reaching guest RAM directly instead
of through a virtual call per access, then the readable-Rust work.

## Principles

0. **Vanilla first.** A build plays exactly like the DS; the built-in mods are switched on in the game's F10 menu
   (or RecompLauncher's settings) and apply at the next start. Windows, Linux (Steam Deck), and later Android.

1. **Your ROM, your machine.** We ship our tools; the game comes from your dump. Nothing derived from Nintendo is
   committed to this repository or published by it.
2. **Readable first.** The generated Rust should read like source code: real names, real types, structured control
   flow, no simulated CPU. Readability is what makes deep mods possible, for people and for the AI tools they use.
3. **Proven, not hoped.** Every change to how the game is generated must play a reference race identically (frame for
   frame in accuracy mode). Accuracy is our foundation.
4. **Pay only for what you use.** Everything heavy is an optional component with its size and time shown before you
   choose it. Nobody downloads a compiler they don't need.
5. **Everything everywhere, honestly labelled.** Mods target PC, DS hardware, or both, and the launcher says which.
6. **Learn from everyone.** We study every MKDS tool and recompilation project, reuse code where licenses allow, and
   credit it in [CREDITS.md](../CREDITS.md).

## The user's journey

1. Download the launcher (a few MB). Choose your ROM; it is checked first, always.
2. On the **Build** page, pick what you want, each with its download size and time:
   - **Source and assets** (default): readable Rust and extracted assets in about a minute, no compiler needed.
   - **Playable PC game**: compiles the native game (needs the Rust toolchain, downloaded once).
   - **Toolbox**: the asset editors, as a tab in the launcher.
   - **DS export**: the ARM toolchain for putting mods on real hardware.
3. Play on PC. Import a save from an emulator, flashcart or earlier install; or unlock everything for testing (on a copy
   of your save).
4. Make a mod: edit assets in the Toolbox tab, change code in the readable source, or install community mods.
5. Play it on PC. The launcher checks whether the mod also works on a DS.
6. Export it: a patched ROM or a shareable patch for DS, DSi, 3DS and emulators.

## Architecture

| Part | What it is | Ships as |
|---|---|---|
| Launcher | One native egui app with dockable panels (professional-tool layout): ROM, Build, Play, Mods, Toolbox and project tabs | Download (small, single program) |
| Generator | ROM machine code to readable Rust, names and types from our dictionary | Prebuilt, inside the launcher |
| Runtime | Native renderer, audio, input, file system; decoupling the game from DS hardware | Our source, compiled on the user's PC (prebuilt later) |
| Toolbox | Asset editors (models, tracks, textures, text, music) | Optional component, a launcher tab |
| Mod API | Hooks on named game functions and events; one mod source, two backends | Part of the source |
| PC backend | Mod compiled into the native game | With the game build |
| DS backend | Same mod compiled for the DS's ARM9 and injected into your ROM | Optional component |

## What the research changed

- **Code mods on real hardware are realistic, in DS mode.** The community injects compiled code into retail ROMs
  (NCPatcher, GPL-3.0; Garhoogin's RuntimeCodeModules for MKDS, public domain). Rust can target the DS's ARM9
  (`thumbv5te-none-eabi`, nightly). Turning MKDS into a DSi-mode game for its 16 MB is not realistic, so DSi and 3DS
  run mods in DS mode (flashcarts, TWiLight Menu++/nds-bootstrap), within the game's 4 MB budget.
- **Mod API shape**, from the best existing systems:
  - N64Recomp/Zelda64Recomp: hooks declared in code (replace, before, after, events, exports between mods), a
    `mod.toml` with dependencies and typed settings, conflicts detected before launch.
  - sm64coopdx: event-driven Lua with automatic settings menus and docs generated from the bindings.
  - Ship of Harkinian: "decision hooks" that change one game decision without replacing a whole function.
- **Distribution:** packages that are also valid Thunderstore packages; Thunderstore first, GameBanana second,
  mkdsrust.com as an index. Never host ROMs or patched `.nds` files. DS exports are BPS/xdelta patches against a
  hash-checked ROM (IPS cannot address MKDS's 32 MB).
- **Interoperate, don't rebuild:** Mario Kart Toolbox (MIT) is the maintained track editor (NKM/KCL); apicula (0BSD,
  Rust) converts DS models; ds-rom (MIT, Rust) rebuilds matching ROMs and is the base for our own injector.
- **We fill real gaps:** public symbol work targets the European version, so USA names plus an EU↔USA address map are
  new; no public item-distribution or AI mods exist; "200cc" today is a crude speed code; hard-coded tables (music,
  weather, cups) need data files. These become first-party example mods.
- **The other port:** DS Kart Recompiled (EU only, MIT) builds in about 5 minutes on 8 cores with a 200 MB download.
  Our edges: a mod system, readable named source, USA (and later EU), and modular downloads.
- **Launcher stack (decided 2026-11-12):** one native egui app, not Tauri. Smallest download (no web engine, no Node.js),
  no WebKitGTK problems on Linux, a professional docking layout (`egui_dock`), and 3D views on our own wgpu renderer.
  The Toolbox's Rust crates (formats, game data, core) move in; its React screens are rebuilt in egui. Heavy parts
  (Rust toolchain, DS toolchain) stay optional downloads with signed manifests.

## Milestones

| # | Milestone | Contents | Status |
|---|---|---|---|
| 1 | Lighter builds (0.7.1) | Generator on all cores, prebuilt generator, compile jobs by memory, installer archives removed, readable-source toggle, no console windows. First build 6 min → 4 min 18 s, game folder 342 → 157 MB, race identical | Done |
| 2 | Decomp-only path | Source and assets without a compiler (76 s, no toolchain); Build card offers it; full Build page with component toggles comes with milestone 4 | Done (0.8.0) |
| 3 | Saves | Import save (shows its progress; melonDS/flashcart .sav, DeSmuME .dsv), export, unlock all on a separate test save; per-user data no longer copied into portable installs | Done |
| 3a | Friendlier installs (0.9) | Built-in mods switch on and off without a rebuild (`Mods` in settings.txt; Settings > Built-in mods); the ROM is kept after the first build; rebuilds update the game in place (3 min instead of 15); `game.exe` starts on a double-click and carries the MKDSrust icon; install layout `Game/`, `Saves/`, `System/` with automatic migration; Windows and Linux CI and draft releases from tags; two generator fixes found by vbinot100 (MKDSrust-Couch) | Done |
| 3b | Profiles | Each profile has its own mods, textures, settings, save and game folder; switch freely; originals never touched; the launcher reopens where you left off (profile, project, tab) | Done (1.0.0); its launcher screens were removed in 2.0.0 (profiles stay readable, none are made) |
| 4 | One program (2.0.0) | No launcher window: `MKDSrust` asks for the ROM once (or takes a `.nds`/`.zip` given, dropped or beside it), builds with a progress window and starts the game; later starts go straight to the game, updates rebuild from the kept ROM. Saves (import, export, everything unlocked) and exact timing moved into F10 > System; RecompLauncher manifest with zipped ROMs, online and LAN choices, the test save and exit codes; readable Rust as `--readable-source`. Dropped: the mod site browser, compiled mods, shortcuts, profiles and texture screens | Done (2.0.0) |
| 5 | Mod API with two backends | Hooks on named functions (replace/before/after/decision/events), `mod.toml`, conflict check; PC build; DS backend first via NCPatcher with generated C stubs, then our own injector on ds-rom; DS-compatibility check (code size, heap, hardware limits); BPS/xdelta export | Planned |
| 5b | First-party example mods | Smarter CPU racers (DS tier + extra features when the 133 MHz DSi clock is detected), tricks anywhere (when the kart gets real air, no track edits), real 200cc, item-distribution editor, alt skins, speedrun quality-of-life, music/cup tables as data | Planned |
| 5c | Mods for the European version | The two versions carry the same 606 files but one (a build date), so file mods made for the USA version apply to the European one as they are: checked file by file against the USA files' hashes, archive (format 3) changes carried to the other languages' copies where a member matches, anything that does not match left out with a note. Mods can be made from either version. Scripts already use the moved addresses; code hooks follow with the mod API (5) | Done (2.6.9) |
| 3c | Faster first builds | No flat-mode copies in player builds (done: -2 min, game -15%); then a precompiled runtime per platform and version, downloaded by the launcher (only the code generated from the ROM is compiled; Linux links with Rust's own linker, so no system packages are needed); same game code and speed, checked by identical races | Done (1.0.0) |
| 4a | Couch (split screen) | 2-4 players on one screen with their own controllers: the game's own local multiplayer between game copies over an emulated DS wireless link, shared map, one soundtrack; based on vbinot100's MKDSrust-Couch, credited; a built-in mod | Done, experimental (0.10.0) |
| 4a.1 | Couch: host's unlocks for everyone | Every split-screen player has the same characters, karts and tracks unlocked as the host (player 1), always: today a new player's save starts as a copy of the host's, but unlocks the host earns later do not reach players who joined before. Next: bring each guest save's unlock fields up to the host's at every Couch start (unlocks only; the guest's own records, nickname and emblem stay) | Planned |
| 3d | Steam Deck build | A Deck package that needs no compiler or system packages (precompiled runtime from 3c), Deck controls and screen defaults, Steam shortcut | Done (1.0.0): Linux build without packages, fullscreen side-by-side defaults on a Deck, Settings > Add to Steam |
| 4b | LAN and online play | Without Couch, each player on their own PC: the game's Multiplayer menu shows neighbouring groups on the same network, as DS consoles nearby would (Couch's emulated DS wireless over the LAN instead of one PC). Internet play through the existing Nintendo WFC replacement servers (Wiimmfi and others that support MKDS) by emulating the DS's Wi-Fi in infrastructure mode, following each server's rules | Done (1.0.0): Local network play and Online play (WiiLink WFC) mods; online lobbies tested on USA and Europe (2.5.4); next: more servers, matches tested with other players |
| 4c | Android | An APK release next to Windows and Linux (Steam Deck is the Linux build): the game built for Android from your own ROM; touch screen and controllers | In progress (separate worker) |
| 4d | Antivirus false positives | Some Windows antivirus tools flag the launcher (an unsigned program that downloads a toolchain and compiles code): code signing, reporting false positives to Microsoft, and docs | Started (1.0.0): manifest, checksums, docs/ANTIVIRUS.md; next: vendor reports per release; code signing only through a free program (no paid certificate) |
| 4e | Achievements | Requested by RecompLauncher players. 30 achievements read from the game's own save (trophies and ranks in every class, cups, Mirror, secret characters, karts, missions, time trials, emblem), earned retroactively, kept next to the save (`<sha1>.achievements.txt`), shown in F10 > Achievements and as a corner notice. Online and battle stats left out until their save fields are confirmed; RecompLauncher has no achievement interface to report to yet. Never changes gameplay | Done in 2.2.0 |
| 6 | Community | Mod sharing, templates, docs for modders and their AI tools | Planned |
| ∞ | Readability and decoupling | More functions as plain, typed, structured Rust without the simulated DS; smaller, faster builds as a result | Ongoing: 2.4.0 has 10,149 direct functions (2.2.1: 4,978), laid out in the original source files with real names; results only where callers read them. 2.4.1: signatures take only r0-r3, with r4-r12, sp and lr left in the CPU, and the decompilation's struct layouts and declared parameter types are imported (typed pointers 3,321 to 5,201). 2.6.9: stack slots as named locals where no pointer to the frame escapes (1,492 slots in 400 functions; frames whose address is passed on stay in memory, as no exact rule covers them); the decompilation's global variable types, and global variables read and written by name (`globals::g_race(m)`), so untyped memory accesses fell from 56,710 to 34,692; the decompilation's names for 9,910 functions and 466 fields. Left: array accesses (`base + index * size`, about 15,000) and pointers no code or declaration types |
| 7 | Nintendo 3DS | The game built for the 3DS from your own ROM, after readable Rust is complete: the generated game code compiled for the 3DS's ARM11 (devkitARM), DS graphics through the 3DS GPU, both screens native, a homebrew `.3dsx`/`.cia`. Readable Rust that no longer simulates the DS is what makes this fit the 3DS's CPU and memory. Reference: the earlier MKW-3DS-Builder project (`Shared/Coding/Recompilations/MKW-3DS-Builder-v0.7.0-Windows.zip`) | Planned (after readable Rust) |
| 8 | Nintendo Switch | The next popular platform after the 3DS: a homebrew build (devkitA64/libnx) from your own ROM, both screens side by side or stacked, Joy-Con and touch | Planned (after the 3DS) |

## Open questions

- Measure on AMCE: where the static code ends, free heap during a race, which overlays hold race code (for DS mods).
- Contact the scene early (Ermelber, Gericom, Garhoogin, HaroohiePals) about interoperability and permissions for
  unlicensed tools.

- Output language for readable functions: measure a C backend against Rust on one game area before deciding.
- Mod distribution: own site, GameBanana, Thunderstore, or several.
- License: GPL-3.0 today; revisit if a component we want to reuse needs it.
