use crate::core::redactor::SecretRedactor;
use crate::core::ExecutionTarget;
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

const INDEX_FILE_NAME: &str = "index.json";
const SOURCES_FILE_NAME: &str = "sources.json";
const INDEX_VERSION: u32 = 1;
const CONTEXT_DIR_NAME: &str = ".harness-context";
const CONTEXT_HEADER: &str =
    "Read and strictly follow all files in .harness-context/ before making changes.\n\n";

/// Classification of an entry stored in the Skill/Design/Research Vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultKind {
    Skill,
    Design,
    Research,
}

/// Index metadata for a single Vault item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItemMeta {
    pub name: String,
    pub kind: VaultKind,
    pub tags: Vec<String>,
    pub description: String,
    pub rel_path: String,
    pub updated_at: String,
}

/// Full Vault item including its markdown content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItem {
    pub meta: VaultItemMeta,
    pub content: String,
}

/// Persistent catalog written to `<vault_root>/index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VaultIndex {
    pub version: u32,
    pub items: Vec<VaultItemMeta>,
}

/// Normalized GitHub or local git repository target parsed from user input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedGitHubRepo {
    pub raw_input: String,
    pub source_id: String,
    pub repo_url: String,
    pub branch: Option<String>,
    pub subpath: Option<String>,
}

/// Persistent subscription metadata stored in `<vault_root>/sources.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubVaultSource {
    pub id: String,
    pub repo_url: String,
    pub subpath: Option<String>,
    pub branch: Option<String>,
    pub local_clone_dir: String,
    pub last_synced_at: String,
    pub imported_refs: Vec<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub rate_limit_remaining: Option<u64>,
}

/// Per-repository outcome returned by bulk GitHub Vault import or sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubImportItemResult {
    pub repo_input: String,
    pub repo_url: String,
    pub source_id: String,
    pub ok: bool,
    pub action: String,
    pub imported_count: usize,
    pub imported_items: Vec<VaultItemMeta>,
    pub error: Option<String>,
}

/// Aggregate result returned by bulk GitHub Vault import or sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubBulkImportResponse {
    pub results: Vec<GitHubImportItemResult>,
    pub total_imported: usize,
    pub sources: Vec<GitHubVaultSource>,
}

/// Parses bulk repository inputs (newlines, commas, or whitespace; ignoring blank lines
/// and `#` comment lines) into deduplicated [`ParsedGitHubRepo`] descriptors.
pub fn parse_github_repo_inputs(raw_text: &str) -> Vec<ParsedGitHubRepo> {
    let mut parsed = Vec::new();
    let mut seen_ids = HashSet::new();

    for line in raw_text.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }

        for raw_token in trimmed_line.split(|c: char| c == ',' || c.is_whitespace()) {
            let token = raw_token.trim_matches(|c| c == '"' || c == '\'' || c == '`');
            if token.is_empty() {
                continue;
            }
            if token.starts_with('#') {
                break;
            }

            if let Some(repo) = parse_single_github_repo(token) {
                if seen_ids.insert(repo.source_id.clone()) {
                    parsed.push(repo);
                }
            }
        }
    }

    parsed
}

fn parse_single_github_repo(token: &str) -> Option<ParsedGitHubRepo> {
    if token.starts_with("file://") {
        let path_part = token
            .trim_start_matches("file://")
            .trim_end_matches(['/', '\\']);
        let leaf = path_part
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("local-repo");
        let clean = leaf.strip_suffix(".git").unwrap_or(leaf);
        let mut source_id = SkillVault::sanitize_slug(clean);
        if source_id.is_empty() {
            source_id = "local-repo".to_string();
        }
        return Some(ParsedGitHubRepo {
            raw_input: token.to_string(),
            source_id,
            repo_url: token.to_string(),
            branch: None,
            subpath: None,
        });
    }

    let local_path = Path::new(token);
    if local_path.join(".git").exists() {
        let leaf = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("local-repo");
        let clean = leaf.strip_suffix(".git").unwrap_or(leaf);
        let mut source_id = SkillVault::sanitize_slug(clean);
        if source_id.is_empty() {
            source_id = "local-repo".to_string();
        }
        return Some(ParsedGitHubRepo {
            raw_input: token.to_string(),
            source_id,
            repo_url: token.to_string(),
            branch: None,
            subpath: None,
        });
    }

    let cleaned = token
        .split('#')
        .next()
        .unwrap_or(token)
        .split('?')
        .next()
        .unwrap_or(token)
        .trim_end_matches('/');

    let github_prefixes = [
        "https://github.com/",
        "http://github.com/",
        "https://www.github.com/",
        "http://www.github.com/",
        "github.com/",
        "www.github.com/",
        "git@github.com:",
    ];

    for prefix in github_prefixes {
        if let Some(rest) = strip_prefix_ascii_case(cleaned, prefix) {
            let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
            if parts.len() < 2 {
                return None;
            }
            let owner = parts[0];
            let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
            if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
                return None;
            }

            let (branch, subpath) = if parts.len() >= 4 && parts[2].eq_ignore_ascii_case("tree") {
                let b = parts[3].to_string();
                let sub = if parts.len() > 4 {
                    Some(parts[4..].join("/"))
                } else {
                    None
                };
                (Some(b), sub)
            } else {
                (None, None)
            };

            let source_id = match &subpath {
                Some(sub) => SkillVault::sanitize_slug(&format!("{owner}-{repo}-{sub}")),
                None => SkillVault::sanitize_slug(&format!("{owner}-{repo}")),
            };
            if source_id.is_empty() {
                return None;
            }

            return Some(ParsedGitHubRepo {
                raw_input: token.to_string(),
                source_id,
                repo_url: format!("https://github.com/{owner}/{repo}.git"),
                branch,
                subpath,
            });
        }
    }

    // `owner/repo` shorthand (avoid treating arbitrary URLs or filesystem paths as shorthand).
    if !cleaned.contains("://")
        && !cleaned.contains('\\')
        && !cleaned.contains(':')
        && !cleaned.starts_with('/')
        && !cleaned.starts_with('.')
    {
        let parts: Vec<&str> = cleaned.split('/').collect();
        if parts.len() == 2 {
            let owner = parts[0];
            let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
            if is_valid_github_segment(owner) && is_valid_github_segment(repo) {
                let source_id = SkillVault::sanitize_slug(&format!("{owner}-{repo}"));
                if !source_id.is_empty() {
                    return Some(ParsedGitHubRepo {
                        raw_input: token.to_string(),
                        source_id,
                        repo_url: format!("https://github.com/{owner}/{repo}.git"),
                        branch: None,
                        subpath: None,
                    });
                }
            }
        }
    }

    None
}

fn strip_prefix_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() {
        return None;
    }
    let (head, tail) = input.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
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

/// Mechanism used to materialize a Vault file inside `<repo_dir>/.harness-context/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionMethod {
    Symlink,
    HardLink,
    Copy,
    ScpUpload,
}

/// Target SSH connection parameters for remote Vault injection and research syncing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshEndpoint {
    pub host: String,
    pub user: String,
    pub port: u16,
    pub key_path: Option<PathBuf>,
}

/// Transport abstraction for remote directory creation and file uploads over SSH/SCP.
pub trait RemoteTransfer: Send + Sync {
    fn mkdir_p(&self, endpoint: &SshEndpoint, remote_dir: &str) -> Result<()>;
    fn upload_file(&self, endpoint: &SshEndpoint, local_src: &Path, remote_dst: &str) -> Result<()>;
}

/// Builds the argument list passed to `scp` for uploading `local_src` to `remote_dst`.
pub fn build_scp_args(endpoint: &SshEndpoint, local_src: &Path, remote_dst: &str) -> Vec<String> {
    let mut args = vec!["-P".to_string(), endpoint.port.to_string()];
    append_common_ssh_args(&mut args, endpoint);
    args.push(local_src.to_string_lossy().into_owned());
    args.push(format!("{}@{}:{}", endpoint.user, endpoint.host, remote_dst));
    args
}

fn append_common_ssh_args(args: &mut Vec<String>, endpoint: &SshEndpoint) {
    if let Some(key_path) = &endpoint.key_path {
        args.push("-i".to_string());
        args.push(key_path.to_string_lossy().into_owned());
    }
    args.push("-o".to_string());
    args.push("BatchMode=yes".to_string());
    args.push("-o".to_string());
    args.push("ConnectTimeout=10".to_string());
}

fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

/// OpenSSH CLI-backed [`RemoteTransfer`] implementation using `ssh` and `scp`.
#[derive(Debug, Default, Clone, Copy)]
pub struct OpenSshTransfer;

impl RemoteTransfer for OpenSshTransfer {
    fn mkdir_p(&self, endpoint: &SshEndpoint, remote_dir: &str) -> Result<()> {
        let mut args = vec!["-p".to_string(), endpoint.port.to_string()];
        append_common_ssh_args(&mut args, endpoint);
        args.push(format!("{}@{}", endpoint.user, endpoint.host));
        args.push(format!("mkdir -p {}", shell_single_quote(remote_dir)));

        let output = Command::new("ssh")
            .args(&args)
            .output()
            .with_context(|| format!("failed to execute ssh mkdir -p for {remote_dir}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!(
                "ssh mkdir -p '{}' failed on {}@{}:{}: {}",
                remote_dir,
                endpoint.user,
                endpoint.host,
                endpoint.port,
                stderr.trim()
            ));
        }

