#!/bin/bash
# MKDSrust for PortMaster: the native Mario Kart DS port built from your own ROM (see mkdsrust/README.md).

XDG_DATA_HOME=${XDG_DATA_HOME:-$HOME/.local/share}

if [ -d "/opt/system/Tools/PortMaster/" ]; then
  controlfolder="/opt/system/Tools/PortMaster"
elif [ -d "/opt/tools/PortMaster/" ]; then
  controlfolder="/opt/tools/PortMaster"
elif [ -d "$XDG_DATA_HOME/PortMaster/" ]; then
  controlfolder="$XDG_DATA_HOME/PortMaster"
else
  controlfolder="/roms/ports/PortMaster"
fi

source "$controlfolder/control.txt"
[ -f "${controlfolder}/mod_${CFW_NAME}.txt" ] && source "${controlfolder}/mod_${CFW_NAME}.txt"
get_controls

GAMEDIR="/$directory/ports/mkdsrust"
cd "$GAMEDIR" || exit 1
> "$GAMEDIR/log.txt" && exec > >(tee "$GAMEDIR/log.txt") 2>&1

if [ "$DEVICE_ARCH" != "aarch64" ]; then
  pm_message "MKDSrust needs a 64-bit (aarch64) firmware; this one is $DEVICE_ARCH."
  sleep 5
  pm_finish
  exit 1
fi

# Settings, controls and the build's own data stay in the port folder (System/), saves beside it (Saves/).
export MKDS_DATA_DIR="$GAMEDIR/System"
mkdir -p "$MKDS_DATA_DIR"
for f in settings.txt controls.txt; do
  [ -f "$MKDS_DATA_DIR/$f" ] || cp "$GAMEDIR/defaults/$f" "$MKDS_DATA_DIR/$f"
done

export LD_LIBRARY_PATH="$GAMEDIR/libs.${DEVICE_ARCH}:$LD_LIBRARY_PATH"
# Controllers are read straight from /dev/input (gilrs), mapped with PortMaster's controller database.
export SDL_GAMECONTROLLERCONFIG="$sdl_controllerconfig"
export GILRS_DISABLE_UDEV=1

# gptokeyb only provides the exit hotkey here; the game reads the controller itself.
$GPTOKEYB "game" &
pm_platform_helper "$GAMEDIR/game"
./game

pm_finish
