export type RunnerKind = 'cli' | 'api' | 'browser';
export type ProviderKind = RunnerKind;

export type DispatchMode = 'router' | 'direct' | 'continue_tab';

export type WorkspaceIsolationMode =
  | 'auto'
  | 'isolated_worktree'
  | 'shared_dir';

export interface WorktreeDiffSummary {
  branch_name: string;
  worktree_path: string;
  status_porcelain: string;
  diff_stat: string;
  changed_files: number;
}

export interface ProviderInfo {
  id: string;
  target_id: string;
  display_name: string;
  kind: RunnerKind;
  binary: string | null;
  env_config_key: string;
  target_url?: string | null;
  model?: string | null;
  installed?: boolean;
}

export type ExecutionTarget =
  | { kind: 'local'; workdir: string }
  | {
      kind: 'ssh_remote';
      host_id: string;
      host: string;
      user: string;
      port: number;
      key_path: string | null;
      remote_workdir: string;
      remote_profiles_root: string;
    };

export type TabStatus =
  | 'starting'
  | 'running'
  | 'waiting_input'
  | 'ready_press_enter'
  | 'limit_reached'
  | 'exited';

export interface TabInfo {
  tab_id: string;
  target_id: string;
  provider_id: string;
  display_name: string;
  kind: RunnerKind;
  profile_id: string;
  profile_label: string;
  workdir: string;
  execution_target: ExecutionTarget;
  ssh_host_label: string | null;
  skills: string[];
  status: TabStatus;
  created_at: string;
  pipeline_run_id?: string | null;
  worktree_path?: string | null;
  worktree_branch?: string | null;
  worktree_repo_root?: string | null;
}

export interface RouteAndSpawnResult {
  tabs: TabInfo[];
  used_fallback: boolean;
  note: string | null;
  pipeline_run_id?: string | null;
}

export interface RoutedTask {
  target: string;
  verbatim_prompt: string;
  chunk_range: [number, number];
  skills: string[];
  ssh_project: string | null;
}

export type AccountProfileStatus = 'ready' | 'rate_limited' | 'disabled';

export interface AccountProfile {
  id: string;
  provider_id: string;
  label: string;
  config_dir: string;
  env_var_name: string;
  status: AccountProfileStatus;
  last_limited_at: string | null;
  requests_count: number;
}

export interface DiscoveredBrowserAccount {
  browser: string;
  profile_name: string;
  email: string | null;
  display_label: string;
  is_default_browser: boolean;
}

export type VaultKind = 'skill' | 'design' | 'research';

export interface VaultItemMeta {
  name: string;
  kind: VaultKind;
  tags: string[];
  description: string;
  rel_path: string;
  updated_at: string;
}

export interface VaultItem {
  meta: VaultItemMeta;
  content: string;
}

export interface GitHubVaultSource {
  id: string;
  repo_url: string;
  subpath: string | null;
  branch: string | null;
  local_clone_dir: string;
  last_synced_at: string;
  imported_refs: string[];
}

export interface GitHubImportItemResult {
  repo_input: string;
  repo_url: string;
  source_id: string;
  ok: boolean;
  action: string;
  imported_count: number;
  imported_items: VaultItemMeta[];
  error: string | null;
}

export interface GitHubBulkImportResponse {
  results: GitHubImportItemResult[];
  total_imported: number;
  sources: GitHubVaultSource[];
}

export type VoiceEngineKind = 'moonshine' | 'whisper_large' | 'api';
export type MoonshineArchKind = 'tiny' | 'base';
export type VoiceApiProvider = 'groq' | 'openai' | 'sarvam' | 'custom';

export interface SecretMetadata {
  ref_id: string;
  configured: boolean;
  masked_hint: string | null;
  backend: string;
}

export interface ModelSettings {
  ollama_url: string;
  router_model: string;
  github_pat_secret_ref?: string | null;
}

