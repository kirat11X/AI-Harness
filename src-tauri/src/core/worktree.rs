use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::core::github_ingest::ensure_git_info_exclude;

/// Controls whether local CLI agents share the workspace directory or run in isolated Git worktrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceIsolationMode {
    /// Isolate into a Git worktree automatically when another local CLI tab is already active in the same repo.
    #[default]
    Auto,
    /// Always create an isolated Git worktree for local CLI tabs (falls back cleanly for non-git folders).
    IsolatedWorktree,
    /// Always run directly in the shared workspace directory without creating a worktree.
    SharedDir,
}

/// Git worktree metadata attached to an isolated local CLI session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeMetadata {
    pub repo_root: PathBuf,
    pub worktree_path: PathBuf,
    pub branch_name: String,
}

/// Resolution result returned by `WorkspaceIsolator::prepare_workspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedWorkspace {
    pub effective_workdir: PathBuf,
    pub worktree: Option<WorktreeMetadata>,
    pub non_git_fallback: bool,
}

/// Live Git diff/status summary for an isolated agent worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    pub branch_name: String,
    pub worktree_path: String,
    pub status_porcelain: String,
    pub diff_stat: String,
    pub changed_files: usize,
}

/// Trait abstracting workspace isolation for local CLI agent sessions.
pub trait WorkspaceIsolator: Send + Sync {
    fn prepare_workspace(
        &self,
        workdir: &Path,
        mode: WorkspaceIsolationMode,
        active_local_cli_count_in_repo: usize,
        provider_id: &str,
        tab_id: &str,
    ) -> Result<PreparedWorkspace>;

    fn diff_stat(&self, worktree_path: &Path) -> Result<WorktreeDiffSummary>;

    fn merge_into_base(&self, repo_root: &Path, branch_name: &str) -> Result<String>;

    fn cleanup_worktree(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
        branch_name: Option<&str>,
        delete_branch: bool,
    ) -> Result<()>;
}

/// Hardened Git worktree manager creating isolated `.harness-worktrees/<short_id>` checkouts
/// on `harness/<provider>-<short_id>` branches.
#[derive(Debug, Default, Clone)]
pub struct GitWorktreeManager;

impl GitWorktreeManager {
    pub fn new() -> Self {
        Self
    }

    /// Resolves the Git repository root for `workdir` if `workdir` is inside a valid Git repo with a valid `HEAD`.
    pub fn resolve_git_repo_with_head(workdir: &Path) -> Option<PathBuf> {
        if !workdir.is_dir() {
            return None;
        }
        let toplevel = run_git_capture(workdir, &["rev-parse", "--show-toplevel"]).ok()?;
        let root_trimmed = toplevel.trim();
        if root_trimmed.is_empty() {
            return None;
        }
        let repo_root = PathBuf::from(root_trimmed);
        // Verify HEAD exists (unborn HEAD in freshly `git init`ed repo cannot spawn a worktree).
        if run_git_capture(&repo_root, &["rev-parse", "--verify", "HEAD"]).is_err() {
            return None;
        }
        Some(repo_root)
    }

    /// Resolves the common Git directory's `info/exclude` path for `repo_root`.
    fn resolve_exclude_path(repo_root: &Path) -> PathBuf {
        if let Ok(raw) = run_git_capture(repo_root, &["rev-parse", "--git-path", "info/exclude"]) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed);
                return if candidate.is_absolute() {
                    candidate
                } else {
                    repo_root.join(candidate)
                };
            }
        }
        repo_root.join(".git").join("info").join("exclude")
    }

    /// Stages and commits uncommitted edits inside `worktree_path` prior to merging into the base branch,
    /// returning `true` if a snapshot commit was created.
    pub fn commit_worktree_changes_if_dirty(
        worktree_path: &Path,
        message: &str,
    ) -> Result<bool> {
        let status = run_git_capture(worktree_path, &["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Ok(false);
        }
        run_git_capture(worktree_path, &["add", "-A"])?;
        run_git_capture(
            worktree_path,
            &[
                "-c",
                "user.name=AI Harness",
                "-c",
                "user.email=harness@local",
                "commit",
                "-m",
                message,
            ],
        )?;
        Ok(true)
    }
}

