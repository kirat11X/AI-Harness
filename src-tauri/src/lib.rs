pub mod config;
pub mod core;
pub mod orchestrator;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use secrecy::SecretString;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use zeroize::Zeroize;

use crate::config::{AppSettings, SettingsStore, SshHostConfig};
use crate::core::github_ingest::IntegrationOutcome;
use crate::core::pipeline::{
    PipelineEventPayload, PipelineRunDetail, PipelineRunSummary, PtyChunkPayload,
};
use crate::core::profile::{
    discover_system_browser_accounts, AccountProfile, DiscoveredBrowserAccount, ProfileManager,
};
use crate::core::router::{LocalRouter, RoutedTask};
use crate::core::runner::{
    ApiProviderConfig, BrowserHost, BrowserLaunchRequest, BrowserProviderConfig, ProviderConfig,
};
use crate::core::secrets::SecretMetadata;
use crate::core::vault::{
    GitHubBulkImportResponse, GitHubVaultSource, SkillVault, VaultItem, VaultItemMeta, VaultKind,
};
use crate::core::voice::{pcm_rms, VoiceModelCatalogItem};
use crate::core::worktree::{WorkspaceIsolationMode, WorktreeDiffSummary};
use crate::core::{EventSink, LimitReachedEvent, TabStatus};
use crate::orchestrator::{
    Orchestrator, ProviderInfo, RouteAndSpawnResult, SshTestResult, StagedIngestReport,
    StagedIntegrationChoice, TabInfo, VoiceStatusInfo,
};

const EXTRACT_MARKER: &str = "__AI_HARNESS_MD__\n";

#[derive(Clone, Serialize)]
struct TabStatusPayload {
    tab_id: String,
    status: TabStatus,
}

#[derive(Clone, Serialize)]
struct VoiceStatePayload {
    recording: bool,
    transcript: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Serialize)]
struct VoicePartialPayload {
    text: Option<String>,
    audio_level: f32,
    recording: bool,
}

struct LiveVoiceStreamState {
    generation: std::sync::atomic::AtomicU64,
}

