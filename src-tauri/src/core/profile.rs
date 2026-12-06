use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Availability status for an isolated provider account profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileStatus {
    Ready,
    RateLimited,
    Disabled,
}

/// Metadata for an isolated CLI or browser account profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProfile {
    pub id: String,
    pub provider_id: String,
    pub label: String,
    pub config_dir: PathBuf,
    pub env_var_name: String,
    pub status: ProfileStatus,
    pub last_limited_at: Option<String>,
    pub requests_count: u64,
}

/// Scans raw PTY byte chunks for rate-limit and quota-exhaustion signals
/// after stripping CSI/OSC ANSI terminal escape sequences.
#[derive(Debug, Clone)]
pub struct RateLimitDetector {
    ansi_regex: Regex,
    patterns: Vec<Regex>,
}

impl Default for RateLimitDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimitDetector {
    /// Compiles ANSI-stripping and rate-limit detection regexes once.
    pub fn new() -> Self {
        // Strip CSI (`ESC [ ...`), OSC (`ESC ] ... BEL/ST`), and common 2-byte ESC sequences.
        let ansi_regex = Regex::new(
            r"(?:\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\_-])",
        )
        .expect("valid ANSI escape regex");

        let raw_patterns = [
            r"(?i)\b429\b",
            r"(?i)rate.?limit",
            r"(?i)usage.?limit",
            r"(?i)quota.?exceeded",
            r"(?i)too\s+many\s+requests",
            r"(?i)limit\s+reached",
            r"(?i)out\s+of\s+credits",
            r"(?i)overloaded_error",
        ];

        let patterns = raw_patterns
            .into_iter()
            .map(|p| Regex::new(p).expect("valid rate-limit regex"))
            .collect();

        Self {
            ansi_regex,
            patterns,
        }
    }

    /// Removes CSI/OSC ANSI escape sequences from `input`.
    pub fn strip_ansi(&self, input: &str) -> String {
        self.ansi_regex.replace_all(input, "").into_owned()
    }

    /// Scans `raw_bytes` line-by-line (after lossy UTF-8 conversion and ANSI stripping)
    /// and returns the first trimmed line matching any rate-limit pattern.
    pub fn scan_chunk(&self, raw_bytes: &[u8]) -> Option<String> {
        let text = String::from_utf8_lossy(raw_bytes);
        let clean = self.strip_ansi(&text);

        for line in clean.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.patterns.iter().any(|re| re.is_match(trimmed)) {
                return Some(trimmed.to_string());
            }
        }

        None
    }
}

/// Manages isolated account profile directories and persists metadata to `profiles.json`.
#[derive(Debug, Clone)]
pub struct ProfileManager {
    root_dir: PathBuf,
    profiles: Vec<AccountProfile>,
}

impl ProfileManager {
    /// Creates `root_dir` if missing and loads `profiles.json` when present.
    pub fn new(root_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root_dir).with_context(|| {
            format!(
                "Failed to create profiles root directory '{}'",
                root_dir.display()
            )
        })?;

        let metadata_path = Self::metadata_path(&root_dir);
        let profiles = if metadata_path.exists() {
            let raw = fs::read_to_string(&metadata_path).with_context(|| {
                format!(
                    "Failed to read profiles metadata '{}'",
                    metadata_path.display()
                )
            })?;
            if raw.trim().is_empty() {
                Vec::new()
            } else {
                serde_json::from_str(&raw).with_context(|| {
                    format!(
                        "Failed to parse profiles metadata '{}'",
                        metadata_path.display()
                    )
                })?
            }
        } else {
            Vec::new()
        };

