# Antivirus warnings

Some Windows antivirus tools, and SmartScreen ("Windows protected your PC"), warn about `MKDSrust.exe`. This is a
false positive. The launcher is new, not yet code-signed, and does things that installers and some malware also
do: it downloads a Rust toolchain, then compiles and starts a program (your game) on your PC. Heuristic scanners
judge that pattern, not what the program actually does.

## What MKDSrust does on your PC

- It reads the Mario Kart DS ROM you choose. Your ROM never leaves your computer.
- It downloads files only from:
  - the official Rust project (`static.rust-lang.org`), for the toolchain;
  - the llvm-mingw project's GitHub releases, for Windows link tools;
  - crates.io, for open-source Rust libraries, when building without the precompiled runtime;
  - this project's GitHub releases, for the precompiled runtime;
  - this project's mod index on GitHub.
- It writes only inside its own folder:
  - `Game/`
  - `Saves/`
  - `System/` (toolchain, build cache, settings, profiles).
- It does not ask for administrator rights, install services, or change system settings.
- Online play is a mod that is off by default. When on, the game talks to the Nintendo WFC replacement server you
  use (WiiLink WFC by default) and to other players.

## Check that your download is genuine

Every release lists the SHA-256 of each file in `SHA256SUMS.txt`. Compare it with your download.

On Windows (PowerShell):

```powershell
Get-FileHash .\MKDSrust-windows-x64.zip -Algorithm SHA256
```

On Linux:

```sh
sha256sum MKDSrust-linux-x64.tar.gz
```

The source code is public, and the release files are built from it by GitHub Actions
(`.github/workflows/release.yml`). Anyone can read the build logs.

## If your antivirus blocks or removes it

1. **SmartScreen:** select **More info**, then **Run anyway**.
2. **Microsoft Defender or another antivirus:** restore the file from quarantine, then allow it (preferably only
   the MKDSrust folder, not a whole drive).
3. **Please report the false positive.** Reports are what clear the warning for everyone:
   - Microsoft Defender: <https://www.microsoft.com/en-us/wdsi/filesubmission>. Choose "Software developer" or
     "Home customer", then "Incorrectly detected as malware/malicious".
   - Other vendors have their own false-positive forms. VirusTotal lists which engines flag a file.

## What the project does about it

- The launcher carries version information, an icon, and an application manifest. It runs as the user who starts
  it and never asks for elevation.
- Release builds come only from the public CI workflow, with published checksums.
- Each release is submitted to Microsoft as a false positive when it is flagged.
- Code signing (for example through a free open-source signing program) is planned. It makes SmartScreen
  warnings go away once the signature has built reputation.