impl LiveVoiceStreamState {
    fn new() -> Self {
        Self {
            generation: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn next_generation(&self) -> u64 {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    fn current(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn stop_live_voice_stream(app: &AppHandle) {
    let _ = app.state::<LiveVoiceStreamState>().next_generation();
    let _ = app.emit(
        "voice:partial",
        VoicePartialPayload {
            text: None,
            audio_level: 0.0,
            recording: false,
        },
    );
}

fn start_live_voice_stream(app: AppHandle) {
    let my_gen = app.state::<LiveVoiceStreamState>().next_generation();

    // Fast mic level meter loop (every 100 ms) so the user immediately sees mic activity.
    let level_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        loop {
            interval.tick().await;
            if level_app.state::<LiveVoiceStreamState>().current() != my_gen {
                break;
            }
            let orch = level_app.state::<Orchestrator>();
            if !orch.voice_status().recording {
                break;
            }
            let level = orch.voice_recent_audio_level();
            let _ = level_app.emit(
                "voice:partial",
                VoicePartialPayload {
                    text: None,
                    audio_level: level,
                    recording: true,
                },
            );
        }
    });

    // Real-time incremental transcription loop: transcribes snapshots while speaking.
    tauri::async_runtime::spawn(async move {
        let mut last_sample_count: usize = 0;
        let mut last_emitted_text = String::new();
        let mut speech_detected = false;

        loop {
            let tick_ms = {
                let status = app.state::<Orchestrator>().voice_status();
                if !status.recording {
                    break;
                }
                match status.engine {
                    crate::config::VoiceEngineKind::Moonshine => 450,
                    crate::config::VoiceEngineKind::WhisperLarge => 900,
                    crate::config::VoiceEngineKind::Api => 1200,
                }
            };

            tokio::time::sleep(Duration::from_millis(tick_ms)).await;
            if app.state::<LiveVoiceStreamState>().current() != my_gen {
                break;
            }

            let (pcm, level, is_api) = {
                let orch = app.state::<Orchestrator>();
                let status = orch.voice_status();
                if !status.recording {
                    break;
                }
                let Ok((pcm, level)) = orch.voice_snapshot_recording() else {
                    continue;
                };
                (
                    pcm,
                    level,
                    status.engine == crate::config::VoiceEngineKind::Api,
                )
            };

            // Need at least 0.4s of audio and at least 0.25s of new audio since last pass.
            if pcm.len() < 6_400 || pcm.len().saturating_sub(last_sample_count) < 4_000 {
                continue;
            }

            // Avoid transcribing initial silence before the user speaks.
            if !speech_detected {
                if pcm_rms(&pcm) < 0.002 {
                    continue;
                }
                speech_detected = true;
            }

            last_sample_count = pcm.len();

            // Cloud REST endpoints (e.g. Sarvam) cap single requests at 30s.
            let slice: &[f32] = if is_api && pcm.len() > 28 * 16_000 {
                &pcm[pcm.len() - 28 * 16_000..]
            } else {
                &pcm
            };

            let orch = app.state::<Orchestrator>();
            match orch.voice_transcribe_live_snapshot(slice).await {
                Ok(text) => {
                    if app.state::<LiveVoiceStreamState>().current() != my_gen {
                        break;
                    }
                    if !text.is_empty() && text != last_emitted_text {
                        last_emitted_text = text.clone();
                        let _ = app.emit(
                            "voice:partial",
                            VoicePartialPayload {
                                text: Some(text),
                                audio_level: level,
                                recording: true,
                            },
                        );
                    }
                }
                Err(_) => {
                    // Live preview errors are non-fatal; final stop_and_transcribe reports errors cleanly.
                }
            }
        }
    });
}

#[derive(Clone, Serialize)]
struct VoiceRouteResponse {
    transcript: String,
    routed: RouteAndSpawnResult,
}

struct TauriEventSink {
    app: AppHandle,
}

impl TauriEventSink {
    fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl EventSink for TauriEventSink {
    fn emit_pty_output(&self, _tab_id: &str, _data: &[u8]) {}

    fn emit_limit_reached(&self, event: LimitReachedEvent) {
        let _ = self.app.emit("tab:limit_reached", event);
    }

    fn emit_tab_status(&self, tab_id: &str, status: TabStatus) {
        let payload = TabStatusPayload {
            tab_id: tab_id.to_string(),
            status,
        };
        let _ = self.app.emit("tab:status", payload);
    }
}

struct TauriBrowserHost {
    app: AppHandle,
}

impl TauriBrowserHost {
    fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

fn build_stage_prompt_script(verbatim_prompt: &str) -> Result<String> {
    let is_login_only = verbatim_prompt.trim().is_empty();
    let banner_text = if is_login_only {
        "AI Harness: Sign in here — your session is saved persistently for this account"
    } else {
        "AI Harness: Prompt staged — review and press Enter"
    };
    let banner_json = serde_json::to_string(banner_text)
        .context("Failed to serialize banner text for browser staging")?;

    if is_login_only {
        return Ok(format!(
            r##"(function() {{
  const BANNER_ID = "ai-harness-stage-banner";
  const BANNER_TEXT = {banner_json};

  function showBanner() {{
    if (!document.body) return;
    let banner = document.getElementById(BANNER_ID);
    if (!banner) {{
      banner = document.createElement("div");
      banner.id = BANNER_ID;
      banner.style.position = "fixed";
      banner.style.top = "12px";
      banner.style.right = "16px";
      banner.style.zIndex = "2147483647";
      banner.style.padding = "8px 14px";
      banner.style.borderRadius = "8px";
      banner.style.background = "rgba(17, 24, 39, 0.92)";
      banner.style.color = "#f9fafb";
      banner.style.border = "1px solid rgba(99, 102, 241, 0.55)";
      banner.style.fontFamily = "system-ui, -apple-system, sans-serif";
      banner.style.fontSize = "12px";
      banner.style.fontWeight = "500";
      banner.style.boxShadow = "0 6px 20px rgba(0,0,0,0.35)";
      banner.style.pointerEvents = "none";
      document.body.appendChild(banner);
    }}
    banner.textContent = BANNER_TEXT;
  }}

  if (document.readyState === "loading") {{
    document.addEventListener("DOMContentLoaded", showBanner, {{ once: true }});
  }} else {{
    showBanner();
  }}
}})();"##,
            banner_json = banner_json
        ));
    }

    let prompt_json = serde_json::to_string(verbatim_prompt)
        .context("Failed to serialize prompt for browser staging")?;

    Ok(format!(
        r##"(function() {{
  const PROMPT = {prompt_json};
  const BANNER_ID = "ai-harness-stage-banner";
  const BANNER_TEXT = {banner_json};

  function showBanner() {{
    if (!document.body) return;
    let banner = document.getElementById(BANNER_ID);
    if (!banner) {{
      banner = document.createElement("div");
      banner.id = BANNER_ID;
      banner.style.position = "fixed";
      banner.style.top = "12px";
      banner.style.right = "16px";
      banner.style.zIndex = "2147483647";
      banner.style.padding = "8px 14px";
      banner.style.borderRadius = "8px";
      banner.style.background = "rgba(17, 24, 39, 0.92)";
      banner.style.color = "#f9fafb";
      banner.style.border = "1px solid rgba(99, 102, 241, 0.55)";
      banner.style.fontFamily = "system-ui, -apple-system, sans-serif";
      banner.style.fontSize = "12px";
      banner.style.fontWeight = "500";
      banner.style.boxShadow = "0 6px 20px rgba(0,0,0,0.35)";
      banner.style.pointerEvents = "none";
      document.body.appendChild(banner);
    }}
    banner.textContent = BANNER_TEXT;
  }}

  function findComposer() {{
    const selectors = [
      "#prompt-textarea",
      'div.ProseMirror[contenteditable="true"]',
      "rich-textarea",
      'div[contenteditable="true"][role="textbox"]',
      'div[contenteditable="true"]',
      "textarea"
    ];
    for (const selector of selectors) {{
      const nodes = document.querySelectorAll(selector);
      for (const node of nodes) {{
        let target = node;
        if (node.tagName === "RICH-TEXTAREA") {{
          const inner = node.querySelector('[contenteditable="true"], textarea');
          if (inner) target = inner;
        }}
        if (target.offsetParent !== null || target.getClientRects().length > 0) {{
          return target;
        }}
      }}
    }}
    return null;
  }}

  function stageInto(el) {{
    el.focus();
    if (el.tagName === "TEXTAREA" || el.tagName === "INPUT") {{
      const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")?.set;
      if (setter && el.tagName === "TEXTAREA") {{
        setter.call(el, PROMPT);
      }} else {{
        el.value = PROMPT;
      }}
      el.dispatchEvent(new Event("input", {{ bubbles: true }}));
      el.dispatchEvent(new Event("change", {{ bubbles: true }}));
    }} else {{
      try {{
        const sel = window.getSelection();
        const range = document.createRange();
        range.selectNodeContents(el);
        sel.removeAllRanges();
        sel.addRange(range);
        document.execCommand("insertText", false, PROMPT);
      }} catch (_e) {{}}
      if (!el.textContent || !el.textContent.trim()) {{
        el.textContent = PROMPT;
        el.dispatchEvent(new InputEvent("input", {{ bubbles: true, inputType: "insertText", data: PROMPT }}));
      }}
    }}
    showBanner();
  }}

  function attemptLoop() {{
    let attempts = 0;
    const timer = setInterval(() => {{
      attempts += 1;
      const composer = findComposer();
      if (composer) {{
        clearInterval(timer);
        stageInto(composer);
      }} else if (attempts >= 100) {{
        clearInterval(timer);
        showBanner();
      }}
    }}, 300);
  }}

  if (document.readyState === "loading") {{
    document.addEventListener("DOMContentLoaded", attemptLoop, {{ once: true }});
  }} else {{
    attemptLoop();
  }}
}})();"##,
        prompt_json = prompt_json,
        banner_json = banner_json
    ))
}

