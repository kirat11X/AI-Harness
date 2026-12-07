//! Lossless transcript routing (3B -> 14B+ hot-swappable local Ollama).
//!
//! Splits a raw user transcript into deterministic byte-indexed chunks, asks a
//! local classifier (default: Ollama `qwen2.5:3b` via structured JSON output)
//! for chunk index ranges + target + optional remote SSH project + vault skills,
//! and reconstructs each [`RoutedTask::verbatim_prompt`] directly as an exact
//! UTF-8 byte slice of the original `raw_transcript` so no text is ever
//! rewritten or dropped.

use crate::core::vault::VaultItemMeta;
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, RwLock};

/// A deterministic sentence/clause/line slice of the original transcript with
/// exact UTF-8 byte bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptChunk {
    pub index: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
}

/// Classification output mapping an inclusive range of chunk indices to a
/// target provider, optional remote Linux SSH project, and optional vault skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSpan {
    pub target: String,
    #[serde(default)]
    pub ssh_project: Option<String>,
    pub chunk_range: [usize; 2],
    #[serde(default)]
    pub skills: Vec<String>,
}

/// Final lossless routed task ready for dispatch to a CLI PTY or Browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutedTask {
    pub target: String,
    #[serde(default)]
    pub ssh_project: Option<String>,
    pub verbatim_prompt: String,
    pub chunk_range: [usize; 2],
    pub skills: Vec<String>,
}

/// High-level lossless transcript router abstraction.
#[async_trait]
pub trait TranscriptRouter: Send + Sync {
    async fn route_lossless(
        &self,
        raw_transcript: &str,
        available_targets: &[String],
        available_ssh_projects: &[String],
        available_skills: &[VaultItemMeta],
    ) -> Result<Vec<RoutedTask>>;
}

/// Internal/testable span classifier abstraction that assigns chunk index ranges
/// without altering transcript text.
#[async_trait]
pub trait SpanClassifier: Send + Sync {
    async fn classify(
        &self,
        chunks: &[TranscriptChunk],
        available_targets: &[String],
        available_ssh_projects: &[String],
        available_skills: &[VaultItemMeta],
    ) -> Result<Vec<RouteSpan>>;
}

/// Local Ollama-backed span classifier using structured JSON schema output.
/// Supports hot-reloading `ollama_url` and `model` at runtime without restarts.
#[derive(Debug, Clone)]
pub struct OllamaSpanClassifier {
    endpoint: Arc<RwLock<(String, String)>>,
    pub client: reqwest::Client,
}

impl Default for OllamaSpanClassifier {
    fn default() -> Self {
        Self::new("http://127.0.0.1:11434", "qwen2.5:3b")
    }
}

