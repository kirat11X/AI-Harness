use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::profile::{AccountProfile, RateLimitDetector};
use crate::core::redactor::{SecretRedactor, StatefulChunkRedactor};
use crate::core::secrets::SecretStore;
use crate::core::{EventSink, ExecutionTarget, LimitReachedEvent, TabStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerKind {
    Cli,
    Api,
    Browser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InitialPromptDelivery {
    /// Pass initial prompt via an interactive CLI flag (e.g. `agy --prompt-interactive <prompt>`, `qwen -i <prompt>`).
    FlagInteractive,
    /// Pass initial prompt as a positional CLI argument (e.g. `claude <prompt>`, `codex <prompt>`).
    PositionalArg,
    /// Write initial prompt to PTY stdin (fallback for generic/custom CLIs).
    #[default]
    PtyStdin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub display_name: String,
    pub binary: String,
    pub default_args: Vec<String>,
    pub env_config_key: String,
    #[serde(default)]
    pub prompt_delivery: InitialPromptDelivery,
    #[serde(default)]
    pub prompt_flag: Option<String>,
}

/// Resolves a CLI binary on `PATH` or common user-local directories (`~/.local/bin`, `~/.cargo/bin`, `/usr/local/bin`).
pub fn resolve_cli_binary(binary: &str) -> Option<PathBuf> {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return None;
    }
    let as_path = Path::new(trimmed);
    if as_path.components().count() > 1 {
        return as_path.is_file().then(|| as_path.to_path_buf());
    }

    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            for extra in [home.join(".local/bin"), home.join(".cargo/bin")] {
                if !search_dirs.contains(&extra) {
                    search_dirs.push(extra);
                }
            }
        }
        let usr_local = PathBuf::from("/usr/local/bin");
        if !search_dirs.contains(&usr_local) {
            search_dirs.push(usr_local);
        }
    }

    for dir in search_dirs {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

/// Checks whether a CLI binary exists on `PATH` (or common user-local bin dirs).
pub fn binary_exists_on_path(binary: &str) -> bool {
    resolve_cli_binary(binary).is_some()
}

pub fn default_cli_providers() -> Vec<ProviderConfig> {
    [
        (
            "antigravity",
            "Antigravity CLI",
            "agy",
            "XDG_CONFIG_HOME",
            InitialPromptDelivery::FlagInteractive,
            Some("--prompt-interactive"),
        ),
        (
            "claude",
            "Claude Code",
            "claude",
            "CLAUDE_CONFIG_DIR",
            InitialPromptDelivery::PositionalArg,
            None,
        ),
        (
            "codex",
            "OpenAI Codex",
            "codex",
            "CODEX_HOME",
            InitialPromptDelivery::PositionalArg,
            None,
        ),
        (
            "qwen",
            "Qwen Code",
            "qwen",
            "QWEN_CONFIG_DIR",
            InitialPromptDelivery::FlagInteractive,
            Some("-i"),
        ),
    ]
    .into_iter()
    .map(
        |(id, display_name, binary, env_config_key, prompt_delivery, prompt_flag)| ProviderConfig {
            id: id.to_string(),
            display_name: display_name.to_string(),
            binary: binary.to_string(),
            default_args: Vec::new(),
            env_config_key: env_config_key.to_string(),
            prompt_delivery,
            prompt_flag: prompt_flag.map(ToString::to_string),
        },
    )
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserProviderConfig {
    pub id: String,
    pub display_name: String,
    pub target_url: String,
}

pub fn normalize_browser_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("browser:") {
        trimmed.to_string()
    } else {
        format!("browser:{trimmed}")
    }
}

pub fn default_browser_providers() -> Vec<BrowserProviderConfig> {
    [
        ("browser:gemini", "Gemini Deep Research", "https://gemini.google.com/app"),
        ("browser:chatgpt", "ChatGPT Deep Research", "https://chatgpt.com/"),
        ("browser:qwen", "Qwen Web Research", "https://chat.qwen.ai/"),
        ("browser:kimi", "Kimi Deep Research", "https://kimi.moonshot.cn/"),
        ("browser:claude", "Claude Web Research", "https://claude.ai/"),
        ("browser:perplexity", "Perplexity Deep Research", "https://www.perplexity.ai/"),
    ]
    .into_iter()
    .map(|(id, display_name, target_url)| BrowserProviderConfig {
        id: id.to_string(),
        display_name: display_name.to_string(),
        target_url: target_url.to_string(),
    })
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiProviderConfig {
    pub id: String,
    pub display_name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskPayload {
    pub tab_id: String,
    pub prompt: String,
    pub target: ExecutionTarget,
    pub profile: AccountProfile,
    pub injected_skills: Vec<PathBuf>,
}

/// Quotes a string for a POSIX shell (`sh`/`bash`), preserving a leading `~/`
/// so remote home-directory expansion still applies while the remainder is safely quoted.
pub fn posix_shell_quote(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("~/") {
        format!("~/'{}'", rest.replace('\'', "'\\''"))
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Builds the single remote shell command executed via `ssh ... <remote_cmd>`.
pub fn build_ssh_remote_command(
    remote_workdir: &str,
    remote_profile_dir: &str,
    env_key: &str,
    binary: &str,
    default_args: &[String],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let trimmed_env = env_key.trim();
    if !trimmed_env.is_empty() {
        let quoted_profile = posix_shell_quote(remote_profile_dir);
        parts.push(format!("mkdir -p {quoted_profile}"));
        parts.push(format!("cd {}", posix_shell_quote(remote_workdir)));
        parts.push(format!("export {trimmed_env}={quoted_profile}"));
    } else {
        parts.push(format!("cd {}", posix_shell_quote(remote_workdir)));
    }

    let mut exec_tokens = Vec::with_capacity(2 + default_args.len());
    exec_tokens.push("exec".to_string());
    exec_tokens.push(posix_shell_quote(binary));
    for arg in default_args {
        exec_tokens.push(posix_shell_quote(arg));
    }
    parts.push(exec_tokens.join(" "));

    parts.join(" && ")
}

/// Builds the argument list passed to the local `ssh` binary for interactive PTY forwarding.
pub fn build_ssh_args(
    host: &str,
    user: &str,
    port: u16,
    key_path: Option<&Path>,
    remote_cmd: &str,
) -> Vec<String> {
    let mut args = vec!["-t".to_string(), "-p".to_string(), port.to_string()];
    if let Some(key) = key_path {
        let key_str = key.to_string_lossy();
        if !key_str.trim().is_empty() {
            args.push("-i".to_string());
            args.push(key_str.into_owned());
        }
    }
    args.extend([
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
        format!("{user}@{host}"),
        remote_cmd.to_string(),
    ]);
    args
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    fn id(&self) -> &str;
    fn kind(&self) -> RunnerKind;
    fn display_name(&self) -> &str;
    fn default_env_key(&self) -> &str;

    async fn spawn(&self, task: TaskPayload, events: Arc<dyn EventSink>) -> Result<String>;
    async fn write_input(&self, session_id: &str, data: &[u8]) -> Result<()>;

    /// Submits a follow-up prompt directly into an already-running session (preserving context).
    async fn send_followup(&self, session_id: &str, prompt: &str) -> Result<()>;

    async fn resize(&self, _session_id: &str, _cols: u16, _rows: u16) -> Result<()> {
        Ok(())
    }

    async fn kill(&self, session_id: &str) -> Result<()>;
}

struct ProcessTreeGuard {
    #[cfg(unix)]
    pgid: Option<libc::pid_t>,
    #[cfg(windows)]
    job_handle: Option<isize>,
}

impl ProcessTreeGuard {
    fn empty() -> Self {
        Self {
            #[cfg(unix)]
            pgid: None,
            #[cfg(windows)]
            job_handle: None,
        }
    }

    fn attach(child_pid: Option<u32>) -> Result<Self> {
        let Some(pid) = child_pid else {
            return Ok(Self::empty());
        };

        #[cfg(unix)]
        {
            let Ok(pid_i32) = libc::pid_t::try_from(pid) else {
                return Ok(Self::empty());
            };
            let own_pgrp = unsafe { libc::getpgrp() };
            let own_pid = unsafe { libc::getpid() };
            if pid_i32 <= 1 || pid_i32 == own_pgrp || pid_i32 == own_pid {
                return Ok(Self::empty());
            }
            Ok(Self {
                pgid: Some(pid_i32),
            })
        }

        #[cfg(windows)]
        {
            Self::attach_windows_job(pid)
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = pid;
            Ok(Self::empty())
        }
    }

    #[cfg(windows)]
    fn attach_windows_job(pid: u32) -> Result<Self> {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{
            CloseHandle, SetHandleInformation, HANDLE_FLAGS, HANDLE_FLAG_INHERIT,
        };
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        if pid <= 4 {
            return Ok(Self::empty());
        }

        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())
                .map_err(|e| anyhow!("CreateJobObjectW failed: {e}"))?;

            if let Err(err) = SetHandleInformation(job, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) {
                let _ = CloseHandle(job);
                return Err(anyhow!("SetHandleInformation on job object failed: {err}"));
            }

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Err(err) = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) {
                let _ = CloseHandle(job);
                return Err(anyhow!("SetInformationJobObject failed: {err}"));
            }

            let proc_handle = match OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
                Ok(h) => h,
                Err(_) => {
                    // Process already exited before job assignment.
                    let _ = CloseHandle(job);
                    return Ok(Self::empty());
                }
            };

            if let Err(err) = AssignProcessToJobObject(job, proc_handle) {
                let _ = TerminateProcess(proc_handle, 1);
                let _ = CloseHandle(proc_handle);
                let _ = CloseHandle(job);
                return Err(anyhow!(
                    "AssignProcessToJobObject failed for PID {pid}; terminated child: {err}"
                ));
            }

            let _ = CloseHandle(proc_handle);
            Ok(Self {
                job_handle: Some(job.0 as isize),
            })
        }
    }

    pub fn terminate_tree(&mut self) {
        #[cfg(unix)]
        {
            let Some(pgid) = self.pgid.take() else {
                return;
            };
            let own_pgrp = unsafe { libc::getpgrp() };
            let own_pid = unsafe { libc::getpid() };
            if pgid <= 1 || pgid == own_pgrp || pgid == own_pid {
                return;
            }

            let term_rc = unsafe { libc::killpg(pgid, libc::SIGTERM) };
            if term_rc == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return;
            }

            let deadline = std::time::Instant::now() + Duration::from_millis(200);
            while std::time::Instant::now() < deadline {
                if unsafe { libc::killpg(pgid, 0) } != 0 {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }

            if unsafe { libc::killpg(pgid, 0) } == 0 {
                let _ = unsafe { libc::killpg(pgid, libc::SIGKILL) };
            }
        }

        #[cfg(windows)]
        {
            use std::ffi::c_void;
            use windows::Win32::Foundation::{CloseHandle, HANDLE};
            use windows::Win32::System::JobObjects::TerminateJobObject;

            let Some(raw) = self.job_handle.take() else {
                return;
            };
            let job = HANDLE(raw as *mut c_void);
            unsafe {
                let _ = TerminateJobObject(job, 1);
                let _ = CloseHandle(job);
            }
        }
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.terminate_tree();
    }
}

struct ActivePtySession {
    killer: Box<dyn ChildKiller + Send + Sync>,
    process_tree: ProcessTreeGuard,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
}

#[cfg(not(windows))]
const ALLOWLISTED_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "XDG_RUNTIME_DIR",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "GIT_SSL_CAINFO",
];

