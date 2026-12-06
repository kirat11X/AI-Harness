pub mod profile;
pub mod router;
pub mod runner;
pub mod vault;
pub mod voice;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Where a CLI task or research sync executes: locally on the Windows control host
/// or remotely on a Linux worker over SSH.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionTarget {
    Local {
        workdir: PathBuf,
    },
    SshRemote {
        host_id: String,
        host: String,
        user: String,
        port: u16,
        key_path: Option<PathBuf>,
        remote_workdir: String,
        remote_profiles_root: String,
    },
}

impl ExecutionTarget {
    pub fn local(workdir: impl Into<PathBuf>) -> Self {
        Self::Local {
            workdir: workdir.into(),
        }
    }

    pub fn is_ssh(&self) -> bool {
        matches!(self, Self::SshRemote { .. })
    }

    pub fn display_location(&self) -> String {
        match self {
            Self::Local { workdir } => workdir.to_string_lossy().into_owned(),
            Self::SshRemote {
                user,
                host,
                port,
                remote_workdir,
                ..
            } => {
                if *port == 22 {
                    format!("ssh://{user}@{host}:{remote_workdir}")
                } else {
                    format!("ssh://{user}@{host}:{port}:{remote_workdir}")
                }
            }
        }
    }

    pub fn ssh_host_id(&self) -> Option<&str> {
        match self {
            Self::Local { .. } => None,
            Self::SshRemote { host_id, .. } => Some(host_id.as_str()),
        }
    }
}

/// Lifecycle state of a CLI PTY tab or Browser Research tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabStatus {
    Starting,
    Running,
    WaitingInput,
    ReadyPressEnter,
    LimitReached,
    Exited,
}

/// Emitted when a CLI PTY stream matches a rate-limit or quota-exhaustion pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitReachedEvent {
    pub tab_id: String,
    pub provider_id: String,
    pub profile_id: String,
    pub matched_line: String,
    pub next_profile_id: Option<String>,
}

/// Event abstraction decoupling core runners from Tauri's `AppHandle`
/// so all core engine code is unit-testable without a GUI window.
pub trait EventSink: Send + Sync {
    fn emit_pty_output(&self, tab_id: &str, data: &[u8]);
    fn emit_limit_reached(&self, event: LimitReachedEvent);
    fn emit_tab_status(&self, tab_id: &str, status: TabStatus);
}

/// No-op `EventSink` useful for headless callers or unit tests.
#[derive(Debug, Default)]
pub struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit_pty_output(&self, _tab_id: &str, _data: &[u8]) {}
    fn emit_limit_reached(&self, _event: LimitReachedEvent) {}
    fn emit_tab_status(&self, _tab_id: &str, _status: TabStatus) {}
}

/// Returns the root directory for AI Harness persistent state (`~/.harness`).
/// Respects the `AI_HARNESS_HOME` environment variable override when set.
pub fn harness_home_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("AI_HARNESS_HOME") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".harness")
}
