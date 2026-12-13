# MKDSrust on Android

There are two ways to get MKDSrust on an Android phone or tablet (arm64, Android 8.0 or newer).

## The ready-to-play APK

Each release has `MKDSrust-android-usa.apk` and `MKDSrust-android-europe.apk`: pick the one for your cartridge's
version. The APK holds the game's compiled code but none of the game's graphics, sound or other data.

1. Install the APK (allow your browser or file manager to install apps when Android asks).
2. Start it. The first time, it explains that it needs your own ROM.
3. Copy your Mario Kart DS dump (`.nds`) to the phone. Tap **Find my ROM** on that screen: your Files app opens; tap the
   `.nds` and choose **Mario Kart DS** (opening it from the Files app with **Open with**, or sharing it to the app, works too). From a computer you can instead copy it into
   `Android/data/com.mkdsrust.game/files/` and start the app again.

The app checks that the ROM is the cartridge it was made for, keeps a copy in its private storage and prepares the
game's files from it, which takes a few seconds. After that it starts straight into the game, and updates of the APK
reuse that copy. A ROM of the other version gets a message saying which APK to download.

## Building the APK on your PC

MKDSrust can also turn the game you built from your own ROM into an **APK for your own phone**. Like the PC game, it
is compiled on your computer from your ROM, and the APK holds code and data from your ROM, so install it on your own
devices only.

## What you get

- **Touch controls.** On-screen D-pad, A/B/X/Y, L/R, Start/Select and a Menu button (the pause menu: Resume,
  Settings, Quit). Several fingers at once; sliding a finger from one face button to the next switches buttons.
  Touching the bottom DS screen is the stylus.
- **Portrait or landscape.** Turn the device whichever way you like. In landscape the buttons sit beside the
  screens; in portrait the screens move to the top and the buttons go underneath, like a DS. To keep one way,
  set **Menu > Settings > Controls > Screen orientation** to Portrait or Landscape (`Orientation` in
  `settings.txt`; Auto turns with the device).
- **Game controllers.** Bluetooth or USB pads work like on PC: same `controls.txt` buttons (South/East/North/West,
  LB/RB, LT/RT, Start/Select, D-pad), and the left stick. The touch buttons stay available; switch them off in the
  settings if you only play with a pad.
