MKDSrust for Windows 10/11 x64

Extract this zip and open MKDSrust.exe. Follow Setup to choose your own clean
USA revision 0 cartridge dump (AMCE), install the private portable Rust GNU
toolchain, and build the game locally. No Visual Studio or Rust installation
is required. Internet is needed for official Rust archives, llvm-mingw tools
from GitHub and crates.io on the first build. Allow several GB of free disk
space and time for compilation.
Download failures can be retried; partial toolchain archives are resumed.

If Windows SmartScreen or your antivirus warns about MKDSrust.exe, it is a false
positive (the launcher is not code-signed yet, and it downloads a compiler and
builds a program). Check the file against SHA256SUMS.txt on the release page,
and see docs/ANTIVIRUS.md in the repository for what to do and how to report it.

The executable contains project source, not a ROM, Nintendo game assets or
translated game code. These are produced only on your computer from your ROM.
Do not distribute generated games, generated source or extracted assets.

Each build goes into its own folder (an MKDSrust subfolder if you pick a folder
with other files). The generated Rust source is in its source folder.

Settings and Controls apply on the next game launch. Advanced contains logs,
build folders, accuracy mode and an optional system Rust setting.

GPL-3.0-or-later. See LICENSE. Independent project, not affiliated with or
endorsed by Nintendo. Nintendo trademarks belong to their respective owner.

Portable storage
----------------
By default keep MKDSrust.exe in a short writable folder, such as
C:\Games\MKDSrust. Everything belongs to this install:
  MKDSrust.exe   the launcher
  Game\          your game. Double-click Mario Kart DS.exe to play without the
                 launcher. Rebuilding updates it in place.
  Saves\         your saves (back this folder up)
  System\        settings, controls, the toolchain, the build cache and a
                 private copy of your ROM (made after the first build, so
                 rebuilds never ask for it again; never share it)
Move or delete the whole folder together. Your original ROM can be moved
or deleted after the first build. Moving the folder makes the next build
start over (as long as the first one). Older installs (data\, games\) are
moved into this layout the first time this launcher starts.

If the executable folder is not writable, the launcher uses the existing
AppData locations. Create MKDSRUST_NOT_PORTABLE beside the executable or in
the System folder (or set that environment variable) to opt out. Restart after
changing this setting. Protocol links are repaired on startup after a move.

On the first portable start, existing AppData data prompts once: Yes copies
settings, controls, saves and launcher preferences; No copies everything,
including the large toolchain/cache; Cancel starts fresh. Originals are
always retained, including when requesting a full transfer. Downloads are
needed again after a small migration. Keep backups until migration is checked.

A game started directly uses MKDS_DATA_DIR when set, otherwise looks for
..\..\data relative to game.exe, then falls back to the old AppData location.
