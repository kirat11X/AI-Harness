use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::core::redactor::SecretRedactor;
use crate::core::TabStatus;

/// Bounded per-tab PTY scrollback buffer size (256 KiB).
pub const TAB_SCROLLBACK_BYTES: usize = 256 * 1024;

const MAX_INPUT_PREVIEW_CHARS: usize = 240;

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn elapsed_ms_between(started_at: Option<&str>, completed_at: &str) -> Option<i64> {
    let start_str = started_at?;
    let start = DateTime::parse_from_rfc3339(start_str).ok()?;
    let end = DateTime::parse_from_rfc3339(completed_at).ok()?;
    Some(end.signed_duration_since(start).num_milliseconds().max(0))
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let end_idx = s
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());
    format!("{}...", &s[..end_idx])
}

fn tab_status_as_str(status: TabStatus) -> &'static str {
    match status {
        TabStatus::Starting => "starting",
        TabStatus::Running => "running",
        TabStatus::WaitingInput => "waiting_input",
        TabStatus::ReadyPressEnter => "ready_press_enter",
        TabStatus::LimitReached => "limit_reached",
        TabStatus::Exited => "exited",
    }
}

/// Canonical 7 stages of an AI Harness execution pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageId {
    Intake,
    GithubFetch,
    QuarantineScan,
    SkillIntegration,
    SpanRouting,
    WorkspaceIsolation,
    Execution,
}

impl StageId {
    pub const ALL: [StageId; 7] = [
        StageId::Intake,
        StageId::GithubFetch,
        StageId::QuarantineScan,
        StageId::SkillIntegration,
        StageId::SpanRouting,
        StageId::WorkspaceIsolation,
        StageId::Execution,
    ];

    pub fn ordinal(self) -> u8 {
        match self {
            StageId::Intake => 0,
            StageId::GithubFetch => 1,
            StageId::QuarantineScan => 2,
            StageId::SkillIntegration => 3,
            StageId::SpanRouting => 4,
            StageId::WorkspaceIsolation => 5,
            StageId::Execution => 6,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            StageId::Intake => "Intake",
            StageId::GithubFetch => "GitHub Fetch & Extract",
            StageId::QuarantineScan => "Security Quarantine",
            StageId::SkillIntegration => "Skill & Vault Integration",
            StageId::SpanRouting => "Lossless Span Routing",
            StageId::WorkspaceIsolation => "Workspace Isolation",
            StageId::Execution => "Execution & Failover",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StageId::Intake => "intake",
            StageId::GithubFetch => "github_fetch",
            StageId::QuarantineScan => "quarantine_scan",
            StageId::SkillIntegration => "skill_integration",
            StageId::SpanRouting => "span_routing",
            StageId::WorkspaceIsolation => "workspace_isolation",
            StageId::Execution => "execution",
        }
    }
}

impl FromStr for StageId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "intake" => Ok(StageId::Intake),
            "github_fetch" => Ok(StageId::GithubFetch),
            "quarantine_scan" => Ok(StageId::QuarantineScan),
            "skill_integration" => Ok(StageId::SkillIntegration),
            "span_routing" => Ok(StageId::SpanRouting),
            "workspace_isolation" => Ok(StageId::WorkspaceIsolation),
            "execution" => Ok(StageId::Execution),
            other => Err(anyhow!("Unknown pipeline stage_id '{other}'")),
        }
    }
}

/// Lifecycle state of an individual pipeline stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    Pending,
    Running,
    Completed,
    Skipped,
    WaitingApproval,
    Failed,
}

impl StageStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StageStatus::Pending => "pending",
            StageStatus::Running => "running",
            StageStatus::Completed => "completed",
            StageStatus::Skipped => "skipped",
            StageStatus::WaitingApproval => "waiting_approval",
            StageStatus::Failed => "failed",
        }
    }
}

impl FromStr for StageStatus {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(StageStatus::Pending),
            "running" => Ok(StageStatus::Running),
            "completed" => Ok(StageStatus::Completed),
            "skipped" => Ok(StageStatus::Skipped),
            "waiting_approval" => Ok(StageStatus::WaitingApproval),
            "failed" => Ok(StageStatus::Failed),
            other => Err(anyhow!("Unknown stage status '{other}'")),
        }
    }
}

/// Overall lifecycle state of a pipeline run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineRunStatus {
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Aborted,
}

impl PipelineRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PipelineRunStatus::Running => "running",
            PipelineRunStatus::WaitingApproval => "waiting_approval",
            PipelineRunStatus::Completed => "completed",
            PipelineRunStatus::Failed => "failed",
            PipelineRunStatus::Aborted => "aborted",
        }
    }
}

impl FromStr for PipelineRunStatus {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "running" => Ok(PipelineRunStatus::Running),
            "waiting_approval" => Ok(PipelineRunStatus::WaitingApproval),
            "completed" => Ok(PipelineRunStatus::Completed),
            "failed" => Ok(PipelineRunStatus::Failed),
            "aborted" => Ok(PipelineRunStatus::Aborted),
            other => Err(anyhow!("Unknown pipeline run status '{other}'")),
        }
    }
}

/// Persisted record for one of the 7 stages in a pipeline run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStageRecord {
    pub run_id: String,
    pub stage_id: StageId,
    pub ordinal: u8,
    pub title: String,
    pub status: StageStatus,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub elapsed_ms: Option<i64>,
    pub summary_pill: Option<String>,
    pub metadata_json: String,
}

/// Persisted telemetry/audit event associated with a pipeline run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineEventRecord {
    pub id: i64,
    pub run_id: String,
    pub stage_id: Option<StageId>,
    pub category: String,
    pub severity: String,
    pub message: String,
    pub payload_json: String,
    pub created_at: String,
}

/// Summary record for a pipeline run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineRunSummary {
    pub run_id: String,
    pub trigger_kind: String,
    pub raw_input_preview: String,
    pub input_byte_len: u64,
    pub status: PipelineRunStatus,
    pub workdir: String,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub dropped_bytes: u64,
}

/// Complete detail bundle for a pipeline run including all 7 stages and chronological events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineRunDetail {
    pub run: PipelineRunSummary,
    pub stages: Vec<PipelineStageRecord>,
    pub events: Vec<PipelineEventRecord>,
}

