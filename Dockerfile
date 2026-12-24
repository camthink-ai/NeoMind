# =============================================================================
# NeoMind Dockerfile — Multi-stage build (Ubuntu 22.04 / glibc 2.35)
# =============================================================================
# Usage:
#   docker build -t neomind:latest .
#   docker compose up -d
#
# Platforms: linux/amd64, linux/arm64
#
# Why glibc (not Alpine/musl): extensions ship native binaries (`extension.so`)
# built against glibc on Ubuntu — a musl container cannot dlopen a glibc-linked
# shared library (different libc + dynamic linker), so the extension marketplace
# is unusable in an Alpine image. Ubuntu 22.04 (glibc 2.35) matches the
# bare-metal release baseline (see release-build-glibc22.04 memory), so Docker
# and bare-metal load the exact same extension binaries. Both the build and
# runtime stages use ubuntu:22.04 so the produced binary + loaded extensions
# share one glibc version (2.35).
# ============================================================================

# ---------------------------------------------------------------------------
# Stage 1: Build frontend (static output — libc-irrelevant, alpine is fine)
# ---------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM node:20-alpine AS frontend

WORKDIR /build/web

# Install dependencies first (layer cache)
COPY web/package.json web/package-lock.json ./
RUN npm ci --ignore-scripts

# Copy source and build
COPY web/ ./
RUN npm run build

# ---------------------------------------------------------------------------
# Stage 2: Build backend (ubuntu:22.04 = glibc 2.35, matches bare-metal)
# ---------------------------------------------------------------------------
FROM ubuntu:22.04 AS backend

ARG TARGETARCH
ENV DEBIAN_FRONTEND=noninteractive

# build-essential = gcc + g++ + make (make is required by tikv-jemalloc-sys's
# C build). curl+ca-certificates for rustup. pkg-config for build scripts.
# No libssl-dev: reqwest/lettre are rustls-only; the only "openssl" in the tree
# is openssl-probe (pure-Rust cert-path lookup, no link).
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential \
        curl \
        ca-certificates \
        pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Install Rust (pin to match rust-toolchain.toml). ubuntu:22.04 has no official
# rust:*-jammy image, so rustup is the path to a glibc-2.35 toolchain.
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain 1.92.0 --profile minimal
ENV PATH="/root/.cargo/bin:${PATH}"

WORKDIR /build

# Cache dependencies by creating a dummy build first
COPY Cargo.toml Cargo.lock ./
COPY crates/neomind-core/Cargo.toml crates/neomind-core/Cargo.toml
COPY crates/neomind-api/Cargo.toml crates/neomind-api/Cargo.toml
COPY crates/neomind-agent/Cargo.toml crates/neomind-agent/Cargo.toml
COPY crates/neomind-cli/Cargo.toml crates/neomind-cli/Cargo.toml
COPY crates/neomind-cli-ops/Cargo.toml crates/neomind-cli-ops/Cargo.toml
COPY crates/neomind-storage/Cargo.toml crates/neomind-storage/Cargo.toml
COPY crates/neomind-devices/Cargo.toml crates/neomind-devices/Cargo.toml
COPY crates/neomind-rules/Cargo.toml crates/neomind-rules/Cargo.toml
COPY crates/neomind-messages/Cargo.toml crates/neomind-messages/Cargo.toml
COPY crates/neomind-llm-loop/Cargo.toml crates/neomind-llm-loop/Cargo.toml
COPY crates/neomind-ai-agent/Cargo.toml crates/neomind-ai-agent/Cargo.toml
COPY crates/neomind-extension-sdk/Cargo.toml crates/neomind-extension-sdk/Cargo.toml
COPY crates/neomind-extension-runner/Cargo.toml crates/neomind-extension-runner/Cargo.toml
COPY crates/neomind-data-push/Cargo.toml crates/neomind-data-push/Cargo.toml
COPY crates/neomind-core/tests/fixtures/smoke-extension/Cargo.toml crates/neomind-core/tests/fixtures/smoke-extension/Cargo.toml

