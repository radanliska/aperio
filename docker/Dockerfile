# syntax=docker/dockerfile:1.7
#
# aperio: single static binary (x86_64 or aarch64, musl) with the frontend embedded.
# Build (from the repo root; see scripts/build-linux.sh):
#   docker buildx build --platform linux/amd64 -f docker/Dockerfile -t aperio:dev --load .
# `--platform linux/arm64` builds the arm64 binary and image the same way; the Rust target is
# chosen from the platform (TARGETARCH).
#
# The Rust stage runs NATIVELY on the build host (arm64 on an Apple Silicon Mac, x86_64 on a
# Linux CI box) and cross-compiles with cargo-zigbuild, so no QEMU emulation is involved for
# the compile. The final image is distroless "static" because the app trusts the platform CA
# store (rustls-native-certs for LDAPS, the rustls platform verifier for Elasticsearch), which
# `scratch` would not have.

# The base images below are also pinned by digest (the tag stays for readability); when a version
# here changes, update the matching @sha256 (docker buildx imagetools inspect <image>:<tag>).
# ZIG_VERSION must match the wheel hashes in the pip step of stage 2.
ARG NODE_VERSION=24.22.2
ARG RUST_VERSION=1.99.1
ARG ZIG_VERSION=0.15.2
ARG ZIGBUILD_VERSION=0.24.0

# ---------------------------------------------------------------------------------------------
# Stage 1: frontend (output is architecture independent, so it always runs on the build host)
# ---------------------------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM node:${NODE_VERSION}-bookworm-slim@sha256:01d566e8d94d8c619591d78652babfccd3c6992a3dffa9ed5ab39e11cf6c70e9 AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm,id=ap-npm \
    npm ci --no-audit --no-fund
COPY web/ ./
# rust-embed records each file's mtime in the binary: pin them so the binary is reproducible.
RUN npm run build && find dist -exec touch -h -d @0 {} +

# ---------------------------------------------------------------------------------------------
# Stage 2: Rust toolchain with zig as the cross linker/C compiler (needed by ring's C parts)
# ---------------------------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM rust:${RUST_VERSION}-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS toolchain
ARG ZIG_VERSION
ARG ZIGBUILD_VERSION
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-venv \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv /opt/zig \
    && printf '%s\n' \
         "ziglang==${ZIG_VERSION} --hash=sha256:806316453d1ede7174ed3fefb8e5348154629089c3bb5fe812dfd0e172fac130 --hash=sha256:edc0aa60ec964a4cf462d40f68d7de242ddf37fd9a80f2afaee6397059463230" \
       | /opt/zig/bin/pip install --no-cache-dir --require-hashes -r /dev/stdin \
    && ln -s /opt/zig/bin/python-zig /usr/local/bin/zig \
    && rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=ap-cargo-registry \
    cargo install cargo-zigbuild --version "${ZIGBUILD_VERSION}" --locked

# ---------------------------------------------------------------------------------------------
# Stage 3: compile ap-server (release profile from Cargo.toml: fat LTO, stripped, panic=abort)
# ---------------------------------------------------------------------------------------------
FROM toolchain AS build
ARG TARGETARCH
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
COPY --from=web /web/dist web/dist
# The target dir and the registry live in BuildKit cache mounts, so a rebuild after a source
# change only recompiles the workspace crates (cargo's freshness check is mtime based and the
# host's mtimes can be older than the cached artifacts, so the sources are touched: this RUN
# only re-executes when the COPY layers above changed anyway).
ENV CARGO_HOME=/usr/local/cargo \
    CARGO_TARGET_DIR=/cache/target \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="--remap-path-prefix=/src=/build --remap-path-prefix=/usr/local/cargo=/cargo"
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=ap-cargo-registry \
    --mount=type=cache,target=/cache/target,id=ap-cargo-target-${TARGETARCH} \
    case "${TARGETARCH}" in \
      amd64) RUST_TARGET=x86_64-unknown-linux-musl ;; \
      arm64) RUST_TARGET=aarch64-unknown-linux-musl ;; \
      *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac \
    && find crates Cargo.toml Cargo.lock -type f -exec touch {} + \
    && cargo zigbuild --release --locked --target "${RUST_TARGET}" -p ap-server \
    && install -D "/cache/target/${RUST_TARGET}/release/ap-server" /out/aperio

# Only used by `--target binary --output type=local,dest=...` (scripts/build-linux.sh).
FROM scratch AS binary
COPY --from=build /out/aperio /aperio

# ---------------------------------------------------------------------------------------------
# Stage 4: runtime image. Contents: the binary, CA bundle, /etc/passwd. No shell, no package
# manager. Works with `--read-only` (the app writes nothing) and `--cap-drop ALL`.
# ---------------------------------------------------------------------------------------------
FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab AS runtime
ARG RUST_VERSION
LABEL org.opencontainers.image.title="aperio" \
      org.opencontainers.image.description="Web admin UI for Elasticsearch 8 and 9" \
      org.opencontainers.image.licenses="PolyForm-Noncommercial-1.0.0" \
      org.opencontainers.image.base.name="gcr.io/distroless/static-debian12:nonroot" \
      org.opencontainers.image.vendor="aperio"
COPY --from=build /out/aperio /usr/local/bin/aperio
# Config: mount a TOML file at this path (`-v ./aperio.toml:/etc/aperio/aperio.toml:ro`).
# Session key: APERIO_SESSION_KEY (base64) or server.session_key_file, see docs/DEPLOYMENT.md.
# `server.listen` defaults to 0.0.0.0:9000; set it in the file (or APERIO_LISTEN) to change it.
ENV APERIO_CONFIG=/etc/aperio/aperio.toml
USER 10001:10001
EXPOSE 9000
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/aperio", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/aperio"]