        Ok(())
    }

    fn upload_file(&self, endpoint: &SshEndpoint, local_src: &Path, remote_dst: &str) -> Result<()> {
        let args = build_scp_args(endpoint, local_src, remote_dst);
        let output = Command::new("scp").args(&args).output().with_context(|| {
            format!(
                "failed to execute scp upload {} -> {}@{}:{}",
                local_src.display(),
                endpoint.user,
                endpoint.host,
                remote_dst
            )
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!(
                "scp upload '{}' -> '{}@{}:{}' failed: {}",
                local_src.display(),
                endpoint.user,
                endpoint.host,
                remote_dst,
                stderr.trim()
            ));
        }

        Ok(())
    }
}

/// Record of a Vault file injected into a target repository context directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InjectedFile {
    pub name: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub method: InjectionMethod,
}

/// Abstract storage and repo-injection contract for the Skill/Design/Research Vault.
pub trait VaultStore: Send + Sync {
    fn list(&self) -> Result<Vec<VaultItemMeta>>;
    fn get(&self, kind: VaultKind, name: &str) -> Result<VaultItem>;
    fn upsert(
        &self,
        kind: VaultKind,
        name: &str,
        tags: Vec<String>,
        description: String,
        content: String,
    ) -> Result<VaultItemMeta>;
    fn delete(&self, kind: VaultKind, name: &str) -> Result<()>;
    fn rebuild_index(&self) -> Result<VaultIndex>;
    fn inject_into_repo(&self, names: &[String], repo_dir: &Path) -> Result<Vec<InjectedFile>>;
    fn inject_into_target(
        &self,
        names: &[String],
        target: &ExecutionTarget,
    ) -> Result<Vec<InjectedFile>>;
}

/// Local filesystem-backed Vault storing skills, design systems, and research notes.
pub struct SkillVault {
    pub root_dir: PathBuf,
    lock: RwLock<()>,
    transfer: Arc<dyn RemoteTransfer>,
    redactor: RwLock<Arc<SecretRedactor>>,
}

impl fmt::Debug for SkillVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SkillVault")
            .field("root_dir", &self.root_dir)
            .finish_non_exhaustive()
    }
}

impl SkillVault {
    /// Creates or opens a Vault at `root_dir`, ensuring subdirectories and `index.json` exist.
    pub fn new(root_dir: PathBuf) -> Result<Self> {
        Self::with_transfer(root_dir, Arc::new(OpenSshTransfer))
    }

    /// Creates or opens a Vault at `root_dir` using a custom [`RemoteTransfer`] implementation.
    pub fn with_transfer(root_dir: PathBuf, transfer: Arc<dyn RemoteTransfer>) -> Result<Self> {
        Self::with_transfer_and_redactor(
            root_dir,
            transfer,
            Arc::new(SecretRedactor::new_empty()),
        )
    }

    /// Creates or opens a Vault at `root_dir` using a custom [`RemoteTransfer`] and [`SecretRedactor`].
    pub fn with_transfer_and_redactor(
        root_dir: PathBuf,
        transfer: Arc<dyn RemoteTransfer>,
        redactor: Arc<SecretRedactor>,
    ) -> Result<Self> {
        fs::create_dir_all(root_dir.join("skills"))
            .with_context(|| format!("failed to create skills dir under {}", root_dir.display()))?;
        fs::create_dir_all(root_dir.join("designs"))
            .with_context(|| format!("failed to create designs dir under {}", root_dir.display()))?;
        fs::create_dir_all(root_dir.join("research")).with_context(|| {
            format!("failed to create research dir under {}", root_dir.display())
        })?;

        let vault = Self {
            root_dir,
            lock: RwLock::new(()),
            transfer,
            redactor: RwLock::new(redactor),
        };

        if !vault.index_path().exists() {
            vault.rebuild_index()?;
        }

        Ok(vault)
    }

    /// Attaches a shared [`SecretRedactor`] used to scrub research markdown before persistence or SCP upload.
    pub fn set_redactor(&self, redactor: Arc<SecretRedactor>) {
        if let Ok(mut guard) = self.redactor.write() {
            *guard = redactor;
        }
    }

