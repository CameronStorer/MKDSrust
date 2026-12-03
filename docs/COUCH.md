# MKDSrust-Couch — developer preview

An experimental couch multiplayer extension of [MKDSrust](https://github.com/CameronStorer/MKDSrust) by Cameron Storer. The goal is to play Mario Kart DS on a TV with one Steam shortcut and independent controllers, in a single native window.

**Source-only preview.** Based on upstream v0.8.0 (AMCE, USA revision 0). Requires your own cartridge dump. No ROM, extracted game content or executable is included. This is not an official MKDSrust release. See [credits](COUCH-CREDITS.md), [changelog](COUCH-CHANGELOG.md) and [validation checklist](COUCH-TESTING.md).

## Features and status

| Feature | Evidence / status |
| --- | --- |
| Local 2-player split screen, one window, individual pads | Confirmed in earlier Steam Deck builds by the maintainer |
| 3/4-player layouts | Implemented; 4-player Waiting stall observed, network revision v1.3.3 compiled; retest needed |
| One soundtrack, guests' race SFX only | Earlier audio mixing confirmed; latest behavior needs regression testing |
| Shared course map | Implemented in v1.1.1; retest layout for 2/3/4 players |
| Guest join assistant | Records first successful join; adaptive replay for recognized two-touch traces; does not guarantee hands-free first join |
| Pause and return to solo | Implemented; regression test all pads |
| Hold DS Y for rear view | Confirmed by maintainer in v1.4 |
| Camera zoom | Solo 40–100%, multiplayer 70–100%; extended range needs validation |
| SELECT microphone simulation | Implemented; balloon battle validation pending |
| Mission 1-2 missing entry | Generator fix compiled in v1.3.3; regression test pending |
| Extended visibility (v1.5) | Experimental; source patch applied, build and gameplay not yet confirmed |

## Build locally (Linux / Steam Deck development preview)

Use a normal Linux x86_64 environment or a Distrobox with a working graphics/audio connection. Follow upstream [development prerequisites](https://github.com/CameronStorer/MKDSrust/blob/v0.8.0/README.md#requirements), including Rust 1.96.0 or a compatible toolchain, build-essential, pkg-config, ALSA/udev and X11/Wayland dependencies. The previous working setup used Ubuntu in Distrobox on Steam Deck; this new portable wrapper has not been built end-to-end on a clean environment.

From the fork checkout, in the Linux environment that will run the game:

```sh
bash couch/build.sh /absolute/path/to/your-own-AMCE-rev0.nds "$HOME/MKDS-Couch-Build"
bash couch/run.sh "$HOME/MKDS-Couch-Build"
```

The build script compiles the modified generator and builder from this checkout, enables the upstream widescreen mod, and stages the game in a new directory outside the repository. It refuses to overwrite an existing destination. No game data is downloaded. Initial builds require dependencies and can be lengthy. Do not use the unmodified upstream launcher to rebuild this fork, because it may use its own embedded source snapshot or prebuilt generator.

In settings use GPU rendering, Combined layout, Track map overlay, fullscreen and the aspect ratio matching the display. Start in solo; to begin couch play create a group in the original Multiplayer menu, then select 2, 3 or 4 players. If a guest has no learned join trace, complete the original join menus manually once (controller/touch input); subsequent attempts can reuse the saved trace. Reorder Steam Input controllers before launching, put the Deck controller last when playing with external pads, and configure DS Y, SELECT and R3 on each compatible controller. On Steam Deck add the local `couch/run.sh` as a non-Steam shortcut, with the absolute build directory as the launch argument. If using a container, launch through the container rather than assuming host libraries match. This wrapper does not install Distrobox, Steam Input, or system dependencies for you.

## Controls added by this fork

- DS Y (held): rear view during an active race; release to restore the normal view.
- R3: native pause menu; adjust the camera zoom in settings; return to solo from the multiplayer pause menu.
- START: shared pause during a multiplayer race (guest support requires regression testing).
- SELECT (held): experimental microphone simulation, also the original game's alternative balloon inflation button.

Settings, saves and guest traces belong in the local build's data directory. Back them up before upgrading. No network play over the Internet is advertised. The experimental transport uses local loopback/in-process mailboxes.

## Troubleshooting

Keep the working build separately. If a four-player lobby stalls, capture logs showing JOIN, START_MP, MP_DROP or `[couch-net]`. For the camera, capture `[couch-rear]` and `[couch-visibility]`. To compare behavior, set `MKDS_COUCH_REAR_VIEW=0`, `MKDS_COUCH_VISIBILITY=0`, or `MKDS_COUCH_SHARED_MAP=0` before launch. The project is experimental, not a fully supported installer.

See the original README below the fork introduction for upstream functionality and requirements. Contributions and reproducible bug reports are welcome. Never upload ROMs, extracted assets, saves, generated workspaces, compiled games or personal logs containing sensitive information.
