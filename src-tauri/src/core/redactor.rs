use std::sync::{Arc, RwLock};

use aho_corasick::{AhoCorasick, MatchKind};
use regex::{Regex, RegexSet};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::core::secrets::SecretStore;

const MAX_CARRYOVER_BYTES: usize = 256;

const PROVIDER_PREFIX_TRIGGERS: &[&str] = &[
    "sk-proj-",
    "sk-svcacct-",
    "sk-ant-",
    "sk-or-v1-",
    "sk-live-",
    "sk-",
    "AIzaSy",
    "gsk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "glpat-",
    "hf_",
    "-----BEGIN ",
    "Bearer ",
    "bearer ",
    "BEARER ",
];

const PARTIAL_TOKEN_PREFIXES: &[&str] = &[
    "sk-proj-",
    "sk-svcacct-",
    "sk-ant-",
    "sk-or-v1-",
    "sk-live-",
    "sk-",
    "AIzaSy",
    "gsk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "glpat-",
    "hf_",
    "-----BEGIN",
];

// Ordered with more-specific `sk-` variants (`ANTHROPIC`, `OPENROUTER`) before generic `OPENAI`.
const REGEX_RULE_DEFS: &[(&str, &str)] = &[
    ("ANTHROPIC", r"sk-ant-(?:api03-)?[A-Za-z0-9_-]{20,}"),
    ("OPENROUTER", r"sk-or-v1-[A-Fa-f0-9]{32,}"),
    ("OPENAI", r"sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}"),
    ("GEMINI", r"AIzaSy[A-Za-z0-9_-]{33}"),
    ("GROQ", r"gsk_[A-Za-z0-9]{20,}"),
    (
        "GITHUB",
        r"(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,})",
    ),
    ("AWS", r"A(?:KIA|SIA)[0-9A-Z]{16}"),
    ("SLACK", r"xox[baprs]-[A-Za-z0-9-]{10,}"),
    ("HUGGINGFACE", r"hf_[A-Za-z0-9]{20,}"),
    ("GITLAB", r"glpat-[A-Za-z0-9_-]{20,}"),
    (
        "PEM_KEY",
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
    ),
    (
        "BEARER",
        r"(?i)(Authorization:\s*Bearer\s+)([A-Za-z0-9._~+/=-]{16,})",
    ),
];

/// Non-sensitive finding metadata produced by [`SecretRedactor::audit_text`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionFinding {
    pub rule_id: String,
    pub preview: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

struct RedactorState {
    prefilter: AhoCorasick,
    exact_ac: Option<AhoCorasick>,
    exact_secrets: Vec<SecretString>,
}

/// Two-stage streaming secret redaction firewall:
/// 1. Fast Aho-Corasick prefilter over exact registered secrets + provider prefixes.
/// 2. Exact secret replacement + Gitleaks/detect-secrets regex scrubbing.
pub struct SecretRedactor {
    state: RwLock<Arc<RedactorState>>,
    regex_set: RegexSet,
    rules: Vec<(&'static str, Regex)>,
    prefix_ac: AhoCorasick,
}

impl std::fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRedactor")
            .field("rule_count", &self.rules.len())
            .finish_non_exhaustive()
    }
}

impl Default for SecretRedactor {
    fn default() -> Self {
        Self::new_empty()
    }
}

impl SecretRedactor {
    pub fn new_empty() -> Self {
        Self::from_secrets(Vec::new())
    }

    pub fn from_secret_store(store: &dyn SecretStore) -> Self {
        Self::from_secrets(store.list_active_secrets())
    }

    pub fn from_secrets(secrets: Vec<(String, SecretString)>) -> Self {
        let patterns: Vec<&str> = REGEX_RULE_DEFS.iter().map(|(_, p)| *p).collect();
        let regex_set = RegexSet::new(&patterns).expect("valid static secret regex set");
        let rules = REGEX_RULE_DEFS
            .iter()
            .map(|(id, p)| (*id, Regex::new(p).expect("valid static secret regex")))
            .collect();
        let prefix_ac = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostFirst)
            .build(PARTIAL_TOKEN_PREFIXES)
            .expect("valid static prefix automaton");

