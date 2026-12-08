use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use flate2::read::GzDecoder;
use regex::Regex;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, IF_MODIFIED_SINCE, IF_NONE_MATCH, USER_AGENT,
};
use reqwest::StatusCode;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;
use url::{Host, Url};
use uuid::Uuid;
use zip::ZipArchive;

use crate::core::build_http_client;
use crate::core::secrets::SecretStore;
use crate::core::vault::{write_atomic, SkillVault, VaultItemMeta, VaultKind, VaultStore};

pub const MAX_COMPRESSED_DOWNLOAD_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_WEB_MARKDOWN_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_ARCHIVE_FILES: usize = 2_500;
pub const MAX_ARCHIVE_FILE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 150 * 1024 * 1024;

const INGEST_CACHE_FILE: &str = "ingest_cache.json";
const INGEST_SNAPSHOTS_DIR: &str = "ingest_cache_snapshots";

/// Configuration for URL validation, test loopback overrides, and GitHub Enterprise hosts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestConfig {
    pub allow_loopback_for_tests: bool,
    pub api_base_url: String,
    pub raw_base_url: String,
    pub github_web_base_url: String,
    pub enterprise_hosts: Vec<String>,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            allow_loopback_for_tests: false,
            api_base_url: "https://api.github.com".to_string(),
            raw_base_url: "https://raw.githubusercontent.com".to_string(),
            github_web_base_url: "https://github.com".to_string(),
            enterprise_hosts: Vec::new(),
        }
    }
}

/// Supported universal URL forms for skill, design, plugin, and repository ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IngestTarget {
    GitHubRepo {
        owner: String,
        repo: String,
    },
    GitHubTreeSubpath {
        owner: String,
        repo: String,
        git_ref: String,
        subpath: String,
    },
    GitHubBlobFile {
        owner: String,
        repo: String,
        git_ref: String,
        path: String,
    },
    GitHubReleaseArchive {
        owner: String,
        repo: String,
        tag: String,
        asset: String,
    },
    GitHubGist {
        user: Option<String>,
        gist_id: String,
    },
    GitHubRawFile {
        owner: String,
        repo: String,
        git_ref: String,
        path: String,
    },
    WebMarkdownDoc {
        url: String,
        host: String,
        slug: String,
    },
}

impl IngestTarget {
    /// Parses and security-validates any of the 7 supported URL forms.
    pub fn parse(raw_url: &str, cfg: &IngestConfig) -> Result<Self> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            bail!("URL cannot be empty");
        }
        if trimmed.chars().any(char::is_control) {
            bail!("URL contains forbidden control characters");
        }

        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("file://")
            || lower.starts_with("file:")
            || lower.starts_with("ext::")
            || lower.starts_with("javascript:")
            || lower.starts_with("data:")
            || lower.contains("ext::")
        {
            bail!("Rejected unsafe URL scheme in '{trimmed}'");
        }

        // Check `owner/repo` shorthand before URL parsing.
        if !trimmed.contains("://")
            && !trimmed.contains(':')
            && !trimmed.contains('\\')
            && !trimmed.starts_with('/')
            && !trimmed.starts_with('.')
        {
            let parts: Vec<&str> = trimmed.split('/').collect();
            if parts.len() == 2 {
                let owner = parts[0];
                let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
                if is_valid_github_segment(owner) && is_valid_github_segment(repo) {
                    return Ok(Self::GitHubRepo {
                        owner: owner.to_string(),
                        repo: repo.to_string(),
                    });
                }
            }
        }

        let parsed = Url::parse(trimmed)
            .with_context(|| format!("Invalid URL '{trimmed}'"))?;

        validate_url_scheme_and_host(&parsed, cfg)?;

        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow!("URL '{trimmed}' is missing a host"))?
            .to_ascii_lowercase();

        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|iter| iter.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();

        if is_gist_host(&host) {
            return parse_gist_segments(&segments);
        }

        if is_raw_host(&parsed, &host, cfg) {
            return parse_raw_segments(&segments);
        }

        if is_github_web_host(&parsed, &host, cfg) {
            return parse_github_web_segments(&segments);
        }

        let path_lower = parsed.path().to_ascii_lowercase();
        let is_getdesign = host == "getdesign.md" || host == "www.getdesign.md";
        if path_lower.ends_with(".md") || is_getdesign {
            let slug = derive_web_doc_slug(&segments, &host);
            return Ok(Self::WebMarkdownDoc {
                url: parsed.to_string(),
                host,
                slug,
            });
        }

        bail!(
            "Unsupported or non-allowlisted host '{host}' in URL '{trimmed}'. \
             Expected GitHub, Gist, raw.githubusercontent.com, getdesign.md, or a direct .md URL."
        )
    }

    pub fn source_id(&self) -> String {
        match self {
            Self::GitHubRepo { owner, repo } => SkillVault::sanitize_slug(&format!("{owner}-{repo}")),
            Self::GitHubTreeSubpath {
                owner,
                repo,
                subpath,
                ..
            } => {
                if subpath.is_empty() {
                    SkillVault::sanitize_slug(&format!("{owner}-{repo}"))
                } else {
                    SkillVault::sanitize_slug(&format!("{owner}-{repo}-{subpath}"))
                }
            }
            Self::GitHubBlobFile {
                owner, repo, path, ..
            }
            | Self::GitHubRawFile {
                owner, repo, path, ..
            } => SkillVault::sanitize_slug(&format!("{owner}-{repo}-{path}")),
            Self::GitHubReleaseArchive {
                owner, repo, asset, ..
            } => SkillVault::sanitize_slug(&format!("{owner}-{repo}-{asset}")),
            Self::GitHubGist { gist_id, .. } => SkillVault::sanitize_slug(&format!("gist-{gist_id}")),
            Self::WebMarkdownDoc { slug, .. } => SkillVault::sanitize_slug(slug),
        }
    }

    pub fn canonical_cache_url(&self, cfg: &IngestConfig) -> String {
        match self {
            Self::GitHubRepo { owner, repo } => format!(
                "{}/{owner}/{repo}",
                cfg.github_web_base_url.trim_end_matches('/')
            ),
            Self::GitHubTreeSubpath {
                owner,
                repo,
                git_ref,
                subpath,
            } => format!(
                "{}/{owner}/{repo}/tree/{git_ref}/{subpath}",
                cfg.github_web_base_url.trim_end_matches('/')
            ),
            Self::GitHubBlobFile {
                owner,
                repo,
                git_ref,
                path,
            } => format!(
                "{}/{owner}/{repo}/{git_ref}/{path}",
                cfg.raw_base_url.trim_end_matches('/')
            ),
            Self::GitHubReleaseArchive {
                owner,
                repo,
                tag,
                asset,
            } => format!(
                "{}/{owner}/{repo}/releases/download/{tag}/{asset}",
                cfg.github_web_base_url.trim_end_matches('/')
            ),
            Self::GitHubGist { gist_id, .. } => {
                format!("{}/gists/{gist_id}", cfg.api_base_url.trim_end_matches('/'))
            }
            Self::GitHubRawFile {
                owner,
                repo,
                git_ref,
                path,
            } => format!(
                "{}/{owner}/{repo}/{git_ref}/{path}",
                cfg.raw_base_url.trim_end_matches('/')
            ),
            Self::WebMarkdownDoc { url, .. } => url.clone(),
        }
    }
}

fn validate_url_scheme_and_host(parsed: &Url, cfg: &IngestConfig) -> Result<()> {
    let scheme = parsed.scheme();
    let host = parsed
        .host()
        .ok_or_else(|| anyhow!("URL '{}' is missing a host", parsed))?;

    let is_loopback = is_loopback_host(&host);
    if is_private_or_disallowed_host(&host, cfg.allow_loopback_for_tests) {
        bail!("Rejected private or loopback host '{}'", host);
    }

    match scheme {
        "https" => Ok(()),
        "http" if cfg.allow_loopback_for_tests && is_loopback => Ok(()),
        "http" => bail!("Insecure http:// URLs are rejected; use https://"),
        other => bail!("Unsupported URL scheme '{other}'"),
    }
}

fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
        Host::Domain(d) => {
            let lower = d.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
    }
}

fn is_private_or_disallowed_host(host: &Host<&str>, allow_loopback: bool) -> bool {
    match host {
        Host::Ipv4(ip) => is_disallowed_ipv4(*ip, allow_loopback),
        Host::Ipv6(ip) => is_disallowed_ipv6(*ip, allow_loopback),
        Host::Domain(d) => {
            let lower = d.to_ascii_lowercase();
            if lower == "localhost" || lower.ends_with(".localhost") {
                return !allow_loopback;
            }
            lower.ends_with(".local") || lower.ends_with(".internal")
        }
    }
}

fn is_disallowed_ipv4(ip: Ipv4Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return !allow_loopback;
    }
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || is_cgnat
}

fn is_disallowed_ipv6(ip: Ipv6Addr, allow_loopback: bool) -> bool {
    if ip.is_loopback() {
        return !allow_loopback;
    }
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped, allow_loopback);
    }
    let segs = ip.segments();
    let is_unique_local = (segs[0] & 0xfe00) == 0xfc00;
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    ip.is_unspecified() || ip.is_multicast() || is_unique_local || is_link_local
}

fn extract_host_lower(url_str: &str) -> Option<String> {
    Url::parse(url_str)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

fn extract_host_and_port(url_str: &str) -> Option<(String, Option<u16>)> {
    Url::parse(url_str).ok().and_then(|u| {
        u.host_str()
            .map(|h| (h.to_ascii_lowercase(), u.port_or_known_default()))
    })
}

fn is_gist_host(host: &str) -> bool {
    matches!(host, "gist.github.com" | "gist.githubusercontent.com")
}

fn is_raw_host(parsed: &Url, host: &str, cfg: &IngestConfig) -> bool {
    if host == "raw.githubusercontent.com" {
        return true;
    }
    if cfg.allow_loopback_for_tests {
        if let Some((raw_host, raw_port)) = extract_host_and_port(&cfg.raw_base_url) {
            if host == raw_host
                && parsed.port_or_known_default() == raw_port
                && extract_host_and_port(&cfg.github_web_base_url)
                    != Some((raw_host, raw_port))
            {
                return true;
            }
        }
    }
    false
}

fn is_github_web_host(parsed: &Url, host: &str, cfg: &IngestConfig) -> bool {
    if matches!(host, "github.com" | "www.github.com") {
        return true;
    }
    if cfg
        .enterprise_hosts
        .iter()
        .any(|eh| eh.trim().eq_ignore_ascii_case(host))
    {
        return true;
    }
    if cfg.allow_loopback_for_tests {
        if let Some((web_host, web_port)) = extract_host_and_port(&cfg.github_web_base_url) {
            if host == web_host && parsed.port_or_known_default() == web_port {
                return true;
            }
        }
    }
    false
}

fn parse_gist_segments(segments: &[&str]) -> Result<IngestTarget> {
    match segments.len() {
        1 => {
            let gist_id = segments[0];
            validate_safe_segment(gist_id, "gist_id")?;
            Ok(IngestTarget::GitHubGist {
                user: None,
                gist_id: gist_id.to_string(),
            })
        }
        2 => {
            let user = segments[0];
            let gist_id = segments[1];
            validate_safe_segment(user, "gist user")?;
            validate_safe_segment(gist_id, "gist_id")?;
            Ok(IngestTarget::GitHubGist {
                user: Some(user.to_string()),
                gist_id: gist_id.to_string(),
            })
        }
        _ => bail!("Invalid GitHub Gist URL path"),
    }
}

fn parse_raw_segments(segments: &[&str]) -> Result<IngestTarget> {
    if segments.len() < 4 {
        bail!("Invalid raw.githubusercontent.com URL; expected /<owner>/<repo>/<ref>/<path>");
    }
    let owner = segments[0];
    let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);
    let git_ref = segments[2];
    validate_safe_segment(owner, "owner")?;
    validate_safe_segment(repo, "repo")?;
    validate_safe_segment(git_ref, "git_ref")?;
    let rel = validate_relative_path_segments(&segments[3..])?;
    Ok(IngestTarget::GitHubRawFile {
        owner: owner.to_string(),
        repo: repo.to_string(),
        git_ref: git_ref.to_string(),
        path: rel,
    })
}

fn parse_github_web_segments(segments: &[&str]) -> Result<IngestTarget> {
    if segments.len() < 2 {
        bail!("GitHub URL must include /<owner>/<repo>");
    }
    let owner = segments[0];
    let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);
    if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
        bail!("Invalid GitHub owner or repo segment");
    }

    if segments.len() == 2 {
        return Ok(IngestTarget::GitHubRepo {
            owner: owner.to_string(),
            repo: repo.to_string(),
        });
    }

    let action = segments[2];
    if action.eq_ignore_ascii_case("tree") {
        if segments.len() < 4 {
            bail!("GitHub /tree/ URL must include a branch or ref");
        }
        let git_ref = segments[3];
        validate_safe_segment(git_ref, "git_ref")?;
        let subpath = if segments.len() > 4 {
            validate_relative_path_segments(&segments[4..])?
        } else {
            String::new()
        };
        return Ok(IngestTarget::GitHubTreeSubpath {
            owner: owner.to_string(),
            repo: repo.to_string(),
            git_ref: git_ref.to_string(),
            subpath,
        });
    }

    if action.eq_ignore_ascii_case("blob") {
        if segments.len() < 5 {
            bail!("GitHub /blob/ URL must include <ref>/<file_path>");
        }
        let git_ref = segments[3];
        validate_safe_segment(git_ref, "git_ref")?;
        let path = validate_relative_path_segments(&segments[4..])?;
        return Ok(IngestTarget::GitHubBlobFile {
            owner: owner.to_string(),
            repo: repo.to_string(),
            git_ref: git_ref.to_string(),
            path,
        });
    }

    if action.eq_ignore_ascii_case("releases")
        && segments.len() >= 6
        && segments[3].eq_ignore_ascii_case("download")
    {
        let tag = segments[4];
        validate_safe_segment(tag, "release tag")?;
        let asset = validate_relative_path_segments(&segments[5..])?;
        return Ok(IngestTarget::GitHubReleaseArchive {
            owner: owner.to_string(),
            repo: repo.to_string(),
            tag: tag.to_string(),
            asset,
        });
    }

    bail!("Unsupported GitHub URL path structure")
}