    fn current_redactor(&self) -> Arc<SecretRedactor> {
        self.redactor
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(SecretRedactor::new_empty()))
    }

    /// Opens the Vault at the default `~/.harness/vault` location.
    pub fn default_location() -> Result<Self> {
        Self::new(crate::core::harness_home_dir().join("vault"))
    }

    /// Normalizes an arbitrary name into a lowercase slug containing ASCII alphanumerics,
    /// `-`, and `_`, collapsing invalid characters to `-` and trimming leading/trailing `-`.
    pub fn sanitize_slug(raw: &str) -> String {
        let mut slug = String::with_capacity(raw.len());
        let mut last_was_dash = false;

        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                last_was_dash = false;
            } else if ch == '_' {
                slug.push('_');
                last_was_dash = false;
            } else if !last_was_dash {
                slug.push('-');
                last_was_dash = true;
            }
        }

        slug.trim_matches('-').to_string()
    }

    /// Saves clean research markdown to `<workdir>/research/<sanitized_slug>.md`
    /// and optionally registers it in the Vault under `VaultKind::Research`.
    pub fn save_research_markdown(
        &self,
        workdir: &Path,
        slug: &str,
        markdown: &str,
        also_add_to_vault: bool,
    ) -> Result<PathBuf> {
        let sanitized_slug = Self::sanitize_slug(slug);
        if sanitized_slug.is_empty() {
            return Err(anyhow!("invalid research slug: name cannot be empty"));
        }

        let research_dir = workdir.join("research");
        fs::create_dir_all(&research_dir).with_context(|| {
            format!(
                "failed to create research directory {}",
                research_dir.display()
            )
        })?;

        let scrubbed_markdown = self.current_redactor().scrub_str(markdown);
        let dest_path = research_dir.join(format!("{sanitized_slug}.md"));
        write_atomic(&dest_path, scrubbed_markdown.as_bytes())?;

        if also_add_to_vault {
            self.upsert(
                VaultKind::Research,
                &sanitized_slug,
                vec!["research".to_string()],
                format!("Deep research: {sanitized_slug}"),
                scrubbed_markdown,
            )?;
        }

        Ok(dest_path)
    }

    /// Saves research markdown to a local or remote SSH execution target's `research/` folder,
    /// optionally registering it in the local Vault under `VaultKind::Research`.
    pub fn save_research_to_target(
        &self,
        target: &ExecutionTarget,
        slug: &str,
        markdown: &str,
        also_add_to_vault: bool,
    ) -> Result<String> {
        match target {
            ExecutionTarget::Local { workdir } => {
                let path =
                    self.save_research_markdown(workdir, slug, markdown, also_add_to_vault)?;
                Ok(path.to_string_lossy().into_owned())
            }
            ExecutionTarget::SshRemote {
                host,
                user,
                port,
                key_path,
                remote_workdir,
                ..
            } => {
                let sanitized_slug = Self::sanitize_slug(slug);
                if sanitized_slug.is_empty() {
                    return Err(anyhow!("invalid research slug: name cannot be empty"));
                }

                let scrubbed_markdown = self.current_redactor().scrub_str(markdown);
                let (local_src, temp_file): (PathBuf, Option<PathBuf>) = if also_add_to_vault {
                    self.upsert(
                        VaultKind::Research,
                        &sanitized_slug,
                        vec!["research".to_string()],
                        format!("Deep research: {sanitized_slug}"),
                        scrubbed_markdown,
                    )?;
                    (
                        self.disk_path_for(VaultKind::Research, &sanitized_slug),
                        None,
                    )
                } else {
                    let tmp = std::env::temp_dir().join(format!(
                        "ai-harness-research-{}-{}.md",
                        sanitized_slug,
                        Uuid::new_v4()
                    ));
                    fs::write(&tmp, scrubbed_markdown.as_bytes()).with_context(|| {
                        format!("failed to write temporary research file {}", tmp.display())
                    })?;
                    (tmp.clone(), Some(tmp))
                };

                let endpoint = SshEndpoint {
                    host: host.clone(),
                    user: user.clone(),
                    port: *port,
                    key_path: key_path.clone(),
                };
                let trimmed_workdir = remote_workdir.trim_end_matches('/');
                let remote_research_dir = format!("{trimmed_workdir}/research");
                let remote_dst = format!("{remote_research_dir}/{sanitized_slug}.md");

                let sync_res = (|| -> Result<()> {
                    self.transfer.mkdir_p(&endpoint, &remote_research_dir)?;
                    self.transfer
                        .upload_file(&endpoint, &local_src, &remote_dst)?;
                    Ok(())
                })();

                if let Some(tmp) = temp_file {
                    let _ = fs::remove_file(tmp);
                }

                sync_res?;
                Ok(format!("ssh://{user}@{host}:{remote_dst}"))
            }
        }
    }

    fn resolve_injection_entries(
        &self,
        index: &VaultIndex,
        names: &[String],
    ) -> Vec<(String, PathBuf, String)> {
        let mut resolved = Vec::new();
        let mut seen_filenames: HashSet<String> = HashSet::new();

        for requested in names {
            let matches = Self::resolve_matches(index, requested);
            if matches.is_empty() {
                continue;
            }

            for item in matches {
                let source = self.root_dir.join(&item.rel_path);
                if !source.is_file() {
                    continue;
                }

                let dest_filename = match item.kind {
                    VaultKind::Skill => format!("{}-SKILL.md", item.name),
                    VaultKind::Design => format!("{}-DESIGN.md", item.name),
                    VaultKind::Research => format!("{}.md", item.name),
                };

                if !seen_filenames.insert(dest_filename.clone()) {
                    continue;
                }

                resolved.push((item.name.clone(), source, dest_filename));
            }
        }

        resolved
    }

    fn index_path(&self) -> PathBuf {
        self.root_dir.join(INDEX_FILE_NAME)
    }

    fn sources_path(&self) -> PathBuf {
        self.root_dir.join(SOURCES_FILE_NAME)
    }

    fn repos_dir(&self) -> PathBuf {
        self.root_dir.join("repos")
    }

    fn read_sources_unlocked(&self) -> Result<Vec<GitHubVaultSource>> {
        let path = self.sources_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read github sources {}", path.display()))?;
        let sources: Vec<GitHubVaultSource> = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse github sources {}", path.display()))?;
        Ok(sources)
    }

    fn write_sources_unlocked(&self, sources: &[GitHubVaultSource]) -> Result<()> {
        let serialized = serde_json::to_string_pretty(sources)
            .context("failed to serialize github vault sources")?;
        write_atomic(&self.sources_path(), serialized.as_bytes())
    }

    /// Lists all subscribed GitHub / git repository sources persisted in `sources.json`.
    pub fn list_github_sources(&self) -> Result<Vec<GitHubVaultSource>> {
        let _guard = self
            .lock
            .read()
            .map_err(|_| anyhow!("vault lock poisoned"))?;
        self.read_sources_unlocked()
    }

    /// Updates HTTP cache & rate-limit metadata (`etag`, `last_modified`, `rate_limit_remaining`)
    /// for a matching source in `<vault_root>/sources.json`. Creates an entry if `source_id`
    /// is non-empty and not yet tracked.
    pub fn upsert_github_source_http_meta(
        &self,
        source_id: &str,
        repo_url: &str,
        etag: Option<String>,
        last_modified: Option<String>,
        rate_limit_remaining: Option<u64>,
    ) -> Result<()> {
        let trimmed_id = source_id.trim();
        if trimmed_id.is_empty() {
            return Ok(());
        }
        let _guard = self
            .lock
            .write()
            .map_err(|_| anyhow!("vault lock poisoned"))?;
        let mut sources = self.read_sources_unlocked().unwrap_or_default();
        if let Some(slot) = sources
            .iter_mut()
            .find(|s| s.id == trimmed_id || s.repo_url == repo_url)
        {
            if etag.is_some() {
                slot.etag = etag;
            }
            if last_modified.is_some() {
                slot.last_modified = last_modified;
            }
            if rate_limit_remaining.is_some() {
                slot.rate_limit_remaining = rate_limit_remaining;
            }
            slot.last_synced_at = now_rfc3339();
        } else {
            sources.push(GitHubVaultSource {
                id: trimmed_id.to_string(),
                repo_url: repo_url.to_string(),
                subpath: None,
                branch: None,
                local_clone_dir: String::new(),
                last_synced_at: now_rfc3339(),
                imported_refs: Vec::new(),
                etag,
                last_modified,
                rate_limit_remaining,
            });
            sources.sort_by(|a, b| a.id.cmp(&b.id));
        }
        self.write_sources_unlocked(&sources)
    }

    /// Removes a subscribed source from `sources.json` and deletes its local clone directory if present.
    pub fn remove_github_source(&self, source_id: &str) -> Result<Vec<GitHubVaultSource>> {
        let trimmed = source_id.trim();
        if trimmed.is_empty()
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed == "."
            || trimmed == ".."
        {
            return Err(anyhow!("invalid GitHub source id: '{source_id}'"));
        }

        let updated = {
            let _guard = self
                .lock
                .write()
                .map_err(|_| anyhow!("vault lock poisoned"))?;
            let mut sources = self.read_sources_unlocked()?;
            sources.retain(|s| s.id != trimmed);
            self.write_sources_unlocked(&sources)?;
            sources
        };

        let clone_dir = self.repos_dir().join(trimmed);
        if clone_dir.exists() {
            remove_dir_all_force(&clone_dir)?;
        }

        Ok(updated)
    }

    /// Parses one or more GitHub URLs / `owner/repo` shorthands / local git paths, clones or
    /// pulls each repository under `<vault_root>/repos/<source_id>`, discovers skill/design files,
    /// and upserts them into the Vault.
    pub fn import_github_repos(&self, raw_input: &str) -> Result<GitHubBulkImportResponse> {
        let parsed = parse_github_repo_inputs(raw_input);
        if parsed.is_empty() {
            return Err(anyhow!(
                "Provide at least one GitHub repository URL (e.g. https://github.com/owner/repo or owner/repo)"
            ));
        }

        self.import_parsed_repos(&parsed)
    }

    /// Re-pulls and re-imports all saved sources in `sources.json`.
    pub fn sync_github_sources(&self) -> Result<GitHubBulkImportResponse> {
        let saved = self.list_github_sources()?;
        if saved.is_empty() {
            return Ok(GitHubBulkImportResponse {
                results: Vec::new(),
                total_imported: 0,
                sources: Vec::new(),
            });
        }

        let parsed: Vec<ParsedGitHubRepo> = saved
            .into_iter()
            .map(|src| ParsedGitHubRepo {
                raw_input: src.repo_url.clone(),
                source_id: src.id,
                repo_url: src.repo_url,
                branch: src.branch,
                subpath: src.subpath,
            })
            .collect();

        self.import_parsed_repos(&parsed)
    }

    fn import_parsed_repos(&self, parsed: &[ParsedGitHubRepo]) -> Result<GitHubBulkImportResponse> {
        let mut results = Vec::with_capacity(parsed.len());
        let mut total_imported = 0usize;

        for repo in parsed {
            match self.import_single_parsed_repo(repo) {
                Ok((item_result, source_entry)) => {
                    total_imported += item_result.imported_count;
                    results.push(item_result);

                    let _guard = self
                        .lock
                        .write()
                        .map_err(|_| anyhow!("vault lock poisoned"))?;
                    let mut sources = self.read_sources_unlocked().unwrap_or_default();
                    if let Some(slot) = sources.iter_mut().find(|s| s.id == source_entry.id) {
                        *slot = source_entry;
                    } else {
                        sources.push(source_entry);
                    }
                    sources.sort_by(|a, b| a.id.cmp(&b.id));
                    self.write_sources_unlocked(&sources)?;
                }
                Err(err) => {
                    results.push(GitHubImportItemResult {
                        repo_input: repo.raw_input.clone(),
                        repo_url: repo.repo_url.clone(),
                        source_id: repo.source_id.clone(),
                        ok: false,
                        action: "failed".to_string(),
                        imported_count: 0,
                        imported_items: Vec::new(),
                        error: Some(format!("{err:#}")),
                    });
                }
            }
        }

        let sources = self.list_github_sources()?;
        Ok(GitHubBulkImportResponse {
            results,
            total_imported,
            sources,
        })
    }

    fn import_single_parsed_repo(
        &self,
        repo: &ParsedGitHubRepo,
    ) -> Result<(GitHubImportItemResult, GitHubVaultSource)> {
        fs::create_dir_all(self.repos_dir()).with_context(|| {
            format!(
                "failed to create repos dir {}",
                self.repos_dir().display()
            )
        })?;

        let clone_dir = self.repos_dir().join(&repo.source_id);
        let action = clone_or_pull_repo(repo, &clone_dir)?;

        let scan_root = match &repo.subpath {
            Some(sub) => clone_dir.join(sub),
            None => clone_dir.clone(),
        };
        if !scan_root.exists() {
            return Err(anyhow!(
                "subpath '{}' does not exist in '{}'",
                repo.subpath.as_deref().unwrap_or(""),
                repo.repo_url
            ));
        }

        let discovered = discover_repo_vault_files(&clone_dir, &scan_root, &repo.source_id)?;
        let mut imported_items = Vec::with_capacity(discovered.len());
        let mut imported_refs = Vec::with_capacity(discovered.len());

        for entry in discovered {
            let content = fs::read_to_string(&entry.path).with_context(|| {
                format!("failed to read discovered file {}", entry.path.display())
            })?;
            let meta = extract_vault_metadata(
                entry.kind,
                &entry.path,
                &content,
                &repo.source_id,
                entry.is_root_fallback,
            );
            let upserted = self.upsert(
                entry.kind,
                &meta.slug,
                meta.tags,
                meta.description,
                content,
            )?;
            let kind_prefix = match upserted.kind {
                VaultKind::Skill => "skills",
                VaultKind::Design => "designs",
                VaultKind::Research => "research",
            };
            imported_refs.push(format!("{kind_prefix}/{}", upserted.name));
            imported_items.push(upserted);
        }

        let source_entry = GitHubVaultSource {
            id: repo.source_id.clone(),
            repo_url: repo.repo_url.clone(),
            subpath: repo.subpath.clone(),
            branch: repo.branch.clone(),
            local_clone_dir: clone_dir.to_string_lossy().into_owned(),
            last_synced_at: now_rfc3339(),
            imported_refs,
            etag: None,
            last_modified: None,
            rate_limit_remaining: None,
        };

        let result = GitHubImportItemResult {
            repo_input: repo.raw_input.clone(),
            repo_url: repo.repo_url.clone(),
            source_id: repo.source_id.clone(),
            ok: true,
            action,
            imported_count: imported_items.len(),
            imported_items,
            error: None,
        };

        Ok((result, source_entry))
    }

    fn rel_path_for(kind: VaultKind, slug: &str) -> String {
        match kind {
            VaultKind::Skill => format!("skills/{slug}/SKILL.md"),
            VaultKind::Design => format!("designs/{slug}/DESIGN.md"),
            VaultKind::Research => format!("research/{slug}.md"),
        }
    }

    fn disk_path_for(&self, kind: VaultKind, slug: &str) -> PathBuf {
        match kind {
            VaultKind::Skill => self.root_dir.join("skills").join(slug).join("SKILL.md"),
            VaultKind::Design => self.root_dir.join("designs").join(slug).join("DESIGN.md"),
            VaultKind::Research => self.root_dir.join("research").join(format!("{slug}.md")),
        }
    }

    fn read_index_unlocked(&self) -> Result<VaultIndex> {
        let path = self.index_path();
        if !path.exists() {
            return Ok(VaultIndex {
                version: INDEX_VERSION,
                items: Vec::new(),
            });
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read vault index {}", path.display()))?;
        let mut index: VaultIndex = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse vault index {}", path.display()))?;
        if index.version == 0 {
            index.version = INDEX_VERSION;
        }
        Ok(index)
    }

    fn write_index_unlocked(&self, index: &VaultIndex) -> Result<()> {
        let serialized =
            serde_json::to_string_pretty(index).context("failed to serialize vault index")?;
        write_atomic(&self.index_path(), serialized.as_bytes())
    }

    fn resolve_matches<'a>(index: &'a VaultIndex, query: &str) -> Vec<&'a VaultItemMeta> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        let lower = trimmed.to_ascii_lowercase();
        let (kind_filter, bare_query) = if let Some(rest) = lower.strip_prefix("skills/") {
            (Some(VaultKind::Skill), rest)
        } else if let Some(rest) = lower.strip_prefix("designs/") {
            (Some(VaultKind::Design), rest)
        } else if let Some(rest) = lower.strip_prefix("research/") {
            (Some(VaultKind::Research), rest)
        } else {
            (None, lower.as_str())
        };

        let bare_slug = Self::sanitize_slug(bare_query);

        index
            .items
            .iter()
            .filter(|item| {
                if let Some(expected_kind) = kind_filter {
                    if item.kind != expected_kind {
                        return false;
                    }
                }
                item.name.eq_ignore_ascii_case(bare_query)
                    || (!bare_slug.is_empty() && item.name == bare_slug)
                    || item.rel_path.eq_ignore_ascii_case(trimmed)
            })
            .collect()
    }
}

