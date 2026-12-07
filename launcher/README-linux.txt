MKDSrust for Linux x86_64 (and the Steam Deck)

Extract this archive and run ./MKDSrust. The first time, it asks for your own
clean USA revision 0 cartridge dump (AMCE): a .nds, or a .zip with it. You can
also drop the ROM on the window, or put it next to MKDSrust. MKDSrust then
builds the game on your PC and starts it. No Rust installation and no system
packages are needed: the first build downloads a private Rust compiler and
this version's precompiled runtime (about 220 MB), so only the code generated
from your ROM is compiled. Only if that download is unavailable does the build
need a C compiler, pkg-config and the ALSA and udev development packages
(e.g. sudo apt install build-essential pkg-config libasound2-dev libudev-dev).
Needs glibc 2.31 or newer (Ubuntu 20.04+, Debian 11+, Fedora 32+, SteamOS 3),
X11 or Wayland, and internet on the first build. Allow about 3 GB of free disk
space and time for compilation.

From then on, ./MKDSrust starts the game directly. It keeps a private copy of
your ROM, so it never asks for it again: after an update it builds the game
again from that copy, then starts it.

Everything else is in the game itself: press F10 for graphics, controls,
controller, audio, saves (import, export, everything unlocked) and the
built-in mods (Widescreen, Online play, Local network play, Couch, Camera).
The game starts vanilla, exactly like the DS; mods apply at the next start.

Steam Deck: RecompLauncher (https://recomplauncher.com) sets MKDSrust up and
starts it in Big Picture mode, full screen. Without it, build once in Desktop
Mode, then add MKDSrust to Steam (Steam > Games > Add a Non-Steam Game to My
Library) and play it in Gaming Mode.

The program contains project source, not a ROM, Nintendo game assets or
translated game code. These are produced only on your computer from your ROM.
Do not distribute generated games, generated source or extracted assets.

Readable source: ./MKDSrust --readable-source <folder> writes the Rust
generated from your ROM (with real function and field names) and its assets.

Everything is kept next to the program: Game/ (the built game; ./Game/game
also starts it), Saves/ (your saves) and System/ (settings, controls,
toolchain, build cache, logs and a private copy of your ROM), so move or
delete the folder as a whole. If the folder is not writable,
~/.local/share/MKDSrust is used instead.

Android phone (experimental): run ./build-android.sh. It makes the game as an
app for your own phone from the same ROM, on this computer, then puts it on the
phone over USB or Wi-Fi (QR code). The first time it asks you to agree to
Google's license and downloads the Android compiler (about 750 MB). Guide:
docs/ANDROID.md in the repository.

GPL-3.0-or-later. See LICENSE. Independent project, not affiliated with or
endorsed by Nintendo. Nintendo trademarks belong to their respective owner.