        Ok(Self { root_dir, profiles })
    }

    /// Opens the `ProfileManager` at `crate::core::harness_home_dir().join("profiles")`.
    pub fn default_location() -> Result<Self> {
        Self::new(crate::core::harness_home_dir().join("profiles"))
    }

    /// Returns all registered account profiles.
    pub fn list_all(&self) -> Vec<AccountProfile> {
        self.profiles.clone()
    }

    /// Returns all account profiles belonging to `provider_id`.
    pub fn list_for_provider(&self, provider_id: &str) -> Vec<AccountProfile> {
        self.profiles
            .iter()
            .filter(|p| p.provider_id == provider_id)
            .cloned()
            .collect()
    }

    /// Returns the account profile matching `profile_id`, if any.
    pub fn get(&self, profile_id: &str) -> Option<AccountProfile> {
        self.profiles.iter().find(|p| p.id == profile_id).cloned()
    }

    /// Creates a new isolated account profile directory and persists it to `profiles.json`.
    pub fn create_profile(
        &mut self,
        provider_id: &str,
        account_name: &str,
        env_var_name: &str,
    ) -> Result<AccountProfile> {
        let provider_sanitized = sanitize_segment(provider_id);
        if provider_sanitized.is_empty() {
            return Err(anyhow!(
                "Provider ID '{}' yields an empty sanitized identifier",
                provider_id
            ));
        }

        let account_sanitized = sanitize_segment(account_name);
        if account_sanitized.is_empty() {
            return Err(anyhow!(
                "Account name '{}' yields an empty sanitized identifier",
                account_name
            ));
        }

        let id = format!("{provider_sanitized}-{account_sanitized}");
        if self.profiles.iter().any(|p| p.id == id) {
            return Err(anyhow!("Profile '{}' already exists", id));
        }

        let config_dir = self.root_dir.join(&id);
        fs::create_dir_all(&config_dir).with_context(|| {
            format!(
                "Failed to create isolated profile directory '{}'",
                config_dir.display()
            )
        })?;

        let label = account_name.trim().to_string();
        let profile = AccountProfile {
            id,
            provider_id: provider_id.to_string(),
            label,
            config_dir,
            env_var_name: env_var_name.to_string(),
            status: ProfileStatus::Ready,
            last_limited_at: None,
            requests_count: 0,
        };

        self.profiles.push(profile.clone());
        if let Err(err) = self.save() {
            self.profiles.pop();
            return Err(err);
        }

        Ok(profile)
    }

    /// Returns the first `Ready` profile for `provider_id`, creating `<provider>-default`
    /// if none exist. Falls back to the first `RateLimited` profile if none are `Ready`,
    /// or returns an error if all existing profiles for `provider_id` are `Disabled`.
    pub fn ensure_default_profile(
        &mut self,
        provider_id: &str,
        env_var_name: &str,
    ) -> Result<AccountProfile> {
        let matching: Vec<&AccountProfile> = self
            .profiles
            .iter()
            .filter(|p| p.provider_id == provider_id)
            .collect();

        if matching.is_empty() {
            return self.create_profile(provider_id, "default", env_var_name);
        }

        if let Some(ready) = matching.iter().find(|p| p.status == ProfileStatus::Ready) {
            return Ok((*ready).clone());
        }

        if let Some(limited) = matching
            .iter()
            .find(|p| p.status == ProfileStatus::RateLimited)
        {
            return Ok((*limited).clone());
        }

        Err(anyhow!(
            "All profiles for provider '{}' are disabled",
            provider_id
        ))
    }

    /// Marks `profile_id` as `RateLimited` with an RFC3339 timestamp, persists metadata,
    /// and returns the next `Ready` profile for the same provider if one exists.
    pub fn mark_rate_limited(&mut self, profile_id: &str) -> Result<Option<AccountProfile>> {
        let provider_id = {
            let profile = self
                .profiles
                .iter_mut()
                .find(|p| p.id == profile_id)
                .ok_or_else(|| anyhow!("Profile '{}' not found", profile_id))?;

            profile.status = ProfileStatus::RateLimited;
            profile.last_limited_at = Some(Utc::now().to_rfc3339());
            profile.provider_id.clone()
        };

        self.save()?;
        Ok(self.next_available_for_provider(&provider_id, Some(profile_id)))
    }

    /// Marks `profile_id` as `Ready` and persists metadata.
    pub fn mark_ready(&mut self, profile_id: &str) -> Result<AccountProfile> {
        let updated = {
            let profile = self
                .profiles
                .iter_mut()
                .find(|p| p.id == profile_id)
                .ok_or_else(|| anyhow!("Profile '{}' not found", profile_id))?;

            profile.status = ProfileStatus::Ready;
            profile.clone()
        };

        self.save()?;
        Ok(updated)
    }

    /// Increments `requests_count` for `profile_id` and persists metadata.
    pub fn increment_usage(&mut self, profile_id: &str) -> Result<()> {
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| anyhow!("Profile '{}' not found", profile_id))?;

        profile.requests_count = profile.requests_count.saturating_add(1);
        self.save()
    }

    /// Returns the next `Ready` profile for `provider_id`, optionally excluding `exclude_profile_id`.
    pub fn next_available_for_provider(
        &self,
        provider_id: &str,
        exclude_profile_id: Option<&str>,
    ) -> Option<AccountProfile> {
        self.profiles
            .iter()
            .find(|p| {
                p.provider_id == provider_id
                    && p.status == ProfileStatus::Ready
                    && exclude_profile_id.map_or(true, |ex| p.id != ex)
            })
            .cloned()
    }

    fn metadata_path(root_dir: &Path) -> PathBuf {
        root_dir.join("profiles.json")
    }

    fn save(&self) -> Result<()> {
        let path = Self::metadata_path(&self.root_dir);
        let serialized = serde_json::to_string_pretty(&self.profiles)
            .context("Failed to serialize account profiles")?;
        fs::write(&path, serialized).with_context(|| {
            format!("Failed to write profiles metadata '{}'", path.display())
        })
    }
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;

    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rate_limit_detector_matches_plain_and_ansi_colored_pty_output() {
        let detector = RateLimitDetector::new();

        let ansi_429 = b"\x1b[31mError 429: Too Many Requests\x1b[0m\r\n";
        assert_eq!(
            detector.scan_chunk(ansi_429),
            Some("Error 429: Too Many Requests".to_string())
        );

        let usage_limit = b"\x1b[33mYou have reached your usage limit\x1b[0m\n";
        assert_eq!(
            detector.scan_chunk(usage_limit),
            Some("You have reached your usage limit".to_string())
        );

        let quota_exceeded = b"API response: Quota exceeded for model claude-sonnet";
        assert_eq!(
            detector.scan_chunk(quota_exceeded),
            Some("API response: Quota exceeded for model claude-sonnet".to_string())
        );

        let overloaded = br#"{"type":"error","error":{"type":"overloaded_error"}}"#;
        assert_eq!(
            detector.scan_chunk(overloaded),
            Some(r#"{"type":"error","error":{"type":"overloaded_error"}}"#.to_string())
        );

        let normal_code = b"fn foo() { let x = 4290; }\nprintln!(\"ok\");\n";
        assert_eq!(detector.scan_chunk(normal_code), None);
    }

    #[test]
    fn profile_manager_creates_isolated_dirs_and_persists() {
        let temp_dir = TempDir::new().expect("create temp dir");
        let root = temp_dir.path().to_path_buf();

        let mut manager = ProfileManager::new(root.clone()).expect("init profile manager");
        let claude_work = manager
            .create_profile("claude", "work", "CLAUDE_CONFIG_DIR")
            .expect("create claude-work");
        let gemini_personal = manager
            .create_profile("browser:gemini", "personal", "XDG_CONFIG_HOME")
            .expect("create browser-gemini-personal");

        assert_eq!(claude_work.id, "claude-work");
        assert_eq!(claude_work.label, "work");
        assert_eq!(claude_work.status, ProfileStatus::Ready);
        assert!(claude_work.config_dir.exists());
        assert_eq!(claude_work.config_dir, root.join("claude-work"));

        assert_eq!(gemini_personal.id, "browser-gemini-personal");
        assert!(gemini_personal.config_dir.exists());
        assert_eq!(
            gemini_personal.config_dir,
            root.join("browser-gemini-personal")
        );

        // Duplicate profile ID must be rejected.
        assert!(manager
            .create_profile("claude", "work", "CLAUDE_CONFIG_DIR")
            .is_err());

        // Reload from disk and verify persistence.
        let reloaded = ProfileManager::new(root.clone()).expect("reload profile manager");
        assert_eq!(reloaded.list_all().len(), 2);
        assert_eq!(reloaded.get("claude-work"), Some(claude_work));
        assert_eq!(
            reloaded.list_for_provider("browser:gemini"),
            vec![gemini_personal]
        );
        assert!(root.join("profiles.json").exists());
    }

    #[test]
    fn profile_manager_hotswap_selects_next_ready_account() {
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut manager =
            ProfileManager::new(temp_dir.path().to_path_buf()).expect("init profile manager");

        let work = manager
            .create_profile("claude", "work", "CLAUDE_CONFIG_DIR")
            .expect("create work");
        let personal = manager
            .create_profile("claude", "personal", "CLAUDE_CONFIG_DIR")
            .expect("create personal");

        let next = manager
            .mark_rate_limited(&work.id)
            .expect("mark work rate limited");
        assert_eq!(next.as_ref().map(|p| p.id.as_str()), Some("claude-personal"));

        let updated_work = manager.get(&work.id).expect("get work");
        assert_eq!(updated_work.status, ProfileStatus::RateLimited);
        assert!(updated_work.last_limited_at.is_some());

        let after_second_limit = manager
            .mark_rate_limited(&personal.id)
            .expect("mark personal rate limited");
        assert_eq!(after_second_limit, None);

        // ensure_default_profile returns the first RateLimited profile when none are Ready.
        let fallback = manager
            .ensure_default_profile("claude", "CLAUDE_CONFIG_DIR")
            .expect("fallback to first rate-limited profile");
        assert_eq!(fallback.id, "claude-work");

        // Mark work ready again and verify usage increment.
        let recovered = manager.mark_ready(&work.id).expect("mark work ready");
        assert_eq!(recovered.status, ProfileStatus::Ready);

        manager
            .increment_usage(&work.id)
            .expect("increment usage");
        assert_eq!(manager.get(&work.id).unwrap().requests_count, 1);

        // New provider with no profiles auto-creates `<provider>-default`.
        let default_codex = manager
            .ensure_default_profile("codex", "CODEX_HOME")
            .expect("create default codex profile");
        assert_eq!(default_codex.id, "codex-default");
        assert_eq!(default_codex.label, "default");
    }
}
