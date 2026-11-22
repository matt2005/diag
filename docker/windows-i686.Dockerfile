# 32-bit Windows target for J2534 driver loading (architecture AD-11). Same pinned
# Rust base as rust.Dockerfile, plus the MinGW i686 toolchain that the
# i686-pc-windows-gnu target links with. Versions match the packages Debian
# bookworm offers at pin time, as opendiag-firmware does for its j2534 driver.
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc-mingw-w64-i686=12.2.0-14+25.2 \
    binutils-mingw-w64-i686=2.40-2+10.4 \
    && rm -rf /var/lib/apt/lists/*

RUN rustup target add i686-pc-windows-gnu && rustup component add rustfmt clippy

WORKDIR /project
COPY . .