impl VaultStore for SkillVault {
    fn list(&self) -> Result<Vec<VaultItemMeta>> {
        let _guard = self
            .lock
            .read()
            .map_err(|_| anyhow!("vault lock poisoned"))?;
        Ok(self.read_index_unlocked()?.items)
    }

    fn get(&self, kind: VaultKind, name: &str) -> Result<VaultItem> {
        let slug = Self::sanitize_slug(name);
        if slug.is_empty() {
            return Err(anyhow!("invalid vault item name: cannot be empty"));
        }

        let _guard = self
            .lock
            .read()
            .map_err(|_| anyhow!("vault lock poisoned"))?;
        let index = self.read_index_unlocked()?;

        let existing_meta = index
            .items
            .into_iter()
            .find(|item| item.kind == kind && item.name == slug);

        let disk_path = match &existing_meta {
            Some(meta) => self.root_dir.join(&meta.rel_path),
            None => self.disk_path_for(kind, &slug),
        };

        let content = fs::read_to_string(&disk_path).with_context(|| {
            format!(
                "failed to read {:?} '{}' at {}",
                kind,
                slug,
                disk_path.display()
            )
        })?;

        let meta = existing_meta.unwrap_or_else(|| VaultItemMeta {
            name: slug.clone(),
            kind,
            tags: Vec::new(),
            description: String::new(),
            rel_path: Self::rel_path_for(kind, &slug),
            updated_at: file_mtime_rfc3339(&disk_path),
        });

        Ok(VaultItem { meta, content })
    }

    fn upsert(
        &self,
        kind: VaultKind,
        name: &str,
        tags: Vec<String>,
        description: String,
        content: String,
    ) -> Result<VaultItemMeta> {
        let slug = Self::sanitize_slug(name);
        if slug.is_empty() {
            return Err(anyhow!("invalid vault item name: cannot be empty"));
        }

        let _guard = self
            .lock
            .write()
            .map_err(|_| anyhow!("vault lock poisoned"))?;

        let disk_path = self.disk_path_for(kind, &slug);
        write_atomic(&disk_path, content.as_bytes())?;

        let meta = VaultItemMeta {
            name: slug.clone(),
            kind,
            tags,
            description,
            rel_path: Self::rel_path_for(kind, &slug),
            updated_at: now_rfc3339(),
        };

        let mut index = self.read_index_unlocked().unwrap_or(VaultIndex {
            version: INDEX_VERSION,
            items: Vec::new(),
        });

        if let Some(slot) = index
            .items
            .iter_mut()
            .find(|item| item.kind == kind && item.name == slug)
        {
            *slot = meta.clone();
        } else {
            index.items.push(meta.clone());
        }

        sort_items(&mut index.items);
        index.version = INDEX_VERSION;
        self.write_index_unlocked(&index)?;

        Ok(meta)
    }

    fn delete(&self, kind: VaultKind, name: &str) -> Result<()> {
        let slug = Self::sanitize_slug(name);
        if slug.is_empty() {
            return Err(anyhow!("invalid vault item name: cannot be empty"));
        }

        let _guard = self
            .lock
            .write()
            .map_err(|_| anyhow!("vault lock poisoned"))?;

        let mut index = self.read_index_unlocked()?;

        let mut candidate_paths = vec![self.disk_path_for(kind, &slug)];
        if let Some(meta) = index
            .items
            .iter()
            .find(|item| item.kind == kind && item.name == slug)
        {
            let indexed_path = self.root_dir.join(&meta.rel_path);
            if !candidate_paths.contains(&indexed_path) {
                candidate_paths.push(indexed_path);
            }
        }

        for path in candidate_paths {
            if fs::symlink_metadata(&path).is_ok() {
                fs::remove_file(&path).with_context(|| {
                    format!("failed to remove vault item file {}", path.display())
                })?;
                if matches!(kind, VaultKind::Skill | VaultKind::Design) {
                    if let Some(parent) = path.parent() {
                        let _ = fs::remove_dir(parent);
                    }
                }
            }
        }

        index
            .items
            .retain(|item| !(item.kind == kind && item.name == slug));
        index.version = INDEX_VERSION;
        self.write_index_unlocked(&index)?;

        Ok(())
    }

    fn rebuild_index(&self) -> Result<VaultIndex> {
        let _guard = self
            .lock
            .write()
            .map_err(|_| anyhow!("vault lock poisoned"))?;

        let previous = self
            .read_index_unlocked()
            .unwrap_or_else(|_| VaultIndex::default());
        let mut previous_map: HashMap<(u8, String), VaultItemMeta> = previous
            .items
            .into_iter()
            .map(|item| ((kind_rank(item.kind), item.name.clone()), item))
            .collect();

        let mut scanned: HashMap<(u8, String), VaultItemMeta> = HashMap::new();

        scan_folder_kind(
            &self.root_dir.join("skills"),
            VaultKind::Skill,
            "SKILL.md",
            "skills",
            &mut previous_map,
            &mut scanned,
        )?;
        scan_folder_kind(
            &self.root_dir.join("designs"),
            VaultKind::Design,
            "DESIGN.md",
            "designs",
            &mut previous_map,
            &mut scanned,
        )?;
        scan_research_kind(
            &self.root_dir.join("research"),
            &mut previous_map,
            &mut scanned,
        )?;

        let mut items: Vec<VaultItemMeta> = scanned.into_values().collect();
        sort_items(&mut items);

        let rebuilt = VaultIndex {
            version: INDEX_VERSION,
            items,
        };
        self.write_index_unlocked(&rebuilt)?;

        Ok(rebuilt)
    }

    fn inject_into_repo(&self, names: &[String], repo_dir: &Path) -> Result<Vec<InjectedFile>> {
        let _guard = self
            .lock
            .read()
            .map_err(|_| anyhow!("vault lock poisoned"))?;

        let context_dir = repo_dir.join(CONTEXT_DIR_NAME);
        fs::create_dir_all(&context_dir).with_context(|| {
            format!(
                "failed to create context directory {}",
                context_dir.display()
            )
        })?;

        let index = self.read_index_unlocked()?;
        let entries = self.resolve_injection_entries(&index, names);
        let mut injected = Vec::with_capacity(entries.len());

        for (name, source, dest_filename) in entries {
            let destination = context_dir.join(dest_filename);
            let method = link_or_copy_file(&source, &destination)?;
            injected.push(InjectedFile {
                name,
                source,
                destination,
                method,
            });
        }

        Ok(injected)
    }

