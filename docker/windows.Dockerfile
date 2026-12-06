# Windows targets for the command line (architecture AD-11). Same pinned Rust base as
# rust.Dockerfile, plus the MinGW toolchains that the two targets link with: i686-pc-windows-gnu
# (32-bit, for 32-bit J2534 drivers) and x86_64-pc-windows-gnu (64-bit, for the OpenDIAG x64
# driver). Versions match the packages Debian bookworm offers at pin time, as opendiag-firmware
# does for its j2534 driver. osslsigncode signs the Windows programs when a key is supplied
# (tools/docker/package.sh). One image serves both services, so the toolchains cannot drift apart.
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc-mingw-w64-i686=12.2.0-14+25.2 \
    binutils-mingw-w64-i686=2.40-2+10.4 \
    gcc-mingw-w64-x86-64=12.2.0-14+25.2 \
    binutils-mingw-w64-x86-64=2.40-2+10.4 \
    osslsigncode=2.5-4 \
    && rm -rf /var/lib/apt/lists/*

RUN rustup target add i686-pc-windows-gnu x86_64-pc-windows-gnu \
    && rustup component add rustfmt clippy

WORKDIR /project
COPY . .