impl OllamaSpanClassifier {
    pub fn new(ollama_url: impl Into<String>, model: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            endpoint: Arc::new(RwLock::new((ollama_url.into(), model.into()))),
            client,
        }
    }

    /// Hot-swaps the Ollama base URL and router model at runtime.
    pub fn update_endpoint(&self, ollama_url: impl Into<String>, model: impl Into<String>) {
        let mut guard = self
            .endpoint
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = (ollama_url.into(), model.into());
    }

    /// Returns the currently configured `(ollama_url, model)` tuple.
    pub fn current_endpoint(&self) -> (String, String) {
        self.endpoint
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Lists locally installed Ollama models by calling `GET {ollama_url}/api/tags`.
    pub async fn list_installed_models(&self) -> Result<Vec<String>> {
        let (ollama_url, _) = self.current_endpoint();
        let endpoint = format!("{}/api/tags", ollama_url.trim_end_matches('/'));

        let response = self
            .client
            .get(&endpoint)
            .send()
            .await
            .with_context(|| format!("Failed to reach Ollama at {endpoint}"))?;

        let status = response.status();
        if !status.is_success() {
            let err_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Ollama /api/tags returned HTTP {status}: {err_body}");
        }

        let parsed: OllamaTagsResponse = response
            .json()
            .await
            .context("Failed to decode Ollama /api/tags response JSON")?;

        Ok(parsed.models.into_iter().map(|m| m.name).collect())
    }

    /// Builds a strict JSON Schema for Ollama's `format` field requesting
    /// `{"routes": [{ "target": ..., "ssh_project": ..., "chunk_range": [int, int], "skills": [...] }]}`.
    pub fn build_json_schema(
        available_targets: &[String],
        available_ssh_projects: &[String],
        _available_skills: &[VaultItemMeta],
    ) -> Value {
        let target_schema = if available_targets.is_empty() {
            json!({ "type": "string" })
        } else {
            json!({
                "type": "string",
                "enum": available_targets
            })
        };

        let ssh_project_schema = if available_ssh_projects.is_empty() {
            json!({ "type": ["string", "null"] })
        } else {
            let mut enum_values: Vec<Value> = available_ssh_projects
                .iter()
                .map(|p| Value::String(p.clone()))
                .collect();
            enum_values.push(Value::String("local".to_string()));
            enum_values.push(Value::Null);
            json!({
                "type": ["string", "null"],
                "enum": enum_values
            })
        };

        json!({
            "type": "object",
            "properties": {
                "routes": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "target": target_schema,
                            "ssh_project": ssh_project_schema,
                            "chunk_range": {
                                "type": "array",
                                "items": {
                                    "type": "integer",
                                    "minimum": 0
                                },
                                "minItems": 2,
                                "maxItems": 2
                            },
                            "skills": {
                                "type": "array",
                                "items": {
                                    "type": "string"
                                }
                            }
                        },
                        "required": ["target", "chunk_range", "skills"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["routes"],
            "additionalProperties": false
        })
    }

    /// Formats numbered chunks, available targets, SSH projects, and vault
    /// skills into a strict span-classification prompt for the local model.
    pub fn build_prompt(
        chunks: &[TranscriptChunk],
        available_targets: &[String],
        available_ssh_projects: &[String],
        available_skills: &[VaultItemMeta],
    ) -> String {
        let mut prompt = String::new();
        prompt.push_str(
            "You are a lossless prompt router. Classify contiguous ranges of numbered transcript chunks into execution targets, optional remote SSH projects, and optional vault skills.\n",
        );
        prompt.push_str(
            "CRITICAL RULES:\n\
             - ONLY return JSON matching the schema with chunk index ranges (`chunk_range: [start_idx, end_idx]`, inclusive).\n\
             - NEVER rewrite, summarize, paraphrase, or copy prompt text into the output.\n\
             - Pick the EXACT target matching the provider/browser mentioned in the chunk (e.g. 'ChatGPT browser' -> 'browser:chatgpt', 'Gemini browser' -> 'browser:gemini', 'Kimi' -> 'browser:kimi', 'Claude Code' -> 'cli:claude', 'Antigravity' -> 'cli:antigravity', 'Codex' -> 'cli:codex', 'Qwen' -> 'cli:qwen' or 'browser:qwen').\n\
             - GROUP contiguous follow-up sentences for the same task into ONE `[start_idx, end_idx]` span, and keep spans NON-OVERLAPPING.\n\
             - ONLY start a new span when the user switches to a different provider/browser.\n\
             - Match any skill/design names mentioned in a span against AVAILABLE SKILLS into `skills`.\n\
             - Set `ssh_project` to `null` for local workspace, or an SSH project ID when specified.\n\n\
             EXAMPLE:\n\
             Chunks:\n\
             [0] Open Gemini browser and research WebAssembly threading.\n\
             [1] Focus on SharedArrayBuffer browser support.\n\
             [2] Then open Codex CLI and write the benchmark script using rust-perf.\n\
             Output:\n\
             {\"routes\":[{\"target\":\"browser:gemini\",\"ssh_project\":null,\"chunk_range\":[0,1],\"skills\":[]},{\"target\":\"cli:codex\",\"ssh_project\":null,\"chunk_range\":[2,2],\"skills\":[\"rust-perf\"]}]}\n\n",
        );

        prompt.push_str("AVAILABLE TARGETS:\n");
        if available_targets.is_empty() {
            prompt.push_str("- (none specified)\n");
        } else {
            for target in available_targets {
                prompt.push_str(&format!("- {target}\n"));
            }
        }

        prompt.push_str("\nAVAILABLE SSH PROJECTS:\n");
        prompt.push_str("- local (or null): local workspace\n");
        for project in available_ssh_projects {
            prompt.push_str(&format!("- {project}: remote Linux SSH worker\n"));
        }

        prompt.push_str("\nAVAILABLE SKILLS:\n");
        if available_skills.is_empty() {
            prompt.push_str("- (none)\n");
        } else {
            for skill in available_skills {
                let tags = if skill.tags.is_empty() {
                    String::new()
                } else {
                    format!(" [tags: {}]", skill.tags.join(", "))
                };
                if skill.description.trim().is_empty() {
                    prompt.push_str(&format!("- {}{}\n", skill.name, tags));
                } else {
                    prompt.push_str(&format!(
                        "- {}{}: {}\n",
                        skill.name, tags, skill.description
                    ));
                }
            }
        }

        prompt.push_str("\nNUMBERED TRANSCRIPT CHUNKS:\n");
        for chunk in chunks {
            prompt.push_str(&format!("[{}] {}\n", chunk.index, chunk.text));
        }

        prompt.push_str(
            "\nReturn JSON of the form {\"routes\": [{\"target\": \"...\", \"ssh_project\": null, \"chunk_range\": [0, 0], \"skills\": []}]} only.",
        );
        prompt
    }
}

#[derive(Debug, Deserialize)]
struct OllamaGenerateResponse {
    response: String,
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaTagEntry>,
}

#[derive(Debug, Deserialize)]
struct OllamaTagEntry {
    name: String,
}

#[derive(Debug, Deserialize)]
struct OllamaRoutesEnvelope {
    routes: Vec<RouteSpan>,
}

fn strip_markdown_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let without_lang = match rest.find('\n') {
            Some(idx) => &rest[idx + 1..],
            None => rest,
        };
        if let Some(inner) = without_lang.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

fn parse_classifier_response(raw_response: &str) -> Result<Vec<RouteSpan>> {
    let cleaned = strip_markdown_fences(raw_response);
    if let Ok(envelope) = serde_json::from_str::<OllamaRoutesEnvelope>(cleaned) {
        return Ok(envelope.routes);
    }
    if let Ok(array) = serde_json::from_str::<Vec<RouteSpan>>(cleaned) {
        return Ok(array);
    }
    anyhow::bail!("Failed to parse Ollama span classifier JSON response: {cleaned}")
}

#[async_trait]
impl SpanClassifier for OllamaSpanClassifier {
    async fn classify(
        &self,
        chunks: &[TranscriptChunk],
        available_targets: &[String],
        available_ssh_projects: &[String],
        available_skills: &[VaultItemMeta],
    ) -> Result<Vec<RouteSpan>> {
        if chunks.is_empty() {
            return Ok(Vec::new());
        }

        let (ollama_url, model) = self.current_endpoint();
        let endpoint = format!("{}/api/generate", ollama_url.trim_end_matches('/'));
        let schema = Self::build_json_schema(
            available_targets,
            available_ssh_projects,
            available_skills,
        );
        let prompt = Self::build_prompt(
            chunks,
            available_targets,
            available_ssh_projects,
            available_skills,
        );

        let mut body = json!({
            "model": model,
            "prompt": prompt,
            "stream": false,
            "format": schema,
            "options": {
                "temperature": 0.0
            }
        });

        let mut response = self
            .client
            .post(&endpoint)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("Failed to reach Ollama at {endpoint}"))?;

        let mut status = response.status();
        if !status.is_success() {
            let err_body = response.text().await.unwrap_or_default();
            let err_lower = err_body.to_ascii_lowercase();
            // Auto-recover from incompatible GPU/CUDA drivers by retrying on CPU (`num_gpu: 0`).
            if status.is_server_error()
                && (err_lower.contains("cuda")
                    || err_lower.contains("vulkan")
                    || err_lower.contains("rocm")
                    || err_lower.contains("llama-server"))
            {
                body["options"]["num_gpu"] = json!(0);
                response = self
                    .client
                    .post(&endpoint)
                    .json(&body)
                    .send()
                    .await
                    .with_context(|| format!("Failed to reach Ollama at {endpoint} (CPU retry)"))?;
                status = response.status();
                if !status.is_success() {
                    let retry_err = response.text().await.unwrap_or_default();
                    anyhow::bail!(
                        "Ollama /api/generate returned HTTP {status} (after CPU fallback): {retry_err}"
                    );
                }
            } else {
                anyhow::bail!("Ollama /api/generate returned HTTP {status}: {err_body}");
            }
        }

        let parsed: OllamaGenerateResponse = response
            .json()
            .await
            .context("Failed to decode Ollama /api/generate response JSON")?;

        parse_classifier_response(&parsed.response)
    }
}