export interface CustomVoiceApiConfig {
  id: string;
  label: string;
  provider: VoiceApiProvider;
  base_url: string;
  model: string;
  api_key?: string;
  secret_ref?: string | null;
}

export interface VoiceSettings {
  engine: VoiceEngineKind;
  hotkey: string;
  language: string | null;
  moonshine_model_dir: string;
  moonshine_arch: MoonshineArchKind;
  whisper_model_path: string;
  api_provider: VoiceApiProvider;
  api_base_url: string;
  api_model: string;
  api_key?: string;
  api_secret_ref?: string | null;
  custom_voice_apis: CustomVoiceApiConfig[];
  active_voice_api_id: string | null;
}

export interface SshHostConfig {
  id: string;
  label: string;
  host: string;
  user: string;
  port: number;
  key_path: string | null;
  remote_workdir: string;
  remote_profiles_root: string;
}

export interface ProviderConfig {
  id: string;
  display_name: string;
  binary: string;
  default_args: string[];
  env_config_key: string;
}

export interface ApiProviderConfig {
  id: string;
  display_name: string;
  base_url: string;
  model: string;
  api_key?: string;
  secret_ref?: string | null;
  system_prompt: string | null;
}

export interface BrowserProviderConfig {
  id: string;
  display_name: string;
  target_url: string;
}

export interface AppSettings {
  models: ModelSettings;
  voice: VoiceSettings;
  ssh_hosts: SshHostConfig[];
  custom_providers: ProviderConfig[];
  custom_api_providers: ApiProviderConfig[];
  custom_browser_providers: BrowserProviderConfig[];
  workspace_isolation?: WorkspaceIsolationMode;
}

export interface SshTestResult {
  ok: boolean;
  message: string;
  remote_hostname: string | null;
  workdir_exists: boolean;
}

export interface StoredSshKeyInfo {
  name: string;
  path: string;
  size_bytes: number;
}

export interface VoiceStatusInfo {
  enabled: boolean;
  recording: boolean;
  hotkey: string;
  model_path: string;
  model_exists: boolean;
  engine: VoiceEngineKind;
  ready: boolean;
}

export interface VoiceModelCatalogItem {
  id: string;
  label: string;
  engine: VoiceEngineKind;
  ram_tier: string;
  size_label: string;
  description: string;
  local_path: string;
  installed: boolean;
  active: boolean;
}

export interface VoiceRouteResponse {
  transcript: string;
  routed: RouteAndSpawnResult;
}

export interface PtyChunkPayload {
  tab_id: string;
  seq: number;
  data_b64: string;
}

export type StageId =
  | 'intake'
  | 'github_fetch'
  | 'quarantine_scan'
  | 'skill_integration'
  | 'span_routing'
  | 'workspace_isolation'
  | 'execution';

export type StageStatus =
  | 'pending'
  | 'running'
  | 'completed'
  | 'skipped'
  | 'waiting_approval'
  | 'failed';

export type PipelineRunStatus =
  | 'running'
  | 'waiting_approval'
  | 'completed'
  | 'failed'
  | 'aborted';

export interface PipelineStageRecord {
  run_id: string;
  stage_id: StageId;
  ordinal: number;
  title: string;
  status: StageStatus;
  started_at: string | null;
  completed_at: string | null;
  elapsed_ms: number | null;
  summary_pill: string | null;
  metadata_json: string;
}

export interface PipelineEventRecord {
  id: number;
  run_id: string;
  stage_id: StageId | null;
  category: string;
  severity: string;
  message: string;
  payload_json: string;
  created_at: string;
}

export interface PipelineRunSummary {
  run_id: string;
  trigger_kind: string;
  raw_input_preview: string;
  input_byte_len: number;
  status: PipelineRunStatus;
  workdir: string;
  started_at: string;
  completed_at: string | null;
  dropped_bytes: number;
}

export interface PipelineRunDetail {
  run: PipelineRunSummary;
  stages: PipelineStageRecord[];
  events: PipelineEventRecord[];
}

