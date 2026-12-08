#!/bin/bash
# Linux release launcher, run inside ubuntu:20.04 (glibc 2.31) by .github/workflows/release.yml.
# Output: MKDSrust-linux-x64.tar.gz (MKDSrust/MKDSrust, README.txt, LICENSE) in the checkout.
set -euo pipefail
# On failure, the end of the log also becomes an annotation (readable on the run's page and through the public API).
exec > >(tee /tmp/build-linux.log) 2>&1
trap 'sleep 1; echo "::error title=build-linux.sh failed (line $LINENO)::$(tail -n 40 /tmp/build-linux.log | sed -e "s/%/%25/g" -e "s/\r//g" | sed -e ":a;N;\$!ba;s/\n/%0A/g")"' ERR
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config \
    libasound2-dev libudev-dev libgtk-3-dev libxkbcommon-dev xz-utils zip
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "${RUST_VERSION:?}"
. "$HOME/.cargo/env"
git config --global --add safe.directory /src
MKDS_EMBED_GENERATOR=1 cargo build --release --locked --manifest-path launcher/Cargo.toml
echo "Newest glibc symbol the launcher needs:"
objdump -T launcher/target/release/MKDSrust | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1
rm -rf pkg && mkdir -p pkg/MKDSrust
cp launcher/target/release/MKDSrust pkg/MKDSrust/
cp launcher/README-linux.txt pkg/MKDSrust/README.txt
cp launcher/build-android.sh pkg/MKDSrust/ && chmod +x pkg/MKDSrust/build-android.sh
cp LICENSE pkg/MKDSrust/
cp recomplauncher.json pkg/MKDSrust/
tar -C pkg -czf MKDSrust-linux-x64.tar.gz MKDSrust
# The Android builder: the same program, started through build-android.sh, with its own guide.
rm -rf apk && mkdir -p apk/MKDSrust-android-builder
cp pkg/MKDSrust/MKDSrust pkg/MKDSrust/build-android.sh LICENSE apk/MKDSrust-android-builder/
cp launcher/README-android.txt apk/MKDSrust-android-builder/README.txt
tar -C apk -czf MKDSrust-android-builder-linux-x64.tar.gz MKDSrust-android-builder
# The precompiled runtime players of this version download, made by the packaged launcher from its own source and
# toolchain; its link kit comes from this glibc 2.31 system, so games link for glibc 2.31 and newer.
pkg/MKDSrust/MKDSrust --export-runtime "$PWD/runtime"
test -f runtime/manifest.json
ls runtime/linkkit
(cd runtime && zip -qr -5 ../MKDSrust-runtime-linux-x64.pack .)
sha256sum MKDSrust-runtime-linux-x64.pack | cut -d' ' -f1 > MKDSrust-runtime-linux-x64.pack.sha256
ls -l MKDSrust-runtime-linux-x64.pack*
# Files written in the container belong to root; let the runner clean up.
chmod -R a+rwX pkg apk launcher/target runtime MKDSrust-linux-x64.tar.gz MKDSrust-android-builder-linux-x64.tar.gz MKDSrust-runtime-linux-x64.pack*