    fn inject_into_target(
        &self,
        names: &[String],
        target: &ExecutionTarget,
    ) -> Result<Vec<InjectedFile>> {
        match target {
            ExecutionTarget::Local { workdir } => self.inject_into_repo(names, workdir),
            ExecutionTarget::SshRemote {
                host,
                user,
                port,
                key_path,
                remote_workdir,
                ..
            } => {
                let _guard = self
                    .lock
                    .read()
                    .map_err(|_| anyhow!("vault lock poisoned"))?;

                let index = self.read_index_unlocked()?;
                let entries = self.resolve_injection_entries(&index, names);
                if entries.is_empty() {
                    return Ok(Vec::new());
                }

                let remote_context_dir = format!(
                    "{}/{}",
                    remote_workdir.trim_end_matches('/'),
                    CONTEXT_DIR_NAME
                );
                let endpoint = SshEndpoint {
                    host: host.clone(),
                    user: user.clone(),
                    port: *port,
                    key_path: key_path.clone(),
                };

                self.transfer.mkdir_p(&endpoint, &remote_context_dir)?;

                let mut injected = Vec::with_capacity(entries.len());
                for (name, source, dest_filename) in entries {
                    let remote_dst = format!("{remote_context_dir}/{dest_filename}");
                    self.transfer
                        .upload_file(&endpoint, &source, &remote_dst)?;
                    injected.push(InjectedFile {
                        name,
                        source,
                        destination: PathBuf::from(remote_dst),
                        method: InjectionMethod::ScpUpload,
                    });
                }

                Ok(injected)
            }
        }
    }
}

/// Prepends the `.harness-context/` instruction header only when context files were injected,
/// always preserving `prompt` 100% verbatim.
pub fn format_prompt_with_context(prompt: &str, injected: &[InjectedFile]) -> String {
    if injected.is_empty() {
        prompt.to_string()
    } else {
        format!("{CONTEXT_HEADER}{prompt}")
    }
}

fn scan_folder_kind(
    base_dir: &Path,
    kind: VaultKind,
    entry_filename: &str,
    rel_prefix: &str,
    previous_map: &mut HashMap<(u8, String), VaultItemMeta>,
    scanned: &mut HashMap<(u8, String), VaultItemMeta>,
) -> Result<()> {
    if !base_dir.is_dir() {
        return Ok(());
    }

    for entry in fs::read_dir(base_dir)
        .with_context(|| format!("failed to scan vault dir {}", base_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let target_file = path.join(entry_filename);
        if !target_file.is_file() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let slug = SkillVault::sanitize_slug(dir_name);
        if slug.is_empty() {
            continue;
        }

        let key = (kind_rank(kind), slug.clone());
        let rel_path = format!("{rel_prefix}/{dir_name}/{entry_filename}");
        let meta = build_rebuilt_meta(
            previous_map.remove(&key),
            slug,
            kind,
            rel_path,
            &target_file,
        );
        scanned.insert(key, meta);
    }

    Ok(())
}

fn scan_research_kind(
    base_dir: &Path,
    previous_map: &mut HashMap<(u8, String), VaultItemMeta>,
    scanned: &mut HashMap<(u8, String), VaultItemMeta>,
) -> Result<()> {
    if !base_dir.is_dir() {
        return Ok(());
    }

    for entry in fs::read_dir(base_dir)
        .with_context(|| format!("failed to scan research dir {}", base_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_md = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
        if !is_md {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = path.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        let slug = SkillVault::sanitize_slug(stem);
        if slug.is_empty() {
            continue;
        }

        let key = (kind_rank(VaultKind::Research), slug.clone());
        let rel_path = format!("research/{file_name}");
        let meta = build_rebuilt_meta(
            previous_map.remove(&key),
            slug,
            VaultKind::Research,
            rel_path,
            &path,
        );
        scanned.insert(key, meta);
    }

    Ok(())
}

fn build_rebuilt_meta(
    prev: Option<VaultItemMeta>,
    slug: String,
    kind: VaultKind,
    rel_path: String,
    disk_path: &Path,
) -> VaultItemMeta {
    match prev {
        Some(existing) => VaultItemMeta {
            name: slug,
            kind,
            tags: existing.tags,
            description: existing.description,
            rel_path,
            updated_at: existing.updated_at,
        },
        None => VaultItemMeta {
            name: slug,
            kind,
            tags: Vec::new(),
            description: String::new(),
            rel_path,
            updated_at: file_mtime_rfc3339(disk_path),
        },
    }
}

fn link_or_copy_file(src: &Path, dst: &Path) -> Result<InjectionMethod> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.is_dir() {
            fs::remove_dir(dst)
                .with_context(|| format!("failed to remove existing directory {}", dst.display()))?;
        } else {
            fs::remove_file(dst)
                .with_context(|| format!("failed to remove existing file {}", dst.display()))?;
        }
    }

    let abs_src = if src.is_absolute() {
        src.to_path_buf()
    } else {
        std::env::current_dir()
            .context("failed to resolve current working directory")?
            .join(src)
    };

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&abs_src, dst).with_context(|| {
            format!(
                "failed to create symlink {} -> {}",
                dst.display(),
                abs_src.display()
            )
        })?;
        Ok(InjectionMethod::Symlink)
    }

    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(&abs_src, dst).is_ok() {
            return Ok(InjectionMethod::Symlink);
        }
        if fs::hard_link(&abs_src, dst).is_ok() {
            return Ok(InjectionMethod::HardLink);
        }
        fs::copy(&abs_src, dst).with_context(|| {
            format!(
                "failed to copy {} to {} after symlink and hard_link fallbacks failed",
                abs_src.display(),
                dst.display()
            )
        })?;
        Ok(InjectionMethod::Copy)
    }

    #[cfg(not(any(unix, windows)))]
    {
        fs::copy(&abs_src, dst).with_context(|| {
            format!("failed to copy {} to {}", abs_src.display(), dst.display())
        })?;
        Ok(InjectionMethod::Copy)
    }
}

pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory {}", parent.display()))?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vault_file");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", Uuid::new_v4()));

    fs::write(&tmp_path, contents)
        .with_context(|| format!("failed to write temporary file {}", tmp_path.display()))?;

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "failed to atomically move {} to {}",
                tmp_path.display(),
                path.display()
            )
        });
    }

    Ok(())
}

fn kind_rank(kind: VaultKind) -> u8 {
    match kind {
        VaultKind::Skill => 0,
        VaultKind::Design => 1,
        VaultKind::Research => 2,
    }
}

fn sort_items(items: &mut [VaultItemMeta]) {
    items.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn file_mtime_rfc3339(path: &Path) -> String {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|time| DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(|_| now_rfc3339())
}

const SKIP_SCAN_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    ".next",
    "vendor",
    ".venv",
    "__pycache__",
];

const EXCLUDED_DOC_NAMES: &[&str] = &[
    "readme.md",
    "license.md",
    "changelog.md",
    "contributing.md",
];

const FALLBACK_ROOT_FILES: &[&str] = &[
    "agents.md",
    "claude.md",
    ".cursorrules",
    "copilot-instructions.md",
];

struct DiscoveredVaultFile {
    kind: VaultKind,
    path: PathBuf,
    is_root_fallback: bool,
}

struct ExtractedVaultMeta {
    slug: String,
    tags: Vec<String>,
    description: String,
}

struct ParsedFrontmatter {
    name: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    body_start_offset: usize,
}

fn git_command() -> Command {
    let mut cmd = Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_git(args: &[&str]) -> Result<()> {
    let output = git_command()
        .args(args)
        .output()
        .with_context(|| format!("failed to execute git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(anyhow!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            detail
        ));
    }
    Ok(())
}

fn clone_or_pull_repo(repo: &ParsedGitHubRepo, clone_dir: &Path) -> Result<String> {
    if clone_dir.join(".git").exists() {
        let dir_str = clone_dir.to_string_lossy().into_owned();
        if run_git(&["-C", &dir_str, "pull", "--ff-only"]).is_err() {
            run_git(&["-C", &dir_str, "fetch", "--depth", "1"])?;
            run_git(&["-C", &dir_str, "reset", "--hard", "FETCH_HEAD"])?;
        }
        return Ok("updated".to_string());
    }

    if clone_dir.exists() {
        remove_dir_all_force(clone_dir)?;
    }

    let dir_str = clone_dir.to_string_lossy().into_owned();
    let mut args = vec!["clone", "--depth", "1"];
    if let Some(branch) = &repo.branch {
        args.push("--branch");
        args.push(branch.as_str());
    }
    args.push(repo.repo_url.as_str());
    args.push(&dir_str);

    run_git(&args)?;
    Ok("cloned".to_string())
}

fn discover_repo_vault_files(
    clone_dir: &Path,
    scan_root: &Path,
    _source_id: &str,
) -> Result<Vec<DiscoveredVaultFile>> {
    let mut found = Vec::new();
    walk_repo_dir(clone_dir, scan_root, &mut found)?;
    found.sort_by(|a, b| a.path.cmp(&b.path));

    if found.is_empty() {
        if let Ok(entries) = fs::read_dir(scan_root) {
            let root_files: Vec<(String, PathBuf)> = entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .filter_map(|p| {
                    let lower = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_ascii_lowercase());
                    lower.map(|l| (l, p))
                })
                .collect();

            for target_name in FALLBACK_ROOT_FILES {
                if let Some((_, path)) = root_files
                    .iter()
                    .find(|(lower, _)| lower == target_name)
                    .cloned()
                {
                    found.push(DiscoveredVaultFile {
                        kind: VaultKind::Skill,
                        path,
                        is_root_fallback: true,
                    });
                    break;
                }
            }
        }
    }

    Ok(found)
}

