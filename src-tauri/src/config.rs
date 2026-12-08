use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::core::runner::{ApiProviderConfig, BrowserProviderConfig, ProviderConfig};
use crate::core::secrets::SecretStore;
use crate::core::worktree::WorkspaceIsolationMode;
use crate::core::{harness_home_dir, ExecutionTarget};

/// Active speech-to-text transcription backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEngineKind {
    #[default]
    Moonshine,
    WhisperLarge,
    Api,
}

/// Moonshine model size variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MoonshineArchKind {
    Tiny,
    #[default]
    Base,
}

/// Remote speech-to-text API provider preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceApiProvider {
    #[default]
    Groq,
    Openai,
    Sarvam,
    Custom,
}

/// Local Ollama router model configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelSettings {
    pub ollama_url: String,
    pub router_model: String,
    #[serde(default)]
    pub github_pat_secret_ref: Option<String>,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            ollama_url: "http://127.0.0.1:11434".to_string(),
            router_model: "qwen2.5:3b".to_string(),
            github_pat_secret_ref: None,
        }
    }
}

/// A user-added persistent Cloud / Custom speech-to-text API configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomVoiceApiConfig {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub provider: VoiceApiProvider,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub secret_ref: Option<String>,
}

/// Voice capture, hotkey, and transcription backend settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub engine: VoiceEngineKind,
    pub hotkey: String,
    pub language: Option<String>,
    pub moonshine_model_dir: PathBuf,
    pub moonshine_arch: MoonshineArchKind,
    pub whisper_model_path: PathBuf,
    pub api_provider: VoiceApiProvider,
    pub api_base_url: String,
    pub api_model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_secret_ref: Option<String>,
    #[serde(default)]
    pub custom_voice_apis: Vec<CustomVoiceApiConfig>,
    #[serde(default)]
    pub active_voice_api_id: Option<String>,
}

impl VoiceSettings {
    /// Resolves the active Cloud Voice API `(base_url, model, api_key)` from
    /// `custom_voice_apis` (if `active_voice_api_id` matches) or falls back to legacy fields.
    pub fn resolved_api_credentials(&self) -> (&str, &str, &str) {
        if let Some(active_id) = self.active_voice_api_id.as_deref() {
            if let Some(found) = self.custom_voice_apis.iter().find(|a| a.id == active_id) {
                return (
                    found.base_url.as_str(),
                    found.model.as_str(),
                    found.api_key.as_str(),
                );
            }
        }
        (
            self.api_base_url.as_str(),
            self.api_model.as_str(),
            self.api_key.as_str(),
        )
    }

    /// Resolves the active Cloud Voice API `(base_url, model, secret_ref, inline_api_key)`.
    pub fn resolved_api_target(&self) -> (&str, &str, Option<&str>, &str) {
        if let Some(active_id) = self.active_voice_api_id.as_deref() {
            if let Some(found) = self.custom_voice_apis.iter().find(|a| a.id == active_id) {
                return (
                    found.base_url.as_str(),
                    found.model.as_str(),
                    found.secret_ref.as_deref(),
                    found.api_key.as_str(),
                );
            }
        }
        (
            self.api_base_url.as_str(),
            self.api_model.as_str(),
            self.api_secret_ref.as_deref(),
            self.api_key.as_str(),
        )
    }
}

impl Default for VoiceSettings {
    fn default() -> Self {
        let models_dir = harness_home_dir().join("models");
        Self {
            engine: VoiceEngineKind::Moonshine,
            hotkey: "Ctrl+Shift+Space".to_string(),
            language: Some("en".to_string()),
            moonshine_model_dir: models_dir.join("moonshine-base-en"),
            moonshine_arch: MoonshineArchKind::Base,
            whisper_model_path: models_dir.join("ggml-large-v3.bin"),
            api_provider: VoiceApiProvider::Groq,
            api_base_url: "https://api.groq.com/openai/v1".to_string(),
            api_model: "whisper-large-v3-turbo".to_string(),
            api_key: String::new(),
            api_secret_ref: None,
            custom_voice_apis: Vec::new(),
            active_voice_api_id: None,
        }
    }
}

