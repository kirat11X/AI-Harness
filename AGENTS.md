# AGENTS.md — AI Harness Workspace (`ai-harness`)

## License
Distributed under the **PolyForm Noncommercial License 1.0.0** (see `LICENSE`). Free for noncommercial use, modification, and sharing; commercial sale or commercial use is prohibited without a separate commercial license.

## Architecture & Engineering Rules (Strict)

1. **Trait-Based OOP (Zero Duplication):**
   - Never create separate spawner implementations for individual AI CLIs or SSH hosts.
   - All runners implement `core::runner::AgentRunner`. One generic `CliPtyRunner` configured via `ProviderConfig` handles both `ExecutionTarget::Local` and `ExecutionTarget::SshRemote` (`ssh -t`).
   - All voice backends implement `#[async_trait] core::voice::VoiceTranscriber` (`MoonshineTranscriber` default, `WhisperLargeTranscriber` CPU, `ApiTranscriber` Groq/OpenAI) fed by one shared `cpal` `AudioRecorder`.
   - Routing implements `core::router::TranscriptRouter`; Vault implements `core::vault::VaultStore` with `RemoteTransfer` for SSH/SCP syncing.
   - Decouple core modules from Tauri runtime via `core::EventSink`, `core::runner::BrowserHost`, and `core::vault::RemoteTransfer` so all unit tests run headlessly.

2. **Split-Compute Performance:**
   - All PTY/SSH streaming, ANSI-stripped rate-limit detection, Ollama HTTP routing, Vault syncing (Local symlinks & SSH/SCP), and voice transcription run in native Rust (`tokio`).
   - `src-ui/` is strictly a thin React + TypeScript + `xterm.js` + Tailwind CSS presentation layer (BridgeMind-inspired Workspace + Open WebUI-inspired Settings).

3. **Lossless Prompt Integrity:**
   - Never allow the local router LLM (configurable in Settings from 3B up to 14B+ via Ollama) to rewrite, summarize, or drop prompt text.
   - `LocalRouter` splits transcripts into byte-offset `TranscriptChunk` spans, asks Ollama *only* for JSON-schema-constrained `RouteSpan` indices (`target`, `ssh_project`, `chunk_range`, `skills`), and slices `&raw_transcript[start_byte..end_byte]` byte-for-byte intact.

4. **Human-in-the-Loop Browser Safety:**
   - `BrowserResearchRunner` opens a persistent Tauri `WebviewWindow` bound to the account profile's `data_directory`, pastes/copies the verbatim prompt into the composer, marks the tab **"Ready — Press Enter"**, and **never auto-submits**.

## Directory Layout

- `LICENSE` — PolyForm Noncommercial License 1.0.0.
- `Cargo.toml` — Rust workspace manifest (MSRV `1.92+`).
- `.github/workflows/ci.yml` — GitHub Actions CI (`rust-check`, `frontend-check`, `secret-scan`).
- `src-tauri/` — Tauri v2 (`2.13`) native backend.
  - `src/main.rs` — Thin executable entrypoint.
  - `src/lib.rs` — Tauri app builder, plugins, global push-to-talk shortcut, and IPC handlers.
  - `src/config.rs` — Persistent `~/.harness/settings.json` store (Models, Voice, API keys, SSH hosts, custom CLI providers).
  - `src/orchestrator.rs` — Central coordinator owning Settings, Runners, Profiles, Router, Vault, and VoiceService.
  - `src/core/` — Pure Rust domain modules:
    - `mod.rs`, `runner.rs`, `profile.rs`, `router.rs`, `vault.rs`, `voice.rs`.
    - `secrets.rs` — OS keyring / encrypted credential store replacing plaintext secrets in `settings.json`.
    - `redactor.rs` — Streaming secret/PII redaction firewall before PTY, API, telemetry, or vault dispatch.
    - `github_ingest.rs` — Universal GitHub/Gist/archive/Markdown ingestion, classification, and symlink integration.
    - `skill_scanner.rs` — Zero-execution static quarantine scanner for hidden Unicode, obfuscation, RCE, and bundled MCPs.
    - `pipeline.rs` — 7-stage pipeline execution engine, SQLite WAL telemetry store, and bounded `TabStreamHub`.
    - `worktree.rs` — Isolated Git worktree lifecycle manager for parallel local CLI agent runs.
  - `tests/` — Offline `wiremock` integration suite (`v1_integration.rs`) and live 4-URL acceptance suite (`live_urls_acceptance.rs`).
- `src-ui/` — React + TypeScript + Vite + `xterm.js` + Tailwind CSS Workspace & Settings UI.
  - `isolation-dist/` — Sandboxed Tauri v2 isolation pattern assets.
- `e2e/` — WebdriverIO + `@wdio/tauri-service` desktop E2E verification suite.

## Build, Test & Verification Commands

### Linux (Fedora 44 Podman Builder & Frontend)

```bash
# Rust unit tests & strict clippy inside Fedora 44 builder container
TOOLCHAIN_DIR=$(rustc --print sysroot)
podman run --rm --security-opt label=disable --network=host \
  -v "$PWD:/workspace" \
  -v "$TOOLCHAIN_DIR:/toolchain:ro" \
  -v "$HOME/.cargo:/cargo-home" \
  -v "$HOME/.rustup:/rustup-home:ro" \
  -e CARGO_HOME=/cargo-home \
  -e RUSTUP_HOME=/rustup-home \
  -e CARGO_TARGET_DIR=/workspace/target/podman \
  -e HTTPS_PROXY="${HTTPS_PROXY:-}" \
  -e HTTP_PROXY="${HTTP_PROXY:-}" \
  -e PATH="/toolchain/bin:/usr/local/bin:/usr/bin:/bin" \
  -e LD_LIBRARY_PATH="/toolchain/lib" \
  -w /workspace \
  localhost/ai-harness-fedora44-builder:latest \
  bash -lc 'cargo test --workspace --no-default-features -- --test-threads=4 && cargo clippy --workspace --no-default-features --all-targets -- -D warnings'

# Frontend build (from ai-harness/src-ui)
cd src-ui && npm run build
```

### Windows PowerShell

> **Windows PowerShell note:** Use `npm.cmd` instead of `npm` if PowerShell execution policy blocks `npm.ps1`. Ensure `%USERPROFILE%\.cargo\bin`, `C:\Program Files\CMake\bin`, and `C:\Program Files\LLVM\bin` are on `PATH` and `LIBCLANG_PATH=C:\Program Files\LLVM\bin`.

```powershell
# Rust core & Tauri checks / unit tests
cargo check --workspace --all-targets
cargo test --workspace

# Frontend build (from ai-harness/src-ui)
npm.cmd run build

# Full Tauri debug desktop build (from ai-harness)
cargo tauri build --debug --no-bundle
```