fn walk_repo_dir(
    clone_dir: &Path,
    dir: &Path,
    out: &mut Vec<DiscoveredVaultFile>,
) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("failed to scan repo directory {}", dir.display()))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            let dir_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if SKIP_SCAN_DIRS
                .iter()
                .any(|skip| dir_name.eq_ignore_ascii_case(skip))
            {
                continue;
            }
            walk_repo_dir(clone_dir, &path, out)?;
            continue;
        }

        if !path.is_file() {
            continue;
        }

        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower_name = file_name.to_ascii_lowercase();

        if lower_name == "skill.md" {
            out.push(DiscoveredVaultFile {
                kind: VaultKind::Skill,
                path,
                is_root_fallback: false,
            });
            continue;
        }

        if lower_name == "design.md" {
            out.push(DiscoveredVaultFile {
                kind: VaultKind::Design,
                path,
                is_root_fallback: false,
            });
            continue;
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let rel_parent = path
            .parent()
            .and_then(|p| p.strip_prefix(clone_dir).ok());
        let has_ancestor = |candidates: &[&str]| -> bool {
            rel_parent.is_some_and(|rel| {
                rel.components().any(|comp| {
                    comp.as_os_str()
                        .to_str()
                        .is_some_and(|seg| candidates.iter().any(|c| seg.eq_ignore_ascii_case(c)))
                })
            })
        };

        if (ext == "md" || ext == "mdc")
            && has_ancestor(&["skills", "rules", "prompts"])
            && !EXCLUDED_DOC_NAMES.contains(&lower_name.as_str())
        {
            out.push(DiscoveredVaultFile {
                kind: VaultKind::Skill,
                path,
                is_root_fallback: false,
            });
            continue;
        }

        if ext == "md"
            && has_ancestor(&["designs", "design-systems"])
            && lower_name != "readme.md"
        {
            out.push(DiscoveredVaultFile {
                kind: VaultKind::Design,
                path,
                is_root_fallback: false,
            });
        }
    }

    Ok(())
}

fn extract_vault_metadata(
    _kind: VaultKind,
    path: &Path,
    content: &str,
    source_id: &str,
    is_root_fallback: bool,
) -> ExtractedVaultMeta {
    let fm = parse_yaml_frontmatter(content);

    let mut slug = if is_root_fallback {
        fm.name
            .as_deref()
            .map(SkillVault::sanitize_slug)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| source_id.to_string())
    } else {
        let fm_slug = fm
            .name
            .as_deref()
            .map(SkillVault::sanitize_slug)
            .filter(|s| !s.is_empty());

        if let Some(s) = fm_slug {
            s
        } else {
            let lower_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase())
                .unwrap_or_default();
            let raw_candidate = if lower_name == "skill.md" || lower_name == "design.md" {
                path.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or(source_id)
            } else {
                path.file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or(source_id)
            };
            SkillVault::sanitize_slug(raw_candidate)
        }
    };

    if slug.is_empty()
        || matches!(
            slug.as_str(),
            "skill" | "design" | "index" | "agents" | "claude"
        )
    {
        slug = source_id.to_string();
    }

    let body = &content[fm.body_start_offset..];
    let raw_description = fm
        .description
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| extract_description_from_body(body));
    let description = truncate_cleanly(raw_description.trim(), 140);

    let mut tags = Vec::new();
    let mut seen_tags = HashSet::new();
    for tag in ["github", source_id]
        .into_iter()
        .map(str::to_string)
        .chain(fm.tags)
    {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen_tags.insert(key) {
            tags.push(trimmed.to_string());
        }
    }

    ExtractedVaultMeta {
        slug,
        tags,
        description,
    }
}

