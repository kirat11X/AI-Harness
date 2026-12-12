# syntax=docker/dockerfile:1

# --- Stage 1: Build React + Vite Frontend ---
FROM node:24-bookworm-slim AS frontend
WORKDIR /app/src-ui
COPY src-ui/package.json src-ui/package-lock.json ./
RUN npm ci
COPY src-ui/ ./
RUN npm run build

# --- Stage 2: Build Rust / Tauri v2 Workspace ---
FROM rust:1-bookworm AS builder
WORKDIR /app

# Tauri v2, Whisper (cmake/clang), Audio (alsa), and SSH/Git system dependencies
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    cmake \
    clang \
    libclang-dev \
    pkg-config \
    libssl-dev \
    libwebkit2gtk-4.1-dev \
    libgtk-3-dev \
    libayatana-appindicator3-dev \
    librsvg2-dev \
    libasound2-dev \
    patchelf \
    openssh-client \
    git \
    curl \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock LICENSE ./
COPY src-tauri/ ./src-tauri/
COPY --from=frontend /app/src-ui/dist ./src-ui/dist
COPY --from=frontend /app/src-ui/isolation-dist ./src-ui/isolation-dist

# Build release binary & compile unit tests
RUN cargo build --release --manifest-path src-tauri/Cargo.toml --features custom-protocol

# --- Stage 3: Minimal Linux Runtime / Artifact Image ---
FROM debian:bookworm-slim AS runtime
WORKDIR /app

RUN apt-get update && apt-get install -y --no-install-recommends \
    libwebkit2gtk-4.1-0 \
    libgtk-3-0 \
    libayatana-appindicator3-1 \
    librsvg2-2 \
    libasound2 \
    openssh-client \
    git \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/ai-harness /usr/local/bin/ai-harness
COPY --from=builder /app/LICENSE /app/LICENSE

ENV HARNESS_HOME=/root/.harness
VOLUME ["/root/.harness"]

ENTRYPOINT ["ai-harness"]