        let state = Self::build_state(secrets);
        Self {
            state: RwLock::new(Arc::new(state)),
            regex_set,
            rules,
            prefix_ac,
        }
    }

    pub fn refresh_from_store(&self, store: &dyn SecretStore) {
        self.refresh_secrets(store.list_active_secrets());
    }

    pub fn refresh_secrets(&self, secrets: Vec<(String, SecretString)>) {
        let next = Arc::new(Self::build_state(secrets));
        if let Ok(mut guard) = self.state.write() {
            *guard = next;
        }
    }

    fn build_state(secrets: Vec<(String, SecretString)>) -> RedactorState {
        let mut exact_secrets: Vec<SecretString> = secrets
            .into_iter()
            .map(|(_, sec)| sec)
            .filter(|sec| sec.expose_secret().len() >= 8)
            .collect();
        // Longest first for deterministic ordering and deduplication.
        exact_secrets.sort_by(|a, b| {
            b.expose_secret()
                .len()
                .cmp(&a.expose_secret().len())
                .then_with(|| a.expose_secret().cmp(b.expose_secret()))
        });
        exact_secrets.dedup_by(|a, b| a.expose_secret() == b.expose_secret());

        let mut prefilter_patterns: Vec<String> = PROVIDER_PREFIX_TRIGGERS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for sec in &exact_secrets {
            prefilter_patterns.push(sec.expose_secret().to_string());
        }

        let prefilter = AhoCorasick::builder()
            .match_kind(MatchKind::Standard)
            .build(&prefilter_patterns)
            .expect("valid prefilter AhoCorasick automaton");

        let exact_ac = if exact_secrets.is_empty() {
            None
        } else {
            let exact_patterns: Vec<&str> =
                exact_secrets.iter().map(|s| s.expose_secret()).collect();
            Some(
                AhoCorasick::builder()
                    .match_kind(MatchKind::LeftmostLongest)
                    .build(&exact_patterns)
                    .expect("valid exact-secret AhoCorasick automaton"),
            )
        };

        RedactorState {
            prefilter,
            exact_ac,
            exact_secrets,
        }
    }

    fn snapshot_state(&self) -> Arc<RedactorState> {
        self.state
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(Self::build_state(Vec::new())))
    }

    /// Returns `true` if raw bytes could possibly contain a registered secret or provider prefix.
    pub fn prefilter_bytes(&self, bytes: &[u8]) -> bool {
        let state = self.snapshot_state();
        state.prefilter.is_match(bytes)
    }

    /// Scrubs all registered exact secrets and regex-matched credentials from `input`.
    /// Fast path executes zero regexes when the Aho-Corasick prefilter does not match.
    pub fn scrub_str(&self, input: &str) -> String {
        let state = self.snapshot_state();
        if !state.prefilter.is_match(input) {
            return input.to_string();
        }

        let mut current = if let Some(ref exact_ac) = state.exact_ac {
            let mut out = String::with_capacity(input.len());
            let mut last = 0usize;
            for mat in exact_ac.find_iter(input) {
                out.push_str(&input[last..mat.start()]);
                let matched = &input[mat.start()..mat.end()];
                out.push_str(&format!("[REDACTED:SECRET:{}]", last4_chars(matched)));
                last = mat.end();
            }
            if last == 0 {
                input.to_string()
            } else {
                out.push_str(&input[last..]);
                out
            }
        } else {
            input.to_string()
        };

        let set_matches = self.regex_set.matches(&current);
        if !set_matches.matched_any() {
            return current;
        }

        for (idx, (rule_id, regex)) in self.rules.iter().enumerate() {
            if !set_matches.matched(idx) {
                continue;
            }
            if *rule_id == "BEARER" {
                current = regex
                    .replace_all(&current, |caps: &regex::Captures<'_>| {
                        let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                        let token = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                        format!("{prefix}[REDACTED:BEARER:{}]", last4_chars(token))
                    })
                    .into_owned();
            } else {
                current = regex
                    .replace_all(&current, |caps: &regex::Captures<'_>| {
                        let matched = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                        format!("[REDACTED:{rule_id}:{}]", last4_chars(matched))
                    })
                    .into_owned();
            }
        }

        current
    }

    /// Audits `input` without mutating it and returns non-sensitive finding spans/previews.
    pub fn audit_text(&self, input: &str) -> Vec<RedactionFinding> {
        let state = self.snapshot_state();
        if !state.prefilter.is_match(input) {
            return Vec::new();
        }

        let mut findings = Vec::new();
        let mut occupied: Vec<(usize, usize)> = Vec::new();

        if let Some(ref exact_ac) = state.exact_ac {
            for mat in exact_ac.find_iter(input) {
                let matched = &input[mat.start()..mat.end()];
                occupied.push((mat.start(), mat.end()));
                findings.push(RedactionFinding {
                    rule_id: "SECRET".to_string(),
                    preview: format!("[REDACTED:SECRET:{}]", last4_chars(matched)),
                    byte_start: mat.start(),
                    byte_end: mat.end(),
                });
            }
        }

        let set_matches = self.regex_set.matches(input);
        for (idx, (rule_id, regex)) in self.rules.iter().enumerate() {
            if !set_matches.matched(idx) {
                continue;
            }
            if *rule_id == "BEARER" {
                for caps in regex.captures_iter(input) {
                    if let Some(tok) = caps.get(2) {
                        if overlaps_any(&occupied, tok.start(), tok.end()) {
                            continue;
                        }
                        occupied.push((tok.start(), tok.end()));
                        findings.push(RedactionFinding {
                            rule_id: (*rule_id).to_string(),
                            preview: format!("[REDACTED:BEARER:{}]", last4_chars(tok.as_str())),
                            byte_start: tok.start(),
                            byte_end: tok.end(),
                        });
                    }
                }
            } else {
                for mat in regex.find_iter(input) {
                    if overlaps_any(&occupied, mat.start(), mat.end()) {
                        continue;
                    }
                    occupied.push((mat.start(), mat.end()));
                    findings.push(RedactionFinding {
                        rule_id: (*rule_id).to_string(),
                        preview: format!("[REDACTED:{rule_id}:{}]", last4_chars(mat.as_str())),
                        byte_start: mat.start(),
                        byte_end: mat.end(),
                    });
                }
            }
        }

        findings.sort_by_key(|f| (f.byte_start, f.byte_end));
        findings
    }
}

