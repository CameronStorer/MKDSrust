#!/bin/sh
# Makes the PortMaster port (TrimUI Smart Pro and other aarch64 Linux handhelds) from a built game folder, in Docker,
# so nothing but Docker is needed on this PC:
#
#   portmaster/build.sh <game folder> [output folder]
#
# The game folder comes from your own ROM:  ./build.sh /path/to/game.nds  (or, without compiling a PC game,
# build_tool's `mkds_builder <rom> --build --source-only --out <game folder>`). The output gets ports/, to copy to the
# handheld's ports folder. DOCKER_ARGS adds `docker run` options (e.g. "--memory 8g --cpus 4"); JOBS sets Cargo's jobs;
# MKDS_DIRECT_CODEGEN_UNITS=1 compiles the largest crate in one piece as the PC build does (needs well over 8 GB).
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "Usage: $0 <game folder> [output folder]" >&2
    exit 1
fi
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
GAME=$(CDPATH= cd -- "$1" && pwd)
OUT=${2:-"$GAME/portmaster"}
mkdir -p "$OUT"
OUT=$(CDPATH= cd -- "$OUT" && pwd)
# Cargo's downloads, the builder and the game's build cache, kept between runs.
CACHE=${MKDS_PORTMASTER_CACHE:-"${XDG_CACHE_HOME:-$HOME/.cache}/mkdsrust-portmaster"}
mkdir -p "$CACHE/home" "$CACHE/cargo"
IMAGE=mkdsrust-portmaster

docker build -t "$IMAGE" "$ROOT/portmaster/docker"
# shellcheck disable=SC2086 # DOCKER_ARGS is a list of options
docker run --rm ${DOCKER_ARGS:-} \
    --user "$(id -u):$(id -g)" \
    -v "$ROOT:$ROOT" -v "$GAME:$GAME" -v "$OUT:$OUT" -v "$CACHE:$CACHE" \
    -e HOME="$CACHE/home" -e CARGO_HOME="$CACHE/cargo" -e MKDS_DIRECT_CODEGEN_UNITS \
    -w "$ROOT" "$IMAGE" sh -euc '
        cargo build --release --locked --manifest-path build_tool/Cargo.toml --target-dir "$0/builder-target"
        exec "$0/builder-target/release/mkds_builder" portmaster "$1" --out "$2" --source "$3" ${4:+--jobs "$4"}
    ' "$CACHE" "$GAME" "$OUT" "$ROOT" "${JOBS:-}"