fn default_ssh_port() -> u16 {
    22
}

fn default_remote_profiles_root() -> String {
    "~/.harness/profiles".to_string()
}

/// Saved remote Linux SSH worker host definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostConfig {
    pub id: String,
    pub label: String,
    pub host: String,
    pub user: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub key_path: Option<PathBuf>,
    pub remote_workdir: String,
    #[serde(default = "default_remote_profiles_root")]
    pub remote_profiles_root: String,
}

impl SshHostConfig {
    /// Converts this saved SSH host configuration into an `ExecutionTarget::SshRemote`.
    pub fn to_execution_target(&self) -> ExecutionTarget {
        ExecutionTarget::SshRemote {
            host_id: self.id.clone(),
            host: self.host.clone(),
            user: self.user.clone(),
            port: self.port,
            key_path: self.key_path.clone(),
            remote_workdir: self.remote_workdir.clone(),
            remote_profiles_root: self.remote_profiles_root.clone(),
        }
    }
}

/// Top-level user-editable application settings persisted to `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub models: ModelSettings,
    #[serde(default)]
    pub voice: VoiceSettings,
    #[serde(default)]
    pub ssh_hosts: Vec<SshHostConfig>,
    #[serde(default)]
    pub custom_providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub custom_api_providers: Vec<ApiProviderConfig>,
    #[serde(default)]
    pub custom_browser_providers: Vec<BrowserProviderConfig>,
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolationMode,
}

impl AppSettings {
    /// Looks up a configured SSH host by its unique `id`.
    pub fn find_ssh_host(&self, host_id: &str) -> Option<&SshHostConfig> {
        self.ssh_hosts.iter().find(|host| host.id == host_id)
    }
}

