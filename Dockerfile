FROM rust:slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends git libssl-dev pkg-config
WORKDIR /src
COPY . .
ARG NMSR_REVISION=unknown
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_LTO=thin
RUN --mount=type=cache,id=nmsr-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=nmsr-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=nmsr-target,target=/src/target \
    cargo build --locked --release -p nmsr-aas --features ears && \
    install -s target/release/nmsr-aas /nmsr-aas

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends mesa-vulkan-drivers libvulkan1 llvm-15-dev lld-15 g++ libssl3 ca-certificates
WORKDIR /build
COPY docker/runtime.sh .
COPY --from=builder /nmsr-aas /nmsr-aas
RUN sh runtime.sh

FROM scratch
COPY --from=runtime /runtime/ /
WORKDIR /nmsr
COPY --from=builder /nmsr-aas ./nmsr-aas
COPY LICENSE-APACHE LICENSE-MIT config.tom[l] ./
ENV NMSR_USE_SMAA=1 NMSR_SAMPLE_COUNT=1 WGPU_BACKEND=vulkan \
    LP_NUM_THREADS=8 TOKIO_WORKER_THREADS=4 MALLOC_ARENA_MAX=4 \
    MESA_SHADER_CACHE_DIR=/nmsr/cache/mesa MESA_SHADER_CACHE_MAX_SIZE=8M \
    SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
EXPOSE 8080
CMD ["/nmsr/nmsr-aas"]