#[cfg(windows)]
const ALLOWLISTED_ENV_VARS: &[&str] = &[
    "PATH",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "PATHEXT",
    "PROGRAMFILES",
    "NUMBER_OF_PROCESSORS",
];

fn apply_allowlisted_env(cmd: &mut CommandBuilder, profile_env: Option<(&str, &OsStr)>) {
    cmd.env_clear();
    for key in ALLOWLISTED_ENV_VARS {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some((env_key, config_dir)) = profile_env {
        let trimmed = env_key.trim();
        if !trimmed.is_empty() {
            cmd.env(trimmed, config_dir);
        }
    }
}

pub struct CliPtyRunner {
    pub config: ProviderConfig,
    sessions: Arc<Mutex<HashMap<String, ActivePtySession>>>,
    detector: Arc<RateLimitDetector>,
    redactor: Arc<SecretRedactor>,
}

impl CliPtyRunner {
    pub fn new(config: ProviderConfig) -> Self {
        Self::with_redactor(config, Arc::new(SecretRedactor::new_empty()))
    }

    pub fn with_redactor(config: ProviderConfig, redactor: Arc<SecretRedactor>) -> Self {
        Self {
            config,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            detector: Arc::new(RateLimitDetector::new()),
            redactor,
        }
    }

    pub fn format_initial_prompt(prompt: &str, injected_skills: &[PathBuf]) -> String {
        if injected_skills.is_empty() {
            prompt.to_string()
        } else {
            format!(
                "Read and strictly follow all files in .harness-context/ before making changes.\n\n{}",
                prompt
            )
        }
    }

    /// Computes `(cli_args, stdin_prompt_opt)` according to `ProviderConfig::prompt_delivery`
    /// so interactive AI CLIs (`agy`, `claude`, `codex`, `qwen`) receive their initial prompt
    /// cleanly via CLI args instead of getting swallowed before the TUI boots.
    pub fn build_launch_args_and_stdin(
        &self,
        prompt: &str,
        injected_skills: &[PathBuf],
    ) -> (Vec<String>, Option<String>) {
        let mut args = self.config.default_args.clone();
        if prompt.trim().is_empty() {
            return (args, None);
        }
        let formatted = Self::format_initial_prompt(prompt, injected_skills);
        match self.config.prompt_delivery {
            InitialPromptDelivery::FlagInteractive => {
                let flag = self
                    .config
                    .prompt_flag
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("-i");
                args.push(flag.to_string());
                args.push(formatted);
                (args, None)
            }
            InitialPromptDelivery::PositionalArg => {
                args.push(formatted);
                (args, None)
            }
            InitialPromptDelivery::PtyStdin => (args, Some(formatted)),
        }
    }
}

#[async_trait]
impl AgentRunner for CliPtyRunner {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn kind(&self) -> RunnerKind {
        RunnerKind::Cli
    }

    fn display_name(&self) -> &str {
        &self.config.display_name
    }

    fn default_env_key(&self) -> &str {
        &self.config.env_config_key
    }

    async fn spawn(&self, task: TaskPayload, events: Arc<dyn EventSink>) -> Result<String> {
        let env_key = if !task.profile.env_var_name.trim().is_empty() {
            task.profile.env_var_name.as_str()
        } else {
            self.config.env_config_key.as_str()
        };

        let (launch_args, stdin_prompt) =
            self.build_launch_args_and_stdin(&task.prompt, &task.injected_skills);

        let cmd = match &task.target {
            ExecutionTarget::Local { workdir } => {
                std::fs::create_dir_all(&task.profile.config_dir)?;
                let executable = resolve_cli_binary(&self.config.binary)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.config.binary.clone());
                let mut cmd = CommandBuilder::new(executable);
                cmd.args(&launch_args);
                cmd.cwd(workdir.as_os_str());
                apply_allowlisted_env(&mut cmd, Some((env_key, task.profile.config_dir.as_os_str())));
                cmd
            }
            ExecutionTarget::SshRemote {
                host,
                user,
                port,
                key_path,
                remote_workdir,
                remote_profiles_root,
                ..
            } => {
                let remote_profile_dir = format!(
                    "{}/{}",
                    remote_profiles_root.trim_end_matches('/'),
                    task.profile.id
                );
                let remote_cmd = build_ssh_remote_command(
                    remote_workdir,
                    &remote_profile_dir,
                    env_key,
                    &self.config.binary,
                    &launch_args,
                );
                let ssh_args =
                    build_ssh_args(host, user, *port, key_path.as_deref(), &remote_cmd);
                let mut cmd = CommandBuilder::new("ssh");
                cmd.args(&ssh_args);
                apply_allowlisted_env(&mut cmd, None);
                cmd
            }
        };

        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: 30,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            anyhow!(
                "Failed to launch CLI '{}' (ensure '{}' is installed on PATH, or switch to a Remote Linux SSH worker / Custom API / Web Research Browser): {e}",
                self.config.display_name,
                self.config.binary
            )
        })?;
        // Drop slave immediately so EOF propagates cleanly once the child exits.
        drop(pair.slave);

        let child_pid = child.process_id();
        let process_tree = match ProcessTreeGuard::attach(child_pid) {
            Ok(guard) => guard,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };

        let killer = child.clone_killer();
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let mut reader = pair.master.try_clone_reader()?;

        let session_id = task.tab_id.clone();

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("PTY session map lock poisoned: {e}"))?;
            guard.insert(
                session_id.clone(),
                ActivePtySession {
                    killer,
                    process_tree,
                    writer: Arc::clone(&writer),
                    master: pair.master,
                },
            );
        }

        events.emit_tab_status(&session_id, TabStatus::Running);

        let detector = Arc::clone(&self.detector);
        let redactor = Arc::clone(&self.redactor);
        let provider_id = self.config.id.clone();
        let profile_id = task.profile.id.clone();
        let session_id_reader = session_id.clone();
        let writer_reader = Arc::clone(&writer);
        let events_reader = Arc::clone(&events);

        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut dsr_tail: Vec<u8> = Vec::with_capacity(4);
            let mut line_buf: Vec<u8> = Vec::new();
            let mut limit_emitted = false;
            let mut chunk_redactor = StatefulChunkRedactor::new(redactor);

            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        let redacted = chunk_redactor.push_chunk(chunk);
                        if !redacted.is_empty() {
                            events_reader.emit_pty_output(&session_id_reader, &redacted);
                        }

                        // Respond to terminal Cursor Position Request (ESC [ 6 n) so Windows
                        // ConPTY does not stall flushing output before xterm.js mounts.
                        let mut dsr_window = dsr_tail.clone();
                        dsr_window.extend_from_slice(chunk);
                        if dsr_window.windows(4).any(|w| w == b"\x1b[6n") {
                            if let Ok(mut w) = writer_reader.lock() {
                                let _ = w.write_all(b"\x1b[1;1R");
                                let _ = w.flush();
                            }
                        }
                        let tail_start = dsr_window.len().saturating_sub(3);
                        dsr_tail.clear();
                        dsr_tail.extend_from_slice(&dsr_window[tail_start..]);

                        // Accumulate redacted bytes across reads so rate-limit messages
                        // split across chunks match without ever leaking raw secrets.
                        line_buf.extend_from_slice(&redacted);

                        if !limit_emitted {
                            if let Some(matched_line) = detector.scan_chunk(&line_buf) {
                                limit_emitted = true;
                                events_reader.emit_limit_reached(LimitReachedEvent {
                                    tab_id: session_id_reader.clone(),
                                    provider_id: provider_id.clone(),
                                    profile_id: profile_id.clone(),
                                    matched_line,
                                    next_profile_id: None,
                                });
                                events_reader
                                    .emit_tab_status(&session_id_reader, TabStatus::LimitReached);
                            } else if chunk.contains(&0x07) {
                                events_reader
                                    .emit_tab_status(&session_id_reader, TabStatus::WaitingInput);
                            }
                        }

                        if let Some(last_eol) =
                            line_buf.iter().rposition(|&b| b == b'\n' || b == b'\r')
                        {
                            line_buf.drain(..=last_eol);
                        } else if line_buf.len() > 4096 {
                            let excess = line_buf.len() - 2048;
                            line_buf.drain(..excess);
                        }
                    }
                }
            }

            let tail = chunk_redactor.flush();
            if !tail.is_empty() {
                events_reader.emit_pty_output(&session_id_reader, &tail);
            }

            events_reader.emit_tab_status(&session_id_reader, TabStatus::Exited);
        });

        if let Some(formatted) = stdin_prompt {
            let mut w = writer
                .lock()
                .map_err(|e| anyhow!("PTY writer lock poisoned: {e}"))?;
            w.write_all(formatted.as_bytes())?;
            w.write_all(b"\r\n")?;
            w.flush()?;
        }

        let sessions_watcher = Arc::clone(&self.sessions);
        let session_id_watcher = session_id.clone();
        std::thread::spawn(move || {
            let _ = child.wait();
            // Brief grace period so ConPTY finishes replying to DSR and flushing stdout
            // before dropping `master` closes the pseudo-console and sends EOF to `reader`.
            std::thread::sleep(Duration::from_millis(100));
            let removed = sessions_watcher
                .lock()
                .ok()
                .and_then(|mut guard| guard.remove(&session_id_watcher));
            if let Some(mut session) = removed {
                session.process_tree.terminate_tree();
                drop(session.killer);
                drop(session.writer);
                drop(session.master);
            }
        });

        Ok(session_id)
    }

    async fn write_input(&self, session_id: &str, data: &[u8]) -> Result<()> {
        let writer = {
            let guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("PTY session map lock poisoned: {e}"))?;
            let session = guard
                .get(session_id)
                .ok_or_else(|| anyhow!("PTY session not found: {session_id}"))?;
            Arc::clone(&session.writer)
        };
        let mut w = writer
            .lock()
            .map_err(|e| anyhow!("PTY writer lock poisoned: {e}"))?;
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    async fn send_followup(&self, session_id: &str, prompt: &str) -> Result<()> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        // Use bracketed paste for multi-line prompts so interactive TUIs (Antigravity, Claude, Codex)
        // insert the entire block into the composer before we send Enter (`\r`).
        if trimmed.contains('\n') {
            let mut payload = Vec::with_capacity(trimmed.len() + 16);
            payload.extend_from_slice(b"\x1b[200~");
            payload.extend_from_slice(trimmed.as_bytes());
            payload.extend_from_slice(b"\x1b[201~");
            self.write_input(session_id, &payload).await?;
        } else {
            self.write_input(session_id, trimmed.as_bytes()).await?;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        self.write_input(session_id, b"\r").await?;
        Ok(())
    }

    async fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<()> {
        let guard = self
            .sessions
            .lock()
            .map_err(|e| anyhow!("PTY session map lock poisoned: {e}"))?;
        let session = guard
            .get(session_id)
            .ok_or_else(|| anyhow!("PTY session not found: {session_id}"))?;
        session.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        Ok(())
    }

    async fn kill(&self, session_id: &str) -> Result<()> {
        let removed = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("PTY session map lock poisoned: {e}"))?;
            guard.remove(session_id)
        };
        if let Some(mut session) = removed {
            session.process_tree.terminate_tree();
            let _ = session.killer.kill();
            drop(session.killer);
            drop(session.writer);
            let master = session.master;
            std::thread::spawn(move || drop(master));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserLaunchRequest {
    pub window_label: String,
    pub target_url: String,
    pub data_directory: PathBuf,
    pub verbatim_prompt: String,
}

#[async_trait]
pub trait BrowserHost: Send + Sync {
    async fn open_and_stage_prompt(&self, req: BrowserLaunchRequest) -> Result<()>;
    async fn extract_markdown(&self, window_label: &str) -> Result<String>;
    async fn close_window(&self, window_label: &str) -> Result<()>;
}

#[derive(Debug, Default)]
pub struct NoopBrowserHost;

#[async_trait]
impl BrowserHost for NoopBrowserHost {
    async fn open_and_stage_prompt(&self, _req: BrowserLaunchRequest) -> Result<()> {
        Ok(())
    }

    async fn extract_markdown(&self, _window_label: &str) -> Result<String> {
        Ok(String::new())
    }

    async fn close_window(&self, _window_label: &str) -> Result<()> {
        Ok(())
    }
}

struct BrowserSessionEntry {
    window_label: String,
    data_directory: PathBuf,
    events: Arc<dyn EventSink>,
}

pub struct BrowserResearchRunner {
    pub provider_id: String,
    pub display_name: String,
    pub target_url: String,
    pub host: Arc<dyn BrowserHost>,
    sessions: Arc<Mutex<HashMap<String, BrowserSessionEntry>>>,
}

fn sanitize_window_label_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

impl BrowserResearchRunner {
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        target_url: impl Into<String>,
        host: Arc<dyn BrowserHost>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            target_url: target_url.into(),
            host,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn from_config(cfg: BrowserProviderConfig, host: Arc<dyn BrowserHost>) -> Self {
        let provider_id = normalize_browser_id(&cfg.id);
        Self::new(provider_id, cfg.display_name, cfg.target_url, host)
    }

    pub fn default_gemini(host: Arc<dyn BrowserHost>) -> Self {
        Self::new(
            "browser:gemini",
            "Gemini Deep Research",
            "https://gemini.google.com/app",
            host,
        )
    }

    pub async fn extract_research_markdown(&self, session_id: &str) -> Result<String> {
        let window_label = {
            let guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("browser session map lock poisoned: {e}"))?;
            guard
                .get(session_id)
                .map(|entry| entry.window_label.clone())
                .ok_or_else(|| anyhow!("browser session not found: {session_id}"))?
        };
        self.host.extract_markdown(&window_label).await
    }
}