/// Rejects any non-empty plaintext secret fields in a serialized `settings.json` value.
pub fn reject_inline_secrets(val: &serde_json::Value) -> Result<()> {
    match val {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let lower = key.to_ascii_lowercase();
                let is_allowed_metadata = matches!(
                    lower.as_str(),
                    "secret_ref"
                        | "api_secret_ref"
                        | "github_pat_secret_ref"
                        | "token_limit"
                        | "max_tokens"
                ) || lower.ends_with("_secret_ref");

                let looks_like_secret = lower.contains("api_key")
                    || lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password");

                if looks_like_secret && !is_allowed_metadata {
                    if let serde_json::Value::String(s) = child {
                        if !s.is_empty() {
                            return Err(anyhow!(
                                "Refusing to persist inline plaintext secret in settings.json at key '{key}'"
                            ));
                        }
                    }
                }
                reject_inline_secrets(child)?;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                reject_inline_secrets(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn scrub_settings_inner(settings: &mut AppSettings, secret_store: &dyn SecretStore) -> Result<bool> {
    let mut changed = false;

    for provider in &mut settings.custom_api_providers {
        let bare_id = provider
            .id
            .trim()
            .strip_prefix("api:")
            .unwrap_or(provider.id.trim())
            .to_string();
        if !provider.api_key.trim().is_empty() {
            let ref_id = format!("api:{bare_id}");
            let secret = SecretString::from(provider.api_key.trim().to_string());
            secret_store.set_secret(&ref_id, &secret)?;
            provider.secret_ref = Some(ref_id);
            provider.api_key.zeroize();
            changed = true;
        } else if !provider.api_key.is_empty() {
            provider.api_key.zeroize();
            changed = true;
        }
    }

    if !settings.voice.api_key.trim().is_empty() {
        let ref_id = "voice:default".to_string();
        let secret = SecretString::from(settings.voice.api_key.trim().to_string());
        secret_store.set_secret(&ref_id, &secret)?;
        settings.voice.api_secret_ref = Some(ref_id);
        settings.voice.api_key.zeroize();
        changed = true;
    } else if !settings.voice.api_key.is_empty() {
        settings.voice.api_key.zeroize();
        changed = true;
    }

    for item in &mut settings.voice.custom_voice_apis {
        if !item.api_key.trim().is_empty() {
            let ref_id = format!("voice:custom:{}", item.id.trim());
            let secret = SecretString::from(item.api_key.trim().to_string());
            secret_store.set_secret(&ref_id, &secret)?;
            item.secret_ref = Some(ref_id);
            item.api_key.zeroize();
            changed = true;
        } else if !item.api_key.is_empty() {
            item.api_key.zeroize();
            changed = true;
        }
    }

    Ok(changed)
}

/// Vaults any inline plaintext keys in `settings` into `secret_store`, assigns their
/// `secret_ref`s, and clears the plaintext fields before `SettingsStore::save`.
pub fn scrub_settings_for_storage(
    settings: &mut AppSettings,
    secret_store: &dyn SecretStore,
) -> Result<()> {
    let _ = scrub_settings_inner(settings, secret_store)?;
    Ok(())
}

/// Atomic file-backed persistence store for `AppSettings`.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    root_dir: PathBuf,
}

impl SettingsStore {
    /// Creates a `SettingsStore` rooted at `root_dir`, creating the directory if needed.
    pub fn new(root_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root_dir).with_context(|| {
            format!(
                "Failed to create settings root directory '{}'",
                root_dir.display()
            )
        })?;
        Ok(Self { root_dir })
    }

    /// Opens the `SettingsStore` at the default harness home directory (`~/.harness`).
    pub fn default_location() -> Result<Self> {
        Self::new(harness_home_dir())
    }

    /// Returns the root directory containing `settings.json`.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Returns the full path to `settings.json`.
    pub fn path(&self) -> PathBuf {
        self.root_dir.join("settings.json")
    }

    /// Loads `AppSettings` from disk, returning `AppSettings::default()` if the file does not exist yet.
    pub fn load(&self) -> Result<AppSettings> {
        let path = self.path();
        if !path.exists() {
            return Ok(AppSettings::default());
        }

        let raw = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read settings file '{}'", path.display()))?;

        if raw.trim().is_empty() {
            return Ok(AppSettings::default());
        }

        serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse settings file '{}'", path.display()))
    }

    /// Migrates any legacy inline plaintext keys in `settings.json` into `secret_store`,
    /// replaces them with `secret_ref`s, and atomically re-saves `settings.json`.
    pub fn migrate_legacy_secrets(&self, secret_store: &dyn SecretStore) -> Result<AppSettings> {
        let mut settings = self.load()?;
        if scrub_settings_inner(&mut settings, secret_store)? {
            self.save(&settings)?;
        }
        Ok(settings)
    }

    /// Atomically persists `settings` to `settings.json` via a temporary file and rename.
    /// Rejects any non-empty inline plaintext secrets before writing to disk.
    pub fn save(&self, settings: &AppSettings) -> Result<()> {
        let value = serde_json::to_value(settings)
            .context("Failed to serialize application settings")?;
        reject_inline_secrets(&value)?;

        fs::create_dir_all(&self.root_dir).with_context(|| {
            format!(
                "Failed to create settings root directory '{}'",
                self.root_dir.display()
            )
        })?;

        let serialized = serde_json::to_string_pretty(&value)
            .context("Failed to format application settings JSON")?;

        let target = self.path();
        let tmp_path = self
            .root_dir
            .join(format!(".settings.{}.tmp", Uuid::new_v4()));

        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "Failed to write temporary settings file '{}'",
                    tmp_path.display()
                )
            });
        }

        if let Err(err) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "Failed to atomically replace settings file '{}'",
                    target.display()
                )
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::MemorySecretStore;
    use secrecy::ExposeSecret;
    use tempfile::TempDir;

    #[test]
    fn settings_store_defaults_and_roundtrip_persistence() {
        let temp = TempDir::new().expect("create temp dir");
        let store = SettingsStore::new(temp.path().to_path_buf()).expect("create store");
        assert_eq!(store.path(), temp.path().join("settings.json"));

        // When settings.json does not exist yet, load() returns defaults.
        let defaults = store.load().expect("load defaults");
        assert_eq!(defaults.voice.engine, VoiceEngineKind::Moonshine);
        assert_eq!(defaults.voice.moonshine_arch, MoonshineArchKind::Base);
        assert_eq!(defaults.voice.api_provider, VoiceApiProvider::Groq);
        assert_eq!(defaults.models.router_model, "qwen2.5:3b");
        assert_eq!(defaults.models.ollama_url, "http://127.0.0.1:11434");
        assert_eq!(defaults.models.github_pat_secret_ref, None);
        assert!(defaults.ssh_hosts.is_empty());
        assert!(defaults.custom_providers.is_empty());
        assert!(defaults.custom_api_providers.is_empty());
        assert!(defaults.custom_browser_providers.is_empty());
        assert_eq!(defaults.workspace_isolation, WorkspaceIsolationMode::Auto);

        let custom = AppSettings {
            models: ModelSettings {
                ollama_url: "http://192.168.1.50:11434".to_string(),
                router_model: "qwen2.5:14b".to_string(),
                github_pat_secret_ref: Some("github:pat".to_string()),
            },
            voice: VoiceSettings {
                engine: VoiceEngineKind::Api,
                hotkey: "Ctrl+Alt+V".to_string(),
                language: Some("en".to_string()),
                moonshine_model_dir: temp.path().join("models").join("moonshine-tiny-en"),
                moonshine_arch: MoonshineArchKind::Tiny,
                whisper_model_path: temp.path().join("models").join("ggml-large-v3-turbo.bin"),
                api_provider: VoiceApiProvider::Openai,
                api_base_url: "https://api.openai.com/v1".to_string(),
                api_model: "whisper-1".to_string(),
                api_key: String::new(),
                api_secret_ref: Some("voice:default".to_string()),
                custom_voice_apis: vec![CustomVoiceApiConfig {
                    id: "sarvam-hindi".to_string(),
                    label: "Sarvam Hindi".to_string(),
                    provider: VoiceApiProvider::Sarvam,
                    base_url: "https://api.sarvam.ai/speech-to-text".to_string(),
                    model: "saaras:v3".to_string(),
                    api_key: String::new(),
                    secret_ref: Some("voice:custom:sarvam-hindi".to_string()),
                }],
                active_voice_api_id: Some("sarvam-hindi".to_string()),
            },
            ssh_hosts: vec![SshHostConfig {
                id: "linux-dev".to_string(),
                label: "Linux Dev Box".to_string(),
                host: "10.0.0.42".to_string(),
                user: "dev".to_string(),
                port: 2222,
                key_path: Some(PathBuf::from("C:/Users/dev/.ssh/id_ed25519")),
                remote_workdir: "/home/dev/projects/app".to_string(),
                remote_profiles_root: "/home/dev/.harness/profiles".to_string(),
            }],
            custom_providers: vec![ProviderConfig {
                id: "opencode".to_string(),
                display_name: "OpenCode CLI".to_string(),
                binary: "opencode".to_string(),
                default_args: vec!["--model".to_string(), "sonnet".to_string()],
                env_config_key: "OPENCODE_CONFIG_DIR".to_string(),
                prompt_delivery: crate::core::runner::InitialPromptDelivery::PtyStdin,
                prompt_flag: None,
            }],
            custom_api_providers: vec![ApiProviderConfig {
                id: "openrouter".to_string(),
                display_name: "OpenRouter API".to_string(),
                base_url: "https://openrouter.ai/api/v1".to_string(),
                model: "anthropic/claude-sonnet-4".to_string(),
                api_key: String::new(),
                secret_ref: Some("api:openrouter".to_string()),
                system_prompt: Some("Be concise.".to_string()),
            }],
            custom_browser_providers: vec![BrowserProviderConfig {
                id: "browser:grok".to_string(),
                display_name: "Grok DeepSearch".to_string(),
                target_url: "https://grok.com/".to_string(),
            }],
            workspace_isolation: WorkspaceIsolationMode::IsolatedWorktree,
        };

        store.save(&custom).expect("save custom settings");
        assert!(store.path().exists());

        // Overwrite with updated save to ensure atomic replace works when target already exists.
        store.save(&custom).expect("overwrite custom settings");

        let reloaded_store =
            SettingsStore::new(temp.path().to_path_buf()).expect("reopen store");
        let reloaded = reloaded_store.load().expect("reload custom settings");
        assert_eq!(reloaded, custom);
        assert_eq!(
            reloaded.find_ssh_host("linux-dev"),
            Some(&custom.ssh_hosts[0])
        );
        assert_eq!(reloaded.find_ssh_host("missing"), None);
    }

    #[test]
    fn reject_inline_secrets_blocks_plaintext_keys_and_allows_secret_refs() {
        let allowed = serde_json::json!({
            "models": {
                "github_pat_secret_ref": "github:pat",
                "max_tokens": "4096",
                "token_limit": "8192"
            },
            "voice": {
                "api_key": "",
                "api_secret_ref": "voice:default",
                "custom_voice_apis": [
                    { "id": "groq", "api_key": "", "secret_ref": "voice:custom:groq" }
                ]
            }
        });
        reject_inline_secrets(&allowed).expect("metadata refs and empty keys must be allowed");

        let bad_api_key = serde_json::json!({
            "custom_api_providers": [
                { "id": "openai", "api_key": "sk-proj-plaintext" }
            ]
        });
        let err = reject_inline_secrets(&bad_api_key).unwrap_err();
        assert!(err.to_string().contains("api_key"));

        let bad_token = serde_json::json!({
            "nested": [{ "auth_token": "ghp_plaintext123" }]
        });
        let err = reject_inline_secrets(&bad_token).unwrap_err();
        assert!(err.to_string().contains("auth_token"));

        let bad_password = serde_json::json!({ "ssh_password": "hunter2" });
        assert!(reject_inline_secrets(&bad_password).is_err());
    }

    #[test]
    fn settings_store_save_rejects_inline_plaintext_secret_and_migrates_legacy_file() {
        let temp = TempDir::new().expect("create temp dir");
        let store = SettingsStore::new(temp.path().to_path_buf()).expect("create store");

        let mut plaintext_settings = AppSettings::default();
        plaintext_settings.voice.api_key = "gsk_legacy_voice_key_123456".to_string();
        plaintext_settings.voice.custom_voice_apis.push(CustomVoiceApiConfig {
            id: "sarvam".to_string(),
            label: "Sarvam".to_string(),
            provider: VoiceApiProvider::Sarvam,
            base_url: "https://api.sarvam.ai/speech-to-text".to_string(),
            model: "saaras:v3".to_string(),
            api_key: "sarvam_legacy_key_7890".to_string(),
            secret_ref: None,
        });
        plaintext_settings.custom_api_providers.push(ApiProviderConfig {
            id: "api:openrouter".to_string(),
            display_name: "OpenRouter".to_string(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            model: "anthropic/claude-sonnet-4".to_string(),
            api_key: "sk-or-v1-legacy-openrouter".to_string(),
            secret_ref: None,
            system_prompt: None,
        });

        // Direct save must refuse plaintext secrets.
        let save_err = store.save(&plaintext_settings).unwrap_err();
        assert!(save_err.to_string().contains("Refusing to persist"));
        assert!(!store.path().exists());

        // Simulate legacy settings.json already on disk with plaintext keys.
        let legacy_json = serde_json::to_string_pretty(&plaintext_settings).unwrap();
        fs::write(store.path(), &legacy_json).unwrap();

        let secret_store = MemorySecretStore::new();
        let migrated = store
            .migrate_legacy_secrets(&secret_store)
            .expect("migrate legacy secrets");

        assert_eq!(migrated.voice.api_key, "");
        assert_eq!(
            migrated.voice.api_secret_ref.as_deref(),
            Some("voice:default")
        );
        assert_eq!(migrated.voice.custom_voice_apis[0].api_key, "");
        assert_eq!(
            migrated.voice.custom_voice_apis[0].secret_ref.as_deref(),
            Some("voice:custom:sarvam")
        );
        assert_eq!(migrated.custom_api_providers[0].api_key, "");
        assert_eq!(
            migrated.custom_api_providers[0].secret_ref.as_deref(),
            Some("api:openrouter")
        );

        // Verify secrets are now in the secret store and scrubbed from settings.json on disk.
        assert_eq!(
            secret_store
                .get_secret("voice:default")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "gsk_legacy_voice_key_123456"
        );
        assert_eq!(
            secret_store
                .get_secret("voice:custom:sarvam")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "sarvam_legacy_key_7890"
        );
        assert_eq!(
            secret_store
                .get_secret("api:openrouter")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "sk-or-v1-legacy-openrouter"
        );

        let disk_raw = fs::read_to_string(store.path()).unwrap();
        assert!(!disk_raw.contains("gsk_legacy_voice_key_123456"));
        assert!(!disk_raw.contains("sarvam_legacy_key_7890"));
        assert!(!disk_raw.contains("sk-or-v1-legacy-openrouter"));
    }

    #[test]
    fn scrub_settings_for_storage_vaults_new_keys_and_allows_save() {
        let temp = TempDir::new().expect("create temp dir");
        let store = SettingsStore::new(temp.path().to_path_buf()).expect("create store");
        let secret_store = MemorySecretStore::new();

        let mut settings = AppSettings::default();
        settings.custom_api_providers.push(ApiProviderConfig {
            id: "deepseek".to_string(),
            display_name: "DeepSeek".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            model: "deepseek-chat".to_string(),
            api_key: "sk-deepseek-new-secret".to_string(),
            secret_ref: None,
            system_prompt: None,
        });

        scrub_settings_for_storage(&mut settings, &secret_store).unwrap();
        store.save(&settings).unwrap();

        assert_eq!(settings.custom_api_providers[0].api_key, "");
        assert_eq!(
            settings.custom_api_providers[0].secret_ref.as_deref(),
            Some("api:deepseek")
        );
        assert_eq!(
            secret_store
                .get_secret("api:deepseek")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "sk-deepseek-new-secret"
        );
    }

    #[test]
    fn ssh_host_config_converts_to_execution_target() {
        let host = SshHostConfig {
            id: "linux-dev".to_string(),
            label: "Linux Dev Box".to_string(),
            host: "192.168.1.20".to_string(),
            user: "builder".to_string(),
            port: 22,
            key_path: Some(PathBuf::from("/home/user/.ssh/id_ed25519")),
            remote_workdir: "/srv/workspace/repo".to_string(),
            remote_profiles_root: "~/.harness/profiles".to_string(),
        };

        assert_eq!(
            host.to_execution_target(),
            ExecutionTarget::SshRemote {
                host_id: "linux-dev".to_string(),
                host: "192.168.1.20".to_string(),
                user: "builder".to_string(),
                port: 22,
                key_path: Some(PathBuf::from("/home/user/.ssh/id_ed25519")),
                remote_workdir: "/srv/workspace/repo".to_string(),
                remote_profiles_root: "~/.harness/profiles".to_string(),
            }
        );

        // Verify serde defaults for port and remote_profiles_root when omitted.
        let minimal_json = r#"{
            "id": "gpu-box",
            "label": "GPU Box",
            "host": "gpu.internal",
            "user": "ubuntu",
            "key_path": null,
            "remote_workdir": "/workspace"
        }"#;
        let parsed: SshHostConfig =
            serde_json::from_str(minimal_json).expect("deserialize minimal SshHostConfig");
        assert_eq!(parsed.port, 22);
        assert_eq!(parsed.remote_profiles_root, "~/.harness/profiles");
    }
}
