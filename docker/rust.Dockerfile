# Rust 1.97.1 on Debian bookworm, pinned by digest (architecture AD-10).
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

RUN rustup component add rustfmt clippy

WORKDIR /project
COPY . .
