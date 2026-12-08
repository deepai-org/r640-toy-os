FROM rust:1.95.0-bookworm@sha256:6258907abe69656e41cd992e0b705cdcfabcbbe3db374f92ed2d47121282d4a1 AS build
RUN rustup target add x86_64-unknown-uefi x86_64-unknown-none
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY guest ./guest
COPY monitor ./monitor
COPY entry.S .
ARG SMP=0
ARG IPC_BENCH=0
ARG APP_FAULT_TEST=0
ARG TOY_IPV4=0x0a00020f
ENV RUSTFLAGS="-C link-arg=/timestamp:0"
RUN TOY_IPV4=$TOY_IPV4 guest/build.sh /tmp/guests && export GUEST_DIR=/tmp/guests && \
    rustc --edition=2021 --test monitor/check.rs -o /tmp/check && /tmp/check && \
    cargo build --locked --release --target x86_64-unknown-uefi

FROM scratch
COPY --from=build /src/target/x86_64-unknown-uefi/release/toy.efi /
