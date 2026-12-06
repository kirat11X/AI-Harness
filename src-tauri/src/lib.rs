pub mod config;
pub mod core;
pub mod orchestrator;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_sql::{Migration, MigrationKind};

use crate::config::{AppSettings, SettingsStore, SshHostConfig};
use crate::core::profile::{AccountProfile, ProfileManager};
use crate::core::router::{LocalRouter, RoutedTask};
use crate::core::runner::{
    ApiProviderConfig, BrowserHost, BrowserLaunchRequest, BrowserProviderConfig, ProviderConfig,
};
use crate::core::vault::{
    GitHubBulkImportResponse, GitHubVaultSource, SkillVault, VaultItem, VaultItemMeta, VaultKind,
};
use crate::core::voice::VoiceModelCatalogItem;
use crate::core::{EventSink, LimitReachedEvent, TabStatus};
use crate::orchestrator::{
    Orchestrator, ProviderInfo, RouteAndSpawnResult, SshTestResult, TabInfo, VoiceStatusInfo,
};

const EXTRACT_MARKER: &str = "__AI_HARNESS_MD__\n";

#[derive(Clone, Serialize)]
struct TabOutputPayload {
    tab_id: String,
    data_b64: String,
}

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
    fn emit_pty_output(&self, tab_id: &str, data: &[u8]) {
        let payload = TabOutputPayload {
            tab_id: tab_id.to_string(),
            data_b64: BASE64_STANDARD.encode(data),
        };
        let _ = self.app.emit("tab:output", payload);
    }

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
        #[cfg(not(target_os = "windows"))]
        {
            let _ = initial_dir;
            Ok(None)
        }
    })
    .await
    .map_err(|e| format!("Folder picker failed: {e}"))?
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
async fn route_and_spawn(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    prompt: String,
    workdir: String,
    ssh_host_id: Option<String>,
    use_router: bool,
    direct_target: Option<String>,
    skills: Vec<String>,
) -> Result<RouteAndSpawnResult, String> {
    let result = orch
        .route_and_spawn(
            &prompt,
            std::path::PathBuf::from(workdir),
            ssh_host_id,
            use_router,
            direct_target,
            skills,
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
async fn voice_start(orch: State<'_, Orchestrator>) -> Result<(), String> {
    orch.voice_start().map_err(err_str)
}

#[tauri::command]
async fn voice_stop_and_transcribe(orch: State<'_, Orchestrator>) -> Result<String, String> {
    orch.voice_stop_and_transcribe().await.map_err(err_str)
}

#[tauri::command]
async fn voice_stop_and_route(
    app: AppHandle,
    orch: State<'_, Orchestrator>,
    workdir: String,
    ssh_host_id: Option<String>,
    use_router: bool,
    direct_target: Option<String>,
    skills: Vec<String>,
) -> Result<VoiceRouteResponse, String> {
    let (transcript, routed) = orch
        .voice_stop_and_route(
            std::path::PathBuf::from(workdir),
            ssh_host_id,
            use_router,
            direct_target,
            skills,
        )
        .await
        .map_err(err_str)?;

    for tab in &routed.tabs {
        let _ = app.emit("tab:created", tab);
    }

    Ok(VoiceRouteResponse { transcript, routed })
}

#[tauri::command]
async fn get_settings(orch: State<'_, Orchestrator>) -> Result<AppSettings, String> {
    Ok(orch.get_settings())
}

#[tauri::command]
async fn save_settings(
    orch: State<'_, Orchestrator>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    orch.save_settings(settings).map_err(err_str)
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

pub fn run() {
    let migrations = vec![Migration {
        version: 1,
        description: "create_sessions_and_usage_logs",
        sql: "CREATE TABLE IF NOT EXISTS sessions (
                tab_id TEXT PRIMARY KEY,
                target_id TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                workdir TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tab_id TEXT,
                provider_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                detail TEXT,
                created_at TEXT NOT NULL
            );",
        kind: MigrationKind::Up,
    }];

    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| match event.state {
                    ShortcutState::Pressed => {
                        let orch = app.state::<Orchestrator>();
                        if !orch.voice_status().recording {
                            match orch.voice_start() {
                                Ok(()) => {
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
        .plugin(
            tauri_plugin_sql::Builder::default()
                .add_migrations("sqlite:ai_harness.db", migrations)
                .build(),
        )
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

            if let Err(err) = app.global_shortcut().register(hotkey.as_str()) {
                eprintln!(
                    "AI Harness warning: failed to register global push-to-talk shortcut '{hotkey}': {err}"
                );
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pick_local_folder,
            list_providers,
            list_tabs,
            preview_route,
            route_and_spawn,
            write_tab_input,
            resize_tab,
            kill_tab,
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
            list_voice_models,
            download_voice_model,
            voice_status,
            voice_start,
            voice_stop_and_transcribe,
            voice_stop_and_route,
            get_settings,
            save_settings,
            list_ollama_models,
            test_ssh_host,
            register_cli_provider,
            register_api_provider,
            remove_api_provider,
            register_browser_provider,
            remove_browser_provider,
            open_browser_login,
        ])
        .run(tauri::generate_context!())
        .expect("error while running AI Harness application");
}