/// Streamed event payload pushed over `subscribe_pipeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineEventPayload {
    RunUpdated {
        run: PipelineRunSummary,
    },
    StageUpdated {
        run_id: String,
        stage: PipelineStageRecord,
    },
    EventLogged {
        event: PipelineEventRecord,
    },
}

impl PipelineEventPayload {
    pub fn run_id(&self) -> &str {
        match self {
            PipelineEventPayload::RunUpdated { run } => &run.run_id,
            PipelineEventPayload::StageUpdated { run_id, .. } => run_id,
            PipelineEventPayload::EventLogged { event } => &event.run_id,
        }
    }
}

/// Persisted session metadata for a spawned tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub tab_id: String,
    pub run_id: Option<String>,
    pub target_id: String,
    pub provider_id: String,
    pub profile_id: String,
    pub workdir: String,
    pub worktree_path: Option<String>,
    pub status: TabStatus,
    pub created_at: String,
}

/// Persisted usage/limit log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLogRecord {
    pub id: i64,
    pub tab_id: Option<String>,
    pub provider_id: String,
    pub profile_id: String,
    pub event_type: String,
    pub detail: Option<String>,
    pub created_at: String,
}

/// Abstraction over persistent telemetry/pipeline storage so core stays decoupled
/// from concrete SQLite connections if mocked in tests.
pub trait TelemetryStore: Send + Sync {
    fn insert_run(&self, run: &PipelineRunSummary) -> Result<()>;
    fn update_run(
        &self,
        run_id: &str,
        status: PipelineRunStatus,
        completed_at: Option<&str>,
        dropped_bytes: Option<u64>,
    ) -> Result<PipelineRunSummary>;
    fn init_stages(&self, run_id: &str, stages: &[PipelineStageRecord]) -> Result<()>;
    fn upsert_stage(&self, run_id: &str, stage: &PipelineStageRecord) -> Result<()>;
    fn get_stage(&self, run_id: &str, stage_id: StageId) -> Result<Option<PipelineStageRecord>>;
    fn insert_event(&self, event: &PipelineEventRecord) -> Result<i64>;
    fn list_runs(&self, limit: usize) -> Result<Vec<PipelineRunSummary>>;
    fn get_run_detail(&self, run_id: &str) -> Result<Option<PipelineRunDetail>>;
    fn record_session(&self, session: &SessionRecord) -> Result<()>;
    fn update_session_status(&self, tab_id: &str, status: TabStatus) -> Result<()>;
    fn record_usage_log(&self, log: &UsageLogRecord) -> Result<i64>;
}

/// Rust-owned SQLite persistence engine (`~/.harness/ai_harness.db`).
pub struct SqliteTelemetryStore {
    conn: Mutex<Connection>,
    redactor: Arc<SecretRedactor>,
}

impl SqliteTelemetryStore {
    /// Opens (or creates) the SQLite database at `db_path`, enables WAL + foreign keys,
    /// and executes idempotent v1 + v2 schema migrations.
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "Failed to create SQLite parent directory '{}'",
                        parent.display()
                    )
                })?;
            }
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("Failed to open SQLite database '{}'", db_path.display()))?;
        Self::from_connection(conn, Arc::new(SecretRedactor::new_empty()))
    }

    /// Creates an isolated in-memory SQLite telemetry store for headless unit tests.
    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()
            .context("Failed to open in-memory SQLite telemetry database")?;
        Self::from_connection(conn, Arc::new(SecretRedactor::new_empty()))
    }

    /// Attaches a shared [`SecretRedactor`] so even direct store writes scrub exact secrets.
    pub fn with_redactor(mut self, redactor: Arc<SecretRedactor>) -> Self {
        self.redactor = redactor;
        self
    }

    fn from_connection(conn: Connection, redactor: Arc<SecretRedactor>) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .context("Failed to configure SQLite PRAGMAs")?;

        run_migrations(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            redactor,
        })
    }

    /// Queries the active SQLite `journal_mode` PRAGMA (useful for verifying WAL mode in tests).
    pub fn journal_mode(&self) -> Result<String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    /// Executes a read-only inspection closure against the underlying connection (test helper).
    pub fn inspect<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        f(&conn)
    }
}

fn migration_applied(conn: &Connection, version: i64) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM schema_migrations WHERE version = ?1",
        params![version],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn mark_migration_applied(conn: &Connection, version: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
        params![version, now_rfc3339()],
    )?;
    Ok(())
}

fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )
    .context("Failed to ensure schema_migrations table")?;

    if !migration_applied(conn, 1)? {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                tab_id TEXT PRIMARY KEY,
                run_id TEXT,
                target_id TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                workdir TEXT NOT NULL,
                worktree_path TEXT,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tab_id TEXT,
                provider_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                detail TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_run_id ON sessions(run_id);
            CREATE INDEX IF NOT EXISTS idx_usage_logs_tab_id ON usage_logs(tab_id);",
        )
        .context("Failed to apply v1 telemetry migration")?;
        mark_migration_applied(conn, 1)?;
    }

    if !migration_applied(conn, 2)? {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS pipeline_runs (
                run_id TEXT PRIMARY KEY,
                trigger_kind TEXT NOT NULL,
                raw_input_preview TEXT NOT NULL,
                input_byte_len INTEGER NOT NULL,
                status TEXT NOT NULL,
                workdir TEXT NOT NULL,
                started_at TEXT NOT NULL,
                completed_at TEXT,
                dropped_bytes INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS pipeline_stages (
                run_id TEXT NOT NULL,
                stage_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT,
                completed_at TEXT,
                elapsed_ms INTEGER,
                summary_pill TEXT,
                metadata_json TEXT NOT NULL,
                PRIMARY KEY (run_id, stage_id),
                FOREIGN KEY (run_id) REFERENCES pipeline_runs(run_id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS pipeline_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                stage_id TEXT,
                category TEXT NOT NULL,
                severity TEXT NOT NULL,
                message TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY (run_id) REFERENCES pipeline_runs(run_id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_pipeline_runs_started_at ON pipeline_runs(started_at DESC);
            CREATE INDEX IF NOT EXISTS idx_pipeline_stages_run_ordinal ON pipeline_stages(run_id, ordinal);
            CREATE INDEX IF NOT EXISTS idx_pipeline_events_run_id ON pipeline_events(run_id, id);",
        )
        .context("Failed to apply v2 pipeline migration")?;
        mark_migration_applied(conn, 2)?;
    }

    Ok(())
}

fn row_to_run_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<PipelineRunSummary> {
    let status_str: String = row.get(4)?;
    let status = PipelineRunStatus::from_str(&status_str).unwrap_or(PipelineRunStatus::Failed);
    let input_byte_len: i64 = row.get(3)?;
    let dropped_bytes: i64 = row.get(8)?;
    Ok(PipelineRunSummary {
        run_id: row.get(0)?,
        trigger_kind: row.get(1)?,
        raw_input_preview: row.get(2)?,
        input_byte_len: input_byte_len.max(0) as u64,
        status,
        workdir: row.get(5)?,
        started_at: row.get(6)?,
        completed_at: row.get(7)?,
        dropped_bytes: dropped_bytes.max(0) as u64,
    })
}

fn row_to_stage_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PipelineStageRecord> {
    let stage_str: String = row.get(1)?;
    let stage_id = StageId::from_str(&stage_str).unwrap_or(StageId::Intake);
    let ordinal: i64 = row.get(2)?;
    let status_str: String = row.get(4)?;
    let status = StageStatus::from_str(&status_str).unwrap_or(StageStatus::Pending);
    Ok(PipelineStageRecord {
        run_id: row.get(0)?,
        stage_id,
        ordinal: ordinal.clamp(0, u8::MAX as i64) as u8,
        title: row.get(3)?,
        status,
        started_at: row.get(5)?,
        completed_at: row.get(6)?,
        elapsed_ms: row.get(7)?,
        summary_pill: row.get(8)?,
        metadata_json: row.get(9)?,
    })
}

fn row_to_event_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PipelineEventRecord> {
    let stage_opt: Option<String> = row.get(2)?;
    let stage_id = stage_opt.and_then(|s| StageId::from_str(&s).ok());
    Ok(PipelineEventRecord {
        id: row.get(0)?,
        run_id: row.get(1)?,
        stage_id,
        category: row.get(3)?,
        severity: row.get(4)?,
        message: row.get(5)?,
        payload_json: row.get(6)?,
        created_at: row.get(7)?,
    })
}

impl TelemetryStore for SqliteTelemetryStore {
    fn insert_run(&self, run: &PipelineRunSummary) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let scrubbed_preview = self.redactor.scrub_str(&run.raw_input_preview);
        let scrubbed_workdir = self.redactor.scrub_str(&run.workdir);
        conn.execute(
            "INSERT INTO pipeline_runs (
                run_id, trigger_kind, raw_input_preview, input_byte_len, status, workdir,
                started_at, completed_at, dropped_bytes
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                run.run_id,
                run.trigger_kind,
                scrubbed_preview,
                run.input_byte_len as i64,
                run.status.as_str(),
                scrubbed_workdir,
                run.started_at,
                run.completed_at,
                run.dropped_bytes as i64,
            ],
        )?;
        Ok(())
    }

    fn update_run(
        &self,
        run_id: &str,
        status: PipelineRunStatus,
        completed_at: Option<&str>,
        dropped_bytes: Option<u64>,
    ) -> Result<PipelineRunSummary> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        match dropped_bytes {
            Some(dropped) => {
                conn.execute(
                    "UPDATE pipeline_runs
                     SET status = ?1, completed_at = COALESCE(?2, completed_at), dropped_bytes = ?3
                     WHERE run_id = ?4",
                    params![status.as_str(), completed_at, dropped as i64, run_id],
                )?;
            }
            None => {
                conn.execute(
                    "UPDATE pipeline_runs
                     SET status = ?1, completed_at = COALESCE(?2, completed_at)
                     WHERE run_id = ?3",
                    params![status.as_str(), completed_at, run_id],
                )?;
            }
        }
        let summary = conn
            .query_row(
                "SELECT run_id, trigger_kind, raw_input_preview, input_byte_len, status,
                        workdir, started_at, completed_at, dropped_bytes
                 FROM pipeline_runs
                 WHERE run_id = ?1",
                params![run_id],
                row_to_run_summary,
            )
            .with_context(|| format!("Pipeline run '{run_id}' not found"))?;
        Ok(summary)
    }

    fn init_stages(&self, run_id: &str, stages: &[PipelineStageRecord]) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO pipeline_stages (
                    run_id, stage_id, ordinal, title, status, started_at, completed_at,
                    elapsed_ms, summary_pill, metadata_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for stage in stages {
                let scrubbed_pill = stage
                    .summary_pill
                    .as_deref()
                    .map(|s| self.redactor.scrub_str(s));
                let scrubbed_meta = self.redactor.scrub_str(&stage.metadata_json);
                stmt.execute(params![
                    run_id,
                    stage.stage_id.as_str(),
                    stage.ordinal as i64,
                    stage.title,
                    stage.status.as_str(),
                    stage.started_at,
                    stage.completed_at,
                    stage.elapsed_ms,
                    scrubbed_pill,
                    scrubbed_meta,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn upsert_stage(&self, run_id: &str, stage: &PipelineStageRecord) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let scrubbed_pill = stage
            .summary_pill
            .as_deref()
            .map(|s| self.redactor.scrub_str(s));
        let scrubbed_meta = self.redactor.scrub_str(&stage.metadata_json);
        conn.execute(
            "INSERT INTO pipeline_stages (
                run_id, stage_id, ordinal, title, status, started_at, completed_at,
                elapsed_ms, summary_pill, metadata_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(run_id, stage_id) DO UPDATE SET
                ordinal = excluded.ordinal,
                title = excluded.title,
                status = excluded.status,
                started_at = excluded.started_at,
                completed_at = excluded.completed_at,
                elapsed_ms = excluded.elapsed_ms,
                summary_pill = excluded.summary_pill,
                metadata_json = excluded.metadata_json",
            params![
                run_id,
                stage.stage_id.as_str(),
                stage.ordinal as i64,
                stage.title,
                stage.status.as_str(),
                stage.started_at,
                stage.completed_at,
                stage.elapsed_ms,
                scrubbed_pill,
                scrubbed_meta,
            ],
        )?;
        Ok(())
    }

    fn get_stage(&self, run_id: &str, stage_id: StageId) -> Result<Option<PipelineStageRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let stage = conn
            .query_row(
                "SELECT run_id, stage_id, ordinal, title, status, started_at, completed_at,
                        elapsed_ms, summary_pill, metadata_json
                 FROM pipeline_stages
                 WHERE run_id = ?1 AND stage_id = ?2",
                params![run_id, stage_id.as_str()],
                row_to_stage_record,
            )
            .optional()?;
        Ok(stage)
    }

    fn insert_event(&self, event: &PipelineEventRecord) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let scrubbed_message = self.redactor.scrub_str(&event.message);
        let scrubbed_payload = self.redactor.scrub_str(&event.payload_json);
        conn.execute(
            "INSERT INTO pipeline_events (
                run_id, stage_id, category, severity, message, payload_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                event.run_id,
                event.stage_id.map(|s| s.as_str()),
                event.category,
                event.severity,
                scrubbed_message,
                scrubbed_payload,
                event.created_at,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn list_runs(&self, limit: usize) -> Result<Vec<PipelineRunSummary>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let bounded_limit = limit.clamp(1, 500) as i64;
        let mut stmt = conn.prepare(
            "SELECT run_id, trigger_kind, raw_input_preview, input_byte_len, status,
                    workdir, started_at, completed_at, dropped_bytes
             FROM pipeline_runs
             ORDER BY started_at DESC, rowid DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![bounded_limit], row_to_run_summary)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn get_run_detail(&self, run_id: &str) -> Result<Option<PipelineRunDetail>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let run = conn
            .query_row(
                "SELECT run_id, trigger_kind, raw_input_preview, input_byte_len, status,
                        workdir, started_at, completed_at, dropped_bytes
                 FROM pipeline_runs
                 WHERE run_id = ?1",
                params![run_id],
                row_to_run_summary,
            )
            .optional()?;
        let Some(run) = run else {
            return Ok(None);
        };

        let mut stages_stmt = conn.prepare(
            "SELECT run_id, stage_id, ordinal, title, status, started_at, completed_at,
                    elapsed_ms, summary_pill, metadata_json
             FROM pipeline_stages
             WHERE run_id = ?1
             ORDER BY ordinal ASC",
        )?;
        let stage_rows = stages_stmt.query_map(params![run_id], row_to_stage_record)?;
        let mut stages = Vec::new();
        for row in stage_rows {
            stages.push(row?);
        }

        let mut events_stmt = conn.prepare(
            "SELECT id, run_id, stage_id, category, severity, message, payload_json, created_at
             FROM pipeline_events
             WHERE run_id = ?1
             ORDER BY id ASC",
        )?;
        let event_rows = events_stmt.query_map(params![run_id], row_to_event_record)?;
        let mut events = Vec::new();
        for row in event_rows {
            events.push(row?);
        }

        Ok(Some(PipelineRunDetail {
            run,
            stages,
            events,
        }))
    }

    fn record_session(&self, session: &SessionRecord) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let scrubbed_workdir = self.redactor.scrub_str(&session.workdir);
        let scrubbed_worktree = session
            .worktree_path
            .as_deref()
            .map(|p| self.redactor.scrub_str(p));
        conn.execute(
            "INSERT INTO sessions (
                tab_id, run_id, target_id, provider_id, profile_id, workdir, worktree_path, status, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(tab_id) DO UPDATE SET
                run_id = excluded.run_id,
                target_id = excluded.target_id,
                provider_id = excluded.provider_id,
                profile_id = excluded.profile_id,
                workdir = excluded.workdir,
                worktree_path = excluded.worktree_path,
                status = excluded.status",
            params![
                session.tab_id,
                session.run_id,
                session.target_id,
                session.provider_id,
                session.profile_id,
                scrubbed_workdir,
                scrubbed_worktree,
                tab_status_as_str(session.status),
                session.created_at,
            ],
        )?;
        Ok(())
    }

    fn update_session_status(&self, tab_id: &str, status: TabStatus) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        conn.execute(
            "UPDATE sessions SET status = ?1 WHERE tab_id = ?2",
            params![tab_status_as_str(status), tab_id],
        )?;
        Ok(())
    }

    fn record_usage_log(&self, log: &UsageLogRecord) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("telemetry db lock poisoned: {e}"))?;
        let scrubbed_detail = log.detail.as_deref().map(|d| self.redactor.scrub_str(d));
        conn.execute(
            "INSERT INTO usage_logs (
                tab_id, provider_id, profile_id, event_type, detail, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                log.tab_id,
                log.provider_id,
                log.profile_id,
                log.event_type,
                scrubbed_detail,
                log.created_at,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }
}

