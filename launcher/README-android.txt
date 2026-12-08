MKDSrust Android builder (experimental)

This makes Mario Kart DS as an app (APK) for your own Android phone or tablet
(arm64, Android 8.0 or newer) from your own clean USA cartridge dump (AMCE),
on your computer, then puts it on the phone. No Android Studio, Java, Rust or
Android SDK is needed. No game is included: it is built from your ROM.

1. Extract this download into a short writable folder.
2. Windows: double-click build-android.bat.
   Linux / Steam Deck: run ./build-android.sh (from a file manager it opens a
   terminal).
3. Drag your .nds (or a .zip with it) into the window, or type its path, and
   press Enter. If you use MKDSrust on PC from this same folder, it reuses the
   ROM copy it kept.
4. The first time only: type yes to agree to Google's Android SDK License
   Agreement (https://developer.android.com/studio/terms). It then downloads
   Google's Android NDK (about 750 MB) and Rust's Android part.
5. It builds the game for Android (the first time takes several minutes; later
   builds are quicker), then installs it:
   - Phone on USB with USB debugging on and adb installed: installed directly.
   - Otherwise: a QR code appears. With the phone on the same Wi-Fi, scan it
     with the camera, open the link, open MarioKartDS.apk, allow installs from
     the browser if asked, and tap Install. Press Enter in the window when done.
     If the phone can't open the link, allow mkds_builder through the firewall
     for private networks.

In the game: on-screen DS buttons, the bottom screen is the stylus, Bluetooth
or USB controllers work, portrait or landscape. Menu opens the pause menu
(Settings, Quit). New APKs install over the old one and keep your saves.

The APK holds code and data from your ROM: install it on your own devices only
and do not share it. Full guide:
https://github.com/CameronStorer/MKDSrust/blob/main/docs/ANDROID.md

MKDSrust.exe / MKDSrust in this folder is the normal PC program too: open it
to build and play the game on this computer.