fn parse_yaml_frontmatter(raw: &str) -> ParsedFrontmatter {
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
        return ParsedFrontmatter {
            name: None,
            description: None,
            tags: Vec::new(),
            body_start_offset: 0,
        };
    };

    let mut yaml_end_rel: Option<usize> = None;
    let mut body_rel: usize = 0;
    let mut cursor = 0usize;

    for segment in after_open.split_inclusive('\n') {
        let trimmed = segment.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            yaml_end_rel = Some(cursor);
            body_rel = cursor + segment.len();
            break;
        }
        cursor += segment.len();
    }

    let Some(end_rel) = yaml_end_rel else {
        return ParsedFrontmatter {
            name: None,
            description: None,
            tags: Vec::new(),
            body_start_offset: 0,
        };
    };

    let yaml_block = &after_open[..end_rel];
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut in_tags_list = false;

    for line in yaml_block.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }

        if in_tags_list {
            if let Some(item_raw) = trimmed_start.strip_prefix('-') {
                let item = unquote_yaml_scalar(item_raw.trim());
                if !item.is_empty() {
                    tags.push(item);
                }
                continue;
            }
            in_tags_list = false;
        }

        if let Some((raw_key, raw_val)) = line.split_once(':') {
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            match key.as_str() {
                "name" => {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        name = Some(clean);
                    }
                }
                "description" => {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        description = Some(clean);
                    }
                }
                "tags" => {
                    if val.is_empty() {
                        in_tags_list = true;
                    } else if val.starts_with('[') && val.ends_with(']') {
                        let inner = &val[1..val.len() - 1];
                        for part in inner.split(',') {
                            let item = unquote_yaml_scalar(part.trim());
                            if !item.is_empty() {
                                tags.push(item);
                            }
                        }
                    } else {
                        for part in val.split(',') {
                            let item = unquote_yaml_scalar(part.trim());
                            if !item.is_empty() {
                                tags.push(item);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    ParsedFrontmatter {
        name,
        description,
        tags,
        body_start_offset: offset + body_rel,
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

fn extract_description_from_body(body: &str) -> String {
    let mut in_code_block = false;
    let mut first_prose: Option<String> = None;

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block || trimmed.is_empty() {
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            continue;
        }
        if trimmed.starts_with("<!--") {
            continue;
        }

        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            if !heading.is_empty() {
                return heading.to_string();
            }
            continue;
        }

        if first_prose.is_none() {
            first_prose = Some(trimmed.to_string());
        }
    }

    first_prose.unwrap_or_default()
}

fn truncate_cleanly(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = input.chars().take(keep).collect();
    format!("{}...", prefix.trim_end())
}

fn remove_dir_all_force(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            #[cfg(windows)]
            {
                clear_readonly_recursive(path);
                if fs::remove_dir_all(path).is_ok() {
                    return Ok(());
                }
            }
            Err(first_err)
                .with_context(|| format!("failed to remove directory {}", path.display()))
        }
    }
}

#[cfg(windows)]
fn clear_readonly_recursive(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    clear_readonly_recursive(&entry.path());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn vault_upsert_get_list_delete_and_index_persistence() {
        let tmp = TempDir::new().expect("temp dir");
        let vault_root = tmp.path().to_path_buf();

        let vault = SkillVault::new(vault_root.clone()).expect("init vault");
        assert!(vault_root.join("skills").is_dir());
        assert!(vault_root.join("designs").is_dir());
        assert!(vault_root.join("research").is_dir());
        assert!(vault_root.join("index.json").is_file());

        let skill_meta = vault
            .upsert(
                VaultKind::Skill,
                "Next.js App Router",
                vec!["frontend".into(), "react".into()],
                "App Router conventions".into(),
                "# Next.js Skill\nUse server components.".into(),
            )
            .expect("upsert skill");
        assert_eq!(skill_meta.name, "next-js-app-router");
        assert_eq!(skill_meta.rel_path, "skills/next-js-app-router/SKILL.md");

        let design_meta = vault
            .upsert(
                VaultKind::Design,
                "minimal-saas",
                vec!["ui".into()],
                "Clean SaaS design tokens".into(),
                "# Minimal SaaS\nSpacing 8px grid.".into(),
            )
            .expect("upsert design");
        assert_eq!(design_meta.rel_path, "designs/minimal-saas/DESIGN.md");

        let research_meta = vault
            .upsert(
                VaultKind::Research,
                "auth_comparison",
                vec!["security".into()],
                "OAuth vs Passkeys".into(),
                "# Auth Notes\nPrefer WebAuthn.".into(),
            )
            .expect("upsert research");
        assert_eq!(research_meta.rel_path, "research/auth_comparison.md");

        // Re-open vault from disk to verify index.json persistence.
        let reopened = SkillVault::new(vault_root.clone()).expect("reopen vault");
        let items = reopened.list().expect("list items");
        assert_eq!(items.len(), 3);

        let got_skill = reopened
            .get(VaultKind::Skill, "next-js-app-router")
            .expect("get skill");
        assert_eq!(got_skill.meta.tags, vec!["frontend", "react"]);
        assert_eq!(got_skill.content, "# Next.js Skill\nUse server components.");

        let got_design = reopened
            .get(VaultKind::Design, "minimal-saas")
            .expect("get design");
        assert_eq!(got_design.content, "# Minimal SaaS\nSpacing 8px grid.");

        // Delete design and verify removal from disk and persisted index.
        reopened
            .delete(VaultKind::Design, "minimal-saas")
            .expect("delete design");
        assert!(!vault_root.join("designs/minimal-saas/DESIGN.md").exists());
        assert!(reopened.get(VaultKind::Design, "minimal-saas").is_err());

        let reopened_after_delete = SkillVault::new(vault_root).expect("reopen after delete");
        let remaining = reopened_after_delete.list().expect("list remaining");
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|m| m.name != "minimal-saas"));

        // Verify rebuild_index preserves metadata on existing items.
        let rebuilt = reopened_after_delete
            .rebuild_index()
            .expect("rebuild index");
        assert_eq!(rebuilt.items.len(), 2);
        let rebuilt_skill = rebuilt
            .items
            .iter()
            .find(|m| m.name == "next-js-app-router")
            .expect("rebuilt skill");
        assert_eq!(rebuilt_skill.tags, vec!["frontend", "react"]);
        assert_eq!(rebuilt_skill.description, "App Router conventions");
    }

    #[test]
    fn vault_inject_into_repo_links_skill_and_design_without_collision() {
        let vault_dir = TempDir::new().expect("vault temp dir");
        let repo_dir = TempDir::new().expect("repo temp dir");

        let vault = SkillVault::new(vault_dir.path().to_path_buf()).expect("init vault");

        let skill_content = "# Shared Skill\nAlways write strict types.";
        let design_content = "# Shared Design\nUse monochrome palette.";

        vault
            .upsert(
                VaultKind::Skill,
                "shared-guide",
                vec!["ts".into()],
                "TypeScript strictness".into(),
                skill_content.into(),
            )
            .expect("upsert skill");
        vault
            .upsert(
                VaultKind::Design,
                "shared-guide",
                vec!["design".into()],
                "Monochrome design".into(),
                design_content.into(),
            )
            .expect("upsert design");

        let requested = vec![
            "skills/shared-guide".to_string(),
            "designs/shared-guide".to_string(),
            "nonexistent-hallucinated-skill".to_string(),
        ];

        let injected = vault
            .inject_into_repo(&requested, repo_dir.path())
            .expect("inject into repo");
        assert_eq!(injected.len(), 2);

        let context_dir = repo_dir.path().join(".harness-context");
        let expected_skill_dst = context_dir.join("shared-guide-SKILL.md");
        let expected_design_dst = context_dir.join("shared-guide-DESIGN.md");

        assert!(expected_skill_dst.exists());
        assert!(expected_design_dst.exists());
        assert_eq!(
            fs::read_to_string(&expected_skill_dst).expect("read skill"),
            skill_content
        );
        assert_eq!(
            fs::read_to_string(&expected_design_dst).expect("read design"),
            design_content
        );

        // Re-running injection must remain idempotent.
        let injected_again = vault
            .inject_into_repo(&requested, repo_dir.path())
            .expect("re-inject into repo");
        assert_eq!(injected_again.len(), 2);
        assert_eq!(
            fs::read_to_string(&expected_skill_dst).expect("read skill after reinject"),
            skill_content
        );
        assert_eq!(
            fs::read_to_string(&expected_design_dst).expect("read design after reinject"),
            design_content
        );
    }

    #[test]
    fn vault_prompt_context_header_preserves_verbatim_prompt() {
        let verbatim_prompt =
            "  Refactor `src/api/client.ts` carefully!\n\nKeep all TODO(user) comments & exact spacing.  \n";

        // Empty injected list -> exact prompt untouched.
        assert_eq!(
            format_prompt_with_context(verbatim_prompt, &[]),
            verbatim_prompt
        );

        let injected = vec![InjectedFile {
            name: "nextjs-app-router".into(),
            source: PathBuf::from("/vault/skills/nextjs-app-router/SKILL.md"),
            destination: PathBuf::from("/repo/.harness-context/nextjs-app-router-SKILL.md"),
            method: InjectionMethod::Symlink,
        }];

        let formatted = format_prompt_with_context(verbatim_prompt, &injected);
        let prefix =
            "Read and strictly follow all files in .harness-context/ before making changes.\n\n";
        assert_eq!(formatted.strip_prefix(prefix), Some(verbatim_prompt));
    }

    #[test]
    fn vault_save_research_markdown_writes_to_workdir_and_vault() {
        let vault_dir = TempDir::new().expect("vault temp dir");
        let workdir = TempDir::new().expect("workdir temp dir");

        let vault = SkillVault::new(vault_dir.path().to_path_buf()).expect("init vault");
        let markdown = "# Deep Research: Local SQLite\n\nUse WAL mode for concurrency.\n";

        let saved_path = vault
            .save_research_markdown(workdir.path(), "Local SQLite!!", markdown, true)
            .expect("save research with vault");

        assert_eq!(
            saved_path,
            workdir.path().join("research").join("local-sqlite.md")
        );
        assert_eq!(
            fs::read_to_string(&saved_path).expect("read saved workdir research"),
            markdown
        );

        let vault_item = vault
            .get(VaultKind::Research, "local-sqlite")
            .expect("get research from vault");
        assert_eq!(vault_item.content, markdown);
        assert_eq!(vault_item.meta.tags, vec!["research"]);
        assert_eq!(vault_item.meta.description, "Deep research: local-sqlite");

        // Saving without adding to vault writes only to workdir.
        let local_only_path = vault
            .save_research_markdown(workdir.path(), "Scratch Notes", "# Scratch", false)
            .expect("save research local only");
        assert_eq!(
            fs::read_to_string(&local_only_path).expect("read local only research"),
            "# Scratch"
        );
        assert!(vault.get(VaultKind::Research, "scratch-notes").is_err());
    }

    #[derive(Default)]
    struct MockRemoteTransfer {
        mkdir_calls: std::sync::Mutex<Vec<(SshEndpoint, String)>>,
        upload_calls: std::sync::Mutex<Vec<(SshEndpoint, PathBuf, String, String)>>,
    }

    impl RemoteTransfer for MockRemoteTransfer {
        fn mkdir_p(&self, endpoint: &SshEndpoint, remote_dir: &str) -> Result<()> {
            self.mkdir_calls
                .lock()
                .expect("mkdir lock")
                .push((endpoint.clone(), remote_dir.to_string()));
            Ok(())
        }

        fn upload_file(
            &self,
            endpoint: &SshEndpoint,
            local_src: &Path,
            remote_dst: &str,
        ) -> Result<()> {
            let content = fs::read_to_string(local_src).with_context(|| {
                format!("mock failed to read local source {}", local_src.display())
            })?;
            self.upload_calls.lock().expect("upload lock").push((
                endpoint.clone(),
                local_src.to_path_buf(),
                remote_dst.to_string(),
                content,
            ));
            Ok(())
        }
    }

    #[test]
    fn vault_inject_into_ssh_target_uploads_via_scp_without_collision() {
        let vault_dir = TempDir::new().expect("vault temp dir");
        let transfer = Arc::new(MockRemoteTransfer::default());
        let vault = SkillVault::with_transfer(vault_dir.path().to_path_buf(), transfer.clone())
            .expect("init vault");

        let skill_content = "# Shared Skill\nAlways validate inputs.";
        let design_content = "# Shared Design\nHigh-contrast dark mode.";

        vault
            .upsert(
                VaultKind::Skill,
                "shared-guide",
                vec!["rust".into()],
                "Rust guidelines".into(),
                skill_content.into(),
            )
            .expect("upsert skill");
        vault
            .upsert(
                VaultKind::Design,
                "shared-guide",
                vec!["ui".into()],
                "Dark mode design".into(),
                design_content.into(),
            )
            .expect("upsert design");

        let ssh_target = ExecutionTarget::SshRemote {
            host_id: "prod-worker".into(),
            host: "10.0.0.42".into(),
            user: "deploy".into(),
            port: 2222,
            key_path: Some(PathBuf::from("/keys/id_ed25519")),
            remote_workdir: "/home/deploy/project/".into(),
            remote_profiles_root: "/home/deploy/.harness-profiles".into(),
        };

        let requested = vec![
            "skills/shared-guide".to_string(),
            "designs/shared-guide".to_string(),
            "missing-skill".to_string(),
        ];

        let injected = vault
            .inject_into_target(&requested, &ssh_target)
            .expect("inject into ssh target");
        assert_eq!(injected.len(), 2);
        assert!(injected
            .iter()
            .all(|f| f.method == InjectionMethod::ScpUpload));
        assert_eq!(
            injected[0].destination,
            PathBuf::from("/home/deploy/project/.harness-context/shared-guide-SKILL.md")
        );
        assert_eq!(
            injected[1].destination,
            PathBuf::from("/home/deploy/project/.harness-context/shared-guide-DESIGN.md")
        );

        let mkdirs = transfer.mkdir_calls.lock().expect("mkdir lock");
        assert_eq!(mkdirs.len(), 1);
        assert_eq!(mkdirs[0].1, "/home/deploy/project/.harness-context");
        assert_eq!(mkdirs[0].0.port, 2222);

        let uploads = transfer.upload_calls.lock().expect("upload lock");
        assert_eq!(uploads.len(), 2);
        assert_eq!(
            uploads[0].2,
            "/home/deploy/project/.harness-context/shared-guide-SKILL.md"
        );
        assert_eq!(uploads[0].3, skill_content);
        assert_eq!(
            uploads[1].2,
            "/home/deploy/project/.harness-context/shared-guide-DESIGN.md"
        );
        assert_eq!(uploads[1].3, design_content);
    }

    #[test]
    fn vault_save_research_to_ssh_target_syncs_and_registers_in_vault() {
        let vault_dir = TempDir::new().expect("vault temp dir");
        let transfer = Arc::new(MockRemoteTransfer::default());
        let vault = SkillVault::with_transfer(vault_dir.path().to_path_buf(), transfer.clone())
            .expect("init vault");

        let ssh_target = ExecutionTarget::SshRemote {
            host_id: "linux-box".into(),
            host: "192.168.1.50".into(),
            user: "ubuntu".into(),
            port: 22,
            key_path: None,
            remote_workdir: "/srv/app/".into(),
            remote_profiles_root: "/home/ubuntu/.harness-profiles".into(),
        };

        let markdown = "# Remote Findings\n\nUse async I/O.\n";
        let remote_url = vault
            .save_research_to_target(&ssh_target, "Remote Findings!!", markdown, true)
            .expect("save research to ssh target");

        assert_eq!(
            remote_url,
            "ssh://ubuntu@192.168.1.50:/srv/app/research/remote-findings.md"
        );

        let vault_item = vault
            .get(VaultKind::Research, "remote-findings")
            .expect("registered in local vault");
        assert_eq!(vault_item.content, markdown);
        assert_eq!(vault_item.meta.tags, vec!["research"]);

        {
            let mkdirs = transfer.mkdir_calls.lock().expect("mkdir lock");
            assert_eq!(mkdirs.len(), 1);
            assert_eq!(mkdirs[0].1, "/srv/app/research");

            let uploads = transfer.upload_calls.lock().expect("upload lock");
            assert_eq!(uploads.len(), 1);
            assert_eq!(uploads[0].2, "/srv/app/research/remote-findings.md");
            assert_eq!(uploads[0].3, markdown);
        }

        // Also test without registering in vault (uses temp file and cleans up).
        let temp_only_url = vault
            .save_research_to_target(&ssh_target, "Ephemeral Note", "# Ephemeral", false)
            .expect("save ephemeral research to ssh target");
        assert_eq!(
            temp_only_url,
            "ssh://ubuntu@192.168.1.50:/srv/app/research/ephemeral-note.md"
        );
        assert!(vault.get(VaultKind::Research, "ephemeral-note").is_err());

        let uploads = transfer.upload_calls.lock().expect("upload lock");
        assert_eq!(uploads.len(), 2);
        assert_eq!(uploads[1].3, "# Ephemeral");
        assert!(
            !uploads[1].1.exists(),
            "temporary upload file must be cleaned up"
        );
    }

    #[test]
    fn build_scp_args_includes_port_and_identity_file() {
        let with_key = SshEndpoint {
            host: "worker.internal".into(),
            user: "runner".into(),
            port: 2222,
            key_path: Some(PathBuf::from("/home/user/.ssh/worker_key")),
        };
        let args = build_scp_args(
            &with_key,
            Path::new("/tmp/SKILL.md"),
            "/srv/repo/.harness-context/rust-SKILL.md",
        );
        assert_eq!(
            args,
            vec![
                "-P",
                "2222",
                "-i",
                "/home/user/.ssh/worker_key",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "/tmp/SKILL.md",
                "runner@worker.internal:/srv/repo/.harness-context/rust-SKILL.md",
            ]
        );

        let without_key = SshEndpoint {
            host: "worker.internal".into(),
            user: "runner".into(),
            port: 22,
            key_path: None,
        };
        let args_no_key = build_scp_args(
            &without_key,
            Path::new("/tmp/DESIGN.md"),
            "/srv/repo/.harness-context/ui-DESIGN.md",
        );
        assert_eq!(
            args_no_key,
            vec![
                "-P",
                "22",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "/tmp/DESIGN.md",
                "runner@worker.internal:/srv/repo/.harness-context/ui-DESIGN.md",
            ]
        );
    }

    #[test]
    fn parse_github_repo_inputs_handles_urls_shorthand_tree_paths_and_dedup() {
        let temp_repo = TempDir::new().expect("temp repo");
        fs::create_dir_all(temp_repo.path().join(".git")).expect("create .git dir");
        let local_path_str = temp_repo.path().to_string_lossy().into_owned();

        let raw = format!(
            "# Leading comment\n\
             \n\
             https://github.com/anthropics/skills, https://github.com/anthropics/skills.git\n\
             anthropics/skills\n\
             https://github.com/vercel-labs/agent-skills/tree/main\n\
             https://github.com/vercel-labs/agent-skills/tree/main/skills/react-best-practices\n\
             shadcn-ui/ui\n\
             file:///tmp/my-local-skills.git\n\
             {local_path_str}\n"
        );

        let parsed = parse_github_repo_inputs(&raw);
        assert_eq!(parsed.len(), 6);

        assert_eq!(parsed[0].source_id, "anthropics-skills");
        assert_eq!(
            parsed[0].repo_url,
            "https://github.com/anthropics/skills.git"
        );
        assert_eq!(parsed[0].branch, None);
        assert_eq!(parsed[0].subpath, None);

        assert_eq!(parsed[1].source_id, "vercel-labs-agent-skills");
        assert_eq!(
            parsed[1].repo_url,
            "https://github.com/vercel-labs/agent-skills.git"
        );
        assert_eq!(parsed[1].branch.as_deref(), Some("main"));
        assert_eq!(parsed[1].subpath, None);

        assert_eq!(
            parsed[2].source_id,
            "vercel-labs-agent-skills-skills-react-best-practices"
        );
        assert_eq!(parsed[2].branch.as_deref(), Some("main"));
        assert_eq!(
            parsed[2].subpath.as_deref(),
            Some("skills/react-best-practices")
        );

        assert_eq!(parsed[3].source_id, "shadcn-ui-ui");
        assert_eq!(parsed[3].repo_url, "https://github.com/shadcn-ui/ui.git");

        assert_eq!(parsed[4].source_id, "my-local-skills");
        assert_eq!(parsed[4].repo_url, "file:///tmp/my-local-skills.git");

        assert_eq!(parsed[5].repo_url, local_path_str);
    }

    fn run_test_git(repo_dir: &Path, args: &[&str]) {
        let output = git_command()
            .current_dir(repo_dir)
            .args(args)
            .output()
            .expect("spawn git in test");
        assert!(
            output.status.success(),
            "git {:?} failed: stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn vault_import_github_repos_clones_discovers_skills_designs_and_syncs_updates() {
        let tmp = TempDir::new().expect("temp dir");
        let source_repo = tmp.path().join("awesome-skills");
        let vault_root = tmp.path().join("vault");
        fs::create_dir_all(source_repo.join("skills/rust-perf")).expect("create skill dir");
        fs::create_dir_all(source_repo.join("designs/dark-ui")).expect("create design dir");

        fs::write(
            source_repo.join("skills/rust-perf/SKILL.md"),
            "---\nname: rust-perf\ndescription: Zero-allocation Rust hot-path patterns\ntags: [rust, performance]\n---\n\n# Rust Performance\nUse slices and iterators.\n",
        )
        .expect("write rust-perf skill");
        fs::write(
            source_repo.join("designs/dark-ui/DESIGN.md"),
            "# Dark UI System\n\nHigh contrast obsidian palette with 8px spacing.\n",
        )
        .expect("write dark-ui design");

        run_test_git(&source_repo, &["init"]);
        run_test_git(&source_repo, &["add", "."]);
        run_test_git(
            &source_repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "Initial skills and designs",
            ],
        );

        let vault = SkillVault::new(vault_root.clone()).expect("init vault");
        let source_repo_str = source_repo.to_string_lossy().into_owned();
        let invalid_local = format!("file://{}/does-not-exist-repo", tmp.path().display());
        let batch_input = format!("{source_repo_str}\n{invalid_local}\n");

        let import_resp = vault
            .import_github_repos(&batch_input)
            .expect("import github repos");

        assert_eq!(import_resp.results.len(), 2);
        assert!(import_resp.results[0].ok);
        assert_eq!(import_resp.results[0].action, "cloned");
        assert_eq!(import_resp.results[0].imported_count, 2);
        assert!(!import_resp.results[1].ok);
        assert_eq!(import_resp.results[1].action, "failed");
        assert!(import_resp.results[1].error.is_some());
        assert_eq!(import_resp.total_imported, 2);
        assert_eq!(import_resp.sources.len(), 1);
        assert_eq!(import_resp.sources[0].id, "awesome-skills");

        let items = vault.list().expect("list vault items");
        assert_eq!(items.len(), 2);

        let rust_skill = vault
            .get(VaultKind::Skill, "rust-perf")
            .expect("get imported rust-perf skill");
        assert_eq!(
            rust_skill.meta.description,
            "Zero-allocation Rust hot-path patterns"
        );
        assert_eq!(
            rust_skill.meta.tags,
            vec!["github", "awesome-skills", "rust", "performance"]
        );

        let dark_design = vault
            .get(VaultKind::Design, "dark-ui")
            .expect("get imported dark-ui design");
        assert_eq!(dark_design.meta.description, "Dark UI System");

        // Commit a new skill in the upstream repo and verify sync_github_sources pulls it.
        fs::create_dir_all(source_repo.join("skills/new-skill")).expect("create new-skill dir");
        fs::write(
            source_repo.join("skills/new-skill/SKILL.md"),
            "---\nname: new-skill\ntags:\n  - workflow\n  - automation\n---\n\nAlways verify before shipping.\n",
        )
        .expect("write new-skill");
        run_test_git(&source_repo, &["add", "."]);
        run_test_git(
            &source_repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "Add new-skill",
            ],
        );

        let sync_resp = vault.sync_github_sources().expect("sync github sources");
        assert_eq!(sync_resp.results.len(), 1);
        assert!(sync_resp.results[0].ok);
        assert_eq!(sync_resp.results[0].action, "updated");
        assert_eq!(sync_resp.results[0].imported_count, 3);

        let synced_items = vault.list().expect("list synced vault items");
        assert_eq!(synced_items.len(), 3);
        let new_skill = vault
            .get(VaultKind::Skill, "new-skill")
            .expect("get synced new-skill");
        assert_eq!(
            new_skill.meta.description,
            "Always verify before shipping."
        );
        assert_eq!(
            new_skill.meta.tags,
            vec!["github", "awesome-skills", "workflow", "automation"]
        );

        // Removing the source removes it from sources.json and deletes its clone directory.
        let remaining_sources = vault
            .remove_github_source("awesome-skills")
            .expect("remove github source");
        assert!(remaining_sources.is_empty());
        assert!(!vault_root.join("repos/awesome-skills").exists());
    }
}
