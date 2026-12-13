MKDSrust for macOS (experimental, untested)

This Mac build is new and nobody on the project has a Mac to test it on yet.
Please report what works and what doesn't on the issue tracker:
https://github.com/CameronStorer/MKDSrust/issues

Before the first start, install Apple's command line tools once (the C
compiler and linker the build needs): open Terminal and run
    xcode-select --install

Extract this archive. The program is not signed by Apple, so macOS blocks it
the first time: right-click (or Control-click) MKDSrust and choose Open, then
Open again. If macOS still refuses, run this in Terminal in the folder:
    xattr -dr com.apple.quarantine MKDSrust

The first time, it asks for your own clean USA revision 0 cartridge dump
(AMCE): a .nds, or a .zip with it. You can also drop the ROM on the window, or
put it next to MKDSrust. MKDSrust then builds the game on your Mac and starts
it. The first build downloads a private Rust compiler (about 300 MB) and
compiles everything, which takes a while; later starts are immediate. Allow
about 5 GB of free disk space.

From then on, MKDSrust starts the game directly. It keeps a private copy of
your ROM: after an update it builds the game again from that copy.

Everything else is in the game itself: press F10 for graphics, controls,
controller, audio, saves and the built-in mods.

The program contains project source, not a ROM, Nintendo game assets or
translated game code. These are produced only on your computer from your ROM.
Do not distribute generated games, generated source or extracted assets.

Everything is kept next to the program: Game/ (the built game), Saves/ (your
saves) and System/ (settings, controls, toolchain, build cache, logs and a
private copy of your ROM), so move or delete the folder as a whole.

GPL-3.0-or-later. See LICENSE. Independent project, not affiliated with or
endorsed by Nintendo. Nintendo trademarks belong to their respective owner.