fn overlaps_any(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges.iter().any(|&(s, e)| start < e && end > s)
}

fn last4_chars(s: &str) -> String {
    let char_count = s.chars().count();
    if char_count <= 4 {
        return s.to_string();
    }
    let start_byte = s
        .char_indices()
        .rev()
        .nth(3)
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    s[start_byte..].to_string()
}

/// Streaming byte-chunk wrapper over [`SecretRedactor`] holding a tail carry-over
/// buffer (at most 256 bytes) so secrets split across adjacent `read()` chunks
/// are never emitted unredacted.
pub struct StatefulChunkRedactor {
    redactor: Arc<SecretRedactor>,
    carryover: Vec<u8>,
}

impl StatefulChunkRedactor {
    pub fn new(redactor: Arc<SecretRedactor>) -> Self {
        Self {
            redactor,
            carryover: Vec::new(),
        }
    }

    pub fn carryover_len(&self) -> usize {
        self.carryover.len()
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Vec<u8> {
        if chunk.is_empty() && self.carryover.is_empty() {
            return Vec::new();
        }
        self.carryover.extend_from_slice(chunk);

        let state = self.redactor.snapshot_state();
        let emit_len = compute_safe_emit_len(
            &self.carryover,
            &self.redactor.prefix_ac,
            &state.exact_secrets,
        );

        if emit_len == 0 {
            return Vec::new();
        }

        let to_emit: Vec<u8> = self.carryover.drain(..emit_len).collect();
        self.scrub_bytes(&to_emit)
    }

    pub fn flush(&mut self) -> Vec<u8> {
        if self.carryover.is_empty() {
            return Vec::new();
        }
        let remaining = std::mem::take(&mut self.carryover);
        self.scrub_bytes(&remaining)
    }

    fn scrub_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if !self.redactor.prefilter_bytes(bytes) {
            return bytes.to_vec();
        }
        match std::str::from_utf8(bytes) {
            Ok(s) => self.redactor.scrub_str(s).into_bytes(),
            Err(_) => {
                let lossy = String::from_utf8_lossy(bytes);
                self.redactor.scrub_str(&lossy).into_bytes()
            }
        }
    }
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=' | b'~')
}

fn incomplete_utf8_tail_len(buf: &[u8]) -> usize {
    let len = buf.len();
    if len == 0 || buf[len - 1] < 0x80 {
        return 0;
    }
    let check_start = len.saturating_sub(3);
    for idx in (check_start..len).rev() {
        let b = buf[idx];
        if b >= 0xC0 {
            let expected = if b >= 0xF0 {
                4
            } else if b >= 0xE0 {
                3
            } else {
                2
            };
            let actual = len - idx;
            if actual < expected {
                return actual;
            }
            return 0;
        }
        // Continuation bytes (0x80..0xBF): keep scanning left for lead byte.
        if b < 0x80 {
            break;
        }
    }
    0
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|w| w == needle)
}