#[async_trait]
impl AgentRunner for BrowserResearchRunner {
    fn id(&self) -> &str {
        &self.provider_id
    }

    fn kind(&self) -> RunnerKind {
        RunnerKind::Browser
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn default_env_key(&self) -> &str {
        ""
    }

    async fn spawn(&self, task: TaskPayload, events: Arc<dyn EventSink>) -> Result<String> {
        std::fs::create_dir_all(&task.profile.config_dir)?;
        let window_label = format!(
            "browser-{}-{}",
            sanitize_window_label_segment(&self.provider_id),
            sanitize_window_label_segment(&task.profile.id)
        );
        let req = BrowserLaunchRequest {
            window_label: window_label.clone(),
            target_url: self.target_url.clone(),
            data_directory: task.profile.config_dir.clone(),
            verbatim_prompt: task.prompt,
        };

        self.host.open_and_stage_prompt(req).await?;

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("browser session map lock poisoned: {e}"))?;
            guard.insert(
                task.tab_id.clone(),
                BrowserSessionEntry {
                    window_label,
                    data_directory: task.profile.config_dir.clone(),
                    events: Arc::clone(&events),
                },
            );
        }

        events.emit_tab_status(&task.tab_id, TabStatus::ReadyPressEnter);
        Ok(task.tab_id)
    }

    async fn write_input(&self, _session_id: &str, _data: &[u8]) -> Result<()> {
        Ok(())
    }

    async fn send_followup(&self, session_id: &str, prompt: &str) -> Result<()> {
        let (window_label, data_directory, events) = {
            let guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("browser session map lock poisoned: {e}"))?;
            let entry = guard
                .get(session_id)
                .ok_or_else(|| anyhow!("browser session not found: {session_id}"))?;
            (
                entry.window_label.clone(),
                entry.data_directory.clone(),
                Arc::clone(&entry.events),
            )
        };

        // Human-in-the-loop safety: stage verbatim follow-up prompt in the existing browser tab,
        // mark ReadyPressEnter, and NEVER auto-submit.
        let req = BrowserLaunchRequest {
            window_label,
            target_url: self.target_url.clone(),
            data_directory,
            verbatim_prompt: prompt.to_string(),
        };
        self.host.open_and_stage_prompt(req).await?;
        events.emit_tab_status(session_id, TabStatus::ReadyPressEnter);
        Ok(())
    }

    async fn kill(&self, session_id: &str) -> Result<()> {
        let close_target = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("browser session map lock poisoned: {e}"))?;
            guard.remove(session_id).map(|entry| {
                let label = entry.window_label;
                let still_in_use = guard
                    .values()
                    .any(|existing| existing.window_label == label);
                (label, !still_in_use)
            })
        };
        if let Some((label, true)) = close_target {
            self.host.close_window(&label).await?;
        }
        Ok(())
    }
}

struct ApiSessionState {
    history: Vec<Value>,
    input_buf: String,
    profile_id: String,
    events: Arc<dyn EventSink>,
    active_task: Option<tokio::task::JoinHandle<()>>,
}

pub struct ApiAgentRunner {
    pub config: ApiProviderConfig,
    client: reqwest::Client,
    sessions: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<ApiSessionState>>>>>,
    detector: Arc<RateLimitDetector>,
    secret_store: Option<Arc<dyn SecretStore>>,
    redactor: Arc<SecretRedactor>,
}