- **The same game.** The same generated code and runtime as the PC build; settings, controls and saves use the same
  files (in the app's private storage). Back opens the pause menu.

The on-screen buttons exist in every build: on Windows and Linux they appear after the first touch on a touch
screen. **F10 > Controls > On-screen buttons** sets Auto / On / Off, their size and opacity (`TouchControls`,
`TouchSize`, `TouchOpacity` in `settings.txt`).

## Making it and putting it on your phone

You need the normal MKDSrust download for **Windows or Linux** and your own Mario Kart DS (USA) ROM. You don't
need Rust, Android Studio, Java or the Android SDK: MKDSrust brings its own compiler, as for the PC game.

1. In the MKDSrust folder, run the Android build:
   - **Windows:** double-click `build-android.bat`.
   - **Linux / Steam Deck:** run `./build-android.sh` (opened from a file manager, it opens a terminal).
2. If MKDSrust has built the PC game before, it uses the copy of your ROM it kept. Otherwise, when asked, drag your
   `.nds` file into the window (or type its path) and press Enter.
3. The first time only, it asks you to agree to **Google's Android SDK License Agreement**
   (<https://developer.android.com/studio/terms>). Type `yes`, and it downloads Google's Android NDK, the compiler
   for Android (about 750 MB, checked against Google's archive), and adds Rust's Android part.
4. It generates the game's code from your ROM and compiles it for Android. The first time, this takes about as long
   as the first PC build. Later ones are much quicker.
5. Then it puts the game on your phone:
   - **Phone plugged in by USB** with USB debugging on (Settings > About phone > tap Build number seven times,
     then Developer options > USB debugging), and adb installed (Android SDK platform-tools, or `adb` on PATH):
     it installs the game straight away.
   - **Otherwise** it shows a **QR code** in the window. With the phone on the same Wi-Fi as the computer, point the
     phone's camera at the code and open the link. The browser downloads `MarioKartDS.apk`. Open it. The first time,
     Android asks you to allow installs from your browser: allow it, then tap **Install**. Press Enter in the
     window when you're done.

Every APK you make is signed with a key made once on your computer (kept with your settings,
`android/mkdsrust-signing-key.txt`), so a new APK installs over the old one and keeps your saves. If the phone
can't open the link, allow `mkds_builder` through the firewall for private networks. The QR code is drawn for a dark terminal
window (the default); if your camera doesn't pick it up on a light theme, type the link printed under it into the
phone's browser. The APK is offered only while
the window waits, at an address with a random part that only the QR code shows. The APK itself is written to
`builds/mkds-android/MKDSrust-android.apk`.

### Why your computer builds it

The APK holds game code translated from your ROM. MKDSrust never publishes anything made from the ROM: the releases
contain only the tools, and the game is made on your own machine from the copy you own. That holds for Android too,
so your computer builds the APK.

### Options

`mkds_builder android [ROM or built game folder]` takes:

- `--accept-android-sdk-license`: download the NDK without asking (scripts, CI).
- `--ndk <folder>`: use an NDK you already have. `ANDROID_NDK_HOME`, or an Android Studio NDK in the SDK's `ndk/`
  folder, is also found by itself.
- `--no-install`: only write the APK. `--install`: insist on a USB install.
- `--out <file.apk>`, `--game-out <folder>` (default `builds/mkds-android`).
- A built game folder works instead of the ROM when it kept its generated source (`source/`).

**Testing on the Android emulator:** add `--abi x86_64` for a build that runs natively on the emulator's x86_64
images (arm64 APKs crash in Android's ARM translation there). On the emulator the game draws with OpenGL ES by
itself, because the emulator's Vulkan driver crashes; phones use Vulkan. The emulator is much slower than a phone,
so use it to check that things work, not how fast they run.

## Same game as on PC

The race check (`--with-acceptance`) built for Android with the NDK gives the PC's result exactly: on the Android
emulator, both the x86_64 build and the arm64 build (through Android's ARM translation) finished the reference race
on the same frame, with the same instruction count, the same position trace and byte-identical screen captures as
the Windows build. To repeat it, build the generated workspace's `acceptance` binary with
`--target aarch64-linux-android` (NDK clang as linker/CC/CXX), push it with the ROM, `route.csv` and the NDK's
`libc++_shared.so` to `/data/local/tmp`, and run `acceptance game.nds route.csv out`.

## Logs and switches

`adb logcat -s MKDSrust` shows what the game prints.

For troubleshooting, `KEY=VALUE` lines in `Android/data/com.mkdsrust.game/files/env.txt` on the device set the same
`MKDS_*`, `WGPU_*` and `RUST_*` environment switches as on a PC, e.g. `WGPU_BACKEND=gl` to draw with OpenGL ES
instead of Vulkan:

```
adb shell "echo WGPU_BACKEND=gl > /sdcard/Android/data/com.mkdsrust.game/files/env.txt"
```

## Known gaps

- arm64 (all current phones) and x86_64 (emulator); no 32-bit devices.
- The game keeps its state when you leave the app and opens the pause menu when you come back, but Android may
  close a background app to free memory; save in the game as usual.
- Rumble, the right stick's direction and the triggers' analog travel are not used (as on PC). Controllers whose
  triggers only report analog travel (no button press), such as Xbox pads, cannot use LT/RT; their other buttons
  work.

## From a source checkout

Developers can do the same from a checkout with [Rust](https://rustup.rs) installed: `build-android.bat` /
`./build-android.sh` in the repository root (or `build.bat android "path\to\game.nds"` /
`./build.sh android /path/to/game.nds`). `MKDSrust --android --abi=x86_64` makes an APK for the Android emulator.