fn rfind_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return None;
    }
    haystack
        .windows(needle_lower.len())
        .rposition(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn compute_safe_emit_len(
    buf: &[u8],
    prefix_ac: &AhoCorasick,
    exact_secrets: &[SecretString],
) -> usize {
    if buf.is_empty() {
        return 0;
    }

    let min_emit = buf.len().saturating_sub(MAX_CARRYOVER_BYTES);
    let mut hold_start = buf.len().saturating_sub(incomplete_utf8_tail_len(buf));

    // 1. Hold back an open `-----BEGIN ...` block if `-----END ` has not arrived yet.
    if let Some(rel_begin) = rfind_subslice(&buf[min_emit..], b"-----BEGIN ") {
        let abs_begin = min_emit + rel_begin;
        if rfind_subslice(&buf[abs_begin..], b"-----END ").is_none() {
            hold_start = hold_start.min(abs_begin);
        }
    }

    // 2. Hold back an incomplete `Authorization: Bearer <token>` header at the tail.
    if let Some(rel_auth) = rfind_ascii_case_insensitive(&buf[min_emit..], b"authorization:") {
        let abs_auth = min_emit + rel_auth;
        let tail = &buf[abs_auth..];
        let ends_cleanly = tail.ends_with(b"\n") || tail.ends_with(b"\r");
        if !ends_cleanly
            && tail
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b':' | b' ' | b'\t' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
        {
            hold_start = hold_start.min(abs_auth);
        }
    }

    // 3. Hold back any suffix (>= 2 bytes) matching a prefix of a registered exact secret.
    let tail_avail = buf.len() - min_emit;
    for sec in exact_secrets {
        let sec_bytes = sec.expose_secret().as_bytes();
        let max_k = tail_avail.min(sec_bytes.len().saturating_sub(1));
        for k in (2..=max_k).rev() {
            let start = buf.len() - k;
            if buf[start..] == sec_bytes[..k] {
                hold_start = hold_start.min(start);
                break;
            }
        }
    }

    // 4. Inspect contiguous token at the very end of the buffer.
    let mut tok_start = buf.len();
    while tok_start > min_emit && is_token_byte(buf[tok_start - 1]) {
        tok_start -= 1;
    }

    if tok_start < buf.len() {
        let tok = &buf[tok_start..];
        if let Some(mat) = prefix_ac.find(tok) {
            hold_start = hold_start.min(tok_start + mat.start());
        } else if tok.len() >= 2
            && PARTIAL_TOKEN_PREFIXES
                .iter()
                .any(|prefix| prefix.as_bytes().starts_with(tok))
        {
            hold_start = hold_start.min(tok_start);
        }
    }

    hold_start.max(min_emit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::MemorySecretStore;

    #[test]
    fn redactor_scrubs_all_provider_patterns_and_exact_secrets() {
        let store = MemorySecretStore::new();
        store
            .set_secret(
                "custom:token",
                &SecretString::from("my-very-secret-internal-token-9988"),
            )
            .unwrap();

        let redactor = SecretRedactor::from_secret_store(&store);

        // Build test fixtures dynamically so static repo secret scanners don't flag test literals.
        let openai = format!("sk-proj-{}", "aB12cD34eF56gH78iJ90kL12mN34");
        let anthropic = format!("sk-ant-api03-{}", "zY98xW76vU54tS32rQ10pO98nM76");
        let openrouter = format!("sk-or-v1-{}", "0123456789abcdef0123456789abcdef");
        let gemini = format!("AIzaSy{}", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456");
        let groq = format!("gsk_{}", "AbCdEf1234567890GhIjKl");
        let github = format!("ghp_{}", "1234567890abcdefghijklmnopqrstuvwxyz");
        let aws = format!("AKIA{}", "IOSFODNN7EXAMPLE");
        let slack = format!("xoxb-{}", "1234567890-abcdef1234");
        let hf = format!("hf_{}", "AbCdEfGhIjKlMnOpQrStUv");
        let gitlab = format!("glpat-{}", "1234567890abcdefghij");
        let pem = format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
            "MIIEowIBAAKCAQEAtestkeymaterial"
        );
        let bearer = "Authorization: Bearer super_secret_bearer_token_xyz123";

        let input = format!(
            "exact=my-very-secret-internal-token-9988 openai={openai} ant={anthropic} or={openrouter} gem={gemini} groq={groq} gh={github} aws={aws} slack={slack} hf={hf} gl={gitlab}\n{pem}\n{bearer}\n"
        );

        let scrubbed = redactor.scrub_str(&input);
        assert!(scrubbed.contains("[REDACTED:SECRET:9988]"));
        assert!(scrubbed.contains("[REDACTED:OPENAI:mN34]"));
        assert!(scrubbed.contains("[REDACTED:ANTHROPIC:nM76]"));
        assert!(scrubbed.contains("[REDACTED:OPENROUTER:cdef]"));
        assert!(scrubbed.contains("[REDACTED:GEMINI:3456]"));
        assert!(scrubbed.contains("[REDACTED:GROQ:IjKl]"));
        assert!(scrubbed.contains("[REDACTED:GITHUB:wxyz]"));
        assert!(scrubbed.contains("[REDACTED:AWS:MPLE]"));
        assert!(scrubbed.contains("[REDACTED:SLACK:1234]"));
        assert!(scrubbed.contains("[REDACTED:HUGGINGFACE:StUv]"));
        assert!(scrubbed.contains("[REDACTED:GITLAB:ghij]"));
        assert!(scrubbed.contains("[REDACTED:PEM_KEY:----]"));
        assert!(scrubbed.contains("Authorization: Bearer [REDACTED:BEARER:z123]"));

        assert!(!scrubbed.contains(&openai));
        assert!(!scrubbed.contains(&anthropic));
        assert!(!scrubbed.contains(&openrouter));
        assert!(!scrubbed.contains(&gemini));
        assert!(!scrubbed.contains(&groq));
        assert!(!scrubbed.contains(&github));
        assert!(!scrubbed.contains(&aws));
        assert!(!scrubbed.contains("super_secret_bearer_token_xyz123"));
        assert!(!scrubbed.contains("MIIEowIBAAKCAQEAtestkeymaterial"));
    }

    #[test]
    fn redactor_fast_path_leaves_normal_text_untouched_and_audit_reports_findings() {
        let redactor = SecretRedactor::new_empty();
        let clean = "cargo test --workspace && echo hello world\r\n";
        assert_eq!(redactor.scrub_str(clean), clean);
        assert!(redactor.audit_text(clean).is_empty());

        let token = format!("ghp_{}", "abcdefghijklmnopqrstuvwxyz0123456789");
        let text = format!("leaked token={token} here");
        let findings = redactor.audit_text(&text);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule_id, "GITHUB");
        assert_eq!(findings[0].preview, "[REDACTED:GITHUB:6789]");
        assert!(!findings[0].preview.contains(&token));
    }

    #[test]
    fn stateful_chunk_redactor_handles_split_secrets_across_256_byte_boundary() {
        let store = MemorySecretStore::new();
        let exact_secret = "custom_vault_secret_value_7788";
        store
            .set_secret("custom:exact", &SecretString::from(exact_secret))
            .unwrap();

        let redactor = Arc::new(SecretRedactor::from_secret_store(&store));
        let mut stream = StatefulChunkRedactor::new(redactor);

        // Normal interactive prompt ending in space/newline must flush immediately.
        let immediate = stream.push_chunk(b"user@host:~$ ");
        assert_eq!(immediate, b"user@host:~$ ");
        assert_eq!(stream.carryover_len(), 0);

        // Construct a stream where an OpenAI secret straddles the 256-byte chunk boundary
        // AND an exact secret is split across subsequent chunks.
        let padding = "x ".repeat(122); // 244 bytes ending in space
        let openai = format!("sk-proj-{}", "AbCdEfGhIjKlMnOpQrStUvWxYz1234");
        let payload = format!("{padding}{openai} mid {exact_secret}\n");
        let bytes = payload.as_bytes();

        // Split right at byte 256 (inside `openai`) and again inside `exact_secret`.
        let split1 = 256;
        let exact_pos = payload.find(exact_secret).unwrap();
        let split2 = exact_pos + 10;

        let mut emitted = Vec::new();
        emitted.extend_from_slice(&stream.push_chunk(&bytes[..split1]));
        let emitted_before_end = String::from_utf8_lossy(&emitted).into_owned();
        assert!(
            !emitted_before_end.contains("sk-proj-"),
            "partial secret prefix leaked before completion: {emitted_before_end:?}"
        );

        emitted.extend_from_slice(&stream.push_chunk(&bytes[split1..split2]));
        let emitted_mid = String::from_utf8_lossy(&emitted).into_owned();
        assert!(
            !emitted_mid.contains("custom_vault"),
            "partial exact secret leaked across split: {emitted_mid:?}"
        );

        emitted.extend_from_slice(&stream.push_chunk(&bytes[split2..]));
        emitted.extend_from_slice(&stream.flush());

        let final_out = String::from_utf8_lossy(&emitted).into_owned();
        assert!(final_out.contains("[REDACTED:OPENAI:1234]"));
        assert!(final_out.contains("[REDACTED:SECRET:7788]"));
        assert!(!final_out.contains(&openai));
        assert!(!final_out.contains(exact_secret));
    }
}