struct SubscriberEntry {
    run_id_filter: Option<String>,
    callback: Box<dyn Fn(PipelineEventPayload) -> bool + Send + Sync>,
}

/// Coordinates 7-stage pipeline persistence, redaction, and live channel fan-out.
pub struct PipelineEngine {
    store: Arc<dyn TelemetryStore>,
    redactor: Arc<SecretRedactor>,
    subscribers: Mutex<Vec<SubscriberEntry>>,
}

impl PipelineEngine {
    pub fn new(store: Arc<dyn TelemetryStore>, redactor: Arc<SecretRedactor>) -> Self {
        Self {
            store,
            redactor,
            subscribers: Mutex::new(Vec::new()),
        }
    }

    /// Starts a new pipeline run and initializes all 7 stage rows as `Pending`.
    pub fn start_run(
        &self,
        trigger_kind: &str,
        raw_input: &str,
        workdir: &str,
    ) -> Result<PipelineRunSummary> {
        let run_id = format!("run-{}", Uuid::new_v4());
        self.start_run_with_id(&run_id, trigger_kind, raw_input, workdir)
    }

    /// Starts a new pipeline run using an explicit `run_id` and initializes all 7 stage rows.
    pub fn start_run_with_id(
        &self,
        run_id: &str,
        trigger_kind: &str,
        raw_input: &str,
        workdir: &str,
    ) -> Result<PipelineRunSummary> {
        // Scrub before truncating so partial secret tokens are never split/leaked.
        let scrubbed_full = self.redactor.scrub_str(raw_input);
        let preview = self
            .redactor
            .scrub_str(&truncate_chars(&scrubbed_full, MAX_INPUT_PREVIEW_CHARS));
        let scrubbed_workdir = self.redactor.scrub_str(workdir);
        let started_at = now_rfc3339();

        let summary = PipelineRunSummary {
            run_id: run_id.to_string(),
            trigger_kind: trigger_kind.to_string(),
            raw_input_preview: preview,
            input_byte_len: raw_input.len() as u64,
            status: PipelineRunStatus::Running,
            workdir: scrubbed_workdir,
            started_at,
            completed_at: None,
            dropped_bytes: 0,
        };

        self.store.insert_run(&summary)?;

        let stages: Vec<PipelineStageRecord> = StageId::ALL
            .iter()
            .map(|&stage_id| PipelineStageRecord {
                run_id: summary.run_id.clone(),
                stage_id,
                ordinal: stage_id.ordinal(),
                title: stage_id.title().to_string(),
                status: StageStatus::Pending,
                started_at: None,
                completed_at: None,
                elapsed_ms: None,
                summary_pill: None,
                metadata_json: "{}".to_string(),
            })
            .collect();

        self.store.init_stages(&summary.run_id, &stages)?;

        self.broadcast(PipelineEventPayload::RunUpdated {
            run: summary.clone(),
        });
        for stage in stages {
            self.broadcast(PipelineEventPayload::StageUpdated {
                run_id: summary.run_id.clone(),
                stage,
            });
        }

        Ok(summary)
    }