/// Trims leading and trailing Unicode whitespace from `[seg_start..seg_end]`
/// while preserving valid UTF-8 byte offsets into `raw_transcript`.
fn trim_segment_bounds(
    raw_transcript: &str,
    seg_start: usize,
    seg_end: usize,
) -> Option<(usize, usize)> {
    if seg_start >= seg_end {
        return None;
    }
    let slice = &raw_transcript[seg_start..seg_end];
    let leading_ws: usize = slice
        .chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| c.len_utf8())
        .sum();
    let start_byte = seg_start + leading_ws;
    if start_byte >= seg_end {
        return None;
    }

    let tail = &raw_transcript[start_byte..seg_end];
    let trailing_ws: usize = tail
        .chars()
        .rev()
        .take_while(|c| c.is_whitespace())
        .map(|c| c.len_utf8())
        .sum();
    let end_byte = seg_end - trailing_ws;
    if start_byte >= end_byte {
        None
    } else {
        Some((start_byte, end_byte))
    }
}

/// Splits `raw_transcript` into deterministic sentence/clause/line chunks while
/// recording exact UTF-8 `start_byte` and `end_byte` offsets into `raw_transcript`.
///
/// Slicing `&raw_transcript[chunks[start].start_byte..chunks[end].end_byte]`
/// preserves all intermediate whitespace, newlines, paragraph breaks,
/// punctuation, and code formatting byte-for-byte.
pub fn split_into_chunks(raw_transcript: &str) -> Vec<TranscriptChunk> {
    if raw_transcript.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut seg_start = 0usize;
    let mut iter = raw_transcript.char_indices().peekable();

    while let Some((idx, ch)) = iter.next() {
        let next_byte = idx + ch.len_utf8();
        let split_end = if ch == '\n' {
            Some(idx)
        } else if matches!(ch, '.' | '!' | '?') {
            match iter.peek() {
                None => Some(next_byte),
                Some(&(_, next_ch)) if next_ch.is_whitespace() => Some(next_byte),
                _ => None,
            }
        } else {
            None
        };

        if let Some(seg_end) = split_end {
            if let Some((start_byte, end_byte)) =
                trim_segment_bounds(raw_transcript, seg_start, seg_end)
            {
                let index = chunks.len();
                chunks.push(TranscriptChunk {
                    index,
                    start_byte,
                    end_byte,
                    text: raw_transcript[start_byte..end_byte].to_string(),
                });
            }
            seg_start = next_byte;
        }
    }

    if seg_start < raw_transcript.len() {
        if let Some((start_byte, end_byte)) =
            trim_segment_bounds(raw_transcript, seg_start, raw_transcript.len())
        {
            let index = chunks.len();
            chunks.push(TranscriptChunk {
                index,
                start_byte,
                end_byte,
                text: raw_transcript[start_byte..end_byte].to_string(),
            });
        }
    }

    chunks
}

