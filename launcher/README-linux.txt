MKDSrust for Linux x86_64

Extract this archive and run ./MKDSrust. Follow Setup to choose your own clean
USA revision 0 cartridge dump (AMCE), install the private Rust toolchain, and
build the game locally. No Rust installation is required.

No system packages are needed: Setup also downloads this version's
precompiled runtime (about 220 MB), so only the code generated from your ROM
is compiled and the game links with Rust's own linker. This works on a Steam
Deck as it comes (Desktop Mode; then Settings > Add to Steam for Gaming Mode).
Only if that download is unavailable does the build need a C compiler,
pkg-config and the ALSA and udev development packages (Setup then shows the
command for your distro, e.g. sudo apt install build-essential pkg-config
libasound2-dev libudev-dev).
Needs glibc 2.31 or newer (Ubuntu 20.04+, Debian 11+, Fedora 32+, SteamOS 3),
X11 or Wayland, and internet on the first build. Allow about 3 GB of free disk
space and time for compilation.

The launcher contains project source, not a ROM, Nintendo game assets or
translated game code. These are produced only on your computer from your ROM.
Do not distribute generated games, generated source or extracted assets.

Everything is kept next to the launcher: Game/ (your game; ./Game/game runs
it without the launcher), Saves/ (your saves) and System/ (settings, controls,
toolchain, build cache and a private copy of your ROM, so rebuilds never ask
for it again), so move or delete the folder as a whole. If the folder is not writable, ~/.local/share/MKDSrust is used instead.
The launcher adds an "MKDSrust" menu entry and handles mkdsrust:// mod links;
the game window shows your cartridge's icon.

GPL-3.0-or-later. See LICENSE. Independent project, not affiliated with or
endorsed by Nintendo. Nintendo trademarks belong to their respective owner.
