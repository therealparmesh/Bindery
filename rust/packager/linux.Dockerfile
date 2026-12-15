# Build against the same glibc baseline as the standalone runtime check.
ARG RUST_VERSION=1
FROM rust:${RUST_VERSION}-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libwayland-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY LICENSE COPYRIGHT ./
COPY rust/ rust/
ARG ARTIFACT
RUN test -n "$ARTIFACT" && cargo run --locked --manifest-path rust/packager/Cargo.toml -- \
    linux --output "/dist/$ARTIFACT"

FROM scratch
COPY --from=build /dist/ /
