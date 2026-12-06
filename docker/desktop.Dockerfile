# Build image for the Tauri desktop shell (Phase 12, AD-10). The Rust base is the same digest as
# docker/rust.Dockerfile. The project is mounted at /project, not copied, so the image holds only
# tools. The apt packages are not version-pinned: the image is not byte-reproducible until they are.
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev \
    gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64 osslsigncode \
    && rm -rf /var/lib/apt/lists/*

RUN rustup component add rustfmt clippy && rustup target add x86_64-pc-windows-gnu

WORKDIR /project