const EXTRACT_MARKDOWN_JS: &str = r#"(function() {
  const MARKER = "__AI_HARNESS_MD__\n";

  function nodeToMd(node) {
    if (!node) return "";
    if (node.nodeType === Node.TEXT_NODE) {
      return node.nodeValue || "";
    }
    if (node.nodeType !== Node.ELEMENT_NODE) {
      return "";
    }
    const tag = node.tagName.toLowerCase();
    if (tag === "script" || tag === "style" || tag === "noscript" || tag === "svg") {
      return "";
    }
    if (node.id === "ai-harness-stage-banner") {
      return "";
    }

    const childrenText = () => Array.from(node.childNodes).map(nodeToMd).join("");

    switch (tag) {
      case "h1": return "\n# " + childrenText().trim() + "\n\n";
      case "h2": return "\n## " + childrenText().trim() + "\n\n";
      case "h3": return "\n### " + childrenText().trim() + "\n\n";
      case "h4": return "\n#### " + childrenText().trim() + "\n\n";
      case "h5": return "\n##### " + childrenText().trim() + "\n\n";
      case "h6": return "\n###### " + childrenText().trim() + "\n\n";
      case "p": return "\n" + childrenText().trim() + "\n\n";
      case "br": return "\n";
      case "hr": return "\n---\n\n";
      case "strong":
      case "b": return "**" + childrenText().trim() + "**";
      case "em":
      case "i": return "*" + childrenText().trim() + "*";
      case "code": {
        if (node.parentElement && node.parentElement.tagName.toLowerCase() === "pre") {
          return node.textContent || "";
        }
        return "`" + (node.textContent || "").trim() + "`";
      }
      case "pre": {
        const codeEl = node.querySelector("code");
        const content = (codeEl ? codeEl.textContent : node.textContent) || "";
        return "\n```\n" + content.replace(/\n+$/, "") + "\n```\n\n";
      }
      case "blockquote": {
        const inner = childrenText().trim().split("\n").map(l => "> " + l).join("\n");
        return "\n" + inner + "\n\n";
      }
      case "li": return "- " + childrenText().trim().replace(/\n+/g, " ") + "\n";
      case "ul":
      case "ol": return "\n" + childrenText() + "\n";
      case "a": {
        const href = node.getAttribute("href") || "";
        const label = childrenText().trim() || href;
        return href ? "[" + label + "](" + href + ")" : label;
      }
      default:
        return childrenText();
    }
  }

  const root = document.querySelector("main") || document.querySelector("article") || document.body;
  const rawMd = root ? nodeToMd(root) : "";
  const cleaned = rawMd.replace(/\n{3,}/g, "\n\n").trim();
  const payload = MARKER + cleaned;

  function fallbackCopy(text) {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.focus();
    ta.select();
    try { document.execCommand("copy"); } catch (_e) {}
    document.body.removeChild(ta);
  }

  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(payload).catch(() => fallbackCopy(payload));
  } else {
    fallbackCopy(payload);
  }
})();"#;

#[async_trait]
impl BrowserHost for TauriBrowserHost {
    async fn open_and_stage_prompt(&self, req: BrowserLaunchRequest) -> Result<()> {
        std::fs::create_dir_all(&req.data_directory).with_context(|| {
            format!(
                "Failed to create browser profile directory '{}'",
                req.data_directory.display()
            )
        })?;

        if !req.verbatim_prompt.trim().is_empty() {
            self.app
                .clipboard()
                .write_text(req.verbatim_prompt.clone())
                .map_err(|e| anyhow!("Failed to copy prompt to clipboard: {e}"))?;
        }

        let stage_js = build_stage_prompt_script(&req.verbatim_prompt)?;

        if let Some(existing) = self.app.get_webview_window(&req.window_label) {
            let _ = existing.set_focus();
            existing
                .eval(&stage_js)
                .map_err(|e| anyhow!("Failed to stage prompt in existing browser window: {e}"))?;
            return Ok(());
        }

        let url: tauri::Url = req
            .target_url
            .parse()
            .with_context(|| format!("Invalid browser target URL '{}'", req.target_url))?;
        let window_title = match url.host_str() {
            Some(host) if !host.is_empty() => format!("AI Harness — {host}"),
            _ => "AI Harness — Web Research".to_string(),
        };

        WebviewWindowBuilder::new(&self.app, &req.window_label, WebviewUrl::External(url))
            .title(&window_title)
            .inner_size(1120.0, 820.0)
            .data_directory(req.data_directory)
            .initialization_script(&stage_js)
            .build()
            .map_err(|e| anyhow!("Failed to open research browser window: {e}"))?;

        Ok(())
    }

    async fn extract_markdown(&self, window_label: &str) -> Result<String> {
        let win = self
            .app
            .get_webview_window(window_label)
            .ok_or_else(|| anyhow!("Browser research window '{window_label}' is not open"))?;

        let _ = win.set_focus();
        win.eval(EXTRACT_MARKDOWN_JS)
            .map_err(|e| anyhow!("Failed to run DOM extraction script: {e}"))?;

        tokio::time::sleep(Duration::from_millis(250)).await;

        let clip = self
            .app
            .clipboard()
            .read_text()
            .map_err(|e| anyhow!("Failed to read extracted markdown from clipboard: {e}"))?;

        let stripped = clip
            .strip_prefix(EXTRACT_MARKER)
            .or_else(|| clip.strip_prefix("__AI_HARNESS_MD__\r\n"))
            .or_else(|| clip.strip_prefix("__AI_HARNESS_MD__"))
            .unwrap_or(&clip);

        Ok(stripped.trim().to_string())
    }

    async fn close_window(&self, window_label: &str) -> Result<()> {
        if let Some(win) = self.app.get_webview_window(window_label) {
            win.close()
                .map_err(|e| anyhow!("Failed to close browser window '{window_label}': {e}"))?;
        }
        Ok(())
    }
}

fn err_str(err: anyhow::Error) -> String {
    format!("{err:#}")
}

#[tauri::command]
async fn pick_local_folder(
    app: AppHandle,
    initial_dir: Option<String>,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    let parent_hwnd: isize = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize)
        .unwrap_or(0);

    #[cfg(not(target_os = "windows"))]
    let _ = app;

    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        {
            pick_folder_native(parent_hwnd, initial_dir)
        }
        #[cfg(target_os = "linux")]
        {
            pick_folder_linux(initial_dir)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = initial_dir;
            Ok(None)
        }
    })
    .await
    .map_err(|e| format!("Folder picker failed: {e}"))?
}

