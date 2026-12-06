#!/bin/bash
# Linux release launcher, run inside ubuntu:20.04 (glibc 2.31) by .github/workflows/release.yml.
# Output: MKDSrust-linux-x64.tar.gz (MKDSrust/MKDSrust, README.txt, LICENSE) in the checkout.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config \
    libasound2-dev libudev-dev libgtk-3-dev libxkbcommon-dev
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "${RUST_VERSION:?}"
. "$HOME/.cargo/env"
git config --global --add safe.directory /src
MKDS_EMBED_GENERATOR=1 cargo build --release --locked --manifest-path launcher/Cargo.toml
echo "Newest glibc symbol the launcher needs:"
objdump -T launcher/target/release/MKDSrust | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1
rm -rf pkg && mkdir -p pkg/MKDSrust
cp launcher/target/release/MKDSrust pkg/MKDSrust/
cp launcher/README-linux.txt pkg/MKDSrust/README.txt
cp LICENSE pkg/MKDSrust/
cp recomplauncher.json pkg/MKDSrust/
tar -C pkg -czf MKDSrust-linux-x64.tar.gz MKDSrust
# Files written in the container belong to root; let the runner clean up.
chmod -R a+rwX pkg launcher/target MKDSrust-linux-x64.tar.gz