    pub fn start_stage(
        &self,
        run_id: &str,
        stage_id: StageId,
        summary_pill: Option<&str>,
        metadata: Value,
    ) -> Result<PipelineStageRecord> {
        let existing = self.store.get_stage(run_id, stage_id)?;
        let started_at = existing
            .as_ref()
            .and_then(|s| s.started_at.clone())
            .unwrap_or_else(now_rfc3339);

        let record = PipelineStageRecord {
            run_id: run_id.to_string(),
            stage_id,
            ordinal: stage_id.ordinal(),
            title: stage_id.title().to_string(),
            status: StageStatus::Running,
            started_at: Some(started_at),
            completed_at: None,
            elapsed_ms: None,
            summary_pill: self.scrub_opt(summary_pill),
            metadata_json: self.scrub_json(&metadata),
        };

        self.store.upsert_stage(run_id, &record)?;
        self.broadcast(PipelineEventPayload::StageUpdated {
            run_id: run_id.to_string(),
            stage: record.clone(),
        });
        Ok(record)
    }

    pub fn complete_stage(
        &self,
        run_id: &str,
        stage_id: StageId,
        summary_pill: Option<&str>,
        metadata: Value,
    ) -> Result<PipelineStageRecord> {
        let existing = self.store.get_stage(run_id, stage_id)?;
        let completed_at = now_rfc3339();
        let started_at = existing
            .as_ref()
            .and_then(|s| s.started_at.clone())
            .unwrap_or_else(|| completed_at.clone());
        let elapsed_ms = elapsed_ms_between(Some(&started_at), &completed_at).or(Some(0));

        let record = PipelineStageRecord {
            run_id: run_id.to_string(),
            stage_id,
            ordinal: stage_id.ordinal(),
            title: stage_id.title().to_string(),
            status: StageStatus::Completed,
            started_at: Some(started_at),
            completed_at: Some(completed_at),
            elapsed_ms,
            summary_pill: self.scrub_opt(summary_pill),
            metadata_json: self.scrub_json(&metadata),
        };

        self.store.upsert_stage(run_id, &record)?;
        self.broadcast(PipelineEventPayload::StageUpdated {
            run_id: run_id.to_string(),
            stage: record.clone(),
        });
        Ok(record)
    }

    pub fn skip_stage(
        &self,
        run_id: &str,
        stage_id: StageId,
        summary_pill: Option<&str>,
    ) -> Result<PipelineStageRecord> {
        let existing = self.store.get_stage(run_id, stage_id)?;
        let completed_at = now_rfc3339();
        let started_at = existing.as_ref().and_then(|s| s.started_at.clone());
        let elapsed_ms = elapsed_ms_between(started_at.as_deref(), &completed_at);

        let record = PipelineStageRecord {
            run_id: run_id.to_string(),
            stage_id,
            ordinal: stage_id.ordinal(),
            title: stage_id.title().to_string(),
            status: StageStatus::Skipped,
            started_at,
            completed_at: Some(completed_at),
            elapsed_ms,
            summary_pill: self.scrub_opt(summary_pill),
            metadata_json: existing
                .map(|s| self.redactor.scrub_str(&s.metadata_json))
                .unwrap_or_else(|| "{}".to_string()),
        };

        self.store.upsert_stage(run_id, &record)?;
        self.broadcast(PipelineEventPayload::StageUpdated {
            run_id: run_id.to_string(),
            stage: record.clone(),
        });
        Ok(record)
    }

    pub fn pause_stage_approval(
        &self,
        run_id: &str,
        stage_id: StageId,
        summary_pill: Option<&str>,
        metadata: Value,
    ) -> Result<PipelineStageRecord> {
        let existing = self.store.get_stage(run_id, stage_id)?;
        let started_at = existing
            .as_ref()
            .and_then(|s| s.started_at.clone())
            .unwrap_or_else(now_rfc3339);

        let record = PipelineStageRecord {
            run_id: run_id.to_string(),
            stage_id,
            ordinal: stage_id.ordinal(),
            title: stage_id.title().to_string(),
            status: StageStatus::WaitingApproval,
            started_at: Some(started_at),
            completed_at: None,
            elapsed_ms: None,
            summary_pill: self.scrub_opt(summary_pill),
            metadata_json: self.scrub_json(&metadata),
        };

        self.store.upsert_stage(run_id, &record)?;
        let run = self
            .store
            .update_run(run_id, PipelineRunStatus::WaitingApproval, None, None)?;

        self.broadcast(PipelineEventPayload::StageUpdated {
            run_id: run_id.to_string(),
            stage: record.clone(),
        });
        self.broadcast(PipelineEventPayload::RunUpdated { run });
        Ok(record)
    }