#[cfg(target_os = "linux")]
fn pick_folder_linux(initial_dir: Option<String>) -> Result<Option<String>, String> {
    use std::path::Path;
    use std::process::Command;

    let start_dir = initial_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && Path::new(s).is_dir())
        .map(ToString::to_string)
        .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()));

    // Prefer `zenity` (installed by default on Fedora/GNOME), with `kdialog` fallback for KDE.
    let mut zenity = Command::new("zenity");
    zenity
        .arg("--file-selection")
        .arg("--directory")
        .arg("--title=Select Local Workspace Folder");
    if let Some(ref dir) = start_dir {
        let with_slash = if dir.ends_with('/') {
            dir.clone()
        } else {
            format!("{dir}/")
        };
        zenity.arg(format!("--filename={with_slash}"));
    }

    match zenity.output() {
        Ok(out) => {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return Ok(if picked.is_empty() { None } else { Some(picked) });
            }
            // Exit status 1 or 5 means the user cancelled or closed the dialog.
            return Ok(None);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("Failed to launch zenity folder picker: {err}")),
    }

    let mut kdialog = Command::new("kdialog");
    kdialog.arg("--getexistingdirectory");
    if let Some(ref dir) = start_dir {
        kdialog.arg(dir);
    } else {
        kdialog.arg(".");
    }
    match kdialog.output() {
        Ok(out) => {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
                Ok(if picked.is_empty() { None } else { Some(picked) })
            } else {
                Ok(None)
            }
        }
        Err(err) => Err(format!(
            "No native folder picker found (tried zenity and kdialog): {err}. Use the keyboard button next to Add to type a path."
        )),
    }
}

#[tauri::command]
async fn get_default_workdir() -> Result<String, String> {
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.is_dir() && cwd.as_os_str() != "/" {
            return Ok(cwd.to_string_lossy().into_owned());
        }
    }
    if let Some(home) = dirs::home_dir() {
        return Ok(home.to_string_lossy().into_owned());
    }
    Ok(".".to_string())
}

#[tauri::command]
async fn kill_all_tabs(orch: State<'_, Orchestrator>) -> Result<(), String> {
    orch.kill_all_tabs().await;
    Ok(())
}

#[tauri::command]
async fn force_shutdown(app: AppHandle, orch: State<'_, Orchestrator>) -> Result<(), String> {
    orch.kill_all_tabs().await;
    // Close any open webview windows first.
    for (_label, win) in app.webview_windows() {
        let _ = win.close();
    }
    // Guarantee forceful termination even if a native WebKit/PTY thread lingers.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(250));
        std::process::exit(0);
    });
    app.exit(0);
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
struct StoredSshKeyInfo {
    name: String,
    path: String,
    size_bytes: u64,
}

fn ssh_keys_dir() -> Result<std::path::PathBuf> {
    let dir = crate::core::harness_home_dir().join("ssh_keys");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create SSH keys directory '{}'", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn sanitize_ssh_key_filename(raw: &str) -> Result<String> {
    let base = std::path::Path::new(raw.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim();
    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err(anyhow!("Invalid SSH key filename '{raw}'"));
    }
    Ok(cleaned)
}

fn store_ssh_key_bytes_in_dir(
    dir: &std::path::Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<StoredSshKeyInfo> {
    if bytes.is_empty() {
        return Err(anyhow!("SSH key file is empty"));
    }
    let safe_name = sanitize_ssh_key_filename(file_name)?;
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }

    let dst = dir.join(&safe_name);
    std::fs::write(&dst, bytes)
        .with_context(|| format!("Failed to write SSH key '{}'", dst.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o600)).with_context(
            || format!("Failed to chmod 600 on SSH key '{}'", dst.display()),
        )?;
    }

    Ok(StoredSshKeyInfo {
        name: safe_name,
        path: dst.to_string_lossy().into_owned(),
        size_bytes: bytes.len() as u64,
    })
}

