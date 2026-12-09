# Cross-compiles MKDSrust games for aarch64 Linux handhelds (PortMaster) from an x86-64 PC.
# Ubuntu 20.04 (glibc 2.31), like the Linux release, so games run on every PortMaster firmware.
FROM ubuntu:20.04
ARG RUST_VERSION=1.96.0
ENV DEBIAN_FRONTEND=noninteractive
RUN sed -i 's/^deb http/deb [arch=amd64] http/' /etc/apt/sources.list \
 && dpkg --add-architecture arm64 \
 && printf '%s\n' \
    'deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports focal main universe' \
    'deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports focal-updates main universe' \
    > /etc/apt/sources.list.d/arm64.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config \
    gcc-aarch64-linux-gnu g++-aarch64-linux-gnu libc6-dev-arm64-cross \
    libasound2-dev:arm64 libudev-dev:arm64 \
 && rm -rf /var/lib/apt/lists/*
ENV CARGO_HOME=/usr/local/cargo RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST_VERSION" \
    --target aarch64-unknown-linux-gnu \
 && chmod -R a+rwX /usr/local/cargo /usr/local/rustup
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    PKG_CONFIG_ALLOW_CROSS=1 \
    PKG_CONFIG_PATH_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig
