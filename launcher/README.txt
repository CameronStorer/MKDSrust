MKDSrust for Windows 10/11 x64

Extract this zip into a short writable folder (for example C:\Games\MKDSrust)
and open MKDSrust.exe. The first time, it asks for your own clean USA
revision 0 cartridge dump (AMCE): a .nds, or a .zip with it. You can also
drop the ROM on the window, or put it next to MKDSrust.exe. MKDSrust then
builds the game on your PC and starts it. No Visual Studio or Rust
installation is needed: the first build downloads a private Rust compiler
(a few hundred MB) and this version's precompiled runtime, and takes several
minutes. Downloads that fail can be retried; partial downloads are resumed.

From then on, MKDSrust.exe starts the game directly. It keeps a private copy
of your ROM, so it never asks for it again: after an update it builds the
game again from that copy, then starts it.

Everything else is in the game itself: press F10 for graphics, controls,
controller, audio, saves (import, export, everything unlocked) and the
built-in mods (Widescreen, Online play, Local network play, Couch, Camera).
The game starts vanilla, exactly like the DS; mods apply at the next start.
Esc opens the pause menu (Resume, Settings, Quit).

Android phone (experimental): double-click build-android.bat. It makes the
game as an app for your own phone from the same ROM, on this PC, then puts it
on the phone over USB or Wi-Fi (QR code). The first time it asks you to agree
to Google's license and downloads the Android compiler (about 750 MB). Guide:
docs/ANDROID.md in the repository.

If Windows SmartScreen or your antivirus warns about MKDSrust.exe, it is a false
positive (MKDSrust is not code-signed, and it downloads a compiler and builds a
program). Check the file against SHA256SUMS.txt on the release page, and see
docs/ANTIVIRUS.md in the repository for what to do and how to report it.

The executable contains project source, not a ROM, Nintendo game assets or
translated game code. These are produced only on your computer from your ROM.
Do not distribute generated games, generated source or extracted assets.

Readable source: MKDSrust.exe --readable-source <folder> writes the Rust
generated from your ROM (with real function and field names) and its assets,
for reading and modding the code. It is separate from the game's build.

Folders
-------
  MKDSrust.exe   start this to play
  Game\          the built game (Mario Kart DS.exe also starts it)
  Saves\         your saves (back this folder up)
  System\        settings, controls, the toolchain, the build cache, logs and
                 a private copy of your ROM (never share it)
Move or delete the whole folder together. Your original ROM can be moved or
deleted after the first build. If the folder is not writable, MKDSrust uses
%APPDATA%\MKDSrust instead; create MKDSRUST_NOT_PORTABLE beside the program
(or set that environment variable) to always use it.

RecompLauncher (https://recomplauncher.com) can also set up, update and start
MKDSrust: it uses recomplauncher.json in this folder.

GPL-3.0-or-later. See LICENSE. Independent project, not affiliated with or
endorsed by Nintendo. Nintendo trademarks belong to their respective owner.