export type PipelineEventPayload =
  | { kind: 'run_updated'; run: PipelineRunSummary }
  | { kind: 'stage_updated'; run_id: string; stage: PipelineStageRecord }
  | { kind: 'event_logged'; event: PipelineEventRecord };

export interface TabStatusEvent {
  tab_id: string;
  status: TabStatus;
}

export interface TabLimitReachedEvent {
  tab_id: string;
  provider_id: string;
  profile_id: string;
  matched_line: string;
  next_profile_id: string | null;
}

export interface VoiceStateEvent {
  recording: boolean;
  transcript?: string | null;
  error?: string | null;
}

export interface VoicePartialEvent {
  text: string | null;
  audio_level: number;
  recording: boolean;
}

export interface VoiceHistoryEntry {
  id: string;
  transcript: string;
  timestamp: string;
}

export interface StatusStyle {
  label: string;
  dotClass: string;
  badgeClass: string;
}

export const TAB_STATUS_STYLES: Record<TabStatus, StatusStyle> = {
  starting: {
    label: 'Starting',
    dotClass: 'bg-[#3b82f6] animate-pulse',
    badgeClass: 'bg-[#3b82f6]/15 text-[#60a5fa] border-[#3b82f6]/30',
  },
  running: {
    label: 'Running',
    dotClass: 'bg-[#10b981]',
    badgeClass: 'bg-[#10b981]/15 text-[#34d399] border-[#10b981]/30',
  },
  waiting_input: {
    label: 'Waiting for Input',
    dotClass: 'bg-[#f59e0b]',
    badgeClass: 'bg-[#f59e0b]/15 text-[#fbbf24] border-[#f59e0b]/30',
  },
  ready_press_enter: {
    label: 'Ready — Press Enter',
    dotClass: 'bg-[#38bdf8]',
    badgeClass: 'bg-[#38bdf8]/15 text-[#38bdf8] border-[#38bdf8]/35',
  },
  limit_reached: {
    label: 'Limit Reached',
    dotClass: 'bg-[#f59e0b] animate-pulse',
    badgeClass: 'bg-[#f59e0b]/20 text-[#fbbf24] border-[#f59e0b]/45',
  },
  exited: {
    label: 'Exited',
    dotClass: 'bg-[#6b7280]',
    badgeClass: 'bg-[#232730]/70 text-[#9ca3af] border-[#323846]',
  },
};

export const VOICE_ENGINE_LABELS: Record<VoiceEngineKind, string> = {
  moonshine: 'Moonshine',
  whisper_large: 'Whisper Large',
  api: 'Cloud API',
};

export function vaultItemRef(item: Pick<VaultItemMeta, 'kind' | 'name'>): string {
  const folder =
    item.kind === 'skill'
      ? 'skills'
      : item.kind === 'design'
        ? 'designs'
        : 'research';
  return `${folder}/${item.name}`;
}

// ============================================================================
// Phase 2 Universal GitHub / Design / Skill Ingest & Security Quarantine Types
// ============================================================================

export type IngestTarget =
  | {
      kind: 'git_hub_repo';
      owner: string;
      repo: string;
    }
  | {
      kind: 'git_hub_tree_subpath';
      owner: string;
      repo: string;
      git_ref: string;
      subpath: string;
    }
  | {
      kind: 'git_hub_blob_file';
      owner: string;
      repo: string;
      git_ref: string;
      path: string;
    }
  | {
      kind: 'git_hub_release_archive';
      owner: string;
      repo: string;
      tag: string;
      asset: string;
    }
  | {
      kind: 'git_hub_gist';
      user: string | null;
      gist_id: string;
    }
  | {
      kind: 'git_hub_raw_file';
      owner: string;
      repo: string;
      git_ref: string;
      path: string;
    }
  | {
      kind: 'web_markdown_doc';
      url: string;
      host: string;
      slug: string;
    };

export type CacheStatus = 'fresh' | 'cached304' | 'git_cloned';

