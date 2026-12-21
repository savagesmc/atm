# syntax=docker/dockerfile:1

FROM rust:1.88-bookworm AS pkg-builder
WORKDIR /build

RUN cargo install --locked cargo-deb cargo-generate-rpm

COPY Cargo.toml Cargo.lock build.rs README.md LICENSE ./
RUN mkdir -p src && \
    printf 'pub fn _stub() {}\n' > src/lib.rs && \
    printf 'fn main() {}\n' > src/main.rs && \
    cargo build --release --locked && \
    rm -rf src

COPY src ./src
RUN touch src/lib.rs src/main.rs && \
    cargo build --release --locked && \
    mkdir -p /out && \
    cargo deb --no-build --output /out/atm-linux.deb && \
    cargo generate-rpm && \
    cp target/generate-rpm/*.rpm /out/atm-linux.rpm

FROM scratch AS artifacts
COPY --from=pkg-builder /out/ /
