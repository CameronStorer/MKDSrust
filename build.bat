@echo off
rem MKDSrust.
rem   Double-click (no arguments): a menu opens and asks for your .nds file; paste its path and press Enter.
rem   From a terminal: build.bat "path\to\your game.nds" ["output folder"]
rem   For your Android phone: build.bat android ["path\to\your game.nds"]   (or double-click build-android.bat)
setlocal
where cargo >nul 2>nul
if errorlevel 1 (
  echo Rust is not installed. Install it from https://rustup.rs, then open a NEW terminal window and try again.
  if "%~1"=="" pause
  if /i "%~1"=="android" if "%~2"=="" pause
  exit /b 1
)
set "BUILDER=%~dp0build_tool\target\release\mkds_builder.exe"
echo Preparing the MKDSrust builder (the first time this takes a few minutes)...
cargo build --release --locked --quiet --manifest-path "%~dp0build_tool\Cargo.toml"
if errorlevel 1 (
  echo Could not build the builder. See the messages above.
  if "%~1"=="" pause
  if /i "%~1"=="android" if "%~2"=="" pause
  exit /b 1
)
if /i "%~1"=="android" goto android
if "%~1"=="" (
  rem the menu asks for the ROM, builds into builds\mkds and can start the game afterwards
  "%BUILDER%" --pick-rom
  if errorlevel 1 pause
  exit /b
)
if not exist "%~1" (
  echo ROM not found: %~1
  exit /b 1
)
set "OUT=%~2"
if "%OUT%"=="" set "OUT=%~dp0builds\mkds"
"%BUILDER%" "%~1" --build --out "%OUT%"
if errorlevel 1 (
  echo.
  echo Build failed. See the messages above, or the Troubleshooting section of README.md.
  exit /b 1
)
echo.
echo Done! Start the game with:  play.bat   (or "%OUT%\play.exe")
exit /b 0

:android
rem Builds from your ROM on this computer, downloads Google's Android NDK once (it asks first), then installs over
rem USB or shows a QR code for the phone. See docs\ANDROID.md.
"%BUILDER%" android %2 %3 %4 %5 %6 %7 %8 %9
if errorlevel 1 (
  echo.
  echo The Android build stopped. See the messages above, or docs\ANDROID.md.
  if "%~2"=="" pause
  exit /b 1
)
if "%~2"=="" pause
exit /b 0