export interface StagedIngestion {
  run_id: string;
  raw_url: string;
  target: IngestTarget;
  staging_dir: string;
  content_root: string;
  content_sha256: string;
  cache_status: CacheStatus;
  etag: string | null;
  last_modified: string | null;
  rate_limit_remaining: number | null;
  rate_limit_reset: number | null;
  files_staged: number;
  total_bytes: number;
}

export type PrimaryArtifactKind =
  | 'single_skill'
  | 'multi_skill_collection'
  | 'agent_plugin'
  | 'design_doc'
  | 'design_collection'
  | 'project_instructions'
  | 'code_repository';

export interface DiscoveredSkillCandidate {
  slug: string;
  name: string | null;
  parent_dir_name: string;
  rel_dir: string;
  rel_skill_md: string;
  description: string | null;
  license: string | null;
  compatibility: string | null;
  metadata: Record<string, string>;
  allowed_tools: string[];
  tags: string[];
  has_scripts: boolean;
  has_references: boolean;
  has_assets: boolean;
  body_lines: number;
  estimated_tokens: number;
  validation_warnings: string[];
  validation_errors: string[];
}

export interface DiscoveredDesignCandidate {
  slug: string;
  title: string;
  description: string;
  rel_path: string;
  parent_dir_name: string;
  line_count: number;
}

export interface DiscoveredPluginCandidate {
  manifest_path: string;
  name: string | null;
  description: string | null;
  version: string | null;
  plugin_format: string;
  mcp_servers: string[];
  mcp_disabled_by_default: boolean;
}

export interface DiscoveredInstructionFile {
  rel_path: string;
  kind: string;
  line_count: number;
  byte_len: number;
  has_frontmatter: boolean;
  validation_warnings: string[];
}

export interface CodebaseInfo {
  primary_language: string;
  manifest_files: string[];
  suggested_workspace_name: string;
}

export interface ClassificationReport {
  primary_kind: PrimaryArtifactKind;
  discovered_skills: DiscoveredSkillCandidate[];
  discovered_designs: DiscoveredDesignCandidate[];
  discovered_plugins: DiscoveredPluginCandidate[];
  instruction_files: DiscoveredInstructionFile[];
  codebase_info: CodebaseInfo | null;
}

export type ScanSeverity = 'info' | 'low' | 'medium' | 'high' | 'critical';

export type ScanVerdict = 'pass' | 'warning' | 'review_required' | 'blocked';

export interface ScanFinding {
  id: string;
  severity: ScanSeverity;
  title: string;
  description: string;
  file_path: string;
  line: number | null;
  snippet: string | null;
  decoded_hidden_text: string | null;
}

export interface OllamaAuditNote {
  model: string;
  file_path: string | null;
  summary: string;
  risk_notes: string[];
  created_at: string;
}

export interface SecurityScanReport {
  verdict: ScanVerdict;
  findings: ScanFinding[];
  scanned_files: number;
  skipped_binary_files: number;
  critical_count: number;
  high_count: number;
  medium_count: number;
  low_count: number;
  info_count: number;
  has_bundled_mcp: boolean;
  ollama_notes: OllamaAuditNote[];
}

export interface StagedIngestReport {
  staged_run_id: string;
  staged: StagedIngestion;
  classification: ClassificationReport;
  scan_report: SecurityScanReport;
  pipeline_run_id?: string | null;
}

export interface StagedIntegrationChoice {
  selected_skill_slugs: string[];
  selected_design_slugs: string[];
  selected_instruction_paths: string[];
  project_repo_dir: string | null;
  integrate_global: boolean;
  inject_harness_context: boolean;
  force_approve: boolean;
}

export interface IntegrationOutcome {
  integrated_skills: VaultItemMeta[];
  integrated_designs: VaultItemMeta[];
  integrated_instructions: string[];
  project_links: string[];
  global_links: string[];
  gemini_skills_config_updated: boolean;
  git_exclude_updated: boolean;
}
