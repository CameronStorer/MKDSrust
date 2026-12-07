#!/bin/sh
# MKDSrust for your Android phone: ./build-android.sh [ROM] (asks for the ROM when not given).
exec "$(dirname -- "$0")/build.sh" android "$@"