/// Normalizes an optional `ssh_project` string, converting `"local"` or
/// empty/whitespace strings into `None` (meaning local Windows workspace).
fn normalize_ssh_project(raw: Option<&str>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local") {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Closes any uncovered leading, interior, or trailing chunk index gaps left by a
/// small router LLM so 100% of the user's transcript is mathematically guaranteed
/// to be preserved verbatim without ever dropping a sentence.
pub fn close_span_gaps(mut spans: Vec<RouteSpan>, chunk_count: usize) -> Vec<RouteSpan> {
    if chunk_count == 0 || spans.is_empty() {
        return spans;
    }

    let last_idx = chunk_count - 1;
    spans.retain(|s| !s.target.trim().is_empty());
    if spans.is_empty() {
        return spans;
    }

    for span in &mut spans {
        let mut s = span.chunk_range[0].min(last_idx);
        let mut e = span.chunk_range[1].min(last_idx);
        if s > e {
            std::mem::swap(&mut s, &mut e);
        }
        span.chunk_range = [s, e];
    }

    spans.sort_by_key(|s| (s.chunk_range[0], s.chunk_range[1]));

    // Guarantee coverage from chunk 0.
    if spans[0].chunk_range[0] > 0 {
        spans[0].chunk_range[0] = 0;
    }

    // Close any interior gaps by extending the preceding span up to `next.start - 1`.
    for i in 0..spans.len().saturating_sub(1) {
        let next_start = spans[i + 1].chunk_range[0];
        if spans[i].chunk_range[1] + 1 < next_start {
            spans[i].chunk_range[1] = next_start - 1;
        }
    }

    // Guarantee coverage through the final chunk.
    if let Some(last) = spans.last_mut() {
        if last.chunk_range[1] < last_idx {
            last.chunk_range[1] = last_idx;
        }
    }

    // Coalesce adjacent/overlapping spans targeting the exact same agent and SSH project
    // so small 3B models never spawn duplicate tabs for consecutive sentences to the same agent.
    let mut merged: Vec<RouteSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        let span_ssh = normalize_ssh_project(span.ssh_project.as_deref());
        let should_merge = merged.last().is_some_and(|prev| {
            prev.target == span.target
                && normalize_ssh_project(prev.ssh_project.as_deref()) == span_ssh
                && span.chunk_range[0] <= prev.chunk_range[1] + 1
        });
        if should_merge {
            if let Some(prev) = merged.last_mut() {
                prev.chunk_range[1] = prev.chunk_range[1].max(span.chunk_range[1]);
                for skill in span.skills {
                    if !prev.skills.iter().any(|existing| existing == &skill) {
                        prev.skills.push(skill);
                    }
                }
            }
        } else {
            merged.push(span);
        }
    }

    merged
}