impl ApiAgentRunner {
    pub fn new(config: ApiProviderConfig) -> Self {
        Self::with_security(config, None, Arc::new(SecretRedactor::new_empty()))
    }

    pub fn with_security(
        config: ApiProviderConfig,
        secret_store: Option<Arc<dyn SecretStore>>,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        let client = crate::core::build_http_client(Duration::from_secs(300));
        Self {
            config,
            client,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            detector: Arc::new(RateLimitDetector::new()),
            secret_store,
            redactor,
        }
    }

    fn resolve_bearer_token(
        config: &ApiProviderConfig,
        secret_store: Option<&Arc<dyn SecretStore>>,
    ) -> Option<SecretString> {
        if let Some(ref_id) = config
            .secret_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(store) = secret_store {
                if let Ok(Some(sec)) = store.get_secret(ref_id) {
                    if !sec.expose_secret().trim().is_empty() {
                        return Some(sec);
                    }
                }
            }
        }
        let inline = config.api_key.trim();
        if inline.is_empty() {
            None
        } else {
            Some(SecretString::from(inline.to_string()))
        }
    }

    fn build_system_message(&self, injected_skills: &[PathBuf]) -> Option<String> {
        let mut sections: Vec<String> = Vec::new();
        for path in injected_skills {
            if let Ok(content) = std::fs::read_to_string(path) {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("skill.md");
                    sections.push(format!("### {name}\n{trimmed}"));
                }
            }
        }
        if let Some(sys) = &self.config.system_prompt {
            let trimmed = sys.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_string());
            }
        }
        if sections.is_empty() {
            None
        } else {
            Some(sections.join("\n\n"))
        }
    }

    fn spawn_completion_turn(
        &self,
        session_id: String,
        session: Arc<tokio::sync::Mutex<ApiSessionState>>,
        messages: Vec<Value>,
        profile_id: String,
        events: Arc<dyn EventSink>,
    ) -> tokio::task::JoinHandle<()> {
        let client = self.client.clone();
        let config = self.config.clone();
        let detector = Arc::clone(&self.detector);
        let secret_store = self.secret_store.clone();
        let redactor = Arc::clone(&self.redactor);

        tokio::spawn(async move {
            let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
            let body = json!({
                "model": config.model,
                "messages": messages,
                "stream": true,
            });

            let mut req = client
                .post(&url)
                .header(CONTENT_TYPE, "application/json")
                .json(&body);

            if let Some(token) = Self::resolve_bearer_token(&config, secret_store.as_ref()) {
                req = req.header(AUTHORIZATION, format!("Bearer {}", token.expose_secret().trim()));
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(err) => {
                    let scrubbed_err = redactor.scrub_str(&err.to_string());
                    let msg = format!("\r\n\x1b[1;31m[API Request Error] {scrubbed_err}\x1b[0m\r\n");
                    events.emit_pty_output(&session_id, msg.as_bytes());
                    emit_api_followup_prompt(&session_id, &events);
                    return;
                }
            };

            let status = resp.status();
            let content_type = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let err_body = resp.text().await.unwrap_or_default();
                let scrubbed_body = redactor.scrub_str(&err_body);
                let matched_line = if scrubbed_body.trim().is_empty() {
                    "HTTP 429 Too Many Requests".to_string()
                } else {
                    format!("HTTP 429: {}", scrubbed_body.lines().next().unwrap_or("").trim())
                };
                emit_api_rate_limit(
                    &session_id,
                    &config.id,
                    &profile_id,
                    matched_line,
                    &events,
                );
                return;
            }

            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                let scrubbed_body = redactor.scrub_str(&err_body);
                if let Some(matched) = detector.scan_chunk(scrubbed_body.as_bytes()) {
                    emit_api_rate_limit(&session_id, &config.id, &profile_id, matched, &events);
                    return;
                }
                let msg = format!(
                    "\r\n\x1b[1;31m[API Error {}]\x1b[0m {}\r\n",
                    status.as_u16(),
                    scrubbed_body.trim()
                );
                events.emit_pty_output(&session_id, msg.as_bytes());
                emit_api_followup_prompt(&session_id, &events);
                return;
            }

            let mut assistant_reply = String::new();
            let mut prev_was_cr = false;

            if content_type.contains("application/json") {
                match resp.text().await {
                    Ok(raw) => {
                        if let Some(err_msg) = extract_json_error(&raw) {
                            let scrubbed_err = redactor.scrub_str(&err_msg);
                            if let Some(matched) = detector.scan_chunk(scrubbed_err.as_bytes()) {
                                emit_api_rate_limit(
                                    &session_id,
                                    &config.id,
                                    &profile_id,
                                    matched,
                                    &events,
                                );
                                return;
                            }
                            let msg = format!("\r\n\x1b[1;31m[API Error]\x1b[0m {scrubbed_err}\r\n");
                            events.emit_pty_output(&session_id, msg.as_bytes());
                            emit_api_followup_prompt(&session_id, &events);
                            return;
                        }
                        if let Some(content) = extract_non_streaming_content(&raw) {
                            let scrubbed_content = redactor.scrub_str(&content);
                            assistant_reply.push_str(&scrubbed_content);
                            let term_bytes = normalize_crlf(&scrubbed_content, &mut prev_was_cr);
                            events.emit_pty_output(&session_id, term_bytes.as_bytes());
                        }
                    }
                    Err(err) => {
                        let scrubbed_err = redactor.scrub_str(&err.to_string());
                        let msg = format!("\r\n\x1b[1;31m[API Read Error] {scrubbed_err}\x1b[0m\r\n");
                        events.emit_pty_output(&session_id, msg.as_bytes());
                        emit_api_followup_prompt(&session_id, &events);
                        return;
                    }
                }
            } else {
                let mut line_buf: Vec<u8> = Vec::new();
                let mut raw_buf: Vec<u8> = Vec::new();
                let mut saw_sse = false;
                let mut done = false;
                let mut resp = resp;
                let mut sse_redactor = StatefulChunkRedactor::new(Arc::clone(&redactor));

                while !done {
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            if !saw_sse {
                                raw_buf.extend_from_slice(&chunk);
                            }
                            line_buf.extend_from_slice(&chunk);

                            while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
                                let raw_line: Vec<u8> = line_buf.drain(..=pos).collect();
                                let line = String::from_utf8_lossy(&raw_line);
                                let trimmed = line.trim_end_matches(&['\r', '\n'][..]).trim();
                                if let Some(data_payload) = trimmed.strip_prefix("data:") {
                                    saw_sse = true;
                                    let payload = data_payload.trim();
                                    if payload == "[DONE]" {
                                        done = true;
                                        break;
                                    }
                                    if let Ok(val) = serde_json::from_str::<Value>(payload) {
                                        if let Some(err_str) = val
                                            .get("error")
                                            .map(|e| e.to_string())
                                        {
                                            let scrubbed_err = redactor.scrub_str(&err_str);
                                            if let Some(matched) =
                                                detector.scan_chunk(scrubbed_err.as_bytes())
                                            {
                                                emit_api_rate_limit(
                                                    &session_id,
                                                    &config.id,
                                                    &profile_id,
                                                    matched,
                                                    &events,
                                                );
                                                return;
                                            }
                                        }
                                        if let Some(delta) = extract_sse_delta(&val) {
                                            if !delta.is_empty() {
                                                assistant_reply.push_str(&delta);
                                                let term =
                                                    normalize_crlf(&delta, &mut prev_was_cr);
                                                let scrubbed = sse_redactor.push_chunk(term.as_bytes());
                                                if !scrubbed.is_empty() {
                                                    events.emit_pty_output(
                                                        &session_id,
                                                        &scrubbed,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let tail = sse_redactor.flush();
                            if !tail.is_empty() {
                                events.emit_pty_output(&session_id, &tail);
                            }
                            let scrubbed_err = redactor.scrub_str(&err.to_string());
                            let msg =
                                format!("\r\n\x1b[1;31m[API Stream Error] {scrubbed_err}\x1b[0m\r\n");
                            events.emit_pty_output(&session_id, msg.as_bytes());
                            emit_api_followup_prompt(&session_id, &events);
                            return;
                        }
                    }
                }

                // Flush trailing SSE line if stream ended without a trailing newline.
                if !done && !line_buf.is_empty() {
                    let line = String::from_utf8_lossy(&line_buf);
                    let trimmed = line.trim();
                    if let Some(data_payload) = trimmed.strip_prefix("data:") {
                        saw_sse = true;
                        let payload = data_payload.trim();
                        if payload != "[DONE]" {
                            if let Ok(val) = serde_json::from_str::<Value>(payload) {
                                if let Some(delta) = extract_sse_delta(&val) {
                                    if !delta.is_empty() {
                                        assistant_reply.push_str(&delta);
                                        let term = normalize_crlf(&delta, &mut prev_was_cr);
                                        let scrubbed = sse_redactor.push_chunk(term.as_bytes());
                                        if !scrubbed.is_empty() {
                                            events.emit_pty_output(&session_id, &scrubbed);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let sse_tail = sse_redactor.flush();
                if !sse_tail.is_empty() {
                    events.emit_pty_output(&session_id, &sse_tail);
                }

                // Non-streaming JSON fallback when server omitted `application/json`.
                if !saw_sse && !raw_buf.is_empty() {
                    let raw = String::from_utf8_lossy(&raw_buf);
                    if let Some(err_msg) = extract_json_error(&raw) {
                        let scrubbed_err = redactor.scrub_str(&err_msg);
                        if let Some(matched) = detector.scan_chunk(scrubbed_err.as_bytes()) {
                            emit_api_rate_limit(
                                &session_id,
                                &config.id,
                                &profile_id,
                                matched,
                                &events,
                            );
                            return;
                        }
                        let msg = format!("\r\n\x1b[1;31m[API Error]\x1b[0m {scrubbed_err}\r\n");
                        events.emit_pty_output(&session_id, msg.as_bytes());
                        emit_api_followup_prompt(&session_id, &events);
                        return;
                    }
                    if let Some(content) = extract_non_streaming_content(&raw) {
                        let scrubbed_content = redactor.scrub_str(&content);
                        assistant_reply.push_str(&scrubbed_content);
                        let term = normalize_crlf(&scrubbed_content, &mut prev_was_cr);
                        events.emit_pty_output(&session_id, term.as_bytes());
                    }
                }
            }

            if !assistant_reply.is_empty() {
                let scrubbed_history = redactor.scrub_str(&assistant_reply);
                let mut guard = session.lock().await;
                guard.history.push(json!({
                    "role": "assistant",
                    "content": scrubbed_history,
                }));
            }

            emit_api_followup_prompt(&session_id, &events);
        })
    }
}

fn emit_api_followup_prompt(session_id: &str, events: &Arc<dyn EventSink>) {
    events.emit_pty_output(
        session_id,
        b"\r\n\r\n\x1b[90m> Follow-up (type & press Enter):\x1b[0m ",
    );
    events.emit_tab_status(session_id, TabStatus::WaitingInput);
}

fn emit_api_rate_limit(
    session_id: &str,
    provider_id: &str,
    profile_id: &str,
    matched_line: String,
    events: &Arc<dyn EventSink>,
) {
    let msg = format!("\r\n\x1b[1;31m[Rate Limit Reached]\x1b[0m {matched_line}\r\n");
    events.emit_pty_output(session_id, msg.as_bytes());
    events.emit_limit_reached(LimitReachedEvent {
        tab_id: session_id.to_string(),
        provider_id: provider_id.to_string(),
        profile_id: profile_id.to_string(),
        matched_line,
        next_profile_id: None,
    });
    events.emit_tab_status(session_id, TabStatus::LimitReached);
}

fn normalize_crlf(chunk: &str, prev_was_cr: &mut bool) -> String {
    let mut out = String::with_capacity(chunk.len() + 8);
    for ch in chunk.chars() {
        if ch == '\n' {
            if !*prev_was_cr {
                out.push('\r');
            }
            out.push('\n');
            *prev_was_cr = false;
        } else {
            *prev_was_cr = ch == '\r';
            out.push(ch);
        }
    }
    out
}

fn extract_sse_delta(val: &Value) -> Option<String> {
    val.get("choices")?
        .get(0)?
        .get("delta")
        .and_then(|d| d.get("content"))
        .and_then(|c| c.as_str())
        .or_else(|| {
            val.get("choices")?
                .get(0)?
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
        })
        .map(ToString::to_string)
}

fn extract_non_streaming_content(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    val.get("choices")?
        .get(0)?
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .or_else(|| {
            val.get("choices")?
                .get(0)?
                .get("text")
                .and_then(|t| t.as_str())
        })
        .map(ToString::to_string)
}

fn extract_json_error(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let err = val.get("error")?;
    if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
        Some(msg.to_string())
    } else {
        Some(err.to_string())
    }
}

#[async_trait]
impl AgentRunner for ApiAgentRunner {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn kind(&self) -> RunnerKind {
        RunnerKind::Api
    }

    fn display_name(&self) -> &str {
        &self.config.display_name
    }

    fn default_env_key(&self) -> &str {
        ""
    }

    async fn spawn(&self, task: TaskPayload, events: Arc<dyn EventSink>) -> Result<String> {
        let session_id = task.tab_id.clone();
        events.emit_tab_status(&session_id, TabStatus::Running);

        let header = format!(
            "\x1b[1;36m● {} ({})\x1b[0m\r\n",
            self.config.display_name, self.config.model
        );
        events.emit_pty_output(&session_id, header.as_bytes());

        let mut history: Vec<Value> = Vec::new();
        if let Some(sys_msg) = self.build_system_message(&task.injected_skills) {
            history.push(json!({
                "role": "system",
                "content": sys_msg,
            }));
        }

        let has_initial_prompt = !task.prompt.trim().is_empty();
        if has_initial_prompt {
            history.push(json!({
                "role": "user",
                "content": task.prompt,
            }));
        }

        let state = Arc::new(tokio::sync::Mutex::new(ApiSessionState {
            history: history.clone(),
            input_buf: String::new(),
            profile_id: task.profile.id.clone(),
            events: Arc::clone(&events),
            active_task: None,
        }));

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("API session map lock poisoned: {e}"))?;
            guard.insert(session_id.clone(), Arc::clone(&state));
        }

        if has_initial_prompt {
            let handle = self.spawn_completion_turn(
                session_id.clone(),
                Arc::clone(&state),
                history,
                task.profile.id,
                events,
            );
            let mut guard = state.lock().await;
            guard.active_task = Some(handle);
        } else {
            emit_api_followup_prompt(&session_id, &events);
        }

        Ok(session_id)
    }

    async fn write_input(&self, session_id: &str, data: &[u8]) -> Result<()> {
        let session = {
            let guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("API session map lock poisoned: {e}"))?;
            guard
                .get(session_id)
                .cloned()
                .ok_or_else(|| anyhow!("API session not found: {session_id}"))?
        };

        // Ignore ANSI CSI/escape sequences (arrow keys, etc.).
        if data.starts_with(b"\x1b[") || (data.len() > 1 && data[0] == 0x1b) {
            return Ok(());
        }

        let text = String::from_utf8_lossy(data);
        let mut pending_submission: Option<(Vec<Value>, String, Arc<dyn EventSink>)> = None;

        {
            let mut guard = session.lock().await;
            let events = Arc::clone(&guard.events);

            for ch in text.chars() {
                match ch {
                    '\x7f' | '\x08' => {
                        if guard.input_buf.pop().is_some() {
                            events.emit_pty_output(session_id, b"\x08 \x08");
                        }
                    }
                    '\r' | '\n' => {
                        if !guard.input_buf.trim().is_empty() {
                            let prompt = std::mem::take(&mut guard.input_buf);
                            events.emit_pty_output(session_id, b"\r\n");
                            events.emit_tab_status(session_id, TabStatus::Running);
                            guard.history.push(json!({
                                "role": "user",
                                "content": prompt,
                            }));
                            if let Some(prev) = guard.active_task.take() {
                                prev.abort();
                            }
                            pending_submission = Some((
                                guard.history.clone(),
                                guard.profile_id.clone(),
                                Arc::clone(&events),
                            ));
                            break;
                        }
                    }
                    '\x03' => {
                        guard.input_buf.clear();
                        if let Some(prev) = guard.active_task.take() {
                            prev.abort();
                        }
                        events.emit_pty_output(session_id, b"^C");
                        emit_api_followup_prompt(session_id, &events);
                    }
                    c if !c.is_control() => {
                        guard.input_buf.push(c);
                        let mut buf = [0u8; 4];
                        let encoded = c.encode_utf8(&mut buf);
                        events.emit_pty_output(session_id, encoded.as_bytes());
                    }
                    _ => {}
                }
            }
        }

        if let Some((messages, profile_id, events)) = pending_submission {
            let handle = self.spawn_completion_turn(
                session_id.to_string(),
                Arc::clone(&session),
                messages,
                profile_id,
                events,
            );
            let mut guard = session.lock().await;
            guard.active_task = Some(handle);
        }

        Ok(())
    }

    async fn send_followup(&self, session_id: &str, prompt: &str) -> Result<()> {
        if prompt.trim().is_empty() {
            return Ok(());
        }
        let session = {
            let guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("API session map lock poisoned: {e}"))?;
            guard
                .get(session_id)
                .cloned()
                .ok_or_else(|| anyhow!("API session not found: {session_id}"))?
        };

        let (messages, profile_id, events) = {
            let mut guard = session.lock().await;
            guard.input_buf.clear();
            let events = Arc::clone(&guard.events);
            let mut prev_was_cr = false;
            let echoed = normalize_crlf(prompt, &mut prev_was_cr);
            let banner = format!("\r\n\x1b[1;32m> \x1b[0m{echoed}\r\n");
            events.emit_pty_output(session_id, banner.as_bytes());
            events.emit_tab_status(session_id, TabStatus::Running);
            guard.history.push(json!({
                "role": "user",
                "content": prompt,
            }));
            if let Some(prev) = guard.active_task.take() {
                prev.abort();
            }
            (guard.history.clone(), guard.profile_id.clone(), events)
        };

        let handle = self.spawn_completion_turn(
            session_id.to_string(),
            Arc::clone(&session),
            messages,
            profile_id,
            events,
        );
        let mut guard = session.lock().await;
        guard.active_task = Some(handle);
        Ok(())
    }

    async fn kill(&self, session_id: &str) -> Result<()> {
        let removed = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|e| anyhow!("API session map lock poisoned: {e}"))?;
            guard.remove(session_id)
        };
        if let Some(session) = removed {
            let mut guard = session.lock().await;
            if let Some(handle) = guard.active_task.take() {
                handle.abort();
            }
            guard.events.emit_tab_status(session_id, TabStatus::Exited);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::profile::ProfileStatus;
    use std::time::Duration;
    use tempfile::tempdir;

    #[derive(Default)]
    struct RecordingEventSink {
        pty_output: Mutex<Vec<(String, Vec<u8>)>>,
        limit_events: Mutex<Vec<LimitReachedEvent>>,
        statuses: Mutex<Vec<(String, TabStatus)>>,
    }

    impl EventSink for RecordingEventSink {
        fn emit_pty_output(&self, tab_id: &str, data: &[u8]) {
            self.pty_output
                .lock()
                .unwrap()
                .push((tab_id.to_string(), data.to_vec()));
        }

        fn emit_limit_reached(&self, event: LimitReachedEvent) {
            self.limit_events.lock().unwrap().push(event);
        }

        fn emit_tab_status(&self, tab_id: &str, status: TabStatus) {
            self.statuses
                .lock()
                .unwrap()
                .push((tab_id.to_string(), status));
        }
    }

    #[derive(Default)]
    struct MockBrowserHost {
        staged_requests: Mutex<Vec<BrowserLaunchRequest>>,
        closed_windows: Mutex<Vec<String>>,
        markdown_response: Mutex<String>,
    }

    #[async_trait]
    impl BrowserHost for MockBrowserHost {
        async fn open_and_stage_prompt(&self, req: BrowserLaunchRequest) -> Result<()> {
            self.staged_requests.lock().unwrap().push(req);
            Ok(())
        }

        async fn extract_markdown(&self, _window_label: &str) -> Result<String> {
            Ok(self.markdown_response.lock().unwrap().clone())
        }

        async fn close_window(&self, window_label: &str) -> Result<()> {
            self.closed_windows
                .lock()
                .unwrap()
                .push(window_label.to_string());
            Ok(())
        }
    }

    fn make_profile(provider_id: &str, env_var_name: &str, config_dir: PathBuf) -> AccountProfile {
        AccountProfile {
            id: format!("{provider_id}-default"),
            provider_id: provider_id.to_string(),
            label: "Default".to_string(),
            config_dir,
            env_var_name: env_var_name.to_string(),
            status: ProfileStatus::Ready,
            last_limited_at: None,
            requests_count: 0,
        }
    }

    #[test]
    fn default_cli_providers_registers_all_four_without_code_duplication() {
        let configs = default_cli_providers();
        assert_eq!(configs.len(), 4);

        let runners: Vec<Box<dyn AgentRunner>> = configs
            .into_iter()
            .map(|cfg| Box::new(CliPtyRunner::new(cfg)) as Box<dyn AgentRunner>)
            .collect();

        let ids: Vec<&str> = runners.iter().map(|r| r.id()).collect();
        assert_eq!(ids, vec!["antigravity", "claude", "codex", "qwen"]);

        let env_keys: Vec<&str> = runners.iter().map(|r| r.default_env_key()).collect();
        assert_eq!(
            env_keys,
            vec![
                "XDG_CONFIG_HOME",
                "CLAUDE_CONFIG_DIR",
                "CODEX_HOME",
                "QWEN_CONFIG_DIR"
            ]
        );

        for runner in &runners {
            assert_eq!(runner.kind(), RunnerKind::Cli);
            assert!(!runner.display_name().is_empty());
        }
    }

    #[tokio::test]
    async fn browser_runner_stages_verbatim_prompt_and_emits_ready_press_enter_without_autosubmit()
    {
        let dir = tempdir().unwrap();
        let profile_dir = dir.path().join("gemini-profile");

        let host = Arc::new(MockBrowserHost::default());
        *host.markdown_response.lock().unwrap() = "# Research Summary".to_string();

        let runner = BrowserResearchRunner::default_gemini(host.clone());
        assert_eq!(runner.id(), "browser:gemini");
        assert_eq!(runner.kind(), RunnerKind::Browser);
        assert_eq!(runner.default_env_key(), "");

        let verbatim =
            "Compare Rust async runtimes:\n  1. tokio\n  2. smol\nKeep every character exact!";
        let task = TaskPayload {
            tab_id: "tab-browser-1".to_string(),
            prompt: verbatim.to_string(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("browser:gemini", "", profile_dir.clone()),
            injected_skills: vec![PathBuf::from("ignored-for-browser.md")],
        };

        let sink = Arc::new(RecordingEventSink::default());
        let session_id = runner.spawn(task, sink.clone()).await.unwrap();
        assert_eq!(session_id, "tab-browser-1");

        // Browser tabs ignore write_input (human-in-the-loop safety).
        runner.write_input(&session_id, b"\r\n").await.unwrap();

        {
            let staged = host.staged_requests.lock().unwrap();
            assert_eq!(staged.len(), 1);
            assert_eq!(
                staged[0].window_label,
                "browser-browser-gemini-browser-gemini-default"
            );
            assert_eq!(staged[0].target_url, "https://gemini.google.com/app");
            assert_eq!(staged[0].data_directory, profile_dir);
            assert!(profile_dir.exists());
            assert_eq!(staged[0].verbatim_prompt, verbatim);
        }

        {
            let statuses = sink.statuses.lock().unwrap();
            assert_eq!(
                statuses.as_slice(),
                &[("tab-browser-1".to_string(), TabStatus::ReadyPressEnter)]
            );
        }

        let extracted = runner
            .extract_research_markdown("tab-browser-1")
            .await
            .unwrap();
        assert_eq!(extracted, "# Research Summary");

        runner.kill("tab-browser-1").await.unwrap();
        assert_eq!(
            host.closed_windows.lock().unwrap().as_slice(),
            &["browser-browser-gemini-browser-gemini-default".to_string()]
        );
    }

    #[test]
    fn default_browser_providers_registers_six_research_browsers() {
        let configs = default_browser_providers();
        assert_eq!(configs.len(), 6);

        let host = Arc::new(NoopBrowserHost);
        let runners: Vec<Box<dyn AgentRunner>> = configs
            .into_iter()
            .map(|cfg| Box::new(BrowserResearchRunner::from_config(cfg, host.clone())) as Box<dyn AgentRunner>)
            .collect();

        let ids: Vec<&str> = runners.iter().map(|r| r.id()).collect();
        assert_eq!(
            ids,
            vec![
                "browser:gemini",
                "browser:chatgpt",
                "browser:qwen",
                "browser:kimi",
                "browser:claude",
                "browser:perplexity",
            ]
        );
        for runner in &runners {
            assert_eq!(runner.kind(), RunnerKind::Browser);
            assert!(!runner.display_name().is_empty());
        }
    }

    #[tokio::test]
    async fn api_agent_runner_streams_response_and_detects_429() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            // 1st request: streamed SSE 200 OK
            let (mut sock1, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = sock1.read(&mut req_buf).await.unwrap();
            let sse_body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"world!\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse_body.len(),
                sse_body
            );
            sock1.write_all(resp1.as_bytes()).await.unwrap();
            let _ = sock1.shutdown().await;

            // 2nd request: HTTP 429 Too Many Requests
            let (mut sock2, _) = listener.accept().await.unwrap();
            let _ = sock2.read(&mut req_buf).await.unwrap();
            let err_body = "{\"error\":{\"message\":\"429 rate limit exceeded\"}}";
            let resp2 = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                err_body.len(),
                err_body
            );
            sock2.write_all(resp2.as_bytes()).await.unwrap();
            let _ = sock2.shutdown().await;
        });

        let dir = tempdir().unwrap();
        let skill_path = dir.path().join("rust-SKILL.md");
        std::fs::write(&skill_path, "Always write idiomatic Rust.").unwrap();

        let runner = ApiAgentRunner::new(ApiProviderConfig {
            id: "mock-api".to_string(),
            display_name: "Mock OpenRouter".to_string(),
            base_url: format!("http://{addr}/v1"),
            model: "test/model-1".to_string(),
            api_key: "sk-test-key".to_string(),
            secret_ref: None,
            system_prompt: Some("You are helpful.".to_string()),
        });

        assert_eq!(runner.id(), "mock-api");
        assert_eq!(runner.kind(), RunnerKind::Api);
        assert_eq!(runner.default_env_key(), "");

        let sink = Arc::new(RecordingEventSink::default());
        let task = TaskPayload {
            tab_id: "tab-api-1".to_string(),
            prompt: "Say hello".to_string(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("mock-api", "", dir.path().join("api-prof")),
            injected_skills: vec![skill_path],
        };

        let session_id = runner.spawn(task, sink.clone()).await.unwrap();
        assert_eq!(session_id, "tab-api-1");

        // Wait for WaitingInput after the streamed response completes.
        for _ in 0..200 {
            let waiting = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .any(|(_, s)| *s == TabStatus::WaitingInput);
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let output_bytes: Vec<u8> = sink
            .pty_output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, b)| b.iter().copied())
            .collect();
        let output_str = String::from_utf8_lossy(&output_bytes);
        assert!(
            output_str.contains("Hello world!"),
            "expected streamed text in output, got: {output_str:?}"
        );
        assert!(output_str.contains("Mock OpenRouter (test/model-1)"));

        // Type follow-up prompt into xterm input buffer (testing backspace + Enter).
        runner.write_input(&session_id, b"nextx\x7f\r").await.unwrap();

        for _ in 0..200 {
            let has_limit = !sink.limit_events.lock().unwrap().is_empty();
            if has_limit {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        {
            let limits = sink.limit_events.lock().unwrap();
            assert_eq!(limits.len(), 1);
            assert_eq!(limits[0].tab_id, "tab-api-1");
            assert_eq!(limits[0].provider_id, "mock-api");
            assert!(limits[0].matched_line.contains("429"));
        }

        let statuses: Vec<TabStatus> = sink
            .statuses
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| *s)
            .collect();
        assert!(statuses.contains(&TabStatus::Running));
        assert!(statuses.contains(&TabStatus::WaitingInput));
        assert!(statuses.contains(&TabStatus::LimitReached));

        runner.kill(&session_id).await.unwrap();
        server_task.await.unwrap();
    }

    #[test]
    fn cli_runner_prompt_formatter_prepends_context_only_when_skills_present() {
        let raw = "Refactor the auth middleware.";
        assert_eq!(CliPtyRunner::format_initial_prompt(raw, &[]), raw);

        let skills = vec![PathBuf::from("security.md"), PathBuf::from("rust.md")];
        let formatted = CliPtyRunner::format_initial_prompt(raw, &skills);
        assert_eq!(
            formatted,
            "Read and strictly follow all files in .harness-context/ before making changes.\n\nRefactor the auth middleware."
        );
    }

    #[tokio::test]
    async fn cli_pty_runner_streams_output_and_detects_simulated_429_rate_limit() {
        let dir = tempdir().unwrap();
        let profile_dir = dir.path().join("cli-profile");

        #[cfg(windows)]
        let (binary, default_args) = (
            "cmd.exe".to_string(),
            vec![
                "/C".to_string(),
                "echo Error 429: usage limit reached".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (binary, default_args) = (
            "sh".to_string(),
            vec![
                "-c".to_string(),
                "echo Error 429: usage limit reached".to_string(),
            ],
        );

        let runner = CliPtyRunner::new(ProviderConfig {
            id: "test-cli".to_string(),
            display_name: "Test CLI".to_string(),
            binary,
            default_args,
            env_config_key: "TEST_CLI_HOME".to_string(),
            prompt_delivery: InitialPromptDelivery::PtyStdin,
            prompt_flag: None,
        });

        let task = TaskPayload {
            tab_id: "tab-cli-429".to_string(),
            prompt: String::new(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("test-cli", "TEST_CLI_HOME", profile_dir.clone()),
            injected_skills: Vec::new(),
        };

        let sink = Arc::new(RecordingEventSink::default());
        let session_id = runner.spawn(task, sink.clone()).await.unwrap();
        assert_eq!(session_id, "tab-cli-429");
        assert!(profile_dir.exists());

        for _ in 0..200 {
            let has_limit = !sink.limit_events.lock().unwrap().is_empty();
            let has_exited = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .any(|(_, s)| *s == TabStatus::Exited);
            if has_limit && has_exited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let collected_bytes: Vec<u8> = sink
            .pty_output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect();
        let output_text = String::from_utf8_lossy(&collected_bytes);
        assert!(
            output_text.contains("429"),
            "expected PTY output to contain '429', got: {output_text:?}"
        );

        {
            let limits = sink.limit_events.lock().unwrap();
            assert_eq!(limits.len(), 1);
            assert_eq!(limits[0].tab_id, "tab-cli-429");
            assert_eq!(limits[0].provider_id, "test-cli");
            assert_eq!(limits[0].profile_id, "test-cli-default");
            assert!(limits[0].matched_line.contains("429"));
        }

        let statuses: Vec<TabStatus> = sink
            .statuses
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| *s)
            .collect();
        assert!(statuses.contains(&TabStatus::Running));
        assert!(statuses.contains(&TabStatus::LimitReached));

        runner.kill("tab-cli-429").await.unwrap();
    }

    #[test]
    fn posix_shell_quote_handles_spaces_quotes_and_tilde() {
        assert_eq!(posix_shell_quote("simple"), "'simple'");
        assert_eq!(posix_shell_quote("/opt/my repo"), "'/opt/my repo'");
        assert_eq!(posix_shell_quote("it's"), "'it'\\''s'");
        assert_eq!(
            posix_shell_quote("~/projects/my app/it's"),
            "~/'projects/my app/it'\\''s'"
        );
    }

    #[test]
    fn build_ssh_args_and_remote_command_for_linux_worker() {
        let remote_cmd = build_ssh_remote_command(
            "~/workspaces/api server",
            "~/.harness-profiles/claude-work",
            "CLAUDE_CONFIG_DIR",
            "claude",
            &["--verbose".to_string()],
        );
        assert_eq!(
            remote_cmd,
            "mkdir -p ~/'.harness-profiles/claude-work' && cd ~/'workspaces/api server' && export CLAUDE_CONFIG_DIR=~/'.harness-profiles/claude-work' && exec 'claude' '--verbose'"
        );

        let key = PathBuf::from("C:/Users/dev/.ssh/id_ed25519");
        let args = build_ssh_args("10.0.0.42", "ubuntu", 2222, Some(key.as_path()), &remote_cmd);
        assert_eq!(
            args,
            vec![
                "-t",
                "-p",
                "2222",
                "-i",
                "C:/Users/dev/.ssh/id_ed25519",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=3",
                "ubuntu@10.0.0.42",
                remote_cmd.as_str(),
            ]
        );

        let no_env_cmd = build_ssh_remote_command("/srv/app", "", "", "claude", &[]);
        assert_eq!(no_env_cmd, "cd '/srv/app' && exec 'claude'");
    }

    #[test]
    fn cli_launch_args_deliver_initial_prompt_per_provider_without_stdin_race() {
        let providers = default_cli_providers();
        let prompt = "Create a C++ project structure in this folder.";

        // Antigravity (`agy`): uses `--prompt-interactive <prompt>`, nothing written to stdin at t=0.
        let agy = CliPtyRunner::new(
            providers
                .iter()
                .find(|p| p.id == "antigravity")
                .unwrap()
                .clone(),
        );
        let (agy_args, agy_stdin) = agy.build_launch_args_and_stdin(prompt, &[]);
        assert_eq!(agy_args, vec!["--prompt-interactive", prompt]);
        assert!(agy_stdin.is_none());

        // Claude Code (`claude`): positional prompt argument.
        let claude = CliPtyRunner::new(
            providers.iter().find(|p| p.id == "claude").unwrap().clone(),
        );
        let (claude_args, claude_stdin) = claude.build_launch_args_and_stdin(prompt, &[]);
        assert_eq!(claude_args, vec![prompt]);
        assert!(claude_stdin.is_none());

        // OpenAI Codex (`codex`): positional prompt argument.
        let codex = CliPtyRunner::new(
            providers.iter().find(|p| p.id == "codex").unwrap().clone(),
        );
        let (codex_args, codex_stdin) = codex.build_launch_args_and_stdin(prompt, &[]);
        assert_eq!(codex_args, vec![prompt]);
        assert!(codex_stdin.is_none());

        // Qwen Code (`qwen`): `-i <prompt>`.
        let qwen = CliPtyRunner::new(providers.iter().find(|p| p.id == "qwen").unwrap().clone());
        let (qwen_args, qwen_stdin) = qwen.build_launch_args_and_stdin(prompt, &[]);
        assert_eq!(qwen_args, vec!["-i", prompt]);
        assert!(qwen_stdin.is_none());

        // Empty prompt launches interactive TUI cleanly with zero prompt args.
        let (empty_args, empty_stdin) = agy.build_launch_args_and_stdin("   ", &[]);
        assert!(empty_args.is_empty());
        assert!(empty_stdin.is_none());

        // Generic custom CLI falls back to PTY stdin delivery.
        let custom = CliPtyRunner::new(ProviderConfig {
            id: "custom".to_string(),
            display_name: "Custom".to_string(),
            binary: "custom-cli".to_string(),
            default_args: vec!["--chat".to_string()],
            env_config_key: String::new(),
            prompt_delivery: InitialPromptDelivery::PtyStdin,
            prompt_flag: None,
        });
        let (custom_args, custom_stdin) = custom.build_launch_args_and_stdin(prompt, &[]);
        assert_eq!(custom_args, vec!["--chat"]);
        assert_eq!(custom_stdin.as_deref(), Some(prompt));
    }

    #[tokio::test]
    async fn browser_runner_send_followup_restages_prompt_in_existing_window_without_autosubmit() {
        let dir = tempdir().unwrap();
        let profile_dir = dir.path().join("gemini-followup");
        let host = Arc::new(MockBrowserHost::default());
        let runner = BrowserResearchRunner::default_gemini(host.clone());
        let sink = Arc::new(RecordingEventSink::default());

        let task = TaskPayload {
            tab_id: "tab-browser-followup".to_string(),
            prompt: "Initial prompt".to_string(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("browser:gemini", "", profile_dir.clone()),
            injected_skills: Vec::new(),
        };
        runner.spawn(task, sink.clone()).await.unwrap();

        let followup = "Follow-up question\nWith exact line breaks";
        runner
            .send_followup("tab-browser-followup", followup)
            .await
            .unwrap();

        let staged = host.staged_requests.lock().unwrap();
        assert_eq!(staged.len(), 2);
        assert_eq!(staged[0].window_label, staged[1].window_label);
        assert_eq!(staged[1].data_directory, profile_dir);
        assert_eq!(staged[1].verbatim_prompt, followup);
    }

    #[tokio::test]
    async fn api_agent_runner_send_followup_preserves_conversation_history() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured_second_req = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured_second_req);

        let server_task = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 8192];
                let n = sock.read(&mut req_buf).await.unwrap();
                if idx == 1 {
                    *captured_clone.lock().unwrap() =
                        String::from_utf8_lossy(&req_buf[..n]).into_owned();
                }
                let body = if idx == 0 {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"First reply\"}}]}\n\ndata: [DONE]\n\n"
                } else {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Second reply\"}}]}\n\ndata: [DONE]\n\n"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
                let _ = sock.shutdown().await;
            }
        });

        let dir = tempdir().unwrap();
        let runner = ApiAgentRunner::new(ApiProviderConfig {
            id: "mock-api-followup".to_string(),
            display_name: "Mock API".to_string(),
            base_url: format!("http://{addr}/v1"),
            model: "test/model".to_string(),
            api_key: "sk-test".to_string(),
            secret_ref: None,
            system_prompt: None,
        });
        let sink = Arc::new(RecordingEventSink::default());
        let task = TaskPayload {
            tab_id: "tab-api-followup".to_string(),
            prompt: "Turn 1 context".to_string(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("mock-api-followup", "", dir.path().join("p")),
            injected_skills: Vec::new(),
        };
        runner.spawn(task, sink.clone()).await.unwrap();

        for _ in 0..200 {
            let waiting = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .any(|(_, s)| *s == TabStatus::WaitingInput);
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        runner
            .send_followup("tab-api-followup", "Turn 2 follow-up\nLine 2")
            .await
            .unwrap();

        for _ in 0..200 {
            let waiting_count = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, s)| *s == TabStatus::WaitingInput)
                .count();
            if waiting_count >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let second_req = captured_second_req.lock().unwrap().clone();
        assert!(second_req.contains("Turn 1 context"));
        assert!(second_req.contains("First reply"));
        assert!(second_req.contains("Turn 2 follow-up"));

        runner.kill("tab-api-followup").await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn cli_pty_runner_allowlisted_env_strips_openai_api_key_and_redacts_pty_output() {
        let dir = tempdir().unwrap();
        let profile_dir = dir.path().join("sec-profile");
        let leaked_env_secret = format!("sk-proj-{}", "EnvSecretValueShouldNeverLeak1234");
        std::env::set_var("OPENAI_API_KEY", &leaked_env_secret);

        let redactor = Arc::new(SecretRedactor::new_empty());

        #[cfg(windows)]
        let (binary, default_args) = (
            "cmd.exe".to_string(),
            vec![
                "/C".to_string(),
                "if defined OPENAI_API_KEY (echo ENV=SET) else (echo ENV=UNSET) & echo sk-proj-OutputSecretValue998877665544".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (binary, default_args) = (
            "sh".to_string(),
            vec![
                "-c".to_string(),
                "printf 'ENV=%s\\n' \"${OPENAI_API_KEY:-UNSET}\"; printf 'OUT=sk-proj-'; sleep 0.05; printf 'OutputSecretValue998877665544\\n'".to_string(),
            ],
        );

        let runner = CliPtyRunner::with_redactor(
            ProviderConfig {
                id: "sec-cli".to_string(),
                display_name: "Security Test CLI".to_string(),
                binary,
                default_args,
                env_config_key: "SEC_CLI_HOME".to_string(),
                prompt_delivery: InitialPromptDelivery::PtyStdin,
                prompt_flag: None,
            },
            redactor,
        );

        let task = TaskPayload {
            tab_id: "tab-cli-sec".to_string(),
            prompt: String::new(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("sec-cli", "SEC_CLI_HOME", profile_dir.clone()),
            injected_skills: Vec::new(),
        };

        let sink = Arc::new(RecordingEventSink::default());
        runner.spawn(task, sink.clone()).await.unwrap();

        for _ in 0..200 {
            let has_exited = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .any(|(_, s)| *s == TabStatus::Exited);
            if has_exited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let collected_bytes: Vec<u8> = sink
            .pty_output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect();
        let output_text = String::from_utf8_lossy(&collected_bytes);

        assert!(
            output_text.contains("ENV=UNSET"),
            "expected OPENAI_API_KEY to be stripped from child PTY env, got: {output_text:?}"
        );
        assert!(
            !output_text.contains("OutputSecretValue998877665544"),
            "split PTY secret was not redacted: {output_text:?}"
        );
        assert!(
            output_text.contains("[REDACTED:OPENAI:5544]"),
            "expected redacted placeholder in PTY output, got: {output_text:?}"
        );

        runner.kill("tab-cli-sec").await.unwrap();
    }

    #[tokio::test]
    async fn api_agent_runner_resolves_bearer_token_from_secret_store_and_scrubs_errors() {
        use crate::core::secrets::MemorySecretStore;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let secret_store = Arc::new(MemorySecretStore::new());
        let token = format!("sk-or-v1-{}", "0123456789abcdef0123456789abcdef");
        secret_store
            .set_secret("api:vaulted", &SecretString::from(token.clone()))
            .unwrap();
        let redactor = Arc::new(SecretRedactor::from_secret_store(secret_store.as_ref()));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured_auth = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured_auth);

        let token_in_err = token.clone();
        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap();
            *captured_clone.lock().unwrap() = String::from_utf8_lossy(&req_buf[..n]).into_owned();

            let err_body = format!("{{\"error\":\"rejected token {token_in_err}\"}}");
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                err_body.len(),
                err_body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        });

        let dir = tempdir().unwrap();
        let runner = ApiAgentRunner::with_security(
            ApiProviderConfig {
                id: "vaulted".to_string(),
                display_name: "Vaulted API".to_string(),
                base_url: format!("http://{addr}/v1"),
                model: "test/model".to_string(),
                api_key: String::new(),
                secret_ref: Some("api:vaulted".to_string()),
                system_prompt: None,
            },
            Some(secret_store),
            redactor,
        );

        let sink = Arc::new(RecordingEventSink::default());
        let task = TaskPayload {
            tab_id: "tab-api-vaulted".to_string(),
            prompt: "ping".to_string(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("vaulted", "", dir.path().join("p")),
            injected_skills: Vec::new(),
        };
        runner.spawn(task, sink.clone()).await.unwrap();

        for _ in 0..200 {
            let waiting = sink
                .statuses
                .lock()
                .unwrap()
                .iter()
                .any(|(_, s)| *s == TabStatus::WaitingInput);
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let raw_req = captured_auth.lock().unwrap().to_ascii_lowercase();
        assert!(
            raw_req.contains(&format!("authorization: bearer {}", token.to_ascii_lowercase())),
            "expected resolved bearer token in outgoing HTTP header"
        );

        let out_bytes: Vec<u8> = sink
            .pty_output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, b)| b.iter().copied())
            .collect();
        let out_str = String::from_utf8_lossy(&out_bytes);
        assert!(
            !out_str.contains(&token),
            "API error output leaked raw token: {out_str:?}"
        );
        assert!(
            out_str.contains("[REDACTED:SECRET:cdef]"),
            "expected redacted secret in error output, got: {out_str:?}"
        );

        runner.kill("tab-api-vaulted").await.unwrap();
        server_task.await.unwrap();
    }

    #[cfg(unix)]
    fn is_unix_pid_alive(pid: i32) -> bool {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        let stat_path = format!("/proc/{pid}/stat");
        if let Ok(stat) = std::fs::read_to_string(stat_path) {
            if let Some(rparen) = stat.rfind(')') {
                let after = stat[rparen + 1..].trim_start();
                if after.starts_with('Z') || after.starts_with('X') {
                    return false;
                }
            }
        }
        true
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_pty_runner_kill_terminates_entire_unix_process_group_including_grandchildren() {
        let dir = tempdir().unwrap();
        let profile_dir = dir.path().join("cli-pg-profile");

        let runner = CliPtyRunner::new(ProviderConfig {
            id: "test-pg".to_string(),
            display_name: "Test PG".to_string(),
            binary: "sh".to_string(),
            default_args: vec![
                "-c".to_string(),
                "sleep 60 & echo GRANDCHILD_PID:$!; wait".to_string(),
            ],
            env_config_key: "TEST_PG_HOME".to_string(),
            prompt_delivery: InitialPromptDelivery::PtyStdin,
            prompt_flag: None,
        });

        let task = TaskPayload {
            tab_id: "tab-cli-pg".to_string(),
            prompt: String::new(),
            target: ExecutionTarget::local(dir.path()),
            profile: make_profile("test-pg", "TEST_PG_HOME", profile_dir),
            injected_skills: Vec::new(),
        };

        let sink = Arc::new(RecordingEventSink::default());
        let session_id = runner.spawn(task, sink.clone()).await.unwrap();

        let mut grandchild_pid: Option<i32> = None;
        for _ in 0..200 {
            let collected: Vec<u8> = sink
                .pty_output
                .lock()
                .unwrap()
                .iter()
                .flat_map(|(_, b)| b.iter().copied())
                .collect();
            let text = String::from_utf8_lossy(&collected);
            if let Some(idx) = text.find("GRANDCHILD_PID:") {
                let rest = &text[idx + "GRANDCHILD_PID:".len()..];
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(pid) = digits.parse::<i32>() {
                    if pid > 1 {
                        grandchild_pid = Some(pid);
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let grandchild_pid = grandchild_pid.expect("expected spawned grandchild PID in PTY output");
        assert!(
            is_unix_pid_alive(grandchild_pid),
            "grandchild PID {grandchild_pid} should be alive before runner.kill()"
        );

        runner.kill(&session_id).await.unwrap();

        let mut terminated = false;
        for _ in 0..40 {
            if !is_unix_pid_alive(grandchild_pid) {
                terminated = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            terminated,
            "expected grandchild PID {grandchild_pid} to be terminated by ProcessTreeGuard"
        );
    }
}
