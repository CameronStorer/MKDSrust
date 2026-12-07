@echo off
rem MKDSrust for your Android phone (experimental): makes the game as an app from your Mario Kart DS ROM on this PC,
rem then puts it on your phone over USB or Wi-Fi. Double-click it; it asks for your ROM if MKDSrust has none yet.
"%~dp0MKDSrust.exe" --android %*
echo.
pause