impl WorkspaceIsolator for GitWorktreeManager {
    fn prepare_workspace(
        &self,
        workdir: &Path,
        mode: WorkspaceIsolationMode,
        active_local_cli_count_in_repo: usize,
        provider_id: &str,
        tab_id: &str,
    ) -> Result<PreparedWorkspace> {
        if mode == WorkspaceIsolationMode::SharedDir {
            return Ok(PreparedWorkspace {
                effective_workdir: workdir.to_path_buf(),
                worktree: None,
                non_git_fallback: false,
            });
        }

        let Some(repo_root) = Self::resolve_git_repo_with_head(workdir) else {
            return Ok(PreparedWorkspace {
                effective_workdir: workdir.to_path_buf(),
                worktree: None,
                non_git_fallback: true,
            });
        };

        let should_isolate = mode == WorkspaceIsolationMode::IsolatedWorktree
            || (mode == WorkspaceIsolationMode::Auto && active_local_cli_count_in_repo >= 1);

        if !should_isolate {
            return Ok(PreparedWorkspace {
                effective_workdir: workdir.to_path_buf(),
                worktree: None,
                non_git_fallback: false,
            });
        }

        let exclude_path = Self::resolve_exclude_path(&repo_root);
        ensure_git_info_exclude(&exclude_path).with_context(|| {
            format!(
                "Failed to update git info/exclude at '{}'",
                exclude_path.display()
            )
        })?;

        let worktrees_root = repo_root.join(".harness-worktrees");
        fs::create_dir_all(&worktrees_root).with_context(|| {
            format!(
                "Failed to create worktrees directory '{}'",
                worktrees_root.display()
            )
        })?;

        let short_id = derive_short_id(tab_id);
        let sanitized_provider = sanitize_branch_segment(provider_id);
        let mut branch_name = format!("harness/{sanitized_provider}-{short_id}");
        let mut worktree_path = worktrees_root.join(&short_id);

        // Guard against an unlikely name collision if a stale dir/branch already exists.
        if worktree_path.exists()
            || run_git_capture(
                &repo_root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch_name}"),
                ],
            )
            .is_ok()
        {
            let mut suffix = 2usize;
            loop {
                let candidate_id = format!("{short_id}-{suffix}");
                let candidate_path = worktrees_root.join(&candidate_id);
                let candidate_branch = format!("harness/{sanitized_provider}-{candidate_id}");
                let branch_exists = run_git_capture(
                    &repo_root,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{candidate_branch}"),
                    ],
                )
                .is_ok();
                if !candidate_path.exists() && !branch_exists {
                    worktree_path = candidate_path;
                    branch_name = candidate_branch;
                    break;
                }
                suffix += 1;
            }
        }

        let wt_str = worktree_path
            .to_str()
            .ok_or_else(|| anyhow!("Non-UTF8 worktree path '{}'", worktree_path.display()))?;

        run_git_capture(
            &repo_root,
            &["worktree", "add", "-b", &branch_name, wt_str, "HEAD"],
        )
        .with_context(|| {
            format!(
                "Failed to create git worktree '{}' on branch '{}'",
                worktree_path.display(),
                branch_name
            )
        })?;

        Ok(PreparedWorkspace {
            effective_workdir: worktree_path.clone(),
            worktree: Some(WorktreeMetadata {
                repo_root,
                worktree_path,
                branch_name,
            }),
            non_git_fallback: false,
        })
    }

    fn diff_stat(&self, worktree_path: &Path) -> Result<WorktreeDiffSummary> {
        if !worktree_path.is_dir() {
            return Err(anyhow!(
                "Worktree directory '{}' does not exist",
                worktree_path.display()
            ));
        }

        let branch_name = run_git_capture(worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "HEAD".to_string());

        let status_porcelain = run_git_capture(worktree_path, &["status", "--porcelain"])?;
        let changed_files = status_porcelain
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();

        let mut diff_stat = run_git_capture(worktree_path, &["diff", "--stat", "HEAD"])
            .unwrap_or_default()
            .trim_end()
            .to_string();

        // Include committed-on-branch diff stat relative to the base branch if worktree is clean
        // or also has commits ahead of main/master.
        if diff_stat.is_empty() && !status_porcelain.trim().is_empty() {
            diff_stat = status_porcelain.trim_end().to_string();
        }

        Ok(WorktreeDiffSummary {
            branch_name,
            worktree_path: worktree_path.to_string_lossy().into_owned(),
            status_porcelain: status_porcelain.trim_end().to_string(),
            diff_stat,
            changed_files,
        })
    }

    fn merge_into_base(&self, repo_root: &Path, branch_name: &str) -> Result<String> {
        let trimmed_branch = branch_name.trim();
        if trimmed_branch.is_empty() {
            return Err(anyhow!("Worktree branch name cannot be empty"));
        }

        let output = hardened_git_command(repo_root)
            .args(["merge", "--no-edit", trimmed_branch])
            .output()
            .with_context(|| format!("Failed to spawn git merge for '{trimmed_branch}'"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if !output.status.success() {
            // Abort partial conflict so the base repository working tree stays clean.
            let _ = hardened_git_command(repo_root)
                .args(["merge", "--abort"])
                .output();
            let detail = match (stderr.is_empty(), stdout.is_empty()) {
                (false, false) => format!("{stderr}\n{stdout}"),
                (false, true) => stderr,
                (true, false) => stdout,
                (true, true) => format!("exit status {}", output.status),
            };
            return Err(anyhow!(
                "Failed to merge branch '{trimmed_branch}' into base repository: {detail}"
            ));
        }

        let summary = if !stdout.is_empty() {
            stdout
        } else if !stderr.is_empty() {
            stderr
        } else {
            format!("Merged '{trimmed_branch}' into base repository.")
        };
        Ok(summary)
    }

    fn cleanup_worktree(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
        branch_name: Option<&str>,
        delete_branch: bool,
    ) -> Result<()> {
        let wt_str = worktree_path.to_string_lossy().into_owned();
        let remove_res = run_git_capture(repo_root, &["worktree", "remove", "--force", &wt_str]);
        if remove_res.is_err() {
            let _ = run_git_capture(repo_root, &["worktree", "prune"]);
            if worktree_path.exists() {
                fs::remove_dir_all(worktree_path).with_context(|| {
                    format!(
                        "Failed to remove worktree directory '{}'",
                        worktree_path.display()
                    )
                })?;
                let _ = run_git_capture(repo_root, &["worktree", "prune"]);
            }
        }

        if delete_branch {
            if let Some(branch) = branch_name.map(str::trim).filter(|b| !b.is_empty()) {
                let ref_name = format!("refs/heads/{branch}");
                if run_git_capture(repo_root, &["show-ref", "--verify", "--quiet", &ref_name])
                    .is_ok()
                {
                    run_git_capture(repo_root, &["branch", "-D", branch]).with_context(|| {
                        format!("Failed to delete worktree branch '{branch}'")
                    })?;
                }
            }
        }

        // Remove `.harness-worktrees` container directory when no worktrees remain.
        let wt_parent = repo_root.join(".harness-worktrees");
        if wt_parent.is_dir() {
            let _ = fs::remove_dir(&wt_parent);
        }

        Ok(())
    }
}

fn hardened_git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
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

fn run_git_capture(dir: &Path, args: &[&str]) -> Result<String> {
    let output = hardened_git_command(dir)
        .args(args)
        .output()
        .with_context(|| format!("Failed to spawn git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit status {}", output.status)
        };
        return Err(anyhow!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            detail
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn sanitize_branch_segment(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        "agent".to_string()
    } else {
        trimmed.to_string()
    }
}

fn derive_short_id(tab_id: &str) -> String {
    let raw = tab_id.strip_prefix("tab-").unwrap_or(tab_id).trim();
    let cleaned: String = raw
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        return "wt".to_string();
    }
    // UUIDs start with an 8-char hex prefix before `-`.
    if let Some((first, _)) = trimmed.split_once('-') {
        if first.len() >= 8 {
            return first[..8].to_string();
        }
    }
    trimmed.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn init_git_repo_with_commit(dir: &Path) {
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .expect("run git in test");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        run(&["config", "user.name", "Test User"]);
        run(&["config", "user.email", "test@example.com"]);
        fs::write(dir.join("README.md"), "# Test Repo\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial commit"]);
    }

    #[test]
    fn non_git_directory_and_unborn_head_fall_back_gracefully() {
        let mgr = GitWorktreeManager::new();

        // Plain non-git directory
        let plain = TempDir::new().unwrap();
        let prep_plain = mgr
            .prepare_workspace(
                plain.path(),
                WorkspaceIsolationMode::IsolatedWorktree,
                0,
                "claude",
                "tab-11111111-2222",
            )
            .unwrap();
        assert!(prep_plain.non_git_fallback);
        assert!(prep_plain.worktree.is_none());
        assert_eq!(prep_plain.effective_workdir, plain.path());

        // Git repo with unborn HEAD (no commits yet)
        let unborn = TempDir::new().unwrap();
        let out = Command::new("git")
            .arg("-C")
            .arg(unborn.path())
            .arg("init")
            .output()
            .unwrap();
        assert!(out.status.success());

        let prep_unborn = mgr
            .prepare_workspace(
                unborn.path(),
                WorkspaceIsolationMode::IsolatedWorktree,
                1,
                "claude",
                "tab-33333333-4444",
            )
            .unwrap();
        assert!(prep_unborn.non_git_fallback);
        assert!(prep_unborn.worktree.is_none());
        assert_eq!(prep_unborn.effective_workdir, unborn.path());
    }

    #[test]
    fn auto_mode_shares_first_tab_and_isolates_second_tab() {
        let repo = TempDir::new().unwrap();
        init_git_repo_with_commit(repo.path());
        let mgr = GitWorktreeManager::new();

        // First active local CLI tab (count = 0) in Auto mode shares the repo root.
        let first = mgr
            .prepare_workspace(
                repo.path(),
                WorkspaceIsolationMode::Auto,
                0,
                "claude",
                "tab-aaaa1111-0000",
            )
            .unwrap();
        assert!(!first.non_git_fallback);
        assert!(first.worktree.is_none());
        assert_eq!(first.effective_workdir, repo.path());

        // Second active local CLI tab (count = 1) in Auto mode gets an isolated worktree.
        let second = mgr
            .prepare_workspace(
                repo.path(),
                WorkspaceIsolationMode::Auto,
                1,
                "codex",
                "tab-bbbb2222-0000",
            )
            .unwrap();
        assert!(!second.non_git_fallback);
        let wt = second.worktree.expect("expected worktree for second tab");
        assert_eq!(wt.branch_name, "harness/codex-bbbb2222");
        assert!(wt.worktree_path.is_dir());
        assert_eq!(second.effective_workdir, wt.worktree_path);

        // .git/info/exclude must contain both harness directories idempotently.
        let exclude = fs::read_to_string(wt.repo_root.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".harness-worktrees/"));
        assert!(exclude.contains(".harness-context/"));

        // SharedDir mode always returns the raw workdir even when active_count > 0.
        let shared = mgr
            .prepare_workspace(
                repo.path(),
                WorkspaceIsolationMode::SharedDir,
                2,
                "qwen",
                "tab-cccc3333-0000",
            )
            .unwrap();
        assert!(!shared.non_git_fallback);
        assert!(shared.worktree.is_none());
        assert_eq!(shared.effective_workdir, repo.path());

        mgr.cleanup_worktree(&wt.repo_root, &wt.worktree_path, Some(&wt.branch_name), true)
            .unwrap();
    }

    #[test]
    fn worktree_lifecycle_create_diff_merge_and_cleanup() {
        let repo = TempDir::new().unwrap();
        init_git_repo_with_commit(repo.path());
        let mgr = GitWorktreeManager::new();

        let prepared = mgr
            .prepare_workspace(
                repo.path(),
                WorkspaceIsolationMode::IsolatedWorktree,
                0,
                "Claude Code",
                "tab-deadbeef-1234-5678",
            )
            .unwrap();

        let wt = prepared.worktree.expect("worktree metadata");
        assert_eq!(wt.branch_name, "harness/claude-code-deadbeef");
        assert!(wt.worktree_path.join("README.md").is_file());

        // Edit a file inside the isolated worktree and verify diff_stat reports it.
        fs::write(wt.worktree_path.join("README.md"), "# Updated in worktree\n").unwrap();
        let diff = mgr.diff_stat(&wt.worktree_path).unwrap();
        assert_eq!(diff.branch_name, "harness/claude-code-deadbeef");
        assert_eq!(diff.changed_files, 1);
        assert!(diff.status_porcelain.contains("README.md"));
        assert!(diff.diff_stat.contains("README.md"));

        // Snapshot commit in the worktree and merge into the base repository.
        assert!(
            GitWorktreeManager::commit_worktree_changes_if_dirty(
                &wt.worktree_path,
                "worktree edit"
            )
            .unwrap()
        );
        let merge_msg = mgr
            .merge_into_base(&wt.repo_root, &wt.branch_name)
            .unwrap();
        assert!(!merge_msg.is_empty());
        assert_eq!(
            fs::read_to_string(wt.repo_root.join("README.md")).unwrap(),
            "# Updated in worktree\n"
        );

        // Cleanup removes the worktree directory and deletes the temporary branch.
        mgr.cleanup_worktree(&wt.repo_root, &wt.worktree_path, Some(&wt.branch_name), true)
            .unwrap();
        assert!(!wt.worktree_path.exists());
        let branch_check = Command::new("git")
            .arg("-C")
            .arg(&wt.repo_root)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", wt.branch_name),
            ])
            .output()
            .unwrap();
        assert!(!branch_check.status.success());
    }
}