# Create dummy source files for dependency caching
RUN mkdir -p crates/neomind-core/src && echo "" > crates/neomind-core/src/lib.rs && \
    mkdir -p crates/neomind-api/src && echo "fn main(){}" > crates/neomind-api/src/lib.rs && \
    mkdir -p crates/neomind-agent/src && echo "" > crates/neomind-agent/src/lib.rs && \
    mkdir -p crates/neomind-cli/src && echo "fn main(){}" > crates/neomind-cli/src/main.rs && \
    mkdir -p crates/neomind-cli-ops/src && echo "" > crates/neomind-cli-ops/src/lib.rs && \
    mkdir -p crates/neomind-storage/src && echo "" > crates/neomind-storage/src/lib.rs && \
    mkdir -p crates/neomind-devices/src && echo "" > crates/neomind-devices/src/lib.rs && \
    mkdir -p crates/neomind-rules/src && echo "" > crates/neomind-rules/src/lib.rs && \
    mkdir -p crates/neomind-messages/src && echo "" > crates/neomind-messages/src/lib.rs && \
    mkdir -p crates/neomind-llm-loop/src && echo "" > crates/neomind-llm-loop/src/lib.rs && \
    mkdir -p crates/neomind-ai-agent/src crates/neomind-ai-agent/tests && echo "" > crates/neomind-ai-agent/src/lib.rs && \
    for t in t1_event_vision t12_daily_brief t13_partial_meter behavior_matrix t11_throttle_dryrun hold_round2_acceptance hold_round3_acceptance hold_round4_acceptance hold_round5_acceptance hold_round6_acceptance batch1_production presend_intent_durable; do echo "" > "crates/neomind-ai-agent/tests/${t}.rs"; done && \
    mkdir -p crates/neomind-extension-sdk/src && echo "" > crates/neomind-extension-sdk/src/lib.rs && \
    mkdir -p crates/neomind-extension-runner/src && echo "fn main(){}" > crates/neomind-extension-runner/src/main.rs && \
    mkdir -p crates/neomind-data-push/src && echo "" > crates/neomind-data-push/src/lib.rs && \
    mkdir -p crates/neomind-core/tests/fixtures/smoke-extension/src && echo "" > crates/neomind-core/tests/fixtures/smoke-extension/src/lib.rs && \
    mkdir -p crates/neomind-core/tests/fixtures/smoke-extension && echo "fn main(){}" > crates/neomind-core/tests/fixtures/smoke-extension/build.rs

# jemalloc (neomind-cli global allocator) must assume 64KB pages on ARM, else it
# crashes on 64KB-page hosts like Raspberry Pi 5 / Jetson (the arm64 container
# runs on the host kernel, so a 64KB-page Pi5 host still sees 64KB pages inside
# the container). No-op on amd64 (4KB pages). See release-build-glibc22.04.
RUN if [ "$TARGETARCH" = "arm64" ] || [ "$TARGETARCH" = "aarch64" ]; then export JEMALLOC_SYS_WITH_LG_PAGE=16; fi && \
    cargo build --release -p neomind-cli -p neomind-extension-runner 2>/dev/null || true

# Copy real source code and build.
COPY crates/ crates/
# COPY preserves the context's (git-checkout) mtimes, which can be OLDER than
# the dummy-source artifacts from the dependency-cache layer above — cargo's
# mtime fingerprints then consider the real sources unchanged and silently
# reuses the EMPTY dummy crates (observed: extension-runner importing an SDK
# that "has no symbols"). Touching every source file after the copy forces a
# rebuild of all workspace crates while keeping the dependency cache.
RUN find crates/ -name "*.rs" -exec touch {} + && \
    if [ "$TARGETARCH" = "arm64" ] || [ "$TARGETARCH" = "aarch64" ]; then export JEMALLOC_SYS_WITH_LG_PAGE=16; fi && \
    cargo build --release -p neomind-cli -p neomind-extension-runner

