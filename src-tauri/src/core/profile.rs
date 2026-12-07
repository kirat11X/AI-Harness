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

/// Non-sensitive browser account metadata discovered from installed browsers'
/// local profile catalogs (`Local State` / `profiles.ini` / `signedInUser.json`).
/// Never reads passwords, decrypts cookies, or accesses OS keyrings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredBrowserAccount {
    pub browser: String,
    pub profile_name: String,
    pub email: Option<String>,
    pub display_label: String,
    #[serde(default)]
    pub is_default_browser: bool,
}

fn detect_default_browser_name() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("xdg-settings")
            .args(["get", "default-web-browser"])
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                if raw.contains("firefox") {
                    return Some("Firefox");
                }
                if raw.contains("brave") {
                    return Some("Brave");
                }
                if raw.contains("google-chrome") || raw.contains("chrome") {
                    return Some("Google Chrome");
                }
                if raw.contains("chromium") {
                    return Some("Chromium");
                }
                if raw.contains("edge") {
                    return Some("Microsoft Edge");
                }
                if raw.contains("vivaldi") {
                    return Some("Vivaldi");
                }
                if raw.contains("zen") {
                    return Some("Zen Browser");
                }
                if raw.contains("librewolf") {
                    return Some("LibreWolf");
                }
            }
        }
    }
    None
}

fn browser_matches_default(browser: &str, default_name: Option<&str>) -> bool {
    let Some(def) = default_name else {
        return false;
    };
    browser.eq_ignore_ascii_case(def)
        || browser
            .to_ascii_lowercase()
            .starts_with(&def.to_ascii_lowercase())
}

/// Scans standard browser profile catalog files (`Local State` for Chromium-based browsers,
/// `profiles.ini` + `signedInUser.json` for Firefox/Gecko browsers) for profile names and account emails.
/// Does NOT decrypt cookies, read passwords, or access OS keyrings.
pub fn discover_system_browser_accounts() -> Vec<DiscoveredBrowserAccount> {
    let default_browser = detect_default_browser_name();
    let mut found = Vec::new();
    let mut seen_keys = std::collections::HashSet::<String>::new();

    for (browser_name, local_state_path) in candidate_chromium_local_state_paths() {
        if !local_state_path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&local_state_path) else {
            continue;
        };
        let is_default = browser_matches_default(&browser_name, default_browser);
        for mut item in parse_chromium_local_state(&browser_name, &raw) {
            item.is_default_browser = is_default;
            let dedup_key = item
                .email
                .as_deref()
                .map(|e| format!("email:{}:{}", item.browser.to_ascii_lowercase(), e.to_ascii_lowercase()))
                .unwrap_or_else(|| {
                    format!(
                        "prof:{}:{}",
                        item.browser.to_ascii_lowercase(),
                        item.profile_name.to_ascii_lowercase()
                    )
                });
            if seen_keys.insert(dedup_key) {
                found.push(item);
            }
        }
    }

    for (browser_name, firefox_ini) in candidate_firefox_profiles_ini_paths() {
        if !firefox_ini.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&firefox_ini) else {
            continue;
        };
        let base_dir = firefox_ini.parent();
        let is_default = browser_matches_default(&browser_name, default_browser);
        for mut item in parse_firefox_profiles_ini_with_dir(&browser_name, &raw, base_dir) {
            item.is_default_browser = is_default;
            let dedup_key = item
                .email
                .as_deref()
                .map(|e| format!("ffemail:{}:{}", browser_name.to_ascii_lowercase(), e.to_ascii_lowercase()))
                .unwrap_or_else(|| {
                    format!(
                        "ff:{}:{}",
                        browser_name.to_ascii_lowercase(),
                        item.profile_name.to_ascii_lowercase()
                    )
                });
            if seen_keys.insert(dedup_key) {
                found.push(item);
            }
        }
    }

    // Prioritize the user's default browser first, then accounts with detected emails.
    found.sort_by(|a, b| {
        b.is_default_browser
            .cmp(&a.is_default_browser)
            .then_with(|| b.email.is_some().cmp(&a.email.is_some()))
            .then_with(|| a.browser.to_lowercase().cmp(&b.browser.to_lowercase()))
            .then_with(|| {
                a.display_label
                    .to_lowercase()
                    .cmp(&b.display_label.to_lowercase())
            })
    });

    found
}

