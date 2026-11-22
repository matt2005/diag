# Phase 2 loopback: the Rust test image plus the peer's Python runtime and cmake for
# the firmware contract library. Pinned by digest like the other images (AD-10).
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-venv cmake \
    && rm -rf /var/lib/apt/lists/*

# protobuf 7.36.1 generates the committed protocol/j2534_pb2.py. Debian's python3-protobuf
# is too old to import it.
RUN python3 -m venv /opt/peer \
    && /opt/peer/bin/pip install --no-cache-dir protobuf==7.36.1

ENV PATH=/opt/peer/bin:$PATH

RUN rustup component add rustfmt clippy

WORKDIR /project
COPY . .