    pub fn fail_stage(
        &self,
        run_id: &str,
        stage_id: StageId,
        summary_pill: Option<&str>,
        metadata: Value,
    ) -> Result<PipelineStageRecord> {
        let existing = self.store.get_stage(run_id, stage_id)?;
        let completed_at = now_rfc3339();
        let started_at = existing
            .as_ref()
            .and_then(|s| s.started_at.clone())
            .unwrap_or_else(|| completed_at.clone());
        let elapsed_ms = elapsed_ms_between(Some(&started_at), &completed_at).or(Some(0));

        let record = PipelineStageRecord {
            run_id: run_id.to_string(),
            stage_id,
            ordinal: stage_id.ordinal(),
            title: stage_id.title().to_string(),
            status: StageStatus::Failed,
            started_at: Some(started_at),
            completed_at: Some(completed_at),
            elapsed_ms,
            summary_pill: self.scrub_opt(summary_pill),
            metadata_json: self.scrub_json(&metadata),
        };

        self.store.upsert_stage(run_id, &record)?;
        self.broadcast(PipelineEventPayload::StageUpdated {
            run_id: run_id.to_string(),
            stage: record.clone(),
        });
        Ok(record)
    }

    pub fn log_event(
        &self,
        run_id: &str,
        stage_id: Option<StageId>,
        category: &str,
        severity: &str,
        message: &str,
        payload: Value,
    ) -> Result<PipelineEventRecord> {
        let mut record = PipelineEventRecord {
            id: 0,
            run_id: run_id.to_string(),
            stage_id,
            category: category.to_string(),
            severity: severity.to_string(),
            message: self.redactor.scrub_str(message),
            payload_json: self.scrub_json(&payload),
            created_at: now_rfc3339(),
        };
        let row_id = self.store.insert_event(&record)?;
        record.id = row_id;
        self.broadcast(PipelineEventPayload::EventLogged {
            event: record.clone(),
        });
        Ok(record)
    }

    pub fn complete_run(&self, run_id: &str, dropped_bytes: u64) -> Result<PipelineRunSummary> {
        let completed_at = now_rfc3339();
        let run = self.store.update_run(
            run_id,
            PipelineRunStatus::Completed,
            Some(&completed_at),
            Some(dropped_bytes),
        )?;
        self.broadcast(PipelineEventPayload::RunUpdated { run: run.clone() });
        Ok(run)
    }

    pub fn fail_run(&self, run_id: &str, error_message: &str) -> Result<PipelineRunSummary> {
        let _ = self.log_event(
            run_id,
            None,
            "pipeline",
            "error",
            error_message,
            serde_json::json!({ "error": error_message }),
        );
        let completed_at = now_rfc3339();
        let run =
            self.store
                .update_run(run_id, PipelineRunStatus::Failed, Some(&completed_at), None)?;
        self.broadcast(PipelineEventPayload::RunUpdated { run: run.clone() });
        Ok(run)
    }

    pub fn abort_run(&self, run_id: &str, reason: Option<&str>) -> Result<PipelineRunSummary> {
        if let Some(reason_text) = reason {
            let _ = self.log_event(
                run_id,
                None,
                "pipeline",
                "warning",
                reason_text,
                serde_json::json!({ "reason": reason_text }),
            );
        }
        let completed_at = now_rfc3339();
        let run =
            self.store
                .update_run(run_id, PipelineRunStatus::Aborted, Some(&completed_at), None)?;
        self.broadcast(PipelineEventPayload::RunUpdated { run: run.clone() });
        Ok(run)
    }

    pub fn list_runs(&self, limit: usize) -> Result<Vec<PipelineRunSummary>> {
        self.store.list_runs(limit)
    }

    pub fn get_run_detail(&self, run_id: &str) -> Result<Option<PipelineRunDetail>> {
        self.store.get_run_detail(run_id)
    }

