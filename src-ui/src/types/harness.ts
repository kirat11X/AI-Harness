export type RunnerKind = 'cli' | 'api' | 'browser';
export type ProviderKind = RunnerKind;

export type DispatchMode = 'router' | 'direct' | 'continue_tab';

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
}

export interface RouteAndSpawnResult {
  tabs: TabInfo[];
  used_fallback: boolean;
  note: string | null;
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

export interface TabOutputEvent {
  tab_id: string;
  data_b64: string;
}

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