fn candidate_chromium_local_state_paths() -> Vec<(String, PathBuf)> {
    let mut paths = Vec::new();

    #[cfg(target_os = "linux")]
    if let Some(home) = dirs::home_dir() {
        let cfg = home.join(".config");
        let flatpak = home.join(".var/app");
        let entries = [
            ("Google Chrome", cfg.join("google-chrome/Local State")),
            ("Chromium", cfg.join("chromium/Local State")),
            ("Brave", cfg.join("BraveSoftware/Brave-Browser/Local State")),
            ("Microsoft Edge", cfg.join("microsoft-edge/Local State")),
            ("Vivaldi", cfg.join("vivaldi/Local State")),
            (
                "Google Chrome (Flatpak)",
                flatpak.join("com.google.Chrome/config/google-chrome/Local State"),
            ),
            (
                "Brave (Flatpak)",
                flatpak.join("com.brave.Browser/config/BraveSoftware/Brave-Browser/Local State"),
            ),
            (
                "Chromium (Flatpak)",
                flatpak.join("org.chromium.Chromium/config/chromium/Local State"),
            ),
        ];
        for (name, path) in entries {
            paths.push((name.to_string(), path));
        }
    }

    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = dirs::data_local_dir() {
        let entries = [
            ("Google Chrome", local_app_data.join("Google/Chrome/User Data/Local State")),
            ("Microsoft Edge", local_app_data.join("Microsoft/Edge/User Data/Local State")),
            ("Brave", local_app_data.join("BraveSoftware/Brave-Browser/User Data/Local State")),
            ("Chromium", local_app_data.join("Chromium/User Data/Local State")),
        ];
        for (name, path) in entries {
            paths.push((name.to_string(), path));
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(app_support) = dirs::data_dir() {
        let entries = [
            ("Google Chrome", app_support.join("Google/Chrome/Local State")),
            ("Brave", app_support.join("BraveSoftware/Brave-Browser/Local State")),
            ("Microsoft Edge", app_support.join("Microsoft Edge/Local State")),
            ("Chromium", app_support.join("Chromium/Local State")),
        ];
        for (name, path) in entries {
            paths.push((name.to_string(), path));
        }
    }

    paths
}

fn candidate_firefox_profiles_ini_paths() -> Vec<(String, PathBuf)> {
    let mut paths = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(home) = dirs::home_dir() {
        paths.push(("Firefox".to_string(), home.join(".mozilla/firefox/profiles.ini")));
        paths.push((
            "Firefox (Flatpak)".to_string(),
            home.join(".var/app/org.mozilla.firefox/.mozilla/firefox/profiles.ini"),
        ));
        paths.push(("Zen Browser".to_string(), home.join(".zen/profiles.ini")));
        paths.push(("LibreWolf".to_string(), home.join(".librewolf/profiles.ini")));
    }
    #[cfg(target_os = "windows")]
    if let Some(roaming) = dirs::data_dir() {
        paths.push(("Firefox".to_string(), roaming.join("Mozilla/Firefox/profiles.ini")));
    }
    #[cfg(target_os = "macos")]
    if let Some(app_support) = dirs::data_dir() {
        paths.push(("Firefox".to_string(), app_support.join("Firefox/profiles.ini")));
    }
    paths
}

pub(crate) fn parse_chromium_local_state(
    browser: &str,
    raw_json: &str,
) -> Vec<DiscoveredBrowserAccount> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return Vec::new();
    };
    let Some(cache) = val
        .get("profile")
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (dir_key, entry) in cache {
        let email = entry
            .get("user_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.contains('@'))
            .map(ToString::to_string);
        let gaia_name = entry
            .get("gaia_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(dir_key.as_str());

        let display_label = if let Some(ref em) = email {
            em.clone()
        } else if let Some(gn) = gaia_name {
            gn.to_string()
        } else {
            format!("{browser} ({name})")
        };

        out.push(DiscoveredBrowserAccount {
            browser: browser.to_string(),
            profile_name: name.to_string(),
            email,
            display_label,
            is_default_browser: false,
        });
    }
    out
}

fn read_firefox_signed_in_email(profile_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(profile_dir.join("signedInUser.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("accountData")
        .and_then(|a| a.get("email"))
        .and_then(|e| e.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('@'))
        .map(ToString::to_string)
}

#[cfg(test)]
pub(crate) fn parse_firefox_profiles_ini(raw_ini: &str) -> Vec<DiscoveredBrowserAccount> {
    parse_firefox_profiles_ini_with_dir("Firefox", raw_ini, None)
}

pub(crate) fn parse_firefox_profiles_ini_with_dir(
    browser: &str,
    raw_ini: &str,
    base_dir: Option<&Path>,
) -> Vec<DiscoveredBrowserAccount> {
    let mut out = Vec::new();
    let mut in_profile_section = false;
    let mut current_name: Option<String> = None;
    let mut current_path: Option<String> = None;
    let mut is_relative = true;

    let flush = |name: &mut Option<String>,
                 path_val: &mut Option<String>,
                 rel: &mut bool,
                 out: &mut Vec<DiscoveredBrowserAccount>| {
        let Some(n) = name.take() else {
            *path_val = None;
            *rel = true;
            return;
        };
        let p = path_val.take();
        let was_rel = *rel;
        *rel = true;

        let trimmed = n.trim();
        if trimmed.is_empty() {
            return;
        }

        let email = p.and_then(|rel_or_abs| {
            let resolved = if was_rel {
                base_dir?.join(rel_or_abs.trim())
            } else {
                PathBuf::from(rel_or_abs.trim())
            };
            read_firefox_signed_in_email(&resolved)
        });

        let display_label = email
            .clone()
            .unwrap_or_else(|| format!("{browser} ({trimmed})"));

        out.push(DiscoveredBrowserAccount {
            browser: browser.to_string(),
            profile_name: trimmed.to_string(),
            email,
            display_label,
            is_default_browser: false,
        });
    };

    for line in raw_ini.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            flush(
                &mut current_name,
                &mut current_path,
                &mut is_relative,
                &mut out,
            );
            in_profile_section = trimmed.starts_with("[Profile");
            continue;
        }
        if in_profile_section {
            if let Some(rest) = trimmed.strip_prefix("Name=") {
                current_name = Some(rest.to_string());
            } else if let Some(rest) = trimmed.strip_prefix("Path=") {
                current_path = Some(rest.to_string());
            } else if let Some(rest) = trimmed.strip_prefix("IsRelative=") {
                is_relative = rest.trim() != "0";
            }
        }
    }
    flush(
        &mut current_name,
        &mut current_path,
        &mut is_relative,
        &mut out,
    );
    out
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
                    && exclude_profile_id.is_none_or(|ex| p.id != ex)
            })
            .cloned()
    }

    /// Computes and ensures the shared WebKit/WebView session directory for a named
    /// Google/SSO account (e.g. `personal@gmail.com`) so all web providers reuse one login.
    pub fn shared_browser_dir(&self, account_label: &str) -> Result<PathBuf> {
        let sanitized = sanitize_segment(account_label);
        if sanitized.is_empty() {
            return Err(anyhow!(
                "Shared browser account label '{}' yields an empty identifier",
                account_label
            ));
        }
        let dir = self.root_dir.join(format!("shared-browser-{sanitized}"));
        fs::create_dir_all(&dir).with_context(|| {
            format!(
                "Failed to create shared browser session directory '{}'",
                dir.display()
            )
        })?;
        Ok(dir)
    }

    /// Creates or updates a provider profile backed by `shared_dir` so multiple web research
    /// providers share one persistent Google/SSO login session.
    pub fn upsert_shared_profile(
        &mut self,
        provider_id: &str,
        account_label: &str,
        env_var_name: &str,
        shared_dir: &Path,
    ) -> Result<AccountProfile> {
        let provider_sanitized = sanitize_segment(provider_id);
        let account_sanitized = sanitize_segment(account_label);
        if provider_sanitized.is_empty() || account_sanitized.is_empty() {
            return Err(anyhow!(
                "Invalid provider ('{provider_id}') or account label ('{account_label}')"
            ));
        }
        fs::create_dir_all(shared_dir).with_context(|| {
            format!(
                "Failed to create shared profile directory '{}'",
                shared_dir.display()
            )
        })?;

        let id = format!("{provider_sanitized}-{account_sanitized}");
        let label = account_label.trim().to_string();

        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            existing.label = label;
            existing.config_dir = shared_dir.to_path_buf();
            existing.status = ProfileStatus::Ready;
            let cloned = existing.clone();
            self.save()?;
            return Ok(cloned);
        }

        let profile = AccountProfile {
            id,
            provider_id: provider_id.to_string(),
            label,
            config_dir: shared_dir.to_path_buf(),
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

    #[test]
    fn browser_account_discovery_and_shared_profiles_work() {
        let chrome_local_state = r#"{
            "profile": {
                "info_cache": {
                    "Default": {
                        "name": "Personal",
                        "gaia_name": "Alex",
                        "user_name": "alex@gmail.com"
                    },
                    "Profile 1": {
                        "name": "Work",
                        "user_name": "alex@company.com"
                    }
                }
            }
        }"#;
        let discovered = parse_chromium_local_state("Google Chrome", chrome_local_state);
        assert_eq!(discovered.len(), 2);
        assert!(discovered
            .iter()
            .any(|a| a.email.as_deref() == Some("alex@gmail.com")));

        let firefox_ini = "[Profile0]\nName=default-release\nIsRelative=1\n";
        let ff = parse_firefox_profiles_ini(firefox_ini);
        assert_eq!(ff.len(), 1);
        assert_eq!(ff[0].profile_name, "default-release");

        let temp_dir = TempDir::new().expect("create temp dir");
        let mut manager =
            ProfileManager::new(temp_dir.path().to_path_buf()).expect("init profile manager");
        let shared_dir = manager
            .shared_browser_dir("alex@gmail.com")
            .expect("create shared dir");
        let p1 = manager
            .upsert_shared_profile("browser:chatgpt", "alex@gmail.com", "XDG", &shared_dir)
            .expect("upsert chatgpt");
        let p2 = manager
            .upsert_shared_profile("browser:gemini", "alex@gmail.com", "XDG", &shared_dir)
            .expect("upsert gemini");
        assert_eq!(p1.config_dir, shared_dir);
        assert_eq!(p2.config_dir, shared_dir);
    }
}