/// Reconstructs exact verbatim substrings from `raw_transcript` using the
/// byte bounds of the classified chunk ranges.
pub fn reconstruct_verbatim(
    raw_transcript: &str,
    chunks: &[TranscriptChunk],
    spans: &[RouteSpan],
) -> Vec<RoutedTask> {
    if chunks.is_empty() {
        return Vec::new();
    }

    let last_idx = chunks.len() - 1;
    let mut tasks = Vec::new();

    for span in spans {
        if span.target.trim().is_empty() {
            continue;
        }

        let mut start = span.chunk_range[0].min(last_idx);
        let mut end = span.chunk_range[1].min(last_idx);
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }

        let start_byte = chunks[start].start_byte;
        let end_byte = chunks[end].end_byte;
        let verbatim_prompt = raw_transcript[start_byte..end_byte].to_string();

        tasks.push(RoutedTask {
            target: span.target.clone(),
            ssh_project: normalize_ssh_project(span.ssh_project.as_deref()),
            verbatim_prompt,
            chunk_range: [start, end],
            skills: span.skills.clone(),
        });
    }

    tasks
}

/// Default lossless router backed by a [`SpanClassifier`] (by default
/// [`OllamaSpanClassifier`]) and a fallback target when the classifier yields
/// no valid spans for non-empty input.
pub struct LocalRouter {
    classifier: Arc<dyn SpanClassifier>,
    ollama_classifier: Option<Arc<OllamaSpanClassifier>>,
    default_fallback_target: String,
}

impl LocalRouter {
    pub fn new(ollama_url: impl Into<String>, model: impl Into<String>) -> Self {
        let ollama = Arc::new(OllamaSpanClassifier::new(ollama_url, model));
        Self {
            classifier: ollama.clone(),
            ollama_classifier: Some(ollama),
            default_fallback_target: "cli:antigravity".to_string(),
        }
    }

    pub fn with_classifier(
        classifier: Arc<dyn SpanClassifier>,
        default_fallback_target: impl Into<String>,
    ) -> Self {
        Self {
            classifier,
            ollama_classifier: None,
            default_fallback_target: default_fallback_target.into(),
        }
    }

    /// Hot-reloads the Ollama endpoint URL and router model when backed by
    /// [`OllamaSpanClassifier`].
    pub fn update_ollama_config(&self, ollama_url: impl Into<String>, model: impl Into<String>) {
        if let Some(ref ollama) = self.ollama_classifier {
            ollama.update_endpoint(ollama_url, model);
        }
    }

    /// Lists locally installed Ollama models from the configured Ollama endpoint.
    pub async fn list_installed_models(&self) -> Result<Vec<String>> {
        match &self.ollama_classifier {
            Some(ollama) => ollama.list_installed_models().await,
            None => anyhow::bail!("LocalRouter is not backed by an OllamaSpanClassifier"),
        }
    }
}

impl Default for LocalRouter {
    fn default() -> Self {
        Self::new("http://127.0.0.1:11434", "qwen2.5:3b")
    }
}

