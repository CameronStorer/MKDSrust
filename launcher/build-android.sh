#!/bin/sh
# MKDSrust for your Android phone (experimental): makes the game as an app from your Mario Kart DS ROM on this
# computer, then puts it on your phone over USB or Wi-Fi. Run it in a terminal (opened from a file manager, it opens one).
cd "$(dirname -- "$0")" || exit 1
if [ ! -t 0 ]; then
    for t in konsole xterm x-terminal-emulator; do
        command -v "$t" >/dev/null 2>&1 && exec "$t" -e "$0" "$@"
    done
fi
./MKDSrust --android "$@"
status=$?
printf "\nPress Enter to close. "; read -r _
exit $status