# ---------------------------------------------------------------------------
# Stage 3: Bundled llama-server (llama.cpp) for the builtin LFM model.
#   Pin MUST match LLAMA_CPP_VERSION (scripts/check_llama_pin_sync.py).
#   amd64 → GGML_AMX_INT8=OFF (llama.cpp #19184: AMX breaks LFM shortconv)
#   arm64 → GGML_NATIVE=OFF + armv8.2-a (no SVE; Neoverse hosts SIGILL on Orin)
#   UI off → NeoMind only needs the OpenAI-compatible API; HF prebuilt UI
#            currently ships without workbox and fails cmake (v1.3.0 docker).
# ---------------------------------------------------------------------------
FROM ubuntu:22.04 AS llamaserver
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates cmake build-essential \
    && rm -rf /var/lib/apt/lists/*
# curl+tarball (not git clone) — Docker build networks often block git; the
# tarball is a plain HTTPS GET and is uniformly reliable.
RUN curl -fsSL -o /tmp/llama.cpp.tar.gz \
      https://github.com/ggml-org/llama.cpp/archive/refs/tags/b13683.tar.gz \
    && mkdir -p /build/llama.cpp \
    && tar -xzf /tmp/llama.cpp.tar.gz -C /build/llama.cpp --strip-components=1 \
    && rm /tmp/llama.cpp.tar.gz
WORKDIR /build/llama.cpp
RUN set -eu; \
    flags="-DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DLLAMA_CURL=OFF -DGGML_LLAMAFILE=OFF -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF"; \
    if [ "$TARGETARCH" = "amd64" ]; then \
      flags="$flags -DGGML_AMX_INT8=OFF"; \
    elif [ "$TARGETARCH" = "arm64" ] || [ "$TARGETARCH" = "aarch64" ]; then \
      flags="$flags -DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8.2-a"; \
    fi; \
    # shellcheck disable=SC2086 — intentional word-split of cmake flags
    cmake -B build $flags \
    && cmake --build build --target llama-server -j"$(nproc)"

# ---------------------------------------------------------------------------
# Stage 4: Runtime (ubuntu:22.04 = glibc 2.35, same as build)
# ---------------------------------------------------------------------------
FROM ubuntu:22.04 AS runtime

# Which builtin model to pre-bundle into the image (out-of-box agent use).
#   sparkx2.6-1.7b | sparkx2.6-4b | lfm3-1.7b | qwen3.5-4b | none
# `none` skips the ~1.1-3.5GB download — for deployments that bring their own
# LLM backend or want the smallest image (the in-app wizard can still
# download a model on demand).
ARG NEOMIND_BUNDLE_MODEL=sparkx2.6-1.7b

ENV DEBIAN_FRONTEND=noninteractive

# apt-get upgrade patches base-image packages between refreshes (the main
# source of "high" findings in image scans). Then add runtime deps.
#
# python3 + python3-pip: agents and Python-sidecar extensions (voice / TTS /
# ASR / OCR-VL…) invoke `python3` for data processing and sidecar services.
# Without it, `python3` in the container exits 127 and those workloads fail.
# python-is-python3: scripts/extensions that hardcode `python` get it too.
#
# ffmpeg intentionally NOT included: +~326MB for media/stream pipelines
# (stream-player, video extensions). If you need it, add `ffmpeg` to the apt
# line below — the image then grows to ~450MB.
RUN apt-get update && apt-get upgrade -y && \
    apt-get install -y --no-install-recommends ca-certificates curl tzdata \
        python3 python3-pip python-is-python3 \
        libgomp1 && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system neomind && useradd --system --gid neomind --home-dir /app neomind

WORKDIR /app

# Copy backend binaries (neomind finds extension-runner in same directory or PATH)
COPY --from=backend /build/target/release/neomind /usr/local/bin/neomind
COPY --from=backend /build/target/release/neomind-extension-runner /usr/local/bin/neomind-extension-runner

# Copy the bundled llama-server (spawned by the builtin LFM bootstrap).
# NOTE: links against libgomp (OpenMP) — the runtime stage's `libgomp1` is
# what makes this binary exec; removing it silently breaks the builtin LLM.
COPY --from=llamaserver /build/llama.cpp/build/bin/llama-server /usr/local/bin/neomind-llama-server

# Copy frontend build output
COPY --from=frontend /build/web/dist /var/www/neomind

# Pre-bundle the chosen builtin model (or none). The bootstrap reads the
# manifest, so both the GGUF and manifest.json must land under
# /app/data/models/<id>/. The VOLUME at /app/data initializes from this
# content on first run; a bind-mounted /app/data skips the seed (use the
# download API there).
#
# Each model maps to its HF repo file + the canonical local name + pinned
# sha (must match crates/neomind-core/src/builtin_llm/manifest.rs).
RUN set -eu; \
    mkdir -p /app/data; \
    id="$NEOMIND_BUNDLE_MODEL"; \
    case "$id" in \
      none) echo "NEOMIND_BUNDLE_MODEL=none — no model pre-bundled";; \
      sparkx2.6-1.7b) \
        d=/app/data/models/sparkx2.6-1.7b; mkdir -p "$d"; \
        f="$d/sparkx2.6-1.7b-q4_k_m.gguf"; \
        sha="7abd9859c10924be3c583945456fa9b25d0569484876105a7b7376f7938fffb7"; \
        curl -fsSL -o "$f" https://huggingface.co/XHToken/Spark-X2.6-1.7B-GGUF/resolve/main/Spark-X2.6-1.7B-Q4_K_M.gguf; \
        echo "$sha  $f" | sha256sum -c -; \
        printf '{"id":"sparkx2.6-1.7b","version":"1.0","file_name":"sparkx2.6-1.7b-q4_k_m.gguf","sha256":"%s","quant":"q4_k_m"}' "$sha" > "$d/manifest.json";; \
      sparkx2.6-4b) \
        d=/app/data/models/sparkx2.6-4b; mkdir -p "$d"; \
        f="$d/sparkx2.6-4b-q4_k_m.gguf"; \
        sha="91cb2811aebb47ac916aa619d27d4cdd7f4143106b7917accb8ead4cd7f5cbd9"; \
        curl -fsSL -o "$f" https://huggingface.co/XHToken/Spark-X2.6-4B-GGUF/resolve/main/Spark-X2.6-4B-Q4_K_M.gguf; \
        echo "$sha  $f" | sha256sum -c -; \
        printf '{"id":"sparkx2.6-4b","version":"1.0","file_name":"sparkx2.6-4b-q4_k_m.gguf","sha256":"%s","quant":"q4_k_m"}' "$sha" > "$d/manifest.json";; \
      lfm3-1.7b) \
        d=/app/data/models/lfm3-1.7b; mkdir -p "$d"; \
        f="$d/lfm3-1.7b-q4_k_m.gguf"; \
        sha="3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4"; \
        curl -fsSL -o "$f" https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF/resolve/main/LFM3-1.7B-Q4_K_M.gguf; \
        echo "$sha  $f" | sha256sum -c -; \
        printf '{"id":"lfm3-1.7b","version":"1.0","file_name":"lfm3-1.7b-q4_k_m.gguf","sha256":"%s","quant":"q4_k_m"}' "$sha" > "$d/manifest.json";; \
      qwen3.5-4b) \
        d=/app/data/models/qwen3.5-4b; mkdir -p "$d"; \
        f="$d/qwen3.5-4b-q4_k_m.gguf"; \
        sha="00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4"; \
        mm_f="$d/qwen3.5-4b-mmproj-f16.gguf"; \
        mm_sha="cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864"; \
        curl -fsSL -o "$f" https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf; \
        echo "$sha  $f" | sha256sum -c -; \
        curl -fsSL -o "$mm_f" https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf; \
        echo "$mm_sha  $mm_f" | sha256sum -c -; \
        printf '{"id":"qwen3.5-4b","version":"1.0","file_name":"qwen3.5-4b-q4_k_m.gguf","sha256":"%s","quant":"q4_k_m","mmproj":{"file_name":"qwen3.5-4b-mmproj-f16.gguf","sha256":"%s"}}' "$sha" "$mm_sha" > "$d/manifest.json";; \
      *) echo "Unknown NEOMIND_BUNDLE_MODEL: $id" >&2; exit 1;; \
    esac; \
    chown neomind:neomind /app && chown -R neomind:neomind /app/data

# Environment defaults
ENV NEOMIND_WEB_DIR=/var/www/neomind
# Marker for the self-upgrade feature: containers upgrade by replacing the
# image (docker compose pull && up -d), never in-place — the About page
# shows that hint instead of an upgrade button.
ENV NEOMIND_IN_DOCKER=1
ENV RUST_LOG=neomind=info
ENV RUST_BACKTRACE=1

EXPOSE 9375 1883 8081

# Health check
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -f http://localhost:9375/api/health || exit 1

USER neomind

VOLUME ["/app/data"]

ENTRYPOINT ["neomind"]
CMD ["serve"]