    /// Subscribes to live [`PipelineEventPayload`] updates.
    /// Subscribers returning `false` are automatically pruned on the next emission.
    pub fn subscribe(
        &self,
        run_id: Option<String>,
        sink: Box<dyn Fn(PipelineEventPayload) -> bool + Send + Sync>,
    ) {
        let normalized_filter = run_id.and_then(|id| {
            let trimmed = id.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
        if let Ok(mut guard) = self.subscribers.lock() {
            guard.push(SubscriberEntry {
                run_id_filter: normalized_filter,
                callback: sink,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_session(
        &self,
        tab_id: &str,
        run_id: Option<&str>,
        target_id: &str,
        provider_id: &str,
        profile_id: &str,
        workdir: &str,
        worktree_path: Option<&str>,
        status: TabStatus,
        created_at: &str,
    ) -> Result<()> {
        let record = SessionRecord {
            tab_id: tab_id.to_string(),
            run_id: run_id.map(str::to_string),
            target_id: target_id.to_string(),
            provider_id: provider_id.to_string(),
            profile_id: profile_id.to_string(),
            workdir: self.redactor.scrub_str(workdir),
            worktree_path: worktree_path.map(|p| self.redactor.scrub_str(p)),
            status,
            created_at: created_at.to_string(),
        };
        self.store.record_session(&record)
    }

    pub fn update_session_status(&self, tab_id: &str, status: TabStatus) -> Result<()> {
        self.store.update_session_status(tab_id, status)
    }

    pub fn record_usage_log(
        &self,
        tab_id: Option<&str>,
        provider_id: &str,
        profile_id: &str,
        event_type: &str,
        detail: Option<&str>,
    ) -> Result<i64> {
        let record = UsageLogRecord {
            id: 0,
            tab_id: tab_id.map(str::to_string),
            provider_id: provider_id.to_string(),
            profile_id: profile_id.to_string(),
            event_type: event_type.to_string(),
            detail: self.scrub_opt(detail),
            created_at: now_rfc3339(),
        };
        self.store.record_usage_log(&record)
    }

    fn scrub_opt(&self, value: Option<&str>) -> Option<String> {
        value.map(|v| self.redactor.scrub_str(v))
    }

    fn scrub_json(&self, value: &Value) -> String {
        let raw = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
        self.redactor.scrub_str(&raw)
    }

    fn broadcast(&self, payload: PipelineEventPayload) {
        let Ok(mut guard) = self.subscribers.lock() else {
            return;
        };
        let event_run_id = payload.run_id().to_string();
        guard.retain(|entry| {
            if let Some(ref filter) = entry.run_id_filter {
                if filter != &event_run_id {
                    return true;
                }
            }
            (entry.callback)(payload.clone())
        });
    }
}

/// Ordered PTY byte chunk delivered over `attach_tab_stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyChunkPayload {
    pub tab_id: String,
    pub seq: u64,
    pub data_b64: String,
}

type TabChunkSink = Box<dyn Fn(&PtyChunkPayload) -> bool + Send + Sync>;

struct TabStreamState {
    ring: VecDeque<u8>,
    next_seq: u64,
    subscribers: Vec<TabChunkSink>,
}

impl TabStreamState {
    fn new() -> Self {
        Self {
            ring: VecDeque::new(),
            next_seq: 0,
            subscribers: Vec::new(),
        }
    }
}

/// Bounded 256 KiB per-tab scrollback ring buffer and atomic channel fan-out hub.
pub struct TabStreamHub {
    tabs: Mutex<HashMap<String, Arc<Mutex<TabStreamState>>>>,
    capacity_bytes: usize,
}

impl Default for TabStreamHub {
    fn default() -> Self {
        Self::new()
    }
}

impl TabStreamHub {
    pub fn new() -> Self {
        Self::with_capacity(TAB_SCROLLBACK_BYTES)
    }

    pub fn with_capacity(capacity_bytes: usize) -> Self {
        Self {
            tabs: Mutex::new(HashMap::new()),
            capacity_bytes: capacity_bytes.max(1),
        }
    }

    fn get_or_create_tab(&self, tab_id: &str) -> Option<Arc<Mutex<TabStreamState>>> {
        let mut guard = self.tabs.lock().ok()?;
        let entry = guard
            .entry(tab_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(TabStreamState::new())));
        Some(Arc::clone(entry))
    }

    /// Appends already-redacted PTY bytes to `tab_id`'s bounded ring buffer,
    /// increments the monotonic sequence number, and fans out to live subscribers,
    /// pruning any subscriber returning `false`.
    pub fn push_output(&self, tab_id: &str, redacted_bytes: &[u8]) {
        if redacted_bytes.is_empty() {
            return;
        }
        let Some(tab_state) = self.get_or_create_tab(tab_id) else {
            return;
        };
        let Ok(mut state) = tab_state.lock() else {
            return;
        };

        if redacted_bytes.len() >= self.capacity_bytes {
            state.ring.clear();
            let start = redacted_bytes.len() - self.capacity_bytes;
            state.ring.extend(&redacted_bytes[start..]);
        } else {
            let excess = (state.ring.len() + redacted_bytes.len()).saturating_sub(self.capacity_bytes);
            if excess > 0 {
                state.ring.drain(..excess);
            }
            state.ring.extend(redacted_bytes);
        }

        state.next_seq = state.next_seq.saturating_add(1);
        let payload = PtyChunkPayload {
            tab_id: tab_id.to_string(),
            seq: state.next_seq,
            data_b64: BASE64_STANDARD.encode(redacted_bytes),
        };

        state.subscribers.retain(|sink| sink(&payload));
    }

    /// Atomically replays the buffered scrollback snapshot (if non-empty, `seq = 0`)
    /// and registers `sink` for all subsequent live chunks under the same tab mutex,
    /// preventing any gap or duplicate between replay and live streaming.
    pub fn attach(&self, tab_id: &str, sink: TabChunkSink) {
        let Some(tab_state) = self.get_or_create_tab(tab_id) else {
            return;
        };
        let Ok(mut state) = tab_state.lock() else {
            return;
        };

        if !state.ring.is_empty() {
            let snapshot: Vec<u8> = state.ring.iter().copied().collect();
            let replay = PtyChunkPayload {
                tab_id: tab_id.to_string(),
                seq: 0,
                data_b64: BASE64_STANDARD.encode(&snapshot),
            };
            if !sink(&replay) {
                return;
            }
        }

        state.subscribers.push(sink);
    }

    /// Cleans up ring buffer and subscriber state when a tab is killed.
    pub fn remove_tab(&self, tab_id: &str) {
        if let Ok(mut guard) = self.tabs.lock() {
            guard.remove(tab_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::{MemorySecretStore, SecretStore};
    use secrecy::SecretString;
    use tempfile::tempdir;

    #[test]
    fn sqlite_store_runs_idempotent_migrations_enables_wal_and_scrubs_secrets() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("ai_harness.db");

        let store_secret_val = "my_custom_exact_secret_value_123456";
        let secret_store = MemorySecretStore::new();
        secret_store
            .set_secret("custom:db", &SecretString::from(store_secret_val))
            .unwrap();
        let redactor = Arc::new(SecretRedactor::from_secret_store(&secret_store));

        // Open twice to confirm v1 + v2 migrations are idempotent.
        {
            let _first = SqliteTelemetryStore::open(&db_path).unwrap();
        }
        let store = Arc::new(SqliteTelemetryStore::open(&db_path).unwrap().with_redactor(Arc::clone(&redactor)));
        assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");

        let engine = PipelineEngine::new(Arc::clone(&store) as Arc<dyn TelemetryStore>, Arc::clone(&redactor));

        let fake_openai = format!("sk-proj-{}", "AbCdEfGhIjKlMnOpQrStUvWxYz1234");
        let raw_input = format!("Run audit with {fake_openai} and {store_secret_val}");

        let run = engine
            .start_run("prompt", &raw_input, "/workspace/demo")
            .unwrap();
        assert!(!run.raw_input_preview.contains(&fake_openai));
        assert!(!run.raw_input_preview.contains(store_secret_val));
        assert!(run.raw_input_preview.contains("[REDACTED:OPENAI:1234]"));
        assert!(run.raw_input_preview.contains("[REDACTED:SECRET:3456]"));

        engine
            .start_stage(
                &run.run_id,
                StageId::Intake,
                Some(&format!("pill {fake_openai}")),
                serde_json::json!({ "secret": store_secret_val }),
            )
            .unwrap();
        engine
            .complete_stage(
                &run.run_id,
                StageId::Intake,
                Some(&format!("done {store_secret_val}")),
                serde_json::json!({ "token": fake_openai }),
            )
            .unwrap();
        engine
            .log_event(
                &run.run_id,
                Some(StageId::Intake),
                "audit",
                "info",
                &format!("saw {fake_openai} and {store_secret_val}"),
                serde_json::json!({ "leak": store_secret_val }),
            )
            .unwrap();
        engine
            .record_usage_log(
                Some("tab-1"),
                "claude",
                "claude-default",
                "limit_reached",
                Some(&format!("header {fake_openai}")),
            )
            .unwrap();
        engine.complete_run(&run.run_id, 0).unwrap();

        let runs = engine.list_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, run.run_id);
        assert_eq!(runs[0].status, PipelineRunStatus::Completed);

        let detail = engine.get_run_detail(&run.run_id).unwrap().unwrap();
        assert_eq!(detail.stages.len(), 7);
        assert_eq!(detail.stages[0].stage_id, StageId::Intake);
        assert_eq!(detail.stages[0].status, StageStatus::Completed);
        assert_eq!(detail.stages[1].status, StageStatus::Pending);
        assert_eq!(detail.events.len(), 1);

        // Verify raw SQLite rows contain zero leaked secrets.
        store
            .inspect(|conn| {
                let preview: String = conn.query_row(
                    "SELECT raw_input_preview FROM pipeline_runs WHERE run_id = ?1",
                    params![run.run_id],
                    |r| r.get(0),
                )?;
                let (pill, meta): (Option<String>, String) = conn.query_row(
                    "SELECT summary_pill, metadata_json FROM pipeline_stages WHERE run_id = ?1 AND stage_id = 'intake'",
                    params![run.run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let (msg, payload): (String, String) = conn.query_row(
                    "SELECT message, payload_json FROM pipeline_events WHERE run_id = ?1",
                    params![run.run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let detail_col: String = conn.query_row(
                    "SELECT detail FROM usage_logs WHERE tab_id = 'tab-1'",
                    [],
                    |r| r.get(0),
                )?;

                for text in [
                    &preview,
                    pill.as_deref().unwrap_or(""),
                    &meta,
                    &msg,
                    &payload,
                    &detail_col,
                ] {
                    assert!(!text.contains(&fake_openai), "leaked openai key in {text}");
                    assert!(!text.contains(store_secret_val), "leaked exact secret in {text}");
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn pipeline_engine_streams_events_and_prunes_dead_subscribers() {
        let store = Arc::new(SqliteTelemetryStore::in_memory().unwrap());
        let engine = PipelineEngine::new(store, Arc::new(SecretRedactor::new_empty()));

        let seen = Arc::new(Mutex::new(Vec::<PipelineEventPayload>::new()));
        let seen_clone = Arc::clone(&seen);
        engine.subscribe(
            None,
            Box::new(move |payload| {
                seen_clone.lock().unwrap().push(payload);
                true
            }),
        );

        let dead_count = Arc::new(Mutex::new(0usize));
        let dead_clone = Arc::clone(&dead_count);
        engine.subscribe(
            None,
            Box::new(move |_| {
                let mut g = dead_clone.lock().unwrap();
                *g += 1;
                false
            }),
        );

        let run = engine.start_run("prompt", "hello", "/tmp/work").unwrap();
        // Dead subscriber called once on RunUpdated, returned false, and was pruned immediately.
        assert_eq!(*dead_count.lock().unwrap(), 1);

        engine
            .pause_stage_approval(&run.run_id, StageId::QuarantineScan, Some("review"), serde_json::json!({}))
            .unwrap();
        assert_eq!(*dead_count.lock().unwrap(), 1);

        let events = seen.lock().unwrap();
        // 1 RunUpdated + 7 StageUpdated (init) + 1 StageUpdated (WaitingApproval) + 1 RunUpdated (WaitingApproval)
        assert_eq!(events.len(), 10);
        assert!(matches!(
            events.last().unwrap(),
            PipelineEventPayload::RunUpdated {
                run: PipelineRunSummary {
                    status: PipelineRunStatus::WaitingApproval,
                    ..
                }
            }
        ));
    }

    #[test]
    fn tab_stream_hub_replays_bounded_256kib_scrollback_and_prunes_dead_subscribers() {
        let hub = TabStreamHub::new();

        // Push 300 KiB in two chunks: first 200 KiB of 'A', then 100 KiB of 'B'.
        let chunk_a = vec![b'A'; 200 * 1024];
        let chunk_b = vec![b'B'; 100 * 1024];
        hub.push_output("tab-1", &chunk_a);
        hub.push_output("tab-1", &chunk_b);

        let received = Arc::new(Mutex::new(Vec::<(u64, Vec<u8>)>::new()));
        let rec_clone = Arc::clone(&received);
        hub.attach(
            "tab-1",
            Box::new(move |chunk| {
                let bytes = BASE64_STANDARD.decode(&chunk.data_b64).unwrap();
                rec_clone.lock().unwrap().push((chunk.seq, bytes));
                true
            }),
        );

        // Register a dead subscriber that drops after replay.
        let dead_hits = Arc::new(Mutex::new(0usize));
        let dead_hits_clone = Arc::clone(&dead_hits);
        hub.attach(
            "tab-1",
            Box::new(move |_| {
                *dead_hits_clone.lock().unwrap() += 1;
                false
            }),
        );
        assert_eq!(*dead_hits.lock().unwrap(), 1);

        // Live chunk arrives after attach.
        hub.push_output("tab-1", b"LIVE_TAIL");

        let chunks = received.lock().unwrap();
        assert_eq!(chunks.len(), 2);
        // Replay snapshot has seq 0 and exactly 256 KiB: 156 KiB of 'A' + 100 KiB of 'B'.
        assert_eq!(chunks[0].0, 0);
        assert_eq!(chunks[0].1.len(), TAB_SCROLLBACK_BYTES);
        assert!(chunks[0].1[..156 * 1024].iter().all(|&b| b == b'A'));
        assert!(chunks[0].1[156 * 1024..].iter().all(|&b| b == b'B'));

        // Live chunk has seq 3 and exact bytes.
        assert_eq!(chunks[1].0, 3);
        assert_eq!(chunks[1].1, b"LIVE_TAIL");

        // Dead subscriber was never invoked again.
        assert_eq!(*dead_hits.lock().unwrap(), 1);

        hub.remove_tab("tab-1");
        let after_remove = Arc::new(Mutex::new(Vec::<u64>::new()));
        let after_clone = Arc::clone(&after_remove);
        hub.attach(
            "tab-1",
            Box::new(move |chunk| {
                after_clone.lock().unwrap().push(chunk.seq);
                true
            }),
        );
        assert!(after_remove.lock().unwrap().is_empty());
    }
}