fn list_keys_in_dir(dir: &std::path::Path) -> Result<Vec<StoredSshKeyInfo>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(StoredSshKeyInfo {
            name,
            path: path.to_string_lossy().into_owned(),
            size_bytes,
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    Ok(out)
}

#[tauri::command]
async fn list_stored_ssh_keys() -> Result<Vec<StoredSshKeyInfo>, String> {
    let dir = ssh_keys_dir().map_err(err_str)?;
    list_keys_in_dir(&dir).map_err(err_str)
}

#[tauri::command]
async fn import_ssh_key_content(
    file_name: String,
    content: String,
) -> Result<StoredSshKeyInfo, String> {
    let dir = ssh_keys_dir().map_err(err_str)?;
    store_ssh_key_bytes_in_dir(&dir, &file_name, content.as_bytes()).map_err(err_str)
}

#[tauri::command]
async fn delete_stored_ssh_key(name: String) -> Result<Vec<StoredSshKeyInfo>, String> {
    let dir = ssh_keys_dir().map_err(err_str)?;
    let safe_name = sanitize_ssh_key_filename(&name).map_err(err_str)?;
    let target = dir.join(&safe_name);
    if target.is_file() {
        std::fs::remove_file(&target)
            .map_err(|e| format!("Failed to delete SSH key '{safe_name}': {e}"))?;
    }
    list_keys_in_dir(&dir).map_err(err_str)
}

#[tauri::command]
async fn pick_and_import_ssh_key() -> Result<Option<StoredSshKeyInfo>, String> {
    tokio::task::spawn_blocking(move || -> Result<Option<StoredSshKeyInfo>, String> {
        let picked_path: Option<String> = {
            #[cfg(target_os = "linux")]
            {
                use std::process::Command;
                let start = dirs::home_dir()
                    .map(|p| format!("{}/", p.to_string_lossy()))
                    .unwrap_or_else(|| "/home/".to_string());
                let zenity = Command::new("zenity")
                    .arg("--file-selection")
                    .arg("--title=Select SSH Private Key (.pem / key)")
                    .arg(format!("--filename={start}"))
                    .arg("--file-filter=SSH Keys (*.pem *.key id_*) | *.pem *.key id_*")
                    .arg("--file-filter=All files | *")
                    .output();
                match zenity {
                    Ok(out) => {
                        if out.status.success() {
                            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                            if s.is_empty() { None } else { Some(s) }
                        } else {
                            None
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        let kdialog = Command::new("kdialog")
                            .arg("--getopenfilename")
                            .arg(&start)
                            .arg("*.pem *.key *")
                            .output()
                            .map_err(|err| format!("Failed to open file picker: {err}"))?;
                        if kdialog.status.success() {
                            let s = String::from_utf8_lossy(&kdialog.stdout).trim().to_string();
                            if s.is_empty() { None } else { Some(s) }
                        } else {
                            None
                        }
                    }
                    Err(e) => return Err(format!("Failed to launch zenity file picker: {e}")),
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        };

        let Some(src_str) = picked_path else {
            return Ok(None);
        };
        let src_path = std::path::Path::new(&src_str);
        let bytes = std::fs::read(src_path)
            .map_err(|e| format!("Failed to read SSH key '{}': {e}", src_path.display()))?;
        let file_name = src_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("imported-key.pem");
        let dir = ssh_keys_dir().map_err(err_str)?;
        let stored = store_ssh_key_bytes_in_dir(&dir, file_name, &bytes).map_err(err_str)?;
        Ok(Some(stored))
    })
    .await
    .map_err(|e| format!("SSH key import failed: {e}"))?
}

#[tauri::command]
async fn discover_browser_accounts() -> Result<Vec<DiscoveredBrowserAccount>, String> {
    tokio::task::spawn_blocking(discover_system_browser_accounts)
        .await
        .map_err(|e| format!("Failed to scan installed browser profiles: {e}"))
}

#[tauri::command]
async fn import_shared_browser_account(
    orch: State<'_, Orchestrator>,
    account_label: String,
) -> Result<Vec<AccountProfile>, String> {
    orch.import_shared_browser_account(&account_label)
        .map_err(err_str)
}

#[tauri::command]
async fn open_shared_google_login(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    account_label: String,
) -> Result<(), String> {
    let label = account_label.trim();
    if label.is_empty() {
        return Err("Account label cannot be empty".to_string());
    }
    // Ensure all web research providers are linked to this shared session directory.
    let _ = orch
        .import_shared_browser_account(label)
        .map_err(err_str)?;
    let shared_dir = orch.shared_browser_session_dir(label).map_err(err_str)?;

    let sanitized: String = label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let window_label = format!("google-sso-{}", sanitized.trim_matches('-'));

    if let Some(existing) = app.get_webview_window(&window_label) {
        let _ = existing.set_focus();
        return Ok(());
    }

    let url: tauri::Url = "https://accounts.google.com"
        .parse()
        .map_err(|e| format!("Invalid Google sign-in URL: {e}"))?;
    let banner_script = r##"(function() {
  function showBanner() {
    if (!document.body || document.getElementById("ai-harness-sso-banner")) return;
    const b = document.createElement("div");
    b.id = "ai-harness-sso-banner";
    b.textContent = "AI Harness: Sign in to Google once — shared across ChatGPT, Claude, Gemini, Perplexity, Kimi & Qwen";
    b.style.cssText = "position:fixed;top:10px;right:14px;z-index:2147483647;padding:8px 14px;border-radius:8px;background:rgba(17,24,39,0.94);color:#f9fafb;border:1px solid rgba(56,189,248,0.55);font:500 12px system-ui,sans-serif;box-shadow:0 6px 20px rgba(0,0,0,0.35);pointer-events:none;";
    document.body.appendChild(b);
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", showBanner);
  else showBanner();
})();"##;

    WebviewWindowBuilder::new(&app, &window_label, WebviewUrl::External(url))
        .title(format!("AI Harness — Google Sign-In ({label})"))
        .inner_size(980.0, 760.0)
        .data_directory(shared_dir)
        .initialization_script(banner_script)
        .build()
        .map_err(|e| format!("Failed to open Google sign-in window: {e}"))?;

    Ok(())
}

#[cfg(target_os = "windows")]
fn pick_folder_native(parent_hwnd: isize, initial_dir: Option<String>) -> Result<Option<String>, String> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = init_hr.is_ok();

        let result = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)
                .map_err(|e| format!("Failed to create Windows folder dialog: {e}"))?;

            let opts = dialog
                .GetOptions()
                .map_err(|e| format!("Failed to read dialog options: {e}"))?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .map_err(|e| format!("Failed to set folder picker options: {e}"))?;

            let title = HSTRING::from("Select Local Workspace Folder");
            let _ = dialog.SetTitle(&title);

            if let Some(dir) = initial_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && std::path::Path::new(s).is_dir())
            {
                let wide = HSTRING::from(dir);
                if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&wide, None)
                {
                    let _ = dialog.SetFolder(&folder_item);
                }
            }

            let owner = if parent_hwnd != 0 {
                HWND(parent_hwnd as *mut std::ffi::c_void)
            } else {
                HWND::default()
            };

            match dialog.Show(Some(owner)) {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(e) => return Err(format!("Folder dialog error: {e}")),
            }

            let item = dialog
                .GetResult()
                .map_err(|e| format!("Failed to get selected folder: {e}"))?;
            let raw_path: PWSTR = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("Failed to resolve folder path: {e}"))?;
            let path_str = raw_path
                .to_string()
                .map_err(|e| format!("Invalid UTF-16 folder path: {e}"))?;
            CoTaskMemFree(Some(raw_path.0 as *const std::ffi::c_void));

            if path_str.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(path_str))
            }
        })();

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[tauri::command]
async fn list_providers(orch: State<'_, Orchestrator>) -> Result<Vec<ProviderInfo>, String> {
    Ok(orch.list_providers())
}

#[tauri::command]
async fn list_tabs(orch: State<'_, Orchestrator>) -> Result<Vec<TabInfo>, String> {
    Ok(orch.list_tabs())
}

