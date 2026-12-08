#[cfg(target_os = "windows")]
use std::env;
#[cfg(target_os = "windows")]
use std::fs;
#[cfg(target_os = "windows")]
use std::path::{Path, PathBuf};

fn main() {
    #[cfg(target_os = "windows")]
    stage_windows_moonshine_ort();

    let attrs = tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "pick_local_folder",
            "get_default_workdir",
            "kill_all_tabs",
            "force_shutdown",
            "list_stored_ssh_keys",
            "import_ssh_key_content",
            "pick_and_import_ssh_key",
            "delete_stored_ssh_key",
            "discover_browser_accounts",
            "import_shared_browser_account",
            "open_shared_google_login",
            "list_providers",
            "list_tabs",
            "preview_route",
            "route_and_spawn",
            "send_prompt_to_tab",
            "write_tab_input",
            "resize_tab",
            "kill_tab",
            "get_tab_worktree_diff",
            "merge_tab_worktree",
            "cleanup_tab_worktree",
            "list_profiles",
            "create_profile",
            "mark_profile_ready",
            "switch_tab_account",
            "save_research_to_vault",
            "vault_list",
            "vault_get",
            "vault_upsert",
            "vault_delete",
            "vault_import_github_repos",
            "vault_list_github_sources",
            "vault_sync_github_sources",
            "vault_remove_github_source",
            "stage_and_scan_url",
            "audit_staged_run_with_ollama",
            "integrate_staged_run",
            "discard_staged_run",
            "open_ingested_workspace",
            "list_voice_models",
            "download_voice_model",
            "voice_status",
            "voice_start",
            "voice_stop_and_transcribe",
            "voice_stop_and_route",
            "get_settings",
            "save_settings",
            "set_secret",
            "delete_secret",
            "get_secret_metadata",
            "list_ollama_models",
            "test_ssh_host",
            "register_cli_provider",
            "register_api_provider",
            "remove_api_provider",
            "register_browser_provider",
            "remove_browser_provider",
            "open_browser_login",
            "attach_tab_stream",
            "subscribe_pipeline",
            "list_pipeline_runs",
            "get_pipeline_run_detail",
        ]),
    );
    tauri_build::try_build(attrs).expect("failed to run tauri-build");
}

/// On Windows, `moonshine-sys` links dynamically against `onnxruntime.dll`
/// (from its prebuilt archive). Windows searches the executable directory
/// before `C:\Windows\System32`, which may contain an incompatible inbox
/// `onnxruntime.dll`. Staging `moonshine-sys`'s DLL beside the executable
/// ensures both `ai-harness.exe` and `cargo test` binaries load the exact
/// matching ONNX Runtime library cleanly.
#[cfg(target_os = "windows")]
fn stage_windows_moonshine_ort() {
    if env::var_os("CARGO_FEATURE_MOONSHINE_VOICE").is_none() {
        return;
    }

    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let out_path = PathBuf::from(out_dir);
    let Some(profile_dir) = find_profile_dir(&out_path) else {
        return;
    };

    let build_dir = profile_dir.join("build");
    let Some(ort_dll) = find_moonshine_ort_dll(&build_dir) else {
        return;
    };

    let copy_if_needed = |dst_dir: &Path| {
        if dst_dir.is_dir() {
            let dst = dst_dir.join("onnxruntime.dll");
            let same_size = fs::metadata(&ort_dll)
                .ok()
                .zip(fs::metadata(&dst).ok())
                .is_some_and(|(a, b)| a.len() == b.len());
            if !same_size {
                let _ = fs::copy(&ort_dll, &dst);
            }
        }
    };

    copy_if_needed(&profile_dir);
    copy_if_needed(&profile_dir.join("deps"));
    copy_if_needed(&out_path);

    // Also stage into `src-tauri/resources/` so Tauri NSIS/MSI bundles package
    // the exact matching `onnxruntime.dll` right next to `AI Harness.exe`.
    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        let resources_dir = PathBuf::from(manifest_dir).join("resources");
        if fs::create_dir_all(&resources_dir).is_ok() {
            copy_if_needed(&resources_dir);
        }
    }

    // Cargo 1.100+ places unit-test binaries under `build/<pkg>/<hash>/out/`.
    let pkg_build_dir = build_dir.join("ai-harness");
    if let Ok(entries) = fs::read_dir(&pkg_build_dir) {
        for entry in entries.flatten() {
            let candidate_out = entry.path().join("out");
            copy_if_needed(&candidate_out);
        }
    }
}

#[cfg(target_os = "windows")]
fn find_profile_dir(out_dir: &Path) -> Option<PathBuf> {
    for ancestor in out_dir.ancestors() {
        if ancestor.file_name().and_then(|n| n.to_str()) == Some("build") {
            return ancestor.parent().map(Path::to_path_buf);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn find_moonshine_ort_dll(build_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(build_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("moonshine-sys") && path.is_dir() {
            if let Some(found) = find_file_recursive(&path, "onnxruntime.dll") {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn find_file_recursive(dir: &Path, filename: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
        {
            return Some(path);
        } else if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, filename) {
                return Some(found);
            }
        }
    }
    None
}