fn derive_web_doc_slug(segments: &[&str], host: &str) -> String {
    if let Some(last) = segments.last() {
        let lower = last.to_ascii_lowercase();
        if (lower == "design.md" || lower == "skill.md") && segments.len() >= 2 {
            let parent_slug = SkillVault::sanitize_slug(segments[segments.len() - 2]);
            if !parent_slug.is_empty() {
                return parent_slug;
            }
        }
        let stem = last.strip_suffix(".md").or_else(|| last.strip_suffix(".MD")).unwrap_or(last);
        let slug = SkillVault::sanitize_slug(stem);
        if !slug.is_empty() {
            return slug;
        }
    }
    let host_slug = SkillVault::sanitize_slug(host);
    if host_slug.is_empty() {
        "web-doc".to_string()
    } else {
        host_slug
    }
}

fn is_valid_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn validate_safe_segment(seg: &str, label: &str) -> Result<()> {
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains('\\')
        || seg.contains('/')
        || seg.chars().any(char::is_control)
    {
        bail!("Invalid {label} segment '{seg}'");
    }
    Ok(())
}

fn validate_relative_path_segments(segments: &[&str]) -> Result<String> {
    if segments.is_empty() {
        bail!("Path cannot be empty");
    }
    let mut clean = Vec::with_capacity(segments.len());
    for &seg in segments {
        validate_safe_segment(seg, "path")?;
        if is_windows_reserved_name(seg) {
            bail!("Rejected Windows reserved path component '{seg}'");
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

fn is_windows_reserved_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheStatus {
    Fresh,
    Cached304,
    GitCloned,
}

/// Output metadata of staging a remote URL into an isolated quarantine folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedIngestion {
    pub run_id: String,
    pub raw_url: String,
    pub target: IngestTarget,
    pub staging_dir: PathBuf,
    pub content_root: PathBuf,
    pub content_sha256: String,
    pub cache_status: CacheStatus,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub rate_limit_remaining: Option<u64>,
    pub rate_limit_reset: Option<u64>,
    pub files_staged: usize,
    pub total_bytes: u64,
}

#[async_trait]
pub trait ArtifactIngestor: Send + Sync {
    async fn stage_url(&self, raw_url: &str, run_id: &str) -> Result<StagedIngestion>;
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct IngestCacheFile {
    entries: HashMap<String, IngestCacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IngestCacheEntry {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    content_sha256: String,
    snapshot_dir: PathBuf,
    rate_limit_remaining: Option<u64>,
    rate_limit_reset: Option<u64>,
    cached_at: String,
}

/// Production HTTP + hardened-Git artifact ingestor.
pub struct HttpGitIngestor {
    pub config: IngestConfig,
    pub vault_root: PathBuf,
    pub staging_root: PathBuf,
    client: reqwest::Client,
    secret_store: Option<Arc<dyn SecretStore>>,
    cache_lock: Mutex<()>,
}

use std::sync::Arc;

impl HttpGitIngestor {
    pub fn new(
        config: IngestConfig,
        vault_root: PathBuf,
        secret_store: Option<Arc<dyn SecretStore>>,
    ) -> Self {
        let staging_root = vault_root.join("staging");
        Self {
            config,
            vault_root,
            staging_root,
            client: build_http_client(Duration::from_secs(60)),
            secret_store,
            cache_lock: Mutex::new(()),
        }
    }

    pub fn with_staging_root(mut self, staging_root: PathBuf) -> Self {
        self.staging_root = staging_root;
        self
    }

    fn github_pat(&self) -> Option<String> {
        self.secret_store
            .as_ref()
            .and_then(|s| s.get_secret("github:pat").ok().flatten())
            .map(|sec| sec.expose_secret().trim().to_string())
            .filter(|tok| !tok.is_empty())
    }

    fn is_github_request_url(&self, url: &str) -> bool {
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
            return false;
        };
        if matches!(
            host.as_str(),
            "github.com" | "www.github.com" | "api.github.com" | "raw.githubusercontent.com" | "gist.github.com"
        ) {
            return true;
        }
        if self
            .config
            .enterprise_hosts
            .iter()
            .any(|eh| eh.trim().eq_ignore_ascii_case(&host))
        {
            return true;
        }
        if self.config.allow_loopback_for_tests {
            return extract_host_lower(&self.config.api_base_url).as_deref() == Some(host.as_str())
                || extract_host_lower(&self.config.raw_base_url).as_deref()
                    == Some(host.as_str())
                || extract_host_lower(&self.config.github_web_base_url).as_deref()
                    == Some(host.as_str());
        }
        false
    }

    fn build_headers(&self, url: &str, accept: Option<&str>, cache: Option<&IngestCacheEntry>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("ai-harness/1.0"));
        if let Some(acc) = accept {
            if let Ok(val) = HeaderValue::from_str(acc) {
                headers.insert(ACCEPT, val);
            }
        }
        if self.is_github_request_url(url) {
            if let Some(pat) = self.github_pat() {
                if let Ok(val) = HeaderValue::from_str(&format!("Bearer {pat}")) {
                    headers.insert(AUTHORIZATION, val);
                }
            }
        }
        if let Some(entry) = cache {
            // Prefer If-Modified-Since when Last-Modified exists, and also attach If-None-Match if present.
            if let Some(lm) = entry.last_modified.as_deref() {
                if let Ok(val) = HeaderValue::from_str(lm) {
                    headers.insert(IF_MODIFIED_SINCE, val);
                }
            }
            if let Some(etag) = entry.etag.as_deref() {
                if let Ok(val) = HeaderValue::from_str(etag) {
                    headers.insert(IF_NONE_MATCH, val);
                }
            }
        }
        headers
    }

    fn cache_file_path(&self) -> PathBuf {
        self.vault_root.join(INGEST_CACHE_FILE)
    }

    fn read_cache_entry(&self, cache_key: &str) -> Option<IngestCacheEntry> {
        let _guard = self.cache_lock.lock().ok()?;
        let path = self.cache_file_path();
        if !path.is_file() {
            return None;
        }
        let raw = fs::read_to_string(path).ok()?;
        let parsed: IngestCacheFile = serde_json::from_str(&raw).ok()?;
        parsed
            .entries
            .get(cache_key)
            .filter(|e| e.snapshot_dir.is_dir())
            .cloned()
    }

    #[allow(clippy::too_many_arguments)]
    fn write_cache_and_snapshot(
        &self,
        cache_key: &str,
        source_id: &str,
        repo_url: &str,
        content_root: &Path,
        content_sha256: &str,
        etag: Option<String>,
        last_modified: Option<String>,
        rate_limit_remaining: Option<u64>,
        rate_limit_reset: Option<u64>,
    ) -> Result<()> {
        let key_hash = sha256_hex(cache_key.as_bytes());
        let snapshot_dir = self.vault_root.join(INGEST_SNAPSHOTS_DIR).join(&key_hash);

        {
            let _guard = self
                .cache_lock
                .lock()
                .map_err(|_| anyhow!("ingest cache lock poisoned"))?;
            if snapshot_dir.exists() {
                let _ = fs::remove_dir_all(&snapshot_dir);
            }
            copy_dir_no_symlinks(content_root, &snapshot_dir)?;

            let cache_path = self.cache_file_path();
            let mut cache = if cache_path.is_file() {
                fs::read_to_string(&cache_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<IngestCacheFile>(&s).ok())
                    .unwrap_or_default()
            } else {
                IngestCacheFile::default()
            };

            cache.entries.insert(
                cache_key.to_string(),
                IngestCacheEntry {
                    url: cache_key.to_string(),
                    etag: etag.clone(),
                    last_modified: last_modified.clone(),
                    content_sha256: content_sha256.to_string(),
                    snapshot_dir,
                    rate_limit_remaining,
                    rate_limit_reset,
                    cached_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
                },
            );

            let serialized = serde_json::to_string_pretty(&cache)?;
            write_atomic(&cache_path, serialized.as_bytes())?;
        }

        if let Ok(vault) = SkillVault::new(self.vault_root.clone()) {
            let _ = vault.upsert_github_source_http_meta(
                source_id,
                repo_url,
                etag,
                last_modified,
                rate_limit_remaining,
            );
        }

        Ok(())
    }

    fn update_source_rate_limit_on_304(
        &self,
        source_id: &str,
        repo_url: &str,
        etag: Option<String>,
        last_modified: Option<String>,
        rate_limit_remaining: Option<u64>,
    ) {
        if let Ok(vault) = SkillVault::new(self.vault_root.clone()) {
            let _ = vault.upsert_github_source_http_meta(
                source_id,
                repo_url,
                etag,
                last_modified,
                rate_limit_remaining,
            );
        }
    }

    async fn fetch_conditional_bytes(
        &self,
        url: &str,
        accept: Option<&str>,
        max_bytes: u64,
        cache_entry: Option<&IngestCacheEntry>,
    ) -> Result<ConditionalFetchResponse> {
        let headers = self.build_headers(url, accept, cache_entry);
        let mut resp = self
            .client
            .get(url)
            .headers(headers)
            .send()
            .await
            .with_context(|| format!("HTTP GET failed for '{url}'"))?;

        let status = resp.status();
        let etag = header_str(resp.headers(), "etag");
        let last_modified = header_str(resp.headers(), "last-modified");
        let rate_limit_remaining = header_u64(resp.headers(), "x-ratelimit-remaining");
        let rate_limit_reset = header_u64(resp.headers(), "x-ratelimit-reset");
        let content_type = header_str(resp.headers(), "content-type");

        if status == StatusCode::NOT_MODIFIED {
            return Ok(ConditionalFetchResponse::NotModified {
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            });
        }

        if !status.is_success() {
            let err_body = resp.text().await.unwrap_or_default();
            bail!(
                "HTTP GET '{}' returned {}: {}",
                url,
                status,
                err_body.chars().take(240).collect::<String>()
            );
        }

        if let Some(len) = resp.content_length() {
            if len > max_bytes {
                bail!("Response from '{url}' exceeds maximum allowed size ({len} > {max_bytes} bytes)");
            }
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .with_context(|| format!("Failed reading stream from '{url}'"))?
        {
            if (buf.len() as u64) + (chunk.len() as u64) > max_bytes {
                bail!("Response stream from '{url}' exceeded maximum cap of {max_bytes} bytes");
            }
            buf.extend_from_slice(&chunk);
        }

        Ok(ConditionalFetchResponse::Fresh {
            bytes: buf,
            content_type,
            etag,
            last_modified,
            rate_limit_remaining,
            rate_limit_reset,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_single_file_http(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        fetch_url: &str,
        fallback_url: Option<&str>,
        dir_name: &str,
        file_name: &str,
        accept: Option<&str>,
    ) -> Result<StagedIngestion> {
        let staging_dir = self.staging_root.join(sanitize_run_id(run_id)?);
        let content_root = staging_dir.join(sanitize_dir_leaf(dir_name));
        fs::create_dir_all(&content_root)?;

        let cache_key = target.canonical_cache_url(&self.config);
        let cached = self.read_cache_entry(&cache_key);

        let fetch_res = match self
            .fetch_conditional_bytes(fetch_url, accept, MAX_WEB_MARKDOWN_BYTES, cached.as_ref())
            .await
        {
            Ok(r) => r,
            Err(primary_err) => {
                if let Some(fb) = fallback_url {
                    self.fetch_conditional_bytes(
                        fb,
                        Some("application/vnd.github.raw+json"),
                        MAX_WEB_MARKDOWN_BYTES,
                        cached.as_ref(),
                    )
                    .await
                    .with_context(|| {
                        format!(
                            "Primary fetch failed ({primary_err:#}) and Contents API fallback also failed"
                        )
                    })?
                } else {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(primary_err);
                }
            }
        };

        let source_id = target.source_id();
        match fetch_res {
            ConditionalFetchResponse::NotModified {
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            } => {
                let entry = cached.ok_or_else(|| {
                    anyhow!("Received HTTP 304 Not Modified without local snapshot cache")
                })?;
                if let Err(err) = copy_dir_no_symlinks(&entry.snapshot_dir, &content_root) {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(err);
                }
                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                let final_etag = etag.or(entry.etag);
                let final_lm = last_modified.or(entry.last_modified);
                self.update_source_rate_limit_on_304(
                    &source_id,
                    &cache_key,
                    final_etag.clone(),
                    final_lm.clone(),
                    rate_limit_remaining,
                );
                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Cached304,
                    etag: final_etag,
                    last_modified: final_lm,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
            ConditionalFetchResponse::Fresh {
                bytes,
                content_type,
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            } => {
                let final_bytes = if matches!(target, IngestTarget::WebMarkdownDoc { .. })
                    && is_html_content_type(content_type.as_deref(), &bytes)
                {
                    let html = String::from_utf8_lossy(&bytes);
                    html_to_readable_markdown(&html).into_bytes()
                } else {
                    bytes
                };

                let safe_file = sanitize_single_filename(file_name)?;
                let dest_file = content_root.join(safe_file);
                if let Err(err) = fs::write(&dest_file, &final_bytes) {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(err.into());
                }

                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                self.write_cache_and_snapshot(
                    &cache_key,
                    &source_id,
                    &cache_key,
                    &content_root,
                    &sha,
                    etag.clone(),
                    last_modified.clone(),
                    rate_limit_remaining,
                    rate_limit_reset,
                )?;

                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Fresh,
                    etag,
                    last_modified,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
        }
    }

    async fn stage_gist(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        gist_id: &str,
    ) -> Result<StagedIngestion> {
        let staging_dir = self.staging_root.join(sanitize_run_id(run_id)?);
        let content_root = staging_dir.join(format!("gist-{}", sanitize_dir_leaf(gist_id)));
        fs::create_dir_all(&content_root)?;

        let api_url = format!("{}/gists/{gist_id}", self.config.api_base_url.trim_end_matches('/'));
        let cache_key = target.canonical_cache_url(&self.config);
        let cached = self.read_cache_entry(&cache_key);

        let fetch_res = match self
            .fetch_conditional_bytes(
                &api_url,
                Some("application/vnd.github+json"),
                MAX_WEB_MARKDOWN_BYTES,
                cached.as_ref(),
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
        };

        let source_id = target.source_id();
        match fetch_res {
            ConditionalFetchResponse::NotModified {
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            } => {
                let entry = cached.ok_or_else(|| anyhow!("304 without cached gist snapshot"))?;
                copy_dir_no_symlinks(&entry.snapshot_dir, &content_root)?;
                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                let final_etag = etag.or(entry.etag);
                let final_lm = last_modified.or(entry.last_modified);
                self.update_source_rate_limit_on_304(
                    &source_id,
                    &cache_key,
                    final_etag.clone(),
                    final_lm.clone(),
                    rate_limit_remaining,
                );
                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Cached304,
                    etag: final_etag,
                    last_modified: final_lm,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
            ConditionalFetchResponse::Fresh {
                bytes,
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
                ..
            } => {
                #[derive(Deserialize)]
                struct GistResponse {
                    files: HashMap<String, GistFile>,
                }
                #[derive(Deserialize)]
                struct GistFile {
                    content: Option<String>,
                }

                let parsed: GistResponse = match serde_json::from_slice(&bytes) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = fs::remove_dir_all(&staging_dir);
                        return Err(e).context("Failed to parse GitHub Gist API JSON");
                    }
                };

                if parsed.files.is_empty() {
                    let _ = fs::remove_dir_all(&staging_dir);
                    bail!("GitHub Gist '{gist_id}' contains no files");
                }

                for (name, file) in parsed.files {
                    let safe_rel = match sanitize_archive_rel_path(&name) {
                        Ok(p) => p,
                        Err(err) => {
                            let _ = fs::remove_dir_all(&staging_dir);
                            return Err(err);
                        }
                    };
                    if let Some(content) = file.content {
                        let dst = content_root.join(&safe_rel);
                        if let Some(parent) = dst.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::write(&dst, content.as_bytes())?;
                    }
                }

                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                self.write_cache_and_snapshot(
                    &cache_key,
                    &source_id,
                    &cache_key,
                    &content_root,
                    &sha,
                    etag.clone(),
                    last_modified.clone(),
                    rate_limit_remaining,
                    rate_limit_reset,
                )?;

                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Fresh,
                    etag,
                    last_modified,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_release_archive(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        owner: &str,
        repo: &str,
        tag: &str,
        asset: &str,
    ) -> Result<StagedIngestion> {
        let staging_dir = self.staging_root.join(sanitize_run_id(run_id)?);
        let asset_stem = strip_archive_ext(asset);
        let content_root = staging_dir.join(sanitize_dir_leaf(&asset_stem));
        fs::create_dir_all(&content_root)?;

        let download_url = format!(
            "{}/{owner}/{repo}/releases/download/{tag}/{asset}",
            self.config.github_web_base_url.trim_end_matches('/')
        );
        let cache_key = target.canonical_cache_url(&self.config);
        let cached = self.read_cache_entry(&cache_key);

        let fetch_res = match self
            .fetch_conditional_bytes(
                &download_url,
                Some("application/octet-stream"),
                MAX_COMPRESSED_DOWNLOAD_BYTES,
                cached.as_ref(),
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
        };

        let source_id = target.source_id();
        match fetch_res {
            ConditionalFetchResponse::NotModified {
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            } => {
                let entry = cached.ok_or_else(|| anyhow!("304 without cached archive snapshot"))?;
                copy_dir_no_symlinks(&entry.snapshot_dir, &content_root)?;
                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                let final_etag = etag.or(entry.etag);
                let final_lm = last_modified.or(entry.last_modified);
                self.update_source_rate_limit_on_304(
                    &source_id,
                    &cache_key,
                    final_etag.clone(),
                    final_lm.clone(),
                    rate_limit_remaining,
                );
                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Cached304,
                    etag: final_etag,
                    last_modified: final_lm,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
            ConditionalFetchResponse::Fresh {
                bytes,
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
                ..
            } => {
                let asset_lower = asset.to_ascii_lowercase();
                let extract_res = if asset_lower.ends_with(".zip") {
                    safe_extract_zip(std::io::Cursor::new(bytes), &content_root)
                } else if asset_lower.ends_with(".tar.gz") || asset_lower.ends_with(".tgz") {
                    safe_extract_tar_gz(std::io::Cursor::new(bytes), &content_root)
                } else {
                    Err(anyhow!(
                        "Unsupported release archive format for '{asset}' (expected .zip, .tar.gz, or .tgz)"
                    ))
                };

                if let Err(err) = extract_res {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(err);
                }

                let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
                self.write_cache_and_snapshot(
                    &cache_key,
                    &source_id,
                    &cache_key,
                    &content_root,
                    &sha,
                    etag.clone(),
                    last_modified.clone(),
                    rate_limit_remaining,
                    rate_limit_reset,
                )?;

                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir,
                    content_root,
                    content_sha256: sha,
                    cache_status: CacheStatus::Fresh,
                    etag,
                    last_modified,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
        }
    }

    async fn stage_git_repo(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        owner: &str,
        repo: &str,
    ) -> Result<StagedIngestion> {
        let staging_dir = self.staging_root.join(sanitize_run_id(run_id)?);
        let content_root = staging_dir.join(sanitize_dir_leaf(repo));
        fs::create_dir_all(&content_root)?;

        let clone_url = format!(
            "{}/{owner}/{repo}.git",
            self.config.github_web_base_url.trim_end_matches('/')
        );
        let tmp_clone = staging_dir.join(format!(".tmp-clone-{}", Uuid::new_v4()));
        let clone_res = run_hardened_git(&[
            "clone",
            "--depth",
            "1",
            &clone_url,
            &tmp_clone.to_string_lossy(),
        ]);

        if clone_res.is_ok() {
            let copy_res = copy_dir_no_symlinks_excluding_git(&tmp_clone, &content_root);
            let _ = fs::remove_dir_all(&tmp_clone);
            if let Err(err) = copy_res {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
            let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
            return Ok(StagedIngestion {
                run_id: run_id.to_string(),
                raw_url: raw_url.to_string(),
                target: target.clone(),
                staging_dir,
                content_root,
                content_sha256: sha,
                cache_status: CacheStatus::GitCloned,
                etag: None,
                last_modified: None,
                rate_limit_remaining: None,
                rate_limit_reset: None,
                files_staged,
                total_bytes,
            });
        }

        let _ = fs::remove_dir_all(&tmp_clone);
        let git_err = clone_res.unwrap_err();

        // Fallback to GitHub tarball endpoint when git clone fails.
        let tarball_url = format!(
            "{}/repos/{owner}/{repo}/tarball",
            self.config.api_base_url.trim_end_matches('/')
        );
        let cache_key = target.canonical_cache_url(&self.config);
        let cached = self.read_cache_entry(&cache_key);

        let fetch_res = match self
            .fetch_conditional_bytes(
                &tarball_url,
                Some("application/vnd.github+json"),
                MAX_COMPRESSED_DOWNLOAD_BYTES,
                cached.as_ref(),
            )
            .await
        {
            Ok(r) => r,
            Err(http_err) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(anyhow!(
                    "Git clone failed ({git_err:#}) and tarball fallback failed ({http_err:#})"
                ));
            }
        };

        self.finish_tarball_stage(
            raw_url,
            run_id,
            target,
            &staging_dir,
            &content_root,
            &cache_key,
            cached,
            fetch_res,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_git_tree_subpath(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        owner: &str,
        repo: &str,
        git_ref: &str,
        subpath: &str,
    ) -> Result<StagedIngestion> {
        let staging_dir = self.staging_root.join(sanitize_run_id(run_id)?);
        let leaf = if subpath.is_empty() {
            repo.to_string()
        } else {
            subpath
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(repo)
                .to_string()
        };
        let content_root = staging_dir.join(sanitize_dir_leaf(&leaf));
        fs::create_dir_all(&content_root)?;

        let clone_url = format!(
            "{}/{owner}/{repo}.git",
            self.config.github_web_base_url.trim_end_matches('/')
        );
        let tmp_clone = staging_dir.join(format!(".tmp-sparse-{}", Uuid::new_v4()));
        let tmp_str = tmp_clone.to_string_lossy().into_owned();

        let sparse_ok = (|| -> Result<()> {
            run_hardened_git(&[
                "clone",
                "--filter=blob:none",
                "--no-checkout",
                "--depth",
                "1",
                "--branch",
                git_ref,
                &clone_url,
                &tmp_str,
            ])?;
            if !subpath.is_empty() {
                run_hardened_git(&["-C", &tmp_str, "sparse-checkout", "init", "--cone"])?;
                run_hardened_git(&["-C", &tmp_str, "sparse-checkout", "set", subpath])?;
            }
            run_hardened_git(&["-C", &tmp_str, "checkout"])?;

            let src_dir = if subpath.is_empty() {
                tmp_clone.clone()
            } else {
                tmp_clone.join(subpath)
            };
            if !src_dir.is_dir() {
                bail!("Sparse-checkout subpath '{subpath}' not found in '{owner}/{repo}'");
            }
            copy_dir_no_symlinks_excluding_git(&src_dir, &content_root)?;
            Ok(())
        })();

        let _ = fs::remove_dir_all(&tmp_clone);

        if sparse_ok.is_ok() {
            let (files_staged, total_bytes, sha) = hash_and_count_tree(&staging_dir)?;
            return Ok(StagedIngestion {
                run_id: run_id.to_string(),
                raw_url: raw_url.to_string(),
                target: target.clone(),
                staging_dir,
                content_root,
                content_sha256: sha,
                cache_status: CacheStatus::GitCloned,
                etag: None,
                last_modified: None,
                rate_limit_remaining: None,
                rate_limit_reset: None,
                files_staged,
                total_bytes,
            });
        }

        let sparse_err = sparse_ok.unwrap_err();
        let cache_key = target.canonical_cache_url(&self.config);
        let cached = self.read_cache_entry(&cache_key);

        // Try `(git_ref, subpath)` first, then progressively shift subpath segments into `git_ref`
        // to handle branch names containing slashes (e.g. `feature/sub`).
        let mut candidate_splits: Vec<(String, String)> =
            vec![(git_ref.to_string(), subpath.to_string())];
        if !subpath.is_empty() {
            let mut cur_ref = git_ref.to_string();
            let mut rem = subpath;
            for _ in 0..3 {
                if let Some((head, tail)) = rem.split_once('/') {
                    cur_ref = format!("{cur_ref}/{head}");
                    rem = tail;
                    candidate_splits.push((cur_ref.clone(), rem.to_string()));
                } else {
                    break;
                }
            }
        }

        let mut chosen_fetch: Option<(ConditionalFetchResponse, String)> = None;
        let mut last_http_err: Option<anyhow::Error> = None;
        for (cand_ref, cand_subpath) in candidate_splits {
            let tarball_url = format!(
                "{}/repos/{owner}/{repo}/tarball/{cand_ref}",
                self.config.api_base_url.trim_end_matches('/')
            );
            match self
                .fetch_conditional_bytes(
                    &tarball_url,
                    Some("application/vnd.github+json"),
                    MAX_COMPRESSED_DOWNLOAD_BYTES,
                    cached.as_ref(),
                )
                .await
            {
                Ok(resp) => {
                    chosen_fetch = Some((resp, cand_subpath));
                    break;
                }
                Err(err) => {
                    last_http_err = Some(err);
                }
            }
        }

        let Some((fetch_res, resolved_subpath)) = chosen_fetch else {
            let _ = fs::remove_dir_all(&staging_dir);
            let http_err = last_http_err.unwrap_or_else(|| anyhow!("unknown tarball fetch error"));
            return Err(anyhow!(
                "Git sparse-checkout failed ({sparse_err:#}) and tarball fallback failed ({http_err:#})"
            ));
        };

        let subpath_opt = if resolved_subpath.is_empty() {
            None
        } else {
            Some(resolved_subpath.as_str())
        };
        self.finish_tarball_stage(
            raw_url,
            run_id,
            target,
            &staging_dir,
            &content_root,
            &cache_key,
            cached,
            fetch_res,
            subpath_opt,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_tarball_stage(
        &self,
        raw_url: &str,
        run_id: &str,
        target: &IngestTarget,
        staging_dir: &Path,
        content_root: &Path,
        cache_key: &str,
        cached: Option<IngestCacheEntry>,
        fetch_res: ConditionalFetchResponse,
        subpath_filter: Option<&str>,
    ) -> Result<StagedIngestion> {
        let source_id = target.source_id();
        match fetch_res {
            ConditionalFetchResponse::NotModified {
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
            } => {
                let entry = cached.ok_or_else(|| anyhow!("304 without cached tarball snapshot"))?;
                copy_dir_no_symlinks(&entry.snapshot_dir, content_root)?;
                let (files_staged, total_bytes, sha) = hash_and_count_tree(staging_dir)?;
                let final_etag = etag.or(entry.etag);
                let final_lm = last_modified.or(entry.last_modified);
                self.update_source_rate_limit_on_304(
                    &source_id,
                    cache_key,
                    final_etag.clone(),
                    final_lm.clone(),
                    rate_limit_remaining,
                );
                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir: staging_dir.to_path_buf(),
                    content_root: content_root.to_path_buf(),
                    content_sha256: sha,
                    cache_status: CacheStatus::Cached304,
                    etag: final_etag,
                    last_modified: final_lm,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
            ConditionalFetchResponse::Fresh {
                bytes,
                etag,
                last_modified,
                rate_limit_remaining,
                rate_limit_reset,
                ..
            } => {
                if let Err(err) = safe_extract_github_tarball(
                    std::io::Cursor::new(bytes),
                    content_root,
                    subpath_filter,
                ) {
                    let _ = fs::remove_dir_all(staging_dir);
                    return Err(err);
                }

                let (files_staged, total_bytes, sha) = hash_and_count_tree(staging_dir)?;
                self.write_cache_and_snapshot(
                    cache_key,
                    &source_id,
                    cache_key,
                    content_root,
                    &sha,
                    etag.clone(),
                    last_modified.clone(),
                    rate_limit_remaining,
                    rate_limit_reset,
                )?;

                Ok(StagedIngestion {
                    run_id: run_id.to_string(),
                    raw_url: raw_url.to_string(),
                    target: target.clone(),
                    staging_dir: staging_dir.to_path_buf(),
                    content_root: content_root.to_path_buf(),
                    content_sha256: sha,
                    cache_status: CacheStatus::Fresh,
                    etag,
                    last_modified,
                    rate_limit_remaining,
                    rate_limit_reset,
                    files_staged,
                    total_bytes,
                })
            }
        }
    }
}

#[async_trait]
impl ArtifactIngestor for HttpGitIngestor {
    async fn stage_url(&self, raw_url: &str, run_id: &str) -> Result<StagedIngestion> {
        let target = IngestTarget::parse(raw_url, &self.config)?;
        match &target {
            IngestTarget::GitHubRepo { owner, repo } => {
                self.stage_git_repo(raw_url, run_id, &target, owner, repo)
                    .await
            }
            IngestTarget::GitHubTreeSubpath {
                owner,
                repo,
                git_ref,
                subpath,
            } => {
                self.stage_git_tree_subpath(
                    raw_url, run_id, &target, owner, repo, git_ref, subpath,
                )
                .await
            }
            IngestTarget::GitHubBlobFile {
                owner,
                repo,
                git_ref,
                path,
            } => {
                let raw_fetch = format!(
                    "{}/{owner}/{repo}/{git_ref}/{path}",
                    self.config.raw_base_url.trim_end_matches('/')
                );
                let api_fallback = format!(
                    "{}/repos/{owner}/{repo}/contents/{path}?ref={git_ref}",
                    self.config.api_base_url.trim_end_matches('/')
                );
                let (dir_name, file_name) = derive_file_parent_and_name(path, repo);
                self.stage_single_file_http(
                    raw_url,
                    run_id,
                    &target,
                    &raw_fetch,
                    Some(&api_fallback),
                    &dir_name,
                    &file_name,
                    None,
                )
                .await
            }
            IngestTarget::GitHubRawFile {
                owner,
                repo,
                git_ref,
                path,
            } => {
                let raw_fetch = format!(
                    "{}/{owner}/{repo}/{git_ref}/{path}",
                    self.config.raw_base_url.trim_end_matches('/')
                );
                let (dir_name, file_name) = derive_file_parent_and_name(path, repo);
                self.stage_single_file_http(
                    raw_url,
                    run_id,
                    &target,
                    &raw_fetch,
                    None,
                    &dir_name,
                    &file_name,
                    None,
                )
                .await
            }
            IngestTarget::GitHubReleaseArchive {
                owner,
                repo,
                tag,
                asset,
            } => {
                self.stage_release_archive(raw_url, run_id, &target, owner, repo, tag, asset)
                    .await
            }
            IngestTarget::GitHubGist { gist_id, .. } => {
                self.stage_gist(raw_url, run_id, &target, gist_id).await
            }
            IngestTarget::WebMarkdownDoc { url, slug, .. } => {
                let parsed = Url::parse(url)?;
                let last_seg = parsed
                    .path_segments()
                    .and_then(|mut s| s.rfind(|seg| !seg.is_empty()))
                    .unwrap_or("");
                let file_name = if last_seg.to_ascii_lowercase().ends_with(".md") {
                    last_seg.to_string()
                } else {
                    "DESIGN.md".to_string()
                };
                self.stage_single_file_http(
                    raw_url,
                    run_id,
                    &target,
                    url,
                    None,
                    slug,
                    &file_name,
                    Some("text/markdown, text/plain;q=0.9, text/html;q=0.5"),
                )
                .await
            }
        }
    }
}

enum ConditionalFetchResponse {
    NotModified {
        etag: Option<String>,
        last_modified: Option<String>,
        rate_limit_remaining: Option<u64>,
        rate_limit_reset: Option<u64>,
    },
    Fresh {
        bytes: Vec<u8>,
        content_type: Option<String>,
        etag: Option<String>,
        last_modified: Option<String>,
        rate_limit_remaining: Option<u64>,
        rate_limit_reset: Option<u64>,
    },
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    header_str(headers, name).and_then(|s| s.parse::<u64>().ok())
}

fn derive_file_parent_and_name(path: &str, fallback_repo: &str) -> (String, String) {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let filename = parts.last().copied().unwrap_or("README.md").to_string();
    let parent = if parts.len() >= 2 {
        parts[parts.len() - 2].to_string()
    } else {
        fallback_repo.to_string()
    };
    (parent, filename)
}

fn strip_archive_ext(asset: &str) -> String {
    let leaf = asset.rsplit('/').next().unwrap_or(asset);
    let lower = leaf.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") {
        leaf[..leaf.len() - 7].to_string()
    } else if lower.ends_with(".tgz") || lower.ends_with(".zip") {
        leaf[..leaf.len() - 4].to_string()
    } else {
        leaf.to_string()
    }
}

/// Hardened `git` command disabling hooks, fsmonitor, symlinks, `file://`/`ext::`, LFS smudge, and credential helpers.
pub fn hardened_git_command() -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.symlinks=false",
        "-c",
        "protocol.file.allow=never",
        "-c",
        "filter.lfs.smudge=cat",
        "-c",
        "filter.lfs.process=cat",
        "-c",
        "filter.lfs.required=false",
        "-c",
        "credential.helper=",
    ]);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_ALLOW_PROTOCOL", "https:http:ssh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_hardened_git(args: &[&str]) -> Result<()> {
    let output = hardened_git_command()
        .args(args)
        .output()
        .with_context(|| format!("Failed to spawn hardened git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            detail
        );
    }
    Ok(())
}

/// Safely extracts a ZIP archive entry-by-entry with traversal, symlink, permission, and quota enforcement.
pub fn safe_extract_zip<R: Read + std::io::Seek>(reader: R, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let mut archive = ZipArchive::new(reader).context("Failed to open ZIP archive")?;

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;

    let res: Result<()> = (|| {
        for i in 0..archive.len() {
            let entry = archive.by_index(i).context("Failed reading ZIP entry")?;
            let raw_name = entry
                .name()
                .map(|s| s.into_owned())
                .context("Invalid ZIP entry name")?;

            if entry.is_symlink() {
                bail!("Rejected symlink entry in ZIP archive: '{raw_name}'");
            }
            if let Some(mode) = entry.unix_mode() {
                let file_type = mode & 0o170000;
                if file_type == 0o120000 {
                    bail!("Rejected POSIX symlink mode in ZIP archive: '{raw_name}'");
                }
                if file_type != 0 && !matches!(file_type, 0o100000 | 0o040000) {
                    bail!("Rejected special file mode 0o{mode:o} in ZIP archive: '{raw_name}'");
                }
            }

            let is_dir = entry.is_dir();
            let raw_mode = entry.unix_mode();
            let rel_path = sanitize_archive_rel_path(&raw_name)?;
            if rel_path.as_os_str().is_empty() {
                continue;
            }

            let out_path = dest_dir.join(&rel_path);
            if is_dir {
                fs::create_dir_all(&out_path)?;
                continue;
            }

            file_count += 1;
            if file_count > MAX_ARCHIVE_FILES {
                bail!("ZIP archive exceeded maximum file count ({MAX_ARCHIVE_FILES})");
            }

            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }

            let written = stream_limited_copy(entry, &out_path, total_bytes)?;
            total_bytes += written;

            #[cfg(unix)]
            if let Some(mode) = raw_mode {
                use std::os::unix::fs::PermissionsExt;
                let safe_mode = (mode & 0o0755) | 0o600;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(safe_mode));
            }
        }
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(dest_dir);
    }
    res
}

/// Safely extracts a `.tar.gz` archive entry-by-entry with traversal, symlink/hardlink/special-file,
/// permission, and decompression-bomb quota enforcement.
pub fn safe_extract_tar_gz<R: Read>(reader: R, dest_dir: &Path) -> Result<()> {
    safe_extract_tar_gz_inner(reader, dest_dir, false, None)
}

fn safe_extract_github_tarball<R: Read>(
    reader: R,
    dest_dir: &Path,
    subpath_filter: Option<&str>,
) -> Result<()> {
    safe_extract_tar_gz_inner(reader, dest_dir, true, subpath_filter)
}

fn safe_extract_tar_gz_inner<R: Read>(
    reader: R,
    dest_dir: &Path,
    strip_github_root: bool,
    subpath_filter: Option<&str>,
) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let gz = GzDecoder::new(reader);
    let mut archive = Archive::new(gz);

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;

    let res: Result<()> = (|| {
        let entries = archive
            .entries()
            .context("Failed to iterate tar.gz archive entries")?;
        for entry_res in entries {
            let entry = entry_res.context("Failed reading tar.gz entry")?;
            let entry_type = entry.header().entry_type();
            let raw_path = entry
                .path()
                .context("Failed reading tar entry path")?
                .to_string_lossy()
                .into_owned();

            if entry_type.is_symlink() || entry_type.is_hard_link() {
                bail!("Rejected symlink/hardlink entry in tar.gz archive: '{raw_path}'");
            }
            if entry_type.is_fifo()
                || entry_type.is_character_special()
                || entry_type.is_block_special()
            {
                bail!("Rejected special device/FIFO entry in tar.gz archive: '{raw_path}'");
            }
            if !entry_type.is_dir() && !entry_type.is_file() {
                // Skip PAX global headers / metadata entries cleanly.
                continue;
            }

            let sanitized = sanitize_archive_rel_path(&raw_path)?;
            if sanitized.as_os_str().is_empty() {
                continue;
            }

            let stripped = if strip_github_root {
                let mut comps = sanitized.components();
                let _first = comps.next();
                let rem: PathBuf = comps.collect();
                if rem.as_os_str().is_empty() {
                    continue;
                }
                rem
            } else {
                sanitized
            };

            let final_rel = if let Some(subpath) = subpath_filter {
                let sub_path = Path::new(subpath);
                if let Ok(rest) = stripped.strip_prefix(sub_path) {
                    if rest.as_os_str().is_empty() {
                        continue;
                    }
                    rest.to_path_buf()
                } else {
                    continue;
                }
            } else {
                stripped
            };

            let raw_mode = entry.header().mode().ok();
            let out_path = dest_dir.join(&final_rel);

            if entry_type.is_dir() {
                fs::create_dir_all(&out_path)?;
                continue;
            }

            file_count += 1;
            if file_count > MAX_ARCHIVE_FILES {
                bail!("tar.gz archive exceeded maximum file count ({MAX_ARCHIVE_FILES})");
            }

            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }

            let written = stream_limited_copy(entry, &out_path, total_bytes)?;
            total_bytes += written;

            #[cfg(unix)]
            if let Some(mode) = raw_mode {
                use std::os::unix::fs::PermissionsExt;
                let safe_mode = (mode & 0o0755) | 0o600;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(safe_mode));
            }
        }
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(dest_dir);
    }
    res
}

fn stream_limited_copy<R: Read>(reader: R, out_path: &Path, total_so_far: u64) -> Result<u64> {
    let remaining_total = MAX_ARCHIVE_TOTAL_BYTES.saturating_sub(total_so_far);
    let cap = MAX_ARCHIVE_FILE_BYTES.min(remaining_total);
    let mut limited = reader.take(cap.saturating_add(1));

    let file = File::create(out_path)
        .with_context(|| format!("Failed to create extracted file {}", out_path.display()))?;
    let mut writer = BufWriter::new(file);
    let mut buf = [0u8; 65536];
    let mut written = 0u64;

    loop {
        let n = limited.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > MAX_ARCHIVE_FILE_BYTES {
            bail!(
                "Archive entry '{}' exceeded per-file uncompressed limit ({} bytes)",
                out_path.display(),
                MAX_ARCHIVE_FILE_BYTES
            );
        }
        if total_so_far + written > MAX_ARCHIVE_TOTAL_BYTES {
            bail!(
                "Archive exceeded total uncompressed limit ({} bytes)",
                MAX_ARCHIVE_TOTAL_BYTES
            );
        }
        writer.write_all(&buf[..n])?;
    }
    writer.flush()?;
    Ok(written)
}

fn sanitize_archive_rel_path(raw: &str) -> Result<PathBuf> {
    if raw.chars().any(char::is_control) {
        bail!("Rejected archive path with control characters: '{raw}'");
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(PathBuf::new());
    }
    if trimmed.starts_with('/') {
        bail!("Rejected absolute path in archive: '{raw}'");
    }
    // Check drive-letter prefix like C:/foo
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        bail!("Rejected Windows drive-letter path in archive: '{raw}'");
    }

    let mut clean = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            bail!("Rejected path traversal ('..') in archive entry: '{raw}'");
        }
        if is_windows_reserved_name(seg) {
            bail!("Rejected Windows reserved name '{seg}' in archive entry: '{raw}'");
        }
        clean.push(seg);
    }

    for comp in clean.components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("Rejected non-normal path component in archive entry: '{raw}'"),
        }
    }

    Ok(clean)
}

fn sanitize_run_id(run_id: &str) -> Result<String> {
    let clean = SkillVault::sanitize_slug(run_id);
    if clean.is_empty() {
        bail!("Invalid staging run_id");
    }
    Ok(clean)
}

fn sanitize_dir_leaf(raw: &str) -> String {
    let clean = SkillVault::sanitize_slug(raw);
    if clean.is_empty() {
        "staged".to_string()
    } else {
        clean
    }
}

fn sanitize_single_filename(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
        || is_windows_reserved_name(trimmed)
    {
        bail!("Invalid staged filename '{raw}'");
    }
    Ok(trimmed.to_string())
}

fn is_html_content_type(content_type: Option<&str>, bytes: &[u8]) -> bool {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("text/html") || lower.contains("application/xhtml") {
            return true;
        }
        if lower.contains("text/markdown") || lower.contains("text/plain") {
            return false;
        }
    }
    let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    let trimmed = sample.trim_start();
    trimmed.starts_with("<!doctype html") || trimmed.starts_with("<html")
}

/// Pure-Rust static HTML-to-Markdown/text extractor (zero script/style execution).
pub fn html_to_readable_markdown(html: &str) -> String {
    let stripped_blocks = Regex::new(r"(?is)<(?:script|style|noscript|svg)[^>]*>.*?</(?:script|style|noscript|svg)>")
        .expect("valid block strip regex")
        .replace_all(html, "");
    let with_headings = Regex::new(r"(?is)<h([1-6])[^>]*>(.*?)</h[1-6]>")
        .expect("valid heading regex")
        .replace_all(&stripped_blocks, |caps: &regex::Captures<'_>| {
            let level = caps
                .get(1)
                .and_then(|m| m.as_str().parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 6);
            let inner = strip_html_tags(caps.get(2).map(|m| m.as_str()).unwrap_or(""));
            format!("\n\n{} {}\n\n", "#".repeat(level), inner.trim())
        });
    let with_li = Regex::new(r"(?is)<li[^>]*>(.*?)</li>")
        .expect("valid li regex")
        .replace_all(&with_headings, |caps: &regex::Captures<'_>| {
            let inner = strip_html_tags(caps.get(1).map(|m| m.as_str()).unwrap_or(""));
            format!("\n- {}", inner.trim())
        });
    let with_breaks = Regex::new(r"(?is)<(?:br\s*/?|/p|/div|/section|/article|/pre|/blockquote)>")
        .expect("valid break regex")
        .replace_all(&with_li, "\n");
    let plain = strip_html_tags(&with_breaks);
    let decoded = decode_basic_html_entities(&plain);

    let mut lines = Vec::new();
    let mut prev_blank = false;
    for raw_line in decoded.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(trimmed.to_string());
            prev_blank = false;
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    out
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

pub fn copy_dir_no_symlinks(src: &Path, dst: &Path) -> Result<()> {
    copy_dir_filtered(src, dst, false)
}

fn copy_dir_no_symlinks_excluding_git(src: &Path, dst: &Path) -> Result<()> {
    copy_dir_filtered(src, dst, true)
}

fn copy_dir_filtered(src: &Path, dst: &Path, skip_git: bool) -> Result<()> {
    fs::create_dir_all(dst)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(src)
        .with_context(|| format!("Failed to read dir {}", src.display()))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = path.file_name() else {
            continue;
        };
        if skip_git && name == ".git" {
            continue;
        }
        let target = dst.join(name);
        if meta.is_dir() {
            copy_dir_filtered(&path, &target, skip_git)?;
        } else if meta.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn hash_and_count_tree(root: &Path) -> Result<(usize, u64, String)> {
    let mut files = Vec::new();
    collect_files_rel(root, root, &mut files)?;
    files.sort();

    let mut hasher = Sha256::new();
    let mut total_bytes = 0u64;
    for rel in &files {
        let full = root.join(rel);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        hasher.update(rel_norm.as_bytes());
        hasher.update([0u8]);
        let bytes = fs::read(&full)?;
        total_bytes += bytes.len() as u64;
        hasher.update(&bytes);
        hasher.update([0xffu8]);
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok((files.len(), total_bytes, hex))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn collect_files_rel(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_rel(root, &path, out)?;
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    Ok(())
}

// ============================================================================
// Section 3: Standards-Compliant ArtifactClassifier & Pure-Rust YAML Parser
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryArtifactKind {
    SingleSkill,
    MultiSkillCollection,
    AgentPlugin,
    DesignDoc,
    DesignCollection,
    ProjectInstructions,
    CodeRepository,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSkillCandidate {
    pub slug: String,
    pub name: Option<String>,
    pub parent_dir_name: String,
    pub rel_dir: String,
    pub rel_skill_md: String,
    pub description: Option<String>,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub allowed_tools: Vec<String>,
    pub tags: Vec<String>,
    pub has_scripts: bool,
    pub has_references: bool,
    pub has_assets: bool,
    pub body_lines: usize,
    pub estimated_tokens: usize,
    pub validation_warnings: Vec<String>,
    pub validation_errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredDesignCandidate {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub rel_path: String,
    pub parent_dir_name: String,
    pub line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPluginCandidate {
    pub manifest_path: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub plugin_format: String,
    pub mcp_servers: Vec<String>,
    pub mcp_disabled_by_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredInstructionFile {
    pub rel_path: String,
    pub kind: String,
    pub line_count: usize,
    pub byte_len: usize,
    pub has_frontmatter: bool,
    pub validation_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodebaseInfo {
    pub primary_language: String,
    pub manifest_files: Vec<String>,
    pub suggested_workspace_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassificationReport {
    pub primary_kind: PrimaryArtifactKind,
    pub discovered_skills: Vec<DiscoveredSkillCandidate>,
    pub discovered_designs: Vec<DiscoveredDesignCandidate>,
    pub discovered_plugins: Vec<DiscoveredPluginCandidate>,
    pub instruction_files: Vec<DiscoveredInstructionFile>,
    pub codebase_info: Option<CodebaseInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct SkillFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub allowed_tools: Vec<String>,
    pub tags: Vec<String>,
    pub has_frontmatter: bool,
    pub body_start_offset: usize,
}

/// Deterministic pure-Rust YAML frontmatter parser (zero `serde_yaml` dependency).
pub fn parse_skill_frontmatter(raw: &str) -> SkillFrontmatter {
    let mut offset = 0usize;
    if raw.starts_with('\u{feff}') {
        offset = '\u{feff}'.len_utf8();
    }
    let content = &raw[offset..];

    let after_open = if let Some(rest) = content.strip_prefix("---\r\n") {
        offset += 5;
        rest
    } else if let Some(rest) = content.strip_prefix("---\n") {
        offset += 4;
        rest
    } else {
        return SkillFrontmatter::default();
    };

    let mut yaml_end_rel: Option<usize> = None;
    let mut body_rel: usize = 0;
    let mut cursor = 0usize;

    for seg in after_open.split_inclusive('\n') {
        let trimmed = seg.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            yaml_end_rel = Some(cursor);
            body_rel = cursor + segment_len(seg);
            break;
        }
        cursor += segment_len(seg);
    }

    let Some(end_rel) = yaml_end_rel else {
        return SkillFrontmatter::default();
    };

    let yaml_block = &after_open[..end_rel];
    let mut fm = SkillFrontmatter {
        has_frontmatter: true,
        body_start_offset: offset + body_rel,
        ..Default::default()
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BlockState {
        None,
        TagsList,
        AllowedToolsList,
        MetadataMap,
        MultilineScalar { key: MultilineTarget, folded: bool },
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MultilineTarget {
        Description,
        Compatibility,
    }

    let mut state = BlockState::None;
    let mut multiline_buf: Vec<String> = Vec::new();

    let flush_multiline = |state: &mut BlockState, buf: &mut Vec<String>, fm: &mut SkillFrontmatter| {
        if let BlockState::MultilineScalar { key, folded } = *state {
            let joined = if folded {
                buf.join(" ")
            } else {
                buf.join("\n")
            };
            let trimmed = joined.trim().to_string();
            if !trimmed.is_empty() {
                match key {
                    MultilineTarget::Description => fm.description = Some(trimmed),
                    MultilineTarget::Compatibility => fm.compatibility = Some(trimmed),
                }
            }
            buf.clear();
            *state = BlockState::None;
        }
    };

    for raw_line in yaml_block.lines() {
        let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        let trimmed_start = raw_line.trim_start();

        if let BlockState::MultilineScalar { .. } = state {
            if is_indented || trimmed_start.is_empty() {
                multiline_buf.push(trimmed_start.trim_end().to_string());
                continue;
            }
            flush_multiline(&mut state, &mut multiline_buf, &mut fm);
        }

        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }

        if is_indented {
            match state {
                BlockState::TagsList => {
                    if let Some(item) = trimmed_start.strip_prefix('-') {
                        let val = unquote_yaml_scalar(item.trim());
                        if !val.is_empty() {
                            fm.tags.push(val);
                        }
                    }
                    continue;
                }
                BlockState::AllowedToolsList => {
                    if let Some(item) = trimmed_start.strip_prefix('-') {
                        let val = unquote_yaml_scalar(item.trim());
                        if !val.is_empty() {
                            fm.allowed_tools.push(val);
                        }
                    }
                    continue;
                }
                BlockState::MetadataMap => {
                    if let Some((mk, mv)) = trimmed_start.split_once(':') {
                        let k = unquote_yaml_scalar(mk.trim());
                        let v = unquote_yaml_scalar(mv.trim());
                        if !k.is_empty() {
                            fm.metadata.insert(k, v);
                        }
                    }
                    continue;
                }
                BlockState::None | BlockState::MultilineScalar { .. } => {}
            }
        } else {
            state = BlockState::None;
        }

        let Some((raw_key, raw_val)) = raw_line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();

        match key.as_str() {
            "name" => {
                let clean = unquote_yaml_scalar(val);
                if !clean.is_empty() {
                    fm.name = Some(clean);
                }
            }
            "description" => {
                if val == "|" || val == "|-" || val == ">" || val == ">-" {
                    state = BlockState::MultilineScalar {
                        key: MultilineTarget::Description,
                        folded: val.starts_with('>'),
                    };
                } else {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        fm.description = Some(clean);
                    }
                }
            }
            "license" => {
                let clean = unquote_yaml_scalar(val);
                if !clean.is_empty() {
                    fm.license = Some(clean);
                }
            }
            "compatibility" => {
                if val == "|" || val == "|-" || val == ">" || val == ">-" {
                    state = BlockState::MultilineScalar {
                        key: MultilineTarget::Compatibility,
                        folded: val.starts_with('>'),
                    };
                } else {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        fm.compatibility = Some(clean);
                    }
                }
            }
            "metadata" => {
                if val.is_empty() {
                    state = BlockState::MetadataMap;
                }
            }
            "allowed-tools" | "allowed_tools" => {
                if val.is_empty() {
                    state = BlockState::AllowedToolsList;
                } else {
                    parse_yaml_list_inline(val, &mut fm.allowed_tools);
                }
            }
            "tags" => {
                if val.is_empty() {
                    state = BlockState::TagsList;
                } else {
                    parse_yaml_list_inline(val, &mut fm.tags);
                }
            }
            _ => {}
        }
    }

    flush_multiline(&mut state, &mut multiline_buf, &mut fm);
    fm
}

fn segment_len(seg: &str) -> usize {
    seg.len()
}

fn parse_yaml_list_inline(val: &str, out: &mut Vec<String>) {
    let trimmed = val.trim();
    let inner = if trimmed.starts_with('[') && trimmed.ends_with(']') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if inner.contains(',') {
        for part in inner.split(',') {
            let item = unquote_yaml_scalar(part.trim());
            if !item.is_empty() {
                out.push(item);
            }
        }
    } else {
        for part in inner.split_whitespace() {
            let item = unquote_yaml_scalar(part.trim());
            if !item.is_empty() {
                out.push(item);
            }
        }
    }
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Classifies a staged ingestion directory into skills, per-brand designs, plugins/MCP,
/// instruction files, and codebase manifests.
pub fn classify_staged_tree(staging_dir: &Path) -> Result<ClassificationReport> {
    let mut all_files = Vec::new();
    collect_files_rel(staging_dir, staging_dir, &mut all_files)?;
    all_files.sort();

    let skill_name_re = Regex::new(r"^[a-z0-9]+(-[a-z0-9]+)*$").expect("valid skill name regex");
    let mut discovered_skills = Vec::new();
    let mut seen_skill_slugs = HashSet::new();

    let mut discovered_designs = Vec::new();
    let mut seen_design_slugs = HashSet::new();

    let mut discovered_plugins = Vec::new();
    let mut mcp_files: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let mut instruction_files = Vec::new();
    let mut codebase_manifests = Vec::new();

    // First pass: collect MCP config files so plugin entries can reference bundled MCP servers.
    for rel in &all_files {
        let file_name_lower = rel
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            file_name_lower.as_str(),
            "mcp.json" | ".mcp.json" | "server.json"
        ) {
            let full = staging_dir.join(rel);
            let servers = extract_mcp_server_names(&full);
            mcp_files.push((rel.clone(), servers));
        }
    }

    for rel in &all_files {
        let full = staging_dir.join(rel);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        let file_name = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let lower = file_name.to_ascii_lowercase();

        // 1. Skills (SKILL.md)
        if lower == "skill.md" {
            let raw = fs::read_to_string(&full).unwrap_or_default();
            let fm = parse_skill_frontmatter(&raw);
            let parent_dir = full.parent().unwrap_or(staging_dir);
            let parent_dir_name = parent_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("skill")
                .to_string();

            let mut validation_errors = Vec::new();
            let mut validation_warnings = Vec::new();

            let mut slug = match fm.name.as_deref() {
                Some(name) => {
                    if !(1..=64).contains(&name.chars().count()) || !skill_name_re.is_match(name) {
                        validation_errors.push(format!(
                            "Frontmatter `name` '{name}' must be 1..=64 chars matching ^[a-z0-9]+(-[a-z0-9]+)*$"
                        ));
                    }
                    if name != parent_dir_name {
                        validation_warnings.push(format!(
                            "Frontmatter `name` '{name}' does not match parent folder '{parent_dir_name}'"
                        ));
                    }
                    let sanitized = SkillVault::sanitize_slug(name);
                    if sanitized.is_empty() {
                        SkillVault::sanitize_slug(&parent_dir_name)
                    } else {
                        sanitized
                    }
                }
                None => {
                    validation_errors.push("Missing `name` field in SKILL.md YAML frontmatter".to_string());
                    SkillVault::sanitize_slug(&parent_dir_name)
                }
            };

            if slug.is_empty() {
                slug = "skill".to_string();
            }
            slug = deduplicate_slug(&slug, &mut seen_skill_slugs);

            match fm.description.as_deref() {
                Some(desc) => {
                    let char_len = desc.chars().count();
                    if char_len == 0 {
                        validation_errors.push("SKILL.md frontmatter `description` cannot be empty".to_string());
                    } else if char_len > 1536 {
                        validation_warnings.push(format!(
                            "Description is {char_len} chars (> 1536 chars; spec recommends <= 1024)"
                        ));
                    } else if char_len > 1024 {
                        validation_warnings.push(format!(
                            "Description is {char_len} chars (spec recommends 1..=1024 chars)"
                        ));
                    } else if char_len < 30 || is_vague_description(desc) {
                        validation_warnings.push(
                            "Description is short (< 30 chars) or vague; include concrete trigger keywords"
                                .to_string(),
                        );
                    }
                }
                None => {
                    validation_errors.push("Missing `description` field in SKILL.md YAML frontmatter".to_string());
                }
            }

            let body = &raw[fm.body_start_offset.min(raw.len())..];
            let body_lines = body.lines().count();
            let estimated_tokens = estimate_tokens(body);
            if body_lines > 500 {
                validation_warnings.push(format!(
                    "Skill body has {body_lines} lines (> 500 lines; consider splitting into references/)"
                ));
            }
            if estimated_tokens > 5_000 {
                validation_warnings.push(format!(
                    "Skill body is ~{estimated_tokens} tokens (> 5,000 estimated tokens)"
                ));
            }

            let rel_dir = rel
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();

            discovered_skills.push(DiscoveredSkillCandidate {
                slug,
                name: fm.name,
                parent_dir_name,
                rel_dir,
                rel_skill_md: rel_norm,
                description: fm.description,
                license: fm.license,
                compatibility: fm.compatibility,
                metadata: fm.metadata,
                allowed_tools: fm.allowed_tools,
                tags: fm.tags,
                has_scripts: parent_dir.join("scripts").is_dir(),
                has_references: parent_dir.join("references").is_dir(),
                has_assets: parent_dir.join("assets").is_dir(),
                body_lines,
                estimated_tokens,
                validation_warnings,
                validation_errors,
            });
            continue;
        }

        // 2. Designs (DESIGN.md) -> slug MUST come from parent directory name!
        if lower == "design.md" {
            let raw = fs::read_to_string(&full).unwrap_or_default();
            let parent_dir = full.parent().unwrap_or(staging_dir);
            let parent_dir_name = parent_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("design")
                .to_string();

            let mut base_slug = SkillVault::sanitize_slug(&parent_dir_name);
            if base_slug.is_empty() {
                base_slug = "design".to_string();
            }
            let slug = deduplicate_slug(&base_slug, &mut seen_design_slugs);
            let title = extract_markdown_title(&raw).unwrap_or_else(|| parent_dir_name.clone());
            let description = extract_markdown_summary(&raw);

            discovered_designs.push(DiscoveredDesignCandidate {
                slug,
                title,
                description,
                rel_path: rel_norm,
                parent_dir_name,
                line_count: raw.lines().count(),
            });
            continue;
        }

        // 3. Plugins (`plugin.json`, `.claude-plugin/plugin.json`, `.codex-plugin/plugin.json`, `.cursor-plugin/plugin.json`)
        if lower == "plugin.json" {
            let plugin_format = if rel_norm.contains(".claude-plugin/") {
                "claude"
            } else if rel_norm.contains(".codex-plugin/") {
                "codex"
            } else if rel_norm.contains(".cursor-plugin/") {
                "cursor"
            } else {
                "generic"
            };
            let raw = fs::read_to_string(&full).unwrap_or_default();
            let val: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
            let name = val.get("name").and_then(|v| v.as_str()).map(str::to_string);
            let description = val
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let version = val
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string);

            let mut servers = Vec::new();
            for (_, s) in &mcp_files {
                for srv in s {
                    if !servers.contains(srv) {
                        servers.push(srv.clone());
                    }
                }
            }

            discovered_plugins.push(DiscoveredPluginCandidate {
                manifest_path: rel_norm,
                name,
                description,
                version,
                plugin_format: plugin_format.to_string(),
                mcp_servers: servers,
                mcp_disabled_by_default: true,
            });
            continue;
        }

        // 4. Instruction files (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.cursor/rules/*.mdc`)
        let is_cursor_rule = lower.ends_with(".mdc") && rel_norm.contains(".cursor/rules/");
        let inst_kind = match lower.as_str() {
            "agents.md" => Some("agents_md"),
            "claude.md" => Some("claude_md"),
            "gemini.md" => Some("gemini_md"),
            _ if is_cursor_rule => Some("cursor_rule"),
            _ => None,
        };
        if let Some(kind) = inst_kind {
            let raw = fs::read_to_string(&full).unwrap_or_default();
            let line_count = raw.lines().count();
            let byte_len = raw.len();
            let fm = parse_skill_frontmatter(&raw);
            let mut warnings = Vec::new();
            if kind == "agents_md" {
                if fm.has_frontmatter {
                    warnings.push(
                        "AGENTS.md should be plain Markdown without YAML frontmatter".to_string(),
                    );
                }
                if line_count > 200 {
                    warnings.push(format!(
                        "AGENTS.md has {line_count} lines (> 200 lines recommended maximum)"
                    ));
                }
                if byte_len > 32 * 1024 {
                    warnings.push(format!(
                        "AGENTS.md is {byte_len} bytes (> 32 KiB recommended maximum)"
                    ));
                }
            }
            instruction_files.push(DiscoveredInstructionFile {
                rel_path: rel_norm,
                kind: kind.to_string(),
                line_count,
                byte_len,
                has_frontmatter: fm.has_frontmatter,
                validation_warnings: warnings,
            });
            continue;
        }

        // 5. Codebase manifests
        if matches!(
            lower.as_str(),
            "cargo.toml" | "package.json" | "pyproject.toml" | "go.mod"
        ) {
            codebase_manifests.push(rel_norm);
        }
    }

    // If standalone mcp.json / server.json exists without a plugin.json, still record a plugin/MCP bundle entry.
    if discovered_plugins.is_empty() && !mcp_files.is_empty() {
        for (rel, servers) in mcp_files {
            discovered_plugins.push(DiscoveredPluginCandidate {
                manifest_path: rel.to_string_lossy().replace('\\', "/"),
                name: None,
                description: Some("Bundled MCP server configuration (disabled by default)".to_string()),
                version: None,
                plugin_format: "mcp-bundle".to_string(),
                mcp_servers: servers,
                mcp_disabled_by_default: true,
            });
        }
    }

    let codebase_info = if !codebase_manifests.is_empty() {
        let primary_language = detect_primary_language(&codebase_manifests);
        let suggested_workspace_name = infer_workspace_name(staging_dir);
        Some(CodebaseInfo {
            primary_language,
            manifest_files: codebase_manifests,
            suggested_workspace_name,
        })
    } else {
        None
    };

    let has_explicit_plugin_manifest = discovered_plugins
        .iter()
        .any(|p| p.plugin_format != "mcp-bundle");

    let primary_kind = if has_explicit_plugin_manifest
        || (!discovered_plugins.is_empty()
            && discovered_skills.is_empty()
            && discovered_designs.is_empty())
    {
        PrimaryArtifactKind::AgentPlugin
    } else if discovered_skills.len() > 1 {
        PrimaryArtifactKind::MultiSkillCollection
    } else if discovered_designs.len() > 1 && discovered_skills.is_empty() {
        PrimaryArtifactKind::DesignCollection
    } else if discovered_skills.len() == 1 && discovered_designs.is_empty() {
        PrimaryArtifactKind::SingleSkill
    } else if discovered_designs.len() == 1 && discovered_skills.is_empty() {
        PrimaryArtifactKind::DesignDoc
    } else if !discovered_skills.is_empty() && !discovered_designs.is_empty() {
        if discovered_skills.len() >= discovered_designs.len() {
            PrimaryArtifactKind::MultiSkillCollection
        } else {
            PrimaryArtifactKind::DesignCollection
        }
    } else if !instruction_files.is_empty() && codebase_info.is_none() {
        PrimaryArtifactKind::ProjectInstructions
    } else {
        PrimaryArtifactKind::CodeRepository
    };

    Ok(ClassificationReport {
        primary_kind,
        discovered_skills,
        discovered_designs,
        discovered_plugins,
        instruction_files,
        codebase_info,
    })
}

fn deduplicate_slug(base: &str, seen: &mut HashSet<String>) -> String {
    if seen.insert(base.to_string()) {
        return base.to_string();
    }
    let mut idx = 2usize;
    loop {
        let candidate = format!("{base}-{idx}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

fn is_vague_description(desc: &str) -> bool {
    let lower = desc.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "skill" | "a skill" | "helper" | "todo" | "tbd" | "description" | "test" | "example"
    )
}

fn estimate_tokens(text: &str) -> usize {
    let words = text.split_whitespace().count();
    let by_words = words * 4 / 3;
    let by_chars = text.len().div_ceil(4);
    by_words.max(by_chars)
}

fn extract_markdown_title(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix('#') {
            let clean = heading.trim_start_matches('#').trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn extract_markdown_summary(raw: &str) -> String {
    let fm = parse_skill_frontmatter(raw);
    if let Some(desc) = fm.description {
        return desc;
    }
    let body = &raw[fm.body_start_offset.min(raw.len())..];
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            if !heading.is_empty() {
                return heading.to_string();
            }
            continue;
        }
        return trimmed.chars().take(160).collect();
    }
    String::new()
}

fn extract_mcp_server_names(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for key in ["mcpServers", "servers"] {
        if let Some(obj) = val.get(key).and_then(|v| v.as_object()) {
            for k in obj.keys() {
                if !names.contains(k) {
                    names.push(k.clone());
                }
            }
        }
    }
    if names.is_empty() {
        if let Some(name) = val.get("name").and_then(|v| v.as_str()) {
            names.push(name.to_string());
        }
    }
    names.sort();
    names
}

fn detect_primary_language(manifests: &[String]) -> String {
    let has = |name: &str| {
        manifests.iter().any(|m| {
            m.rsplit('/')
                .next()
                .is_some_and(|leaf| leaf.eq_ignore_ascii_case(name))
        })
    };
    if has("Cargo.toml") {
        "Rust".to_string()
    } else if has("package.json") {
        "TypeScript/JavaScript".to_string()
    } else if has("pyproject.toml") {
        "Python".to_string()
    } else if has("go.mod") {
        "Go".to_string()
    } else {
        "Unknown".to_string()
    }
}

fn infer_workspace_name(staging_dir: &Path) -> String {
    if let Ok(entries) = fs::read_dir(staging_dir) {
        let dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.is_dir())
            .collect();
        if dirs.len() == 1 {
            if let Some(name) = dirs[0].file_name().and_then(|n| n.to_str()) {
                let slug = SkillVault::sanitize_slug(name);
                if !slug.is_empty() {
                    return slug;
                }
            }
        }
    }
    "imported-repo".to_string()
}

// ============================================================================
// Section 5: Multi-Agent Native SkillIntegrator
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationRoots {
    pub vault_root: PathBuf,
    pub home_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationRequest {
    pub staging_dir: PathBuf,
    pub selected_skill_slugs: Vec<String>,
    pub selected_design_slugs: Vec<String>,
    pub selected_instruction_paths: Vec<String>,
    pub project_repo_dir: Option<PathBuf>,
    pub integrate_global: bool,
    pub inject_harness_context: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationOutcome {
    pub integrated_skills: Vec<VaultItemMeta>,
    pub integrated_designs: Vec<VaultItemMeta>,
    pub integrated_instructions: Vec<PathBuf>,
    pub project_links: Vec<PathBuf>,
    pub global_links: Vec<PathBuf>,
    pub gemini_skills_config_updated: bool,
    pub git_exclude_updated: bool,
}

struct RollbackLog {
    created_paths: Vec<PathBuf>,
    backups: Vec<(PathBuf, Option<Vec<u8>>)>,
    vault_deletes: Vec<(VaultKind, String)>,
}

impl RollbackLog {
    fn new() -> Self {
        Self {
            created_paths: Vec::new(),
            backups: Vec::new(),
            vault_deletes: Vec::new(),
        }
    }

    fn record_backup(&mut self, path: &Path) -> Result<()> {
        if self.backups.iter().any(|(p, _)| p == path) {
            return Ok(());
        }
        let prev = if path.is_file() {
            Some(fs::read(path)?)
        } else {
            None
        };
        self.backups.push((path.to_path_buf(), prev));
        Ok(())
    }

    fn undo(self, vault: &SkillVault) {
        for path in self.created_paths.into_iter().rev() {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() || meta.is_file() {
                    let _ = fs::remove_file(&path);
                } else if meta.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
        for (path, prev) in self.backups.into_iter().rev() {
            match prev {
                Some(bytes) => {
                    let _ = write_atomic(&path, &bytes);
                }
                None => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        for (kind, slug) in self.vault_deletes.into_iter().rev() {
            let _ = vault.delete(kind, &slug);
        }
    }
}

/// Integrates approved staged skills, designs, and instruction files into the Vault,
/// project `.agents/skills`, per-skill `.claude/skills`, `.harness-context/`, `.git/info/exclude`,
/// and global `~/.agents/skills`, `~/.claude/skills`, and `~/.gemini/config/skills.json`.
pub fn integrate_approved_artifacts(
    vault: &SkillVault,
    roots: &IntegrationRoots,
    req: &IntegrationRequest,
) -> Result<IntegrationOutcome> {
    let report = classify_staged_tree(&req.staging_dir)?;

    let skill_map: HashMap<&str, &DiscoveredSkillCandidate> = report
        .discovered_skills
        .iter()
        .map(|s| (s.slug.as_str(), s))
        .collect();
    let design_map: HashMap<&str, &DiscoveredDesignCandidate> = report
        .discovered_designs
        .iter()
        .map(|d| (d.slug.as_str(), d))
        .collect();
    let inst_map: HashMap<&str, &DiscoveredInstructionFile> = report
        .instruction_files
        .iter()
        .map(|i| (i.rel_path.as_str(), i))
        .collect();

    // Validate all requested selections upfront before mutating anything.
    for slug in &req.selected_skill_slugs {
        if !skill_map.contains_key(slug.as_str()) {
            bail!("Selected skill '{slug}' not found in staged directory");
        }
    }
    for slug in &req.selected_design_slugs {
        if !design_map.contains_key(slug.as_str()) {
            bail!("Selected design '{slug}' not found in staged directory");
        }
    }
    for rel in &req.selected_instruction_paths {
        let norm = rel.replace('\\', "/");
        if !inst_map.contains_key(norm.as_str()) {
            bail!("Selected instruction file '{rel}' not found in staged directory");
        }
    }

    let mut rollback = RollbackLog::new();
    let res = (|| -> Result<IntegrationOutcome> {
        let mut integrated_skills = Vec::new();
        let mut integrated_designs = Vec::new();
        let mut integrated_instructions = Vec::new();
        let mut project_links = Vec::new();
        let mut global_links = Vec::new();
        let mut gemini_skills_config_updated = false;
        let mut git_exclude_updated = false;

        let mut gemini_skill_paths: Vec<PathBuf> = Vec::new();

        for slug in &req.selected_skill_slugs {
            let cand = skill_map[slug.as_str()];
            let src_skill_md = req.staging_dir.join(&cand.rel_skill_md);
            let src_skill_dir = src_skill_md
                .parent()
                .ok_or_else(|| anyhow!("Invalid skill path '{}'", cand.rel_skill_md))?;
            let content = fs::read_to_string(&src_skill_md)
                .with_context(|| format!("Failed to read {}", src_skill_md.display()))?;

            let desc = cand
                .description
                .clone()
                .unwrap_or_else(|| extract_markdown_summary(&content));
            let mut tags = cand.tags.clone();
            if tags.is_empty() {
                tags.push("skill".to_string());
            }

            let existed = vault.get(VaultKind::Skill, slug).is_ok();
            let meta = vault.upsert(VaultKind::Skill, slug, tags, desc, content.clone())?;
            if !existed {
                rollback.vault_deletes.push((VaultKind::Skill, meta.name.clone()));
            }

            let vault_skill_dir = roots.vault_root.join("skills").join(&meta.name);
            fs::create_dir_all(&vault_skill_dir)?;
            if !vault_skill_dir.join("SKILL.md").exists() {
                write_atomic(&vault_skill_dir.join("SKILL.md"), content.as_bytes())?;
            }

            for subdir in ["scripts", "references", "assets"] {
                let src_sub = src_skill_dir.join(subdir);
                if src_sub.is_dir() {
                    let dst_sub = vault_skill_dir.join(subdir);
                    copy_dir_no_symlinks(&src_sub, &dst_sub)?;
                    rollback.created_paths.push(dst_sub);
                }
            }

            let abs_vault_skill_dir = absolutize_path(&vault_skill_dir)?;

            if let Some(repo) = &req.project_repo_dir {
                let agents_dir = repo.join(".agents").join("skills");
                fs::create_dir_all(&agents_dir)?;
                let agents_link = agents_dir.join(&meta.name);
                link_or_copy_dir(&abs_vault_skill_dir, &agents_link)?;
                rollback.created_paths.push(agents_link.clone());
                project_links.push(agents_link.clone());

                let claude_dir = repo.join(".claude").join("skills");
                fs::create_dir_all(&claude_dir)?;
                let claude_link = claude_dir.join(&meta.name);
                let claude_target = if agents_link.exists() {
                    PathBuf::from("..").join("..").join(".agents").join("skills").join(&meta.name)
                } else {
                    abs_vault_skill_dir.clone()
                };
                link_or_copy_dir_with_fallback(&claude_target, &abs_vault_skill_dir, &claude_link)?;
                rollback.created_paths.push(claude_link.clone());
                project_links.push(claude_link);

                if req.inject_harness_context {
                    let ctx_dir = repo.join(".harness-context");
                    fs::create_dir_all(&ctx_dir)?;
                    let ctx_file = ctx_dir.join(format!("{}-SKILL.md", meta.name));
                    write_atomic(&ctx_file, content.as_bytes())?;
                    rollback.created_paths.push(ctx_file);
                }
            }

            if req.integrate_global {
                let global_agents_dir = roots.home_dir.join(".agents").join("skills");
                fs::create_dir_all(&global_agents_dir)?;
                let global_agents_link = global_agents_dir.join(&meta.name);
                link_or_copy_dir(&abs_vault_skill_dir, &global_agents_link)?;
                rollback.created_paths.push(global_agents_link.clone());
                global_links.push(global_agents_link);

                let global_claude_dir = roots.home_dir.join(".claude").join("skills");
                fs::create_dir_all(&global_claude_dir)?;
                let global_claude_link = global_claude_dir.join(&meta.name);
                link_or_copy_dir(&abs_vault_skill_dir, &global_claude_link)?;
                rollback.created_paths.push(global_claude_link.clone());
                global_links.push(global_claude_link);

                gemini_skill_paths.push(abs_vault_skill_dir);
            }

            integrated_skills.push(meta);
        }

        if req.integrate_global && !gemini_skill_paths.is_empty() {
            let gemini_cfg_path = roots
                .home_dir
                .join(".gemini")
                .join("config")
                .join("skills.json");
            rollback.record_backup(&gemini_cfg_path)?;
            merge_gemini_skills_json(&gemini_cfg_path, &gemini_skill_paths)?;
            gemini_skills_config_updated = true;
        }

        for slug in &req.selected_design_slugs {
            let cand = design_map[slug.as_str()];
            let src_design = req.staging_dir.join(&cand.rel_path);
            let content = fs::read_to_string(&src_design)
                .with_context(|| format!("Failed to read {}", src_design.display()))?;

            let existed = vault.get(VaultKind::Design, slug).is_ok();
            let meta = vault.upsert(
                VaultKind::Design,
                slug,
                vec!["design".to_string()],
                cand.description.clone(),
                content.clone(),
            )?;
            if !existed {
                rollback
                    .vault_deletes
                    .push((VaultKind::Design, meta.name.clone()));
            }

            if let Some(repo) = &req.project_repo_dir {
                if req.inject_harness_context {
                    let ctx_dir = repo.join(".harness-context");
                    fs::create_dir_all(&ctx_dir)?;
                    let ctx_file = ctx_dir.join(format!("{}-DESIGN.md", meta.name));
                    write_atomic(&ctx_file, content.as_bytes())?;
                    rollback.created_paths.push(ctx_file);
                }
            }

            integrated_designs.push(meta);
        }

        if let Some(repo) = &req.project_repo_dir {
            for rel in &req.selected_instruction_paths {
                let clean_rel = sanitize_archive_rel_path(rel)?;
                if clean_rel.as_os_str().is_empty() {
                    continue;
                }
                let src = req.staging_dir.join(&clean_rel);
                let dst = repo.join(&clean_rel);
                rollback.record_backup(&dst)?;
                let bytes = fs::read(&src)?;
                write_atomic(&dst, &bytes)?;
                integrated_instructions.push(dst);
            }

            if repo.join(".git").is_dir()
                && (req.inject_harness_context
                    || !integrated_skills.is_empty()
                    || !integrated_designs.is_empty())
            {
                let exclude_path = repo.join(".git").join("info").join("exclude");
                rollback.record_backup(&exclude_path)?;
                git_exclude_updated = ensure_git_info_exclude(&exclude_path)?;
            }
        }

        Ok(IntegrationOutcome {
            integrated_skills,
            integrated_designs,
            integrated_instructions,
            project_links,
            global_links,
            gemini_skills_config_updated,
            git_exclude_updated,
        })
    })();

    if res.is_err() {
        rollback.undo(vault);
    }
    res
}

fn absolutize_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn remove_existing_link_or_dir(dst: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() || meta.is_file() {
            fs::remove_file(dst)?;
        } else if meta.is_dir() {
            fs::remove_dir_all(dst)?;
        }
    }
    Ok(())
}

fn link_or_copy_dir(target: &Path, dst: &Path) -> Result<()> {
    link_or_copy_dir_with_fallback(target, target, dst)
}

fn link_or_copy_dir_with_fallback(
    symlink_target: &Path,
    _copy_source: &Path,
    dst: &Path,
) -> Result<()> {
    remove_existing_link_or_dir(dst)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(symlink_target, dst).with_context(|| {
            format!(
                "Failed to symlink dir {} -> {}",
                dst.display(),
                symlink_target.display()
            )
        })?;
        Ok(())
    }

    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(symlink_target, dst).is_ok() {
            return Ok(());
        }
        copy_dir_no_symlinks(_copy_source, dst)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = symlink_target;
        copy_dir_no_symlinks(_copy_source, dst)
    }
}

fn merge_gemini_skills_json(cfg_path: &Path, skill_dirs: &[PathBuf]) -> Result<()> {
    let mut root = if cfg_path.is_file() {
        let raw = fs::read_to_string(cfg_path)?;
        serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or_else(|_| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if !root.is_object() {
        root = serde_json::json!({});
    }

    let obj = root.as_object_mut().expect("object");
    let entries_val = obj
        .entry("entries")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    if !entries_val.is_array() {
        *entries_val = serde_json::Value::Array(Vec::new());
    }
    let entries = entries_val.as_array_mut().expect("array");

    let mut existing_paths: HashSet<String> = entries
        .iter()
        .filter_map(|item| item.get("path").and_then(|p| p.as_str()).map(str::to_string))
        .collect();

    for dir in skill_dirs {
        let abs = absolutize_path(dir)?;
        let abs_str = abs.to_string_lossy().into_owned();
        if abs_str.starts_with('~') {
            bail!("Gemini skills.json path must be absolute, not tilde-prefixed: '{abs_str}'");
        }
        if existing_paths.insert(abs_str.clone()) {
            entries.push(serde_json::json!({ "path": abs_str }));
        }
    }

    let serialized = serde_json::to_string_pretty(&root)?;
    write_atomic(cfg_path, serialized.as_bytes())
}

pub(crate) fn ensure_git_info_exclude(exclude_path: &Path) -> Result<bool> {
    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = if exclude_path.is_file() {
        fs::read_to_string(exclude_path)?
    } else {
        String::new()
    };

    let existing_lines: HashSet<&str> = existing.lines().map(str::trim).collect();
    let required = [".harness-context/", ".harness-worktrees/"];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|entry| !existing_lines.contains(*entry))
        .collect();

    if missing.is_empty() {
        return Ok(false);
    }

    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    for entry in missing {
        next.push_str(entry);
        next.push('\n');
    }

    write_atomic(exclude_path, next.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    #[test]
    fn parse_rejects_unsafe_schemes_private_hosts_and_unknown_domains() {
        let cfg = IngestConfig::default();

        for bad in [
            "file:///etc/passwd",
            "ext::sh -c id",
            "https://github.com/ext::evil/repo",
            "javascript:alert(1)",
            "data:text/plain,hello",
            "http://github.com/owner/repo",
            "https://127.0.0.1/owner/repo",
            "https://10.0.0.1/owner/repo",
            "https://192.168.1.50/owner/repo",
            "https://169.254.169.254/latest/meta-data",
            "https://localhost/owner/repo",
            "https://evil.example.com/owner/repo",
        ] {
            assert!(
                IngestTarget::parse(bad, &cfg).is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }

    #[test]
    fn parse_supports_all_7_url_forms() {
        let cfg = IngestConfig::default();

        assert_eq!(
            IngestTarget::parse("https://github.com/anthropics/skills.git", &cfg).unwrap(),
            IngestTarget::GitHubRepo {
                owner: "anthropics".into(),
                repo: "skills".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse("anthropics/skills", &cfg).unwrap(),
            IngestTarget::GitHubRepo {
                owner: "anthropics".into(),
                repo: "skills".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse(
                "https://github.com/vercel-labs/agent-skills/tree/main/skills/react-best-practices",
                &cfg
            )
            .unwrap(),
            IngestTarget::GitHubTreeSubpath {
                owner: "vercel-labs".into(),
                repo: "agent-skills".into(),
                git_ref: "main".into(),
                subpath: "skills/react-best-practices".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse(
                "https://github.com/owner/repo/blob/main/skills/rust-perf/SKILL.md",
                &cfg
            )
            .unwrap(),
            IngestTarget::GitHubBlobFile {
                owner: "owner".into(),
                repo: "repo".into(),
                git_ref: "main".into(),
                path: "skills/rust-perf/SKILL.md".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse(
                "https://github.com/owner/repo/releases/download/v1.2.0/skill-pack.tar.gz",
                &cfg
            )
            .unwrap(),
            IngestTarget::GitHubReleaseArchive {
                owner: "owner".into(),
                repo: "repo".into(),
                tag: "v1.2.0".into(),
                asset: "skill-pack.tar.gz".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse("https://gist.github.com/octocat/abcdef123456", &cfg).unwrap(),
            IngestTarget::GitHubGist {
                user: Some("octocat".into()),
                gist_id: "abcdef123456".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse(
                "https://raw.githubusercontent.com/VoltAgent/awesome-design-md/main/design-md/airbnb/DESIGN.md",
                &cfg
            )
            .unwrap(),
            IngestTarget::GitHubRawFile {
                owner: "VoltAgent".into(),
                repo: "awesome-design-md".into(),
                git_ref: "main".into(),
                path: "design-md/airbnb/DESIGN.md".into(),
            }
        );
        assert_eq!(
            IngestTarget::parse("https://getdesign.md/design-md-pro", &cfg).unwrap(),
            IngestTarget::WebMarkdownDoc {
                url: "https://getdesign.md/design-md-pro".into(),
                host: "getdesign.md".into(),
                slug: "design-md-pro".into(),
            }
        );
    }

    #[test]
    fn hardened_git_command_enforces_security_flags_and_env() {
        let cmd = hardened_git_command();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for required in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "core.symlinks=false",
            "protocol.file.allow=never",
            "filter.lfs.smudge=cat",
            "filter.lfs.process=cat",
            "filter.lfs.required=false",
            "credential.helper=",
        ] {
            assert!(
                args.iter().any(|a| a == required),
                "missing hardened git arg '{required}'"
            );
        }
        let envs: HashMap<String, String> = cmd
            .get_envs()
            .filter_map(|(k, v)| {
                v.map(|val| (k.to_string_lossy().into_owned(), val.to_string_lossy().into_owned()))
            })
            .collect();
        assert_eq!(envs.get("GIT_TERMINAL_PROMPT").map(String::as_str), Some("0"));
        assert_eq!(
            envs.get("GIT_ALLOW_PROTOCOL").map(String::as_str),
            Some("https:http:ssh")
        );
    }

    #[test]
    fn safe_extract_zip_rejects_zip_slip_symlinks_and_decompression_bombs() {
        // 1. Zip-slip `../` rejection
        let tmp1 = TempDir::new().unwrap();
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut buf);
            zw.start_file("../../etc/evil", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"pwn").unwrap();
            zw.finish().unwrap();
        }
        buf.set_position(0);
        let err = safe_extract_zip(buf, tmp1.path()).unwrap_err();
        assert!(err.to_string().contains("traversal") || err.to_string().contains(".."));

        // 2. Symlink rejection in ZIP
        let tmp2 = TempDir::new().unwrap();
        let mut buf2 = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut buf2);
            zw.add_symlink("evil-link", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            zw.finish().unwrap();
        }
        buf2.set_position(0);
        let err2 = safe_extract_zip(buf2, tmp2.path()).unwrap_err();
        assert!(err2.to_string().contains("symlink"));

        // 3. Decompression bomb exceeding per-file 25 MiB cap
        let tmp3 = TempDir::new().unwrap();
        let mut buf3 = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut buf3);
            zw.start_file("huge.txt", SimpleFileOptions::default())
                .unwrap();
            let zeros = vec![b'A'; 26 * 1024 * 1024];
            zw.write_all(&zeros).unwrap();
            zw.finish().unwrap();
        }
        buf3.set_position(0);
        let err3 = safe_extract_zip(buf3, tmp3.path()).unwrap_err();
        assert!(err3.to_string().contains("uncompressed limit"));
    }

    #[test]
    fn safe_extract_tar_gz_rejects_traversal_and_symlinks() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        // 1. Symlink rejection in tar.gz
        let tmp = TempDir::new().unwrap();
        let mut gz_bytes = Vec::new();
        {
            let enc = GzEncoder::new(&mut gz_bytes, Compression::fast());
            let mut tb = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            tb.append_link(&mut header, "bad-link", "/etc/passwd")
                .unwrap();
            tb.finish().unwrap();
        }
        let err = safe_extract_tar_gz(Cursor::new(gz_bytes), tmp.path()).unwrap_err();
        assert!(err.to_string().contains("symlink"));

        // 2. Path traversal check (`sanitize_archive_rel_path`)
        assert!(sanitize_archive_rel_path("../escape.txt").is_err());
        assert!(sanitize_archive_rel_path("a/../../escape.txt").is_err());
        assert!(sanitize_archive_rel_path("C:\\Windows\\System32\\cmd.exe").is_err());
        assert!(sanitize_archive_rel_path("skills/CON.md").is_err());
    }

    #[tokio::test]
    async fn http_ingestor_conditional_304_caching_and_gist_and_tarball_fallback() {
        let server = MockServer::start().await;
        let vault_dir = TempDir::new().unwrap();

        // 1. Mock Blob file with ETag + Last-Modified + 304 on conditional re-fetch
        Mock::given(method("GET"))
            .and(path("/owner/repo/main/skills/my-skill/SKILL.md"))
            .and(|req: &wiremock::Request| {
                req.headers
                    .get("if-modified-since")
                    .and_then(|v| v.to_str().ok())
                    == Some("Wed, 21 Oct 2026 07:28:00 GMT")
            })
            .respond_with(
                ResponseTemplate::new(304)
                    .insert_header("x-ratelimit-remaining", "59")
                    .insert_header("x-ratelimit-reset", "1790000000"),
            )
            .with_priority(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/owner/repo/main/skills/my-skill/SKILL.md"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(
                        "---\nname: my-skill\ndescription: A valid reusable skill for testing conditional HTTP caching.\n---\n\n# My Skill\nBody.\n",
                    )
                    .insert_header("etag", "\"abc123\"")
                    .insert_header("last-modified", "Wed, 21 Oct 2026 07:28:00 GMT")
                    .insert_header("x-ratelimit-remaining", "58"),
            )
            .with_priority(10)
            .mount(&server)
            .await;

        // 2. Mock Gist API
        Mock::given(method("GET"))
            .and(path("/gists/deadbeef99"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": {
                    "DESIGN.md": { "content": "# Obsidian Design\nMinimal dark tokens.\n" }
                }
            })))
            .mount(&server)
            .await;

        // 3. Mock tree subpath tarball fallback (git clone to loopback wiremock fails, falls back to tarball)
        let mut tarball_bytes = Vec::new();
        {
            let enc = flate2::write::GzEncoder::new(&mut tarball_bytes, flate2::Compression::fast());
            let mut tb = tar::Builder::new(enc);
            let skill_body = b"---\nname: sub-skill\ndescription: Extracted via tarball fallback when partial git clone is unavailable.\n---\n\n# Sub Skill\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(skill_body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tb.append_data(
                &mut header,
                "owner-repo-deadbeef/skills/sub-skill/SKILL.md",
                &skill_body[..],
            )
            .unwrap();
            tb.finish().unwrap();
        }
        Mock::given(method("GET"))
            .and(path("/repos/owner/repo/tarball/feature/sub"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(tarball_bytes))
            .mount(&server)
            .await;

        let cfg = IngestConfig {
            allow_loopback_for_tests: true,
            api_base_url: server.uri(),
            raw_base_url: server.uri(),
            github_web_base_url: server.uri(),
            enterprise_hosts: Vec::new(),
        };
        let ingestor = HttpGitIngestor::new(cfg, vault_dir.path().to_path_buf(), None);

        let blob_url = format!("{}/owner/repo/blob/main/skills/my-skill/SKILL.md", server.uri());
        let first = ingestor.stage_url(&blob_url, "run-1").await.unwrap();
        assert_eq!(first.cache_status, CacheStatus::Fresh);
        assert_eq!(first.etag.as_deref(), Some("\"abc123\""));
        assert_eq!(
            first.last_modified.as_deref(),
            Some("Wed, 21 Oct 2026 07:28:00 GMT")
        );
        assert_eq!(first.rate_limit_remaining, Some(58));
        assert!(first.content_root.join("SKILL.md").is_file());
        assert!(vault_dir.path().join("ingest_cache.json").is_file());

        // Second request must send If-Modified-Since and hit 304 Not Modified!
        let second = ingestor.stage_url(&blob_url, "run-2").await.unwrap();
        assert_eq!(second.cache_status, CacheStatus::Cached304);
        assert_eq!(second.content_sha256, first.content_sha256);
        assert_eq!(second.rate_limit_remaining, Some(59));
        assert!(second.content_root.join("SKILL.md").is_file());

        // Gist ingestion
        let gist_staged = ingestor
            .stage_url("https://gist.github.com/octocat/deadbeef99", "run-gist")
            .await
            .unwrap();
        assert!(gist_staged.content_root.join("DESIGN.md").is_file());

        // Tree subpath tarball fallback (with slash in branch ref)
        let tree_url = format!("{}/owner/repo/tree/feature/sub/skills/sub-skill", server.uri());
        let tree_staged = ingestor.stage_url(&tree_url, "run-tree").await.unwrap();
        assert!(tree_staged.content_root.join("SKILL.md").is_file());
    }

    #[test]
    fn classifier_validates_skills_and_preserves_per_brand_design_slugs() {
        let tmp = TempDir::new().unwrap();

        // Multiple skills (one valid with scripts/, one invalid name & short description & long body)
        let valid_skill = tmp.path().join("skills/rust-perf");
        fs::create_dir_all(valid_skill.join("scripts")).unwrap();
        fs::write(
            valid_skill.join("SKILL.md"),
            "---\nname: rust-perf\ndescription: Optimize Rust hot paths and allocations without breaking safety invariants.\nlicense: MIT\nallowed-tools: Bash Read\ntags: [rust, perf]\n---\n\n# Rust Perf\nUse slices.\n",
        )
        .unwrap();

        let bad_skill = tmp.path().join("skills/BadName");
        fs::create_dir_all(&bad_skill).unwrap();
        let long_body = "line\n".repeat(520);
        fs::write(
            bad_skill.join("SKILL.md"),
            format!("---\nname: BadName\ndescription: short\n---\n\n{long_body}"),
        )
        .unwrap();

        // Multi-brand designs like VoltAgent/awesome-design-md
        for brand in ["airbnb", "anthropic", "stripe"] {
            let d = tmp.path().join("design-md").join(brand);
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("DESIGN.md"),
                format!("# {brand} Design System\n\nTypography and color tokens for {brand}.\n"),
            )
            .unwrap();
        }

        // Instruction file & plugin manifest
        fs::write(
            tmp.path().join("AGENTS.md"),
            "---\nname: bad-frontmatter\n---\n# Agents\nFollow rules.\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join(".claude-plugin")).unwrap();
        fs::write(
            tmp.path().join(".claude-plugin/plugin.json"),
            r#"{"name":"demo-plugin","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("mcp.json"),
            r#"{"mcpServers":{"filesystem":{"command":"npx"}}}"#,
        )
        .unwrap();

        let report = classify_staged_tree(tmp.path()).unwrap();
        assert_eq!(report.primary_kind, PrimaryArtifactKind::AgentPlugin);
        assert_eq!(report.discovered_skills.len(), 2);

        let rust_perf = report
            .discovered_skills
            .iter()
            .find(|s| s.slug == "rust-perf")
            .unwrap();
        assert!(rust_perf.validation_errors.is_empty());
        assert!(rust_perf.has_scripts);
        assert_eq!(rust_perf.allowed_tools, vec!["Bash", "Read"]);

        let bad = report
            .discovered_skills
            .iter()
            .find(|s| s.parent_dir_name == "BadName")
            .unwrap();
        assert!(!bad.validation_errors.is_empty());
        assert!(bad.validation_warnings.iter().any(|w| w.contains("short")));
        assert!(bad.validation_warnings.iter().any(|w| w.contains("> 500")));

        // All 3 brand designs have unique per-brand slugs!
        let design_slugs: Vec<&str> = report
            .discovered_designs
            .iter()
            .map(|d| d.slug.as_str())
            .collect();
        assert_eq!(design_slugs, vec!["airbnb", "anthropic", "stripe"]);

        assert_eq!(report.instruction_files.len(), 1);
        assert!(report.instruction_files[0].has_frontmatter);
        assert!(!report.instruction_files[0].validation_warnings.is_empty());

        assert_eq!(report.discovered_plugins.len(), 1);
        assert!(report.discovered_plugins[0].mcp_disabled_by_default);
        assert_eq!(
            report.discovered_plugins[0].mcp_servers,
            vec!["filesystem".to_string()]
        );
    }

    #[test]
    fn integrator_creates_project_and_global_symlinks_gemini_json_and_git_exclude() {
        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path().join("vault");
        let home_dir = tmp.path().join("home");
        let repo_dir = tmp.path().join("repo");
        let staging_dir = tmp.path().join("staging");

        fs::create_dir_all(repo_dir.join(".git/info")).unwrap();
        fs::create_dir_all(staging_dir.join("skills/rust-perf/scripts")).unwrap();
        fs::write(
            staging_dir.join("skills/rust-perf/SKILL.md"),
            "---\nname: rust-perf\ndescription: Fast Rust engineering guidance for systems developers.\n---\n\n# Rust Perf\nZero copy.\n",
        )
        .unwrap();
        fs::write(
            staging_dir.join("skills/rust-perf/scripts/check.sh"),
            "#!/bin/sh\necho ok\n",
        )
        .unwrap();

        fs::create_dir_all(staging_dir.join("design-md/airbnb")).unwrap();
        fs::write(
            staging_dir.join("design-md/airbnb/DESIGN.md"),
            "# Airbnb Design\nWarm coral palette.\n",
        )
        .unwrap();
        fs::write(staging_dir.join("AGENTS.md"), "# Repo Rules\nTest first.\n").unwrap();

        let vault = SkillVault::new(vault_root.clone()).unwrap();
        let roots = IntegrationRoots {
            vault_root: vault_root.clone(),
            home_dir: home_dir.clone(),
        };
        let req = IntegrationRequest {
            staging_dir: staging_dir.clone(),
            selected_skill_slugs: vec!["rust-perf".into()],
            selected_design_slugs: vec!["airbnb".into()],
            selected_instruction_paths: vec!["AGENTS.md".into()],
            project_repo_dir: Some(repo_dir.clone()),
            integrate_global: true,
            inject_harness_context: true,
        };

        let outcome = integrate_approved_artifacts(&vault, &roots, &req).unwrap();
        assert_eq!(outcome.integrated_skills.len(), 1);
        assert_eq!(outcome.integrated_designs.len(), 1);
        assert_eq!(outcome.integrated_instructions.len(), 1);
        assert!(outcome.gemini_skills_config_updated);
        assert!(outcome.git_exclude_updated);

        // Vault files + scripts/
        assert!(vault_root.join("skills/rust-perf/SKILL.md").is_file());
        assert!(vault_root.join("skills/rust-perf/scripts/check.sh").is_file());
        assert!(vault_root.join("designs/airbnb/DESIGN.md").is_file());

        // Project .agents/skills and per-skill .claude/skills
        let proj_agents = repo_dir.join(".agents/skills/rust-perf");
        let proj_claude = repo_dir.join(".claude/skills/rust-perf");
        assert!(proj_agents.join("SKILL.md").is_file());
        assert!(proj_claude.join("SKILL.md").is_file());
        #[cfg(unix)]
        {
            assert!(fs::symlink_metadata(&proj_agents).unwrap().file_type().is_symlink());
            assert!(fs::symlink_metadata(&proj_claude).unwrap().file_type().is_symlink());
            // Parent `.claude/skills` MUST be a real directory, not a symlink!
            assert!(!fs::symlink_metadata(repo_dir.join(".claude/skills"))
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(
                fs::read_link(&proj_claude).unwrap(),
                PathBuf::from("../../.agents/skills/rust-perf")
            );
        }

        // .harness-context & AGENTS.md
        assert!(repo_dir.join(".harness-context/rust-perf-SKILL.md").is_file());
        assert!(repo_dir.join(".harness-context/airbnb-DESIGN.md").is_file());
        assert!(repo_dir.join("AGENTS.md").is_file());

        // .git/info/exclude idempotency
        let exclude = fs::read_to_string(repo_dir.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".harness-context/"));
        assert!(exclude.contains(".harness-worktrees/"));

        // Global links & ~/.gemini/config/skills.json with absolute path (no `~`)
        assert!(home_dir.join(".agents/skills/rust-perf/SKILL.md").is_file());
        assert!(home_dir.join(".claude/skills/rust-perf/SKILL.md").is_file());
        let gemini_raw = fs::read_to_string(home_dir.join(".gemini/config/skills.json")).unwrap();
        let gemini_json: serde_json::Value = serde_json::from_str(&gemini_raw).unwrap();
        let entries = gemini_json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        let entry_path = entries[0]["path"].as_str().unwrap();
        assert!(!entry_path.contains('~'));
        assert!(Path::new(entry_path).is_absolute());
        assert_eq!(Path::new(entry_path), vault_root.join("skills/rust-perf"));

        // Re-running integration must remain idempotent and not duplicate skills.json or .git/info/exclude entries
        let outcome2 = integrate_approved_artifacts(&vault, &roots, &req).unwrap();
        assert!(!outcome2.git_exclude_updated);
        let gemini_raw2 = fs::read_to_string(home_dir.join(".gemini/config/skills.json")).unwrap();
        let gemini_json2: serde_json::Value = serde_json::from_str(&gemini_raw2).unwrap();
        assert_eq!(gemini_json2["entries"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn http_ingestor_handles_web_markdown_html_extraction_and_release_zip_suid_strip() {
        let server = MockServer::start().await;
        let doc_server = MockServer::start().await;
        let vault_dir = TempDir::new().unwrap();

        // 1. WebMarkdownDoc returning HTML (strips <script> and converts headings/paragraphs cleanly)
        Mock::given(method("GET"))
            .and(path("/docs/obsidian-theme.md"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(
                    b"<html><head><script>evil()</script><style>body{}</style></head>\
                      <body><h1>Obsidian Design</h1><p>Use 8px grid &amp; clean contrast.</p></body></html>"
                        .to_vec(),
                    "text/html; charset=utf-8",
                ),
            )
            .mount(&doc_server)
            .await;

        // 2. GitHubReleaseArchive returning .zip with SUID bit (0o4755)
        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut zip_buf);
            let opts = SimpleFileOptions::default().unix_permissions(0o104755);
            zw.start_file("skills/pack-skill/SKILL.md", opts).unwrap();
            zw.write_all(
                b"---\nname: pack-skill\ndescription: Skill packed inside a GitHub release zip archive.\n---\n\n# Pack Skill\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        Mock::given(method("GET"))
            .and(path("/owner/repo/releases/download/v1.0.0/pack.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_buf.into_inner()))
            .mount(&server)
            .await;

        let cfg = IngestConfig {
            allow_loopback_for_tests: true,
            api_base_url: server.uri(),
            raw_base_url: server.uri(),
            github_web_base_url: server.uri(),
            enterprise_hosts: Vec::new(),
        };
        let ingestor = HttpGitIngestor::new(cfg, vault_dir.path().to_path_buf(), None);

        // WebMarkdownDoc test
        let doc_url = format!("{}/docs/obsidian-theme.md", doc_server.uri());
        let doc_staged = ingestor.stage_url(&doc_url, "run-web").await.unwrap();
        let extracted_md =
            fs::read_to_string(doc_staged.content_root.join("obsidian-theme.md")).unwrap();
        assert!(extracted_md.contains("# Obsidian Design"));
        assert!(extracted_md.contains("Use 8px grid & clean contrast."));
        assert!(!extracted_md.contains("evil()"));

        // Release archive test + SUID strip verification
        let rel_url = format!("{}/owner/repo/releases/download/v1.0.0/pack.zip", server.uri());
        let rel_staged = ingestor.stage_url(&rel_url, "run-zip").await.unwrap();
        let extracted_skill = rel_staged.content_root.join("skills/pack-skill/SKILL.md");
        assert!(extracted_skill.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&extracted_skill).unwrap().permissions().mode();
            assert_eq!(mode & 0o7000, 0, "SUID/SGID/sticky bits must be stripped");
        }
    }
}