#[async_trait]
impl TranscriptRouter for LocalRouter {
    async fn route_lossless(
        &self,
        raw_transcript: &str,
        available_targets: &[String],
        available_ssh_projects: &[String],
        available_skills: &[VaultItemMeta],
    ) -> Result<Vec<RoutedTask>> {
        let chunks = split_into_chunks(raw_transcript);
        if chunks.is_empty() {
            return Ok(Vec::new());
        }

        let spans = self
            .classifier
            .classify(
                &chunks,
                available_targets,
                available_ssh_projects,
                available_skills,
            )
            .await?;

        let closed_spans = close_span_gaps(spans, chunks.len());
        let tasks = reconstruct_verbatim(raw_transcript, &chunks, &closed_spans);
        if tasks.is_empty() {
            let last_idx = chunks.len() - 1;
            let start_byte = chunks[0].start_byte;
            let end_byte = chunks[last_idx].end_byte;
            return Ok(vec![RoutedTask {
                target: self.default_fallback_target.clone(),
                ssh_project: None,
                verbatim_prompt: raw_transcript[start_byte..end_byte].to_string(),
                chunk_range: [0, last_idx],
                skills: Vec::new(),
            }]);
        }

        Ok(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::vault::VaultKind;

    struct MockClassifier {
        spans: Vec<RouteSpan>,
    }

    #[async_trait]
    impl SpanClassifier for MockClassifier {
        async fn classify(
            &self,
            _chunks: &[TranscriptChunk],
            _available_targets: &[String],
            _available_ssh_projects: &[String],
            _available_skills: &[VaultItemMeta],
        ) -> Result<Vec<RouteSpan>> {
            Ok(self.spans.clone())
        }
    }

    fn sample_skill(name: &str, tags: &[&str], description: &str) -> VaultItemMeta {
        VaultItemMeta {
            name: name.to_string(),
            kind: VaultKind::Skill,
            tags: tags.iter().map(|t| (*t).to_string()).collect(),
            description: description.to_string(),
            rel_path: format!("skills/{name}.md"),
            updated_at: "2026-12-05T00:00:00Z".to_string(),
        }
    }

    #[tokio::test]
    async fn lossless_compound_prompt_preserves_multi_paragraph_verbatim_text() {
        let paragraph_1 = "Run a deep research report on Rust async runtime benchmarks (Tokio vs. smol) in 2026.\nCompare latency percentiles like `p99_us`, memory overhead, and \"zero-copy\" I/O support!";
        let paragraph_2 = "Next, scaffold the dashboard inside `apps/web/app/page.tsx` using `createRoot()`.\nMake sure `Config::default()` loads `~/.harness/vault` without mutating user files?";
        let raw_transcript = format!("  {paragraph_1}\n\n{paragraph_2}  ");

        let chunks = split_into_chunks(&raw_transcript);
        assert!(
            chunks.len() >= 4,
            "expected at least 4 chunks across 2 paragraphs, got {}",
            chunks.len()
        );

        let k = chunks
            .iter()
            .position(|c| c.text.contains("\"zero-copy\""))
            .expect("chunk containing end of paragraph 1");
        let end = chunks.len() - 1;
        assert!(k < end, "paragraph 2 should have chunks after index {k}");

        let mock = Arc::new(MockClassifier {
            spans: vec![
                RouteSpan {
                    target: "browser:gemini".to_string(),
                    ssh_project: None,
                    chunk_range: [0, k],
                    skills: vec![],
                },
                RouteSpan {
                    target: "cli:antigravity".to_string(),
                    ssh_project: Some("local".to_string()),
                    chunk_range: [k + 1, end],
                    skills: vec![
                        "nextjs-app-router".to_string(),
                        "minimal-saas".to_string(),
                    ],
                },
            ],
        });

        let router = LocalRouter::with_classifier(mock, "cli:antigravity");
        let targets = vec!["browser:gemini".to_string(), "cli:antigravity".to_string()];
        let skills = vec![
            sample_skill("nextjs-app-router", &["nextjs", "react"], "Next.js App Router conventions"),
            sample_skill("minimal-saas", &["design", "ui"], "Minimal SaaS visual system"),
        ];

        let routed = router
            .route_lossless(&raw_transcript, &targets, &[], &skills)
            .await
            .expect("routing should succeed");

        assert_eq!(routed.len(), 2);
        assert_eq!(routed[0].target, "browser:gemini");
        assert_eq!(routed[0].ssh_project, None);
        assert_eq!(routed[0].verbatim_prompt, paragraph_1);
        assert_eq!(routed[0].chunk_range, [0, k]);
        assert!(routed[0].skills.is_empty());

        assert_eq!(routed[1].target, "cli:antigravity");
        assert_eq!(routed[1].ssh_project, None);
        assert_eq!(routed[1].verbatim_prompt, paragraph_2);
        assert_eq!(routed[1].chunk_range, [k + 1, end]);
        assert_eq!(
            routed[1].skills,
            vec!["nextjs-app-router".to_string(), "minimal-saas".to_string()]
        );
    }

    #[test]
    fn reconstruct_verbatim_clamps_out_of_bounds_and_inverted_ranges() {
        let raw = "First sentence. Second sentence.\nThird line";
        let chunks = split_into_chunks(raw);
        assert_eq!(chunks.len(), 3);

        let spans = vec![
            RouteSpan {
                target: "cli:claude".to_string(),
                ssh_project: Some("  linux-api  ".to_string()),
                chunk_range: [99, 1],
                skills: vec!["rust-patterns".to_string()],
            },
            RouteSpan {
                target: "   ".to_string(),
                ssh_project: None,
                chunk_range: [0, 0],
                skills: vec![],
            },
            RouteSpan {
                target: "cli:codex".to_string(),
                ssh_project: Some("local".to_string()),
                chunk_range: [2, 0],
                skills: vec![],
            },
        ];

        let tasks = reconstruct_verbatim(raw, &chunks, &spans);
        assert_eq!(tasks.len(), 2);

        // Inverted + out-of-bounds [99, 1] clamps to [1, 2]
        assert_eq!(tasks[0].target, "cli:claude");
        assert_eq!(tasks[0].ssh_project.as_deref(), Some("linux-api"));
        assert_eq!(tasks[0].chunk_range, [1, 2]);
        assert_eq!(tasks[0].verbatim_prompt, "Second sentence.\nThird line");
        assert_eq!(tasks[0].skills, vec!["rust-patterns".to_string()]);

        // Inverted [2, 0] normalizes to [0, 2]; "local" normalizes to None
        assert_eq!(tasks[1].target, "cli:codex");
        assert_eq!(tasks[1].ssh_project, None);
        assert_eq!(tasks[1].chunk_range, [0, 2]);
        assert_eq!(tasks[1].verbatim_prompt, raw);

        // Empty chunk list yields empty vec
        assert!(reconstruct_verbatim(raw, &[], &spans).is_empty());
    }

    #[test]
    fn ollama_json_schema_contains_targets_and_strict_structure() {
        let targets = vec![
            "browser:gemini".to_string(),
            "cli:antigravity".to_string(),
            "cli:claude".to_string(),
        ];
        let ssh_projects = vec!["linux-api".to_string(), "gpu-box".to_string()];
        let skills = vec![sample_skill(
            "minimal-saas",
            &["ui", "tailwind"],
            "Clean SaaS layout rules",
        )];

        let schema = OllamaSpanClassifier::build_json_schema(&targets, &ssh_projects, &skills);
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["routes"]));

        let routes_schema = &schema["properties"]["routes"];
        assert_eq!(routes_schema["type"], "array");

        let item_schema = &routes_schema["items"];
        assert_eq!(item_schema["type"], "object");
        assert_eq!(item_schema["additionalProperties"], false);
        assert_eq!(
            item_schema["required"],
            json!(["target", "chunk_range", "skills"])
        );

        assert_eq!(item_schema["properties"]["target"]["type"], "string");
        assert_eq!(item_schema["properties"]["target"]["enum"], json!(targets));

        assert_eq!(
            item_schema["properties"]["ssh_project"]["type"],
            json!(["string", "null"])
        );
        assert_eq!(
            item_schema["properties"]["ssh_project"]["enum"],
            json!(["linux-api", "gpu-box", "local", null])
        );

        let schema_no_ssh = OllamaSpanClassifier::build_json_schema(&targets, &[], &skills);
        let no_ssh_prop = &schema_no_ssh["properties"]["routes"]["items"]["properties"]["ssh_project"];
        assert_eq!(no_ssh_prop["type"], json!(["string", "null"]));
        assert!(no_ssh_prop.get("enum").is_none());

        assert_eq!(item_schema["properties"]["chunk_range"]["type"], "array");
        assert_eq!(item_schema["properties"]["chunk_range"]["minItems"], 2);
        assert_eq!(item_schema["properties"]["chunk_range"]["maxItems"], 2);
        assert_eq!(
            item_schema["properties"]["chunk_range"]["items"]["type"],
            "integer"
        );

        assert_eq!(item_schema["properties"]["skills"]["type"], "array");
        assert_eq!(
            item_schema["properties"]["skills"]["items"]["type"],
            "string"
        );
    }

