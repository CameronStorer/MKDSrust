# MKDSrust on PortMaster (TrimUI Smart Pro and other aarch64 handhelds)

MKDSrust's native Mario Kart DS for Linux handhelds that run [PortMaster](https://portmaster.games), built on your
PC from your own ROM. It is the same game as on the PC (same code, same races frame for frame), drawn with OpenGL ES
through SDL2 instead of a desktop window. Developed on the TrimUI Smart Pro (1280 x 720, PowerVR GE8300); any 64-bit
PortMaster firmware with OpenGL ES 3 should work.

Like every MKDSrust build, the port holds code and data generated from your ROM: it is for your own devices only.
Nothing from the game is part of this repository or of PortMaster.

## Make the port

You need Docker and your clean, self-dumped **Mario Kart DS (USA, revision 0)** ROM.

```sh
# 1. The game's source and assets from your ROM (no PC game is compiled). Builds the builder first.
cargo build --release --locked --manifest-path build_tool/Cargo.toml
build_tool/target/release/mkds_builder /path/to/game.nds --build --source-only --out builds/mkds-source

# 2. Cross-compile it for aarch64 Linux and package it (in Docker; the first run takes as long as a PC build).
portmaster/build.sh builds/mkds-source
```

Step 2 writes `builds/mkds-source/portmaster/ports/`. Compiling needs about 6 GB of memory for its largest crate
(split into 16 parts; `MKDS_DIRECT_CODEGEN_UNITS=1` keeps it whole as the PC build does, which needs well over 8 GB).
To limit Docker, pass e.g. `DOCKER_ARGS="--memory 8g --memory-swap 8g --cpus 2" JOBS=2`.
A game folder from a normal `./build.sh <rom>` works as well (it keeps its source). Without Docker, on Debian or Ubuntu: install `gcc-aarch64-linux-gnu g++-aarch64-linux-gnu`
and `libasound2-dev:arm64 libudev-dev:arm64`, `rustup target add aarch64-unknown-linux-gnu`, then run
`mkds_builder portmaster <game folder>`.

## Install

Copy the contents of `ports/` (`Mario Kart DS.sh` and the `mkdsrust` folder) into the device's ports folder:
`Roms/PORTS/` on spruceOS, CrossMix and TrimUI's own firmware, `roms/ports/` on Knulli, ROCKNIX and most others. Start
**Mario Kart DS** from the Ports list.

## Playing

| Button | Action |
|---|---|
| A (South) or R2 | Accelerate / confirm |
| B (East) or L2 | Brake / back |
| R1 | Hop / drift |
| L1 | Use item |
| D-pad or left stick | Steer, menus |
| X / Y | DS X / Y |
| Start / Select | DS Start / Select |
| Menu (Guide) or right stick click | Pause menu: Resume, Settings, Quit |

The game starts full screen. Menus show both DS screens side by side (their buttons are on the bottom screen); a race
fills the display with the top screen, with the map from the bottom screen laid over a corner. The pause menu's
**Settings** change this (Single screen; the map is `MapOverlay` in `settings.txt`) and everything else:
layout, scale, the built-in mods (Widescreen's Combined layout suits the 16:9 screen), controls.

- Settings and controls: `mkdsrust/System/` (first start copies them from `mkdsrust/defaults/`).
- Saves: `mkdsrust/Saves/`.
- Log of the last start: `mkdsrust/log.txt`.

## Troubleshooting

- **Black screen, then back to the menu**: see `log.txt`. `No OpenGL ES 3.x context` means the firmware's SDL2
  offers no OpenGL ES 3 driver; `This OpenGL ES driver is too old` means it offers one wgpu cannot use.
- **No controller input**: the game reads `/dev/input` itself (gilrs) with PortMaster's controller mapping
  (`SDL_GAMECONTROLLERCONFIG`). `log.txt` lists the controllers it found.
- **Slow**: set **Settings > Scale** to 1 or 2 and leave **Renderer** on GPU.