#[tauri::command]
async fn preview_route(
    orch: State<'_, Orchestrator>,
    prompt: String,
) -> Result<Vec<RoutedTask>, String> {
    orch.preview_route(&prompt).await.map_err(err_str)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn route_and_spawn(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    prompt: String,
    workdir: String,
    ssh_host_id: Option<String>,
    use_router: bool,
    direct_target: Option<String>,
    skills: Vec<String>,
    isolation_mode: Option<WorkspaceIsolationMode>,
) -> Result<RouteAndSpawnResult, String> {
    let result = orch
        .route_and_spawn_with_isolation(
            &prompt,
            std::path::PathBuf::from(workdir),
            ssh_host_id,
            use_router,
            direct_target,
            skills,
            isolation_mode,
        )
        .await
        .map_err(err_str)?;

    for tab in &result.tabs {
        let _ = app.emit("tab:created", tab);
    }

    Ok(result)
}

#[tauri::command]
async fn write_tab_input(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    data: String,
) -> Result<(), String> {
    orch.write_tab_input(&tab_id, data.as_bytes())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn send_prompt_to_tab(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    prompt: String,
    skills: Vec<String>,
) -> Result<TabInfo, String> {
    orch.send_prompt_to_tab(&tab_id, &prompt, skills)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn resize_tab(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    orch.resize_tab(&tab_id, cols, rows).await.map_err(err_str)
}

#[tauri::command]
async fn kill_tab(orch: State<'_, Orchestrator>, tab_id: String) -> Result<(), String> {
    orch.kill_tab(&tab_id).await.map_err(err_str)
}

#[tauri::command]
async fn get_tab_worktree_diff(
    orch: State<'_, Orchestrator>,
    tab_id: String,
) -> Result<WorktreeDiffSummary, String> {
    orch.get_tab_worktree_diff(&tab_id).await.map_err(err_str)
}

#[tauri::command]
async fn merge_tab_worktree(
    orch: State<'_, Orchestrator>,
    tab_id: String,
) -> Result<String, String> {
    orch.merge_tab_worktree(&tab_id).await.map_err(err_str)
}

#[tauri::command]
async fn cleanup_tab_worktree(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    delete_branch: Option<bool>,
) -> Result<TabInfo, String> {
    orch.cleanup_tab_worktree(&tab_id, delete_branch.unwrap_or(true))
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn list_profiles(
    orch: State<'_, Orchestrator>,
    provider_id: Option<String>,
) -> Result<Vec<AccountProfile>, String> {
    orch.list_profiles(provider_id.as_deref()).map_err(err_str)
}

#[tauri::command]
async fn create_profile(
    orch: State<'_, Orchestrator>,
    provider_id: String,
    account_name: String,
) -> Result<AccountProfile, String> {
    orch.create_profile(&provider_id, &account_name)
        .map_err(err_str)
}

#[tauri::command]
async fn mark_profile_ready(
    orch: State<'_, Orchestrator>,
    profile_id: String,
) -> Result<AccountProfile, String> {
    orch.mark_profile_ready(&profile_id).map_err(err_str)
}

#[tauri::command]
async fn switch_tab_account(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    tab_id: String,
    next_profile_id: Option<String>,
) -> Result<TabInfo, String> {
    let new_tab = orch
        .switch_tab_account(&tab_id, next_profile_id)
        .await
        .map_err(err_str)?;

    let _ = app.emit("tab:created", &new_tab);
    Ok(new_tab)
}

#[tauri::command]
async fn save_research_to_vault(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    workdir: String,
    ssh_host_id: Option<String>,
    slug: String,
    add_to_vault: bool,
    markdown_override: Option<String>,
) -> Result<String, String> {
    orch.save_research_to_vault(
        &tab_id,
        std::path::PathBuf::from(workdir),
        ssh_host_id,
        &slug,
        add_to_vault,
        markdown_override,
    )
    .await
    .map_err(err_str)
}

#[tauri::command]
async fn vault_list(orch: State<'_, Orchestrator>) -> Result<Vec<VaultItemMeta>, String> {
    orch.vault_list().map_err(err_str)
}

#[tauri::command]
async fn vault_get(
    orch: State<'_, Orchestrator>,
    kind: VaultKind,
    name: String,
) -> Result<VaultItem, String> {
    orch.vault_get(kind, &name).map_err(err_str)
}

#[tauri::command]
async fn vault_upsert(
    orch: State<'_, Orchestrator>,
    kind: VaultKind,
    name: String,
    tags: Vec<String>,
    description: String,
    content: String,
) -> Result<VaultItemMeta, String> {
    orch.vault_upsert(kind, &name, tags, description, content)
        .map_err(err_str)
}

#[tauri::command]
async fn vault_delete(
    orch: State<'_, Orchestrator>,
    kind: VaultKind,
    name: String,
) -> Result<(), String> {
    orch.vault_delete(kind, &name).map_err(err_str)
}

#[tauri::command]
async fn vault_import_github_repos(
    orch: State<'_, Orchestrator>,
    repos_input: String,
) -> Result<GitHubBulkImportResponse, String> {
    orch.vault_import_github_repos(repos_input)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn vault_list_github_sources(
    orch: State<'_, Orchestrator>,
) -> Result<Vec<GitHubVaultSource>, String> {
    orch.vault_list_github_sources().map_err(err_str)
}

#[tauri::command]
async fn vault_sync_github_sources(
    orch: State<'_, Orchestrator>,
) -> Result<GitHubBulkImportResponse, String> {
    orch.vault_sync_github_sources().await.map_err(err_str)
}

#[tauri::command]
async fn vault_remove_github_source(
    orch: State<'_, Orchestrator>,
    source_id: String,
) -> Result<Vec<GitHubVaultSource>, String> {
    orch.vault_remove_github_source(source_id).map_err(err_str)
}

#[tauri::command]
async fn stage_and_scan_url(
    orch: State<'_, Orchestrator>,
    raw_url: String,
) -> Result<StagedIngestReport, String> {
    orch.stage_and_scan_url(&raw_url).await.map_err(err_str)
}

#[tauri::command]
async fn audit_staged_run_with_ollama(
    orch: State<'_, Orchestrator>,
    staged_run_id: String,
) -> Result<StagedIngestReport, String> {
    orch.audit_staged_run_with_ollama(&staged_run_id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn integrate_staged_run(
    orch: State<'_, Orchestrator>,
    staged_run_id: String,
    choice: StagedIntegrationChoice,
) -> Result<IntegrationOutcome, String> {
    orch.integrate_staged_run(&staged_run_id, choice)
        .map_err(err_str)
}

#[tauri::command]
async fn discard_staged_run(
    orch: State<'_, Orchestrator>,
    staged_run_id: String,
) -> Result<(), String> {
    orch.discard_staged_run(&staged_run_id).map_err(err_str)
}

#[tauri::command]
async fn open_ingested_workspace(
    orch: State<'_, Orchestrator>,
    staged_run_id: String,
    destination_parent: Option<String>,
) -> Result<String, String> {
    let dest_parent = destination_parent
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    let path = orch
        .open_ingested_workspace(&staged_run_id, dest_parent)
        .map_err(err_str)?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn list_voice_models(
    orch: State<'_, Orchestrator>,
) -> Result<Vec<VoiceModelCatalogItem>, String> {
    Ok(orch.list_voice_models())
}

#[tauri::command]
async fn download_voice_model(
    orch: State<'_, Orchestrator>,
    model_id: String,
) -> Result<VoiceModelCatalogItem, String> {
    orch.download_voice_model(&model_id).await.map_err(err_str)
}

#[tauri::command]
async fn voice_status(orch: State<'_, Orchestrator>) -> Result<VoiceStatusInfo, String> {
    Ok(orch.voice_status())
}

#[tauri::command]
async fn voice_start(app: AppHandle, orch: State<'_, Orchestrator>) -> Result<(), String> {
    orch.voice_start().map_err(err_str)?;
    start_live_voice_stream(app);
    Ok(())
}

#[tauri::command]
async fn voice_stop_and_transcribe(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
) -> Result<String, String> {
    stop_live_voice_stream(&app);
    orch.voice_stop_and_transcribe().await.map_err(err_str)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn voice_stop_and_route(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    workdir: String,
    ssh_host_id: Option<String>,
    use_router: bool,
    direct_target: Option<String>,
    skills: Vec<String>,
    isolation_mode: Option<WorkspaceIsolationMode>,
) -> Result<VoiceRouteResponse, String> {
    stop_live_voice_stream(&app);
    let (transcript, routed) = orch
        .voice_stop_and_route(
            std::path::PathBuf::from(workdir),
            ssh_host_id,
            use_router,
            direct_target,
            skills,
            isolation_mode,
        )
        .await
        .map_err(err_str)?;

    for tab in &routed.tabs {
        let _ = app.emit("tab:created", tab);
    }

    Ok(VoiceRouteResponse { transcript, routed })
}

fn redact_settings_for_ui(mut settings: AppSettings) -> AppSettings {
    settings.voice.api_key.zeroize();
    for item in &mut settings.voice.custom_voice_apis {
        item.api_key.zeroize();
    }
    for provider in &mut settings.custom_api_providers {
        provider.api_key.zeroize();
    }
    settings
}

#[tauri::command]
async fn set_secret(
    orch: State<'_, Orchestrator>,
    ref_id: String,
    value: String,
) -> Result<SecretMetadata, String> {
    let secret = SecretString::from(value);
    orch.set_secret_value(&ref_id, &secret).map_err(err_str)
}

#[tauri::command]
async fn delete_secret(orch: State<'_, Orchestrator>, ref_id: String) -> Result<(), String> {
    orch.delete_secret(&ref_id).map_err(err_str)
}

#[tauri::command]
async fn get_secret_metadata(
    orch: State<'_, Orchestrator>,
    ref_id: String,
) -> Result<SecretMetadata, String> {
    orch.get_secret_metadata(&ref_id).map_err(err_str)
}

#[tauri::command]
async fn get_settings(orch: State<'_, Orchestrator>) -> Result<AppSettings, String> {
    Ok(redact_settings_for_ui(orch.get_settings()))
}

#[tauri::command]
async fn save_settings(
    orch: State<'_, Orchestrator>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    orch.save_settings(settings)
        .map(redact_settings_for_ui)
        .map_err(err_str)
}

#[tauri::command]
async fn list_ollama_models(
    orch: State<'_, Orchestrator>,
    ollama_url: Option<String>,
) -> Result<Vec<String>, String> {
    orch.list_ollama_models(ollama_url).await.map_err(err_str)
}

#[tauri::command]
async fn test_ssh_host(
    orch: State<'_, Orchestrator>,
    host: SshHostConfig,
) -> Result<SshTestResult, String> {
    orch.test_ssh_host(host).await.map_err(err_str)
}

#[tauri::command]
async fn register_cli_provider(
    orch: State<'_, Orchestrator>,
    config: ProviderConfig,
) -> Result<Vec<ProviderInfo>, String> {
    orch.register_and_save_cli_provider(config).map_err(err_str)
}

#[tauri::command]
async fn register_api_provider(
    orch: State<'_, Orchestrator>,
    config: ApiProviderConfig,
) -> Result<Vec<ProviderInfo>, String> {
    orch.register_and_save_api_provider(config).map_err(err_str)
}

#[tauri::command]
async fn remove_api_provider(
    orch: State<'_, Orchestrator>,
    provider_id: String,
) -> Result<Vec<ProviderInfo>, String> {
    orch.remove_api_provider(&provider_id).map_err(err_str)
}

#[tauri::command]
async fn register_browser_provider(
    orch: State<'_, Orchestrator>,
    config: BrowserProviderConfig,
) -> Result<Vec<ProviderInfo>, String> {
    orch.register_and_save_browser_provider(config)
        .map_err(err_str)
}

#[tauri::command]
async fn remove_browser_provider(
    orch: State<'_, Orchestrator>,
    provider_id: String,
) -> Result<Vec<ProviderInfo>, String> {
    orch.remove_browser_provider(&provider_id).map_err(err_str)
}

#[tauri::command]
async fn open_browser_login(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    provider_id: String,
    profile_id: Option<String>,
) -> Result<TabInfo, String> {
    let tab = orch
        .open_browser_login(&provider_id, profile_id)
        .await
        .map_err(err_str)?;
    let _ = app.emit("tab:created", &tab);
    Ok(tab)
}

#[tauri::command]
async fn attach_tab_stream(
    orch: State<'_, Orchestrator>,
    tab_id: String,
    on_output: tauri::ipc::Channel<PtyChunkPayload>,
) -> Result<(), String> {
    orch.attach_tab_stream(
        &tab_id,
        Box::new(move |chunk| on_output.send(chunk.clone()).is_ok()),
    );
    Ok(())
}

#[tauri::command]
async fn subscribe_pipeline(
    orch: State<'_, Orchestrator>,
    run_id: Option<String>,
    on_event: tauri::ipc::Channel<PipelineEventPayload>,
) -> Result<(), String> {
    orch.subscribe_pipeline(run_id, Box::new(move |event| on_event.send(event).is_ok()));
    Ok(())
}

#[tauri::command]
async fn list_pipeline_runs(
    orch: State<'_, Orchestrator>,
    limit: Option<usize>,
) -> Result<Vec<PipelineRunSummary>, String> {
    orch.list_pipeline_runs(limit).map_err(err_str)
}

#[tauri::command]
async fn get_pipeline_run_detail(
    orch: State<'_, Orchestrator>,
    run_id: String,
) -> Result<PipelineRunDetail, String> {
    orch.get_pipeline_run_detail(&run_id).map_err(err_str)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| match event.state {
                    ShortcutState::Pressed => {
                        let orch = app.state::<Orchestrator>();
                        if !orch.voice_status().recording {
                            match orch.voice_start() {
                                Ok(()) => {
                                    start_live_voice_stream(app.clone());
                                    let _ = app.emit(
                                        "voice:state",
                                        VoiceStatePayload {
                                            recording: true,
                                            transcript: None,
                                            error: None,
                                        },
                                    );
                                }
                                Err(err) => {
                                    let _ = app.emit(
                                        "voice:state",
                                        VoiceStatePayload {
                                            recording: false,
                                            transcript: None,
                                            error: Some(err_str(err)),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    ShortcutState::Released => {
                        if app.state::<Orchestrator>().voice_status().recording {
                            stop_live_voice_stream(app);
                            let app_handle = app.clone();
                            tauri::async_runtime::spawn(async move {
                                let res = app_handle
                                    .state::<Orchestrator>()
                                    .voice_stop_and_transcribe()
                                    .await;

                                let payload = match res {
                                    Ok(text) => VoiceStatePayload {
                                        recording: false,
                                        transcript: Some(text),
                                        error: None,
                                    },
                                    Err(err) => VoiceStatePayload {
                                        recording: false,
                                        transcript: None,
                                        error: Some(err_str(err)),
                                    },
                                };

                                let _ = app_handle.emit("voice:state", payload);
                            });
                        }
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let settings_store = SettingsStore::default_location()?;
            let settings = settings_store.load()?;
            let profiles = ProfileManager::default_location()?;
            let router = Arc::new(LocalRouter::new(
                settings.models.ollama_url.clone(),
                settings.models.router_model.clone(),
            ));
            let vault = Arc::new(SkillVault::default_location()?);
            let hotkey = settings.voice.hotkey.clone();
            let browser_host = Arc::new(TauriBrowserHost::new(app.handle().clone()));
            let event_sink = Arc::new(TauriEventSink::new(app.handle().clone()));

            let orchestrator = Orchestrator::new(
                settings_store,
                profiles,
                router,
                vault,
                browser_host,
                event_sink,
            )?;
            app.manage(orchestrator);
            app.manage(LiveVoiceStreamState::new());

            if let Err(err) = app.global_shortcut().register(hotkey.as_str()) {
                eprintln!(
                    "AI Harness warning: failed to register global push-to-talk shortcut '{hotkey}': {err}"
                );
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pick_local_folder,
            get_default_workdir,
            kill_all_tabs,
            force_shutdown,
            list_stored_ssh_keys,
            import_ssh_key_content,
            pick_and_import_ssh_key,
            delete_stored_ssh_key,
            discover_browser_accounts,
            import_shared_browser_account,
            open_shared_google_login,
            list_providers,
            list_tabs,
            preview_route,
            route_and_spawn,
            send_prompt_to_tab,
            write_tab_input,
            resize_tab,
            kill_tab,
            get_tab_worktree_diff,
            merge_tab_worktree,
            cleanup_tab_worktree,
            list_profiles,
            create_profile,
            mark_profile_ready,
            switch_tab_account,
            save_research_to_vault,
            vault_list,
            vault_get,
            vault_upsert,
            vault_delete,
            vault_import_github_repos,
            vault_list_github_sources,
            vault_sync_github_sources,
            vault_remove_github_source,
            stage_and_scan_url,
            audit_staged_run_with_ollama,
            integrate_staged_run,
            discard_staged_run,
            open_ingested_workspace,
            list_voice_models,
            download_voice_model,
            voice_status,
            voice_start,
            voice_stop_and_transcribe,
            voice_stop_and_route,
            get_settings,
            save_settings,
            set_secret,
            delete_secret,
            get_secret_metadata,
            list_ollama_models,
            test_ssh_host,
            register_cli_provider,
            register_api_provider,
            remove_api_provider,
            register_browser_provider,
            remove_browser_provider,
            open_browser_login,
            attach_tab_stream,
            subscribe_pipeline,
            list_pipeline_runs,
            get_pipeline_run_detail,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AI Harness application")
        .run(|app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                tauri::async_runtime::block_on(app_handle.state::<Orchestrator>().kill_all_tabs());
            }
        });
}

#[cfg(test)]
mod ssh_key_tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn store_ssh_key_sanitizes_name_and_sets_0600_on_unix() {
        let tmp = TempDir::new().expect("temp dir");
        let pem = b"-----BEGIN RSA PRIVATE KEY-----\nTEST\n-----END RSA PRIVATE KEY-----\n";
        let info = store_ssh_key_bytes_in_dir(tmp.path(), "../../aws prod.pem", pem)
            .expect("store pem");
        assert_eq!(info.name, "aws_prod.pem");
        assert_eq!(info.size_bytes, pem.len() as u64);
        assert!(std::path::Path::new(&info.path).is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&info.path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let listed = list_keys_in_dir(tmp.path()).expect("list keys");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "aws_prod.pem");
    }

    #[test]
    fn redact_settings_for_ui_clears_all_inline_api_keys() {
        let mut settings = AppSettings::default();
        settings.models.github_pat_secret_ref = Some("github:pat".to_string());
        settings.voice.api_key = "gsk_inline_voice".to_string();
        settings.voice.api_secret_ref = Some("voice:default".to_string());
        settings.voice.custom_voice_apis.push(crate::config::CustomVoiceApiConfig {
            id: "groq".to_string(),
            label: "Groq".to_string(),
            provider: crate::config::VoiceApiProvider::Groq,
            base_url: "https://api.groq.com/openai/v1".to_string(),
            model: "whisper-large-v3-turbo".to_string(),
            api_key: "gsk_custom_voice".to_string(),
            secret_ref: Some("voice:custom:groq".to_string()),
        });
        settings.custom_api_providers.push(ApiProviderConfig {
            id: "openai".to_string(),
            display_name: "OpenAI".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            api_key: "sk-inline-provider".to_string(),
            secret_ref: Some("api:openai".to_string()),
            system_prompt: None,
        });

        let redacted = redact_settings_for_ui(settings);
        assert!(redacted.voice.api_key.is_empty());
        assert_eq!(
            redacted.voice.api_secret_ref.as_deref(),
            Some("voice:default")
        );
        assert!(redacted.voice.custom_voice_apis[0].api_key.is_empty());
        assert_eq!(
            redacted.voice.custom_voice_apis[0].secret_ref.as_deref(),
            Some("voice:custom:groq")
        );
        assert!(redacted.custom_api_providers[0].api_key.is_empty());
        assert_eq!(
            redacted.custom_api_providers[0].secret_ref.as_deref(),
            Some("api:openai")
        );
        assert_eq!(
            redacted.models.github_pat_secret_ref.as_deref(),
            Some("github:pat")
        );
    }
}