    #[test]
    fn split_into_chunks_handles_unicode_and_empty_input() {
        assert!(split_into_chunks("").is_empty());
        assert!(split_into_chunks("   \n\t\r\n  ").is_empty());

        let unicode = "  Héllo 🌍! Ça va bien?\nCheck `src/main.rs` v1.2.3.\n日本語テスト  ";
        let chunks = split_into_chunks(unicode);
        assert_eq!(chunks.len(), 4);

        assert_eq!(chunks[0].index, 0);
        assert_eq!(chunks[0].text, "Héllo 🌍!");
        assert_eq!(&unicode[chunks[0].start_byte..chunks[0].end_byte], "Héllo 🌍!");

        assert_eq!(chunks[1].index, 1);
        assert_eq!(chunks[1].text, "Ça va bien?");
        assert_eq!(
            &unicode[chunks[1].start_byte..chunks[1].end_byte],
            "Ça va bien?"
        );

        assert_eq!(chunks[2].index, 2);
        assert_eq!(chunks[2].text, "Check `src/main.rs` v1.2.3.");

        assert_eq!(chunks[3].index, 3);
        assert_eq!(chunks[3].text, "日本語テスト");

        // Full span slice reconstructs the exact trimmed original unicode string
        let full_slice = &unicode[chunks[0].start_byte..chunks[3].end_byte];
        assert_eq!(full_slice, unicode.trim());
    }

    #[tokio::test]
    async fn local_router_falls_back_when_classifier_returns_empty_spans() {
        let mock = Arc::new(MockClassifier { spans: vec![] });
        let router = LocalRouter::with_classifier(mock, "cli:antigravity");
        let raw = "Build a CLI test harness.\nKeep it fast.";
        let routed = router
            .route_lossless(raw, &["cli:antigravity".to_string()], &[], &[])
            .await
            .expect("fallback routing should succeed");

        assert_eq!(routed.len(), 1);
        assert_eq!(routed[0].target, "cli:antigravity");
        assert_eq!(routed[0].ssh_project, None);
        assert_eq!(routed[0].verbatim_prompt, raw);
        assert_eq!(routed[0].chunk_range, [0, 1]);
        assert!(routed[0].skills.is_empty());
    }

