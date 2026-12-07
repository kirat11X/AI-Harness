use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::runner::{ApiProviderConfig, BrowserProviderConfig, ProviderConfig};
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
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            ollama_url: "http://127.0.0.1:11434".to_string(),
            router_model: "qwen2.5:3b".to_string(),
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
    pub api_key: String,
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
    pub api_key: String,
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
}

impl AppSettings {
    /// Looks up a configured SSH host by its unique `id`.
    pub fn find_ssh_host(&self, host_id: &str) -> Option<&SshHostConfig> {
        self.ssh_hosts.iter().find(|host| host.id == host_id)
    }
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

    /// Atomically persists `settings` to `settings.json` via a temporary file and rename.
    pub fn save(&self, settings: &AppSettings) -> Result<()> {
        fs::create_dir_all(&self.root_dir).with_context(|| {
            format!(
                "Failed to create settings root directory '{}'",
                self.root_dir.display()
            )
        })?;

        let serialized = serde_json::to_string_pretty(settings)
            .context("Failed to serialize application settings")?;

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
        assert!(defaults.ssh_hosts.is_empty());
        assert!(defaults.custom_providers.is_empty());
        assert!(defaults.custom_api_providers.is_empty());
        assert!(defaults.custom_browser_providers.is_empty());

        let custom = AppSettings {
            models: ModelSettings {
                ollama_url: "http://192.168.1.50:11434".to_string(),
                router_model: "qwen2.5:14b".to_string(),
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
                api_key: "sk-test-secret-key".to_string(),
                custom_voice_apis: vec![CustomVoiceApiConfig {
                    id: "sarvam-hindi".to_string(),
                    label: "Sarvam Hindi".to_string(),
                    provider: VoiceApiProvider::Sarvam,
                    base_url: "https://api.sarvam.ai/speech-to-text".to_string(),
                    model: "saaras:v3".to_string(),
                    api_key: "sarvam-test-key".to_string(),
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
                api_key: "sk-or-test".to_string(),
                system_prompt: Some("Be concise.".to_string()),
            }],
            custom_browser_providers: vec![BrowserProviderConfig {
                id: "browser:grok".to_string(),
                display_name: "Grok DeepSearch".to_string(),
                target_url: "https://grok.com/".to_string(),
            }],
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
