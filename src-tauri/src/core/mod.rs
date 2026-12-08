pub mod github_ingest;
pub mod pipeline;
pub mod profile;
pub mod redactor;
pub mod router;
pub mod runner;
pub mod secrets;
pub mod skill_scanner;
pub mod vault;
pub mod voice;
pub mod worktree;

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

fn non_empty_env(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

fn build_no_proxy(extra_no_proxy: Option<&str>) -> Option<reqwest::NoProxy> {
    let mut entries = vec![
        "127.0.0.1".to_string(),
        "127.0.0.0/8".to_string(),
        "localhost".to_string(),
        "::1".to_string(),
    ];
    if let Some(raw) = extra_no_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(raw.to_string());
    }
    reqwest::NoProxy::from_string(&entries.join(","))
}

fn build_http_client_with_env(
    timeout: std::time::Duration,
    http_proxy: Option<&str>,
    https_proxy: Option<&str>,
    all_proxy: Option<&str>,
    no_proxy_env: Option<&str>,
) -> reqwest::Client {
    let mut builder = reqwest::Client::builder().timeout(timeout);
    let no_proxy = build_no_proxy(no_proxy_env);

    if let Some(proxy_url) = https_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(proxy) = reqwest::Proxy::https(proxy_url) {
            builder = builder.proxy(proxy.no_proxy(no_proxy.clone()));
        }
    }
    if let Some(proxy_url) = http_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(proxy) = reqwest::Proxy::http(proxy_url) {
            builder = builder.proxy(proxy.no_proxy(no_proxy.clone()));
        }
    }
    if let Some(proxy_url) = all_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(proxy) = reqwest::Proxy::all(proxy_url) {
            builder = builder.proxy(proxy.no_proxy(no_proxy));
        }
    }

    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// Builds a `reqwest::Client` that honors `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`
/// for external hosts while unconditionally bypassing proxies for loopback
/// addresses (`127.0.0.1`, `127.0.0.0/8`, `localhost`, `::1`).
pub fn build_http_client(timeout: std::time::Duration) -> reqwest::Client {
    let http_proxy = non_empty_env(&["HTTP_PROXY", "http_proxy"]);
    let https_proxy = non_empty_env(&["HTTPS_PROXY", "https_proxy"]);
    let all_proxy = non_empty_env(&["ALL_PROXY", "all_proxy"]);
    let no_proxy = non_empty_env(&["NO_PROXY", "no_proxy"]);

    build_http_client_with_env(
        timeout,
        http_proxy.as_deref(),
        https_proxy.as_deref(),
        all_proxy.as_deref(),
        no_proxy.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn build_http_client_bypasses_proxy_for_loopback_and_localhost() {
        // Fake proxy listener that counts any request routed through it.
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let proxy_hits_task = Arc::clone(&proxy_hits);

        let proxy_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = proxy_listener.accept().await {
                proxy_hits_task.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        // Local HTTP server simulating `http://127.0.0.1:8080/test` and `http://localhost:11434/api/tags`.
        let server_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_port = server_listener.local_addr().unwrap().port();
        let server_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = server_listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .await;
            }
        });

        let proxy_url = format!("http://{proxy_addr}");
        let client = build_http_client_with_env(
            Duration::from_secs(5),
            Some(&proxy_url),
            Some(&proxy_url),
            None,
            None,
        );

        let url_ip = format!("http://127.0.0.1:{server_port}/test");
        let resp_ip = client.get(&url_ip).send().await.unwrap();
        assert_eq!(resp_ip.status(), reqwest::StatusCode::OK);
        assert_eq!(resp_ip.text().await.unwrap(), "ok");

        let url_localhost = format!("http://localhost:{server_port}/api/tags");
        let resp_localhost = client.get(&url_localhost).send().await.unwrap();
        assert_eq!(resp_localhost.status(), reqwest::StatusCode::OK);
        assert_eq!(resp_localhost.text().await.unwrap(), "ok");

        assert_eq!(
            proxy_hits.load(Ordering::SeqCst),
            0,
            "loopback and localhost requests must bypass the proxy"
        );

        // Non-loopback traffic must still route through the configured proxy.
        let ext_res = client.get("http://example.invalid/test").send().await;
        assert!(
            ext_res.is_ok() || proxy_hits.load(Ordering::SeqCst) >= 1,
            "external request should attempt the configured proxy"
        );
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

        server_task.await.unwrap();
        proxy_task.abort();
    }
}