    #[tokio::test]
    async fn lossless_compound_prompt_routes_local_and_ssh_projects_verbatim() {
        let local_part = "Update the Windows Tauri sidebar component in `src/components/Sidebar.tsx`.\nPreserve existing keyboard shortcuts!";
        let remote_part = "On linux-api, fix the systemd socket activation in `/etc/systemd/system/api.socket`.\nRun `cargo test --workspace` after editing.";
        let raw = format!("{local_part}\n\n{remote_part}");

        let chunks = split_into_chunks(&raw);
        assert_eq!(chunks.len(), 4);

        let mock = Arc::new(MockClassifier {
            spans: vec![
                RouteSpan {
                    target: "cli:antigravity".to_string(),
                    ssh_project: Some("local".to_string()),
                    chunk_range: [0, 1],
                    skills: vec!["minimal-saas".to_string()],
                },
                RouteSpan {
                    target: "cli:claude".to_string(),
                    ssh_project: Some("linux-api".to_string()),
                    chunk_range: [2, 3],
                    skills: vec![],
                },
            ],
        });

        let router = LocalRouter::with_classifier(mock, "cli:antigravity");
        let targets = vec!["cli:antigravity".to_string(), "cli:claude".to_string()];
        let ssh_projects = vec!["linux-api".to_string()];

        let routed = router
            .route_lossless(&raw, &targets, &ssh_projects, &[])
            .await
            .expect("compound local + ssh routing should succeed");

        assert_eq!(routed.len(), 2);
        assert_eq!(routed[0].target, "cli:antigravity");
        assert_eq!(routed[0].ssh_project, None);
        assert_eq!(routed[0].verbatim_prompt, local_part);
        assert_eq!(routed[0].chunk_range, [0, 1]);
        assert_eq!(routed[0].skills, vec!["minimal-saas".to_string()]);

        assert_eq!(routed[1].target, "cli:claude");
        assert_eq!(routed[1].ssh_project.as_deref(), Some("linux-api"));
        assert_eq!(routed[1].verbatim_prompt, remote_part);
        assert_eq!(routed[1].chunk_range, [2, 3]);
    }

    #[test]
    fn ollama_classifier_supports_runtime_model_hot_swap() {
        let classifier = OllamaSpanClassifier::default();
        assert_eq!(
            classifier.current_endpoint(),
            ("http://127.0.0.1:11434".to_string(), "qwen2.5:3b".to_string())
        );

        classifier.update_endpoint("http://127.0.0.1:11435", "qwen2.5:14b");
        assert_eq!(
            classifier.current_endpoint(),
            (
                "http://127.0.0.1:11435".to_string(),
                "qwen2.5:14b".to_string()
            )
        );

        let router = LocalRouter::new("http://127.0.0.1:11434", "qwen2.5:3b");
        router.update_ollama_config("http://localhost:11434", "qwen2.5:7b");
        let ollama_ref = router
            .ollama_classifier
            .as_ref()
            .expect("LocalRouter::new should retain OllamaSpanClassifier");
        assert_eq!(
            ollama_ref.current_endpoint(),
            ("http://localhost:11434".to_string(), "qwen2.5:7b".to_string())
        );
    }

    #[test]
    fn parse_classifier_response_supports_object_array_and_fences() {
        let obj = r#"{"routes":[{"target":"cli:claude","chunk_range":[0,1],"skills":["rust"]}]}"#;
        let parsed_obj = parse_classifier_response(obj).unwrap();
        assert_eq!(parsed_obj.len(), 1);
        assert_eq!(parsed_obj[0].target, "cli:claude");

        let fenced_arr = "```json\n[{\"target\":\"browser:gemini\",\"chunk_range\":[0,0]}]\n```";
        let parsed_arr = parse_classifier_response(fenced_arr).unwrap();
        assert_eq!(parsed_arr.len(), 1);
        assert_eq!(parsed_arr[0].target, "browser:gemini");
        assert!(parsed_arr[0].skills.is_empty());
    }

    #[test]
    fn close_span_gaps_prevents_3b_model_from_dropping_middle_or_trailing_chunks() {
        // Simulate a 3B model returning [1, 1] and [3, 3] on a 5-chunk transcript (dropping 0, 2, 4).
        let gapped = vec![
            RouteSpan {
                target: "browser:chatgpt".to_string(),
                ssh_project: None,
                chunk_range: [1, 1],
                skills: vec![],
            },
            RouteSpan {
                target: "cli:claude".to_string(),
                ssh_project: None,
                chunk_range: [3, 3],
                skills: vec!["minimal-saas".to_string()],
            },
        ];

        let closed = close_span_gaps(gapped, 5);
        assert_eq!(closed.len(), 2);
        assert_eq!(closed[0].chunk_range, [0, 2]);
        assert_eq!(closed[1].chunk_range, [3, 4]);
    }
}
