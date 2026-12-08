import { Channel, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AccountProfile,
  ApiProviderConfig,
  AppSettings,
  BrowserProviderConfig,
  DiscoveredBrowserAccount,
  GitHubBulkImportResponse,
  GitHubVaultSource,
  IntegrationOutcome,
  PipelineEventPayload,
  PipelineRunDetail,
  PipelineRunSummary,
  ProviderConfig,
  ProviderInfo,
  PtyChunkPayload,
  RouteAndSpawnResult,
  RoutedTask,
  SecretMetadata,
  SshHostConfig,
  SshTestResult,
  StagedIngestReport,
  StagedIntegrationChoice,
  StoredSshKeyInfo,
  TabInfo,
  TabLimitReachedEvent,
  TabStatusEvent,
  VaultItem,
  VaultItemMeta,
  VaultKind,
  VoiceModelCatalogItem,
  VoicePartialEvent,
  VoiceRouteResponse,
  VoiceStateEvent,
  VoiceStatusInfo,
  WorkspaceIsolationMode,
  WorktreeDiffSummary,
} from '../types/harness';

export const FALLBACK_PROVIDERS: ProviderInfo[] = [
  {
    id: 'antigravity',
    target_id: 'cli:antigravity',
    display_name: 'Antigravity',
    kind: 'cli',
    binary: 'antigravity',
    env_config_key: 'ANTIGRAVITY_HOME',
    target_url: null,
    model: null,
  },
  {
    id: 'claude',
    target_id: 'cli:claude',
    display_name: 'Claude Code',
    kind: 'cli',
    binary: 'claude',
    env_config_key: 'CLAUDE_CONFIG_DIR',
    target_url: null,
    model: null,
  },
  {
    id: 'codex',
    target_id: 'cli:codex',
    display_name: 'Codex CLI',
    kind: 'cli',
    binary: 'codex',
    env_config_key: 'CODEX_HOME',
    target_url: null,
    model: null,
  },
  {
    id: 'qwen',
    target_id: 'cli:qwen',
    display_name: 'Qwen Code',
    kind: 'cli',
    binary: 'qwen',
    env_config_key: 'QWEN_HOME',
    target_url: null,
    model: null,
  },
  {
    id: 'browser:gemini',
    target_id: 'browser:gemini',
    display_name: 'Gemini Deep Research',
    kind: 'browser',
    binary: null,
    env_config_key: 'GEMINI_PROFILE_DIR',
    target_url: 'https://gemini.google.com/app',
    model: null,
  },
  {
    id: 'browser:chatgpt',
    target_id: 'browser:chatgpt',
    display_name: 'ChatGPT Deep Research',
    kind: 'browser',
    binary: null,
    env_config_key: 'CHATGPT_PROFILE_DIR',
    target_url: 'https://chatgpt.com',
    model: null,
  },
  {
    id: 'browser:qwen',
    target_id: 'browser:qwen',
    display_name: 'Qwen Chat',
    kind: 'browser',
    binary: null,
    env_config_key: 'QWEN_WEB_PROFILE_DIR',
    target_url: 'https://chat.qwen.ai',
    model: null,
  },
  {
    id: 'browser:kimi',
    target_id: 'browser:kimi',
    display_name: 'Kimi Deep Research',
    kind: 'browser',
    binary: null,
    env_config_key: 'KIMI_PROFILE_DIR',
    target_url: 'https://kimi.moonshot.cn',
    model: null,
  },
  {
    id: 'browser:claude',
    target_id: 'browser:claude',
    display_name: 'Claude Web',
    kind: 'browser',
    binary: null,
    env_config_key: 'CLAUDE_WEB_PROFILE_DIR',
    target_url: 'https://claude.ai',
    model: null,
  },
  {
    id: 'browser:perplexity',
    target_id: 'browser:perplexity',
    display_name: 'Perplexity',
    kind: 'browser',
    binary: null,
    env_config_key: 'PERPLEXITY_PROFILE_DIR',
    target_url: 'https://www.perplexity.ai',
    model: null,
  },
];

export const FALLBACK_VOICE_STATUS: VoiceStatusInfo = {
  enabled: false,
  recording: false,
  hotkey: 'Ctrl+Shift+Space',
  model_path: '~/.harness/models/moonshine-base',
  model_exists: false,
  engine: 'moonshine',
  ready: false,
};

export const FALLBACK_SETTINGS: AppSettings = {
  models: {
    ollama_url: 'http://127.0.0.1:11434',
    router_model: 'qwen2.5:3b',
    github_pat_secret_ref: null,
  },
  voice: {
    engine: 'moonshine',
    hotkey: 'Ctrl+Shift+Space',
    language: 'en',
    moonshine_model_dir: '~/.harness/models/moonshine-base',
    moonshine_arch: 'base',
    whisper_model_path: '~/.harness/models/ggml-large-v3-turbo.bin',
    api_provider: 'groq',
    api_base_url: 'https://api.groq.com/openai/v1',
    api_model: 'whisper-large-v3-turbo',
    api_key: '',
    api_secret_ref: null,
    custom_voice_apis: [],
    active_voice_api_id: null,
  },
  ssh_hosts: [],
  custom_providers: [],
  custom_api_providers: [],
  custom_browser_providers: [],
  workspace_isolation: 'auto',
};

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export class TauriUnavailableError extends Error {
  constructor(command: string) {
    super(
      `Tauri desktop runtime is not active (cannot invoke "${command}" in plain browser preview).`
    );
    this.name = 'TauriUnavailableError';
  }
}

async function callCommand<T>(
  command: string,
  args: Record<string, unknown> = {}
): Promise<T> {
  if (!isTauriRuntime()) {
    throw new TauriUnavailableError(command);
  }
  return invoke<T>(command, args);
}

async function subscribeEvent<T>(
  eventName: string,
  handler: (payload: T) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<T>(eventName, (event) => {
    handler(event.payload);
  });
}

export function formatError(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === 'string') return err;
  try {
    return JSON.stringify(err);
  } catch {
    return 'Unknown error';
  }
}

export function decodeBase64Bytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export const tauriApi = {
  // Native OS Folder Picker & App Lifecycle
  async pickLocalFolder(initialDir: string | null = null): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    return callCommand<string | null>('pick_local_folder', { initialDir });
  },

  async getDefaultWorkdir(): Promise<string> {
    if (!isTauriRuntime()) return '/home';
    return callCommand<string>('get_default_workdir', {});
  },

  killAllTabs(): Promise<void> {
    return callCommand<void>('kill_all_tabs', {});
  },

  forceShutdown(): Promise<void> {
    return callCommand<void>('force_shutdown', {});
  },

  // Persistent SSH Private Keys (.pem) stored in ~/.harness/ssh_keys (0600)
  async listStoredSshKeys(): Promise<StoredSshKeyInfo[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<StoredSshKeyInfo[]>('list_stored_ssh_keys', {});
  },

  importSshKeyContent(
    fileName: string,
    content: string
  ): Promise<StoredSshKeyInfo> {
    return callCommand<StoredSshKeyInfo>('import_ssh_key_content', {
      fileName,
      content,
    });
  },

  async pickAndImportSshKey(): Promise<StoredSshKeyInfo | null> {
    if (!isTauriRuntime()) return null;
    return callCommand<StoredSshKeyInfo | null>('pick_and_import_ssh_key', {});
  },

  deleteStoredSshKey(name: string): Promise<StoredSshKeyInfo[]> {
    return callCommand<StoredSshKeyInfo[]>('delete_stored_ssh_key', { name });
  },

  async discoverBrowserAccounts(): Promise<DiscoveredBrowserAccount[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<DiscoveredBrowserAccount[]>(
      'discover_browser_accounts',
      {}
    );
  },

  importSharedBrowserAccount(accountLabel: string): Promise<AccountProfile[]> {
    return callCommand<AccountProfile[]>('import_shared_browser_account', {
      accountLabel,
    });
  },

  openSharedGoogleLogin(accountLabel: string): Promise<void> {
    return callCommand<void>('open_shared_google_login', { accountLabel });
  },

  // Settings & Providers
  async getSettings(): Promise<AppSettings> {
    if (!isTauriRuntime()) return FALLBACK_SETTINGS;
    const loaded = await callCommand<AppSettings>('get_settings', {});
    return {
      ...FALLBACK_SETTINGS,
      ...loaded,
      models: {
        ...FALLBACK_SETTINGS.models,
        ...loaded.models,
        github_pat_secret_ref: loaded.models?.github_pat_secret_ref ?? null,
      },
      voice: {
        ...FALLBACK_SETTINGS.voice,
        ...loaded.voice,
        api_secret_ref: loaded.voice?.api_secret_ref ?? null,
        custom_voice_apis: loaded.voice?.custom_voice_apis ?? [],
        active_voice_api_id: loaded.voice?.active_voice_api_id ?? null,
      },
      custom_providers: loaded.custom_providers ?? [],
      custom_api_providers: loaded.custom_api_providers ?? [],
      custom_browser_providers: loaded.custom_browser_providers ?? [],
      workspace_isolation: loaded.workspace_isolation ?? 'auto',
    };
  },

  saveSettings(settings: AppSettings): Promise<void> {
    return callCommand<void>('save_settings', { settings });
  },

  setSecret(refId: string, value: string): Promise<SecretMetadata> {
    return callCommand<SecretMetadata>('set_secret', { refId, value });
  },

  deleteSecret(refId: string): Promise<void> {
    return callCommand<void>('delete_secret', { refId });
  },

  async getSecretMetadata(refId: string): Promise<SecretMetadata> {
    if (!isTauriRuntime()) {
      return {
        ref_id: refId,
        configured: false,
        masked_hint: null,
        backend: 'preview',
      };
    }
    return callCommand<SecretMetadata>('get_secret_metadata', { refId });
  },

  listOllamaModels(ollamaUrl: string | null): Promise<string[]> {
    return callCommand<string[]>('list_ollama_models', { ollamaUrl });
  },

  testSshHost(host: SshHostConfig): Promise<SshTestResult> {
    return callCommand<SshTestResult>('test_ssh_host', { host });
  },

  registerCliProvider(config: ProviderConfig): Promise<ProviderInfo> {
    return callCommand<ProviderInfo>('register_cli_provider', { config });
  },

  registerApiProvider(config: ApiProviderConfig): Promise<ProviderInfo[]> {
    return callCommand<ProviderInfo[]>('register_api_provider', { config });
  },

  removeApiProvider(providerId: string): Promise<ProviderInfo[]> {
    return callCommand<ProviderInfo[]>('remove_api_provider', { providerId });
  },

  registerBrowserProvider(
    config: BrowserProviderConfig
  ): Promise<ProviderInfo[]> {
    return callCommand<ProviderInfo[]>('register_browser_provider', { config });
  },

  removeBrowserProvider(providerId: string): Promise<ProviderInfo[]> {
    return callCommand<ProviderInfo[]>('remove_browser_provider', {
      providerId,
    });
  },

  openBrowserLogin(
    providerId: string,
    profileId: string | null
  ): Promise<TabInfo> {
    return callCommand<TabInfo>('open_browser_login', {
      providerId,
      profileId,
    });
  },

  // Discovery & Tabs
  async listProviders(): Promise<ProviderInfo[]> {
    if (!isTauriRuntime()) return FALLBACK_PROVIDERS;
    return callCommand<ProviderInfo[]>('list_providers', {});
  },

  async listTabs(): Promise<TabInfo[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<TabInfo[]>('list_tabs', {});
  },

  previewRoute(prompt: string): Promise<RoutedTask[]> {
    return callCommand<RoutedTask[]>('preview_route', { prompt });
  },

  routeAndSpawn(params: {
    prompt: string;
    workdir: string;
    useRouter: boolean;
    directTarget: string | null;
    skills: string[];
    sshHostId: string | null;
    isolationMode?: WorkspaceIsolationMode | null;
  }): Promise<RouteAndSpawnResult> {
    return callCommand<RouteAndSpawnResult>('route_and_spawn', {
      prompt: params.prompt,
      workdir: params.workdir,
      useRouter: params.useRouter,
      directTarget: params.directTarget,
      skills: params.skills,
      sshHostId: params.sshHostId,
      isolationMode: params.isolationMode ?? null,
    });
  },

  writeTabInput(tabId: string, data: string): Promise<void> {
    return callCommand<void>('write_tab_input', { tabId, data });
  },

  sendPromptToTab(params: {
    tabId: string;
    prompt: string;
    skills: string[];
  }): Promise<TabInfo> {
    return callCommand<TabInfo>('send_prompt_to_tab', {
      tabId: params.tabId,
      prompt: params.prompt,
      skills: params.skills,
    });
  },

  resizeTab(tabId: string, cols: number, rows: number): Promise<void> {
    return callCommand<void>('resize_tab', { tabId, cols, rows });
  },

  killTab(tabId: string): Promise<void> {
    return callCommand<void>('kill_tab', { tabId });
  },

  getTabWorktreeDiff(tabId: string): Promise<WorktreeDiffSummary> {
    return callCommand<WorktreeDiffSummary>('get_tab_worktree_diff', {
      tabId,
    });
  },

  mergeTabWorktree(tabId: string): Promise<string> {
    return callCommand<string>('merge_tab_worktree', { tabId });
  },

  cleanupTabWorktree(tabId: string, deleteBranch = true): Promise<TabInfo> {
    return callCommand<TabInfo>('cleanup_tab_worktree', {
      tabId,
      deleteBranch,
    });
  },

  // Account Profiles
  async listProfiles(providerId: string): Promise<AccountProfile[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<AccountProfile[]>('list_profiles', { providerId });
  },

  createProfile(
    providerId: string,
    accountName: string
  ): Promise<AccountProfile> {
    return callCommand<AccountProfile>('create_profile', {
      providerId,
      accountName,
    });
  },

  markProfileReady(profileId: string): Promise<AccountProfile> {
    return callCommand<AccountProfile>('mark_profile_ready', { profileId });
  },

  switchTabAccount(tabId: string, nextProfileId: string): Promise<TabInfo> {
    return callCommand<TabInfo>('switch_tab_account', {
      tabId,
      nextProfileId,
    });
  },

  // Browser Research -> Vault
  saveResearchToVault(params: {
    tabId: string;
    workdir: string;
    slug: string;
    addToVault: boolean;
    markdownOverride: string | null;
    sshHostId: string | null;
  }): Promise<string> {
    return callCommand<string>('save_research_to_vault', {
      tabId: params.tabId,
      workdir: params.workdir,
      slug: params.slug,
      addToVault: params.addToVault,
      markdownOverride: params.markdownOverride,
      sshHostId: params.sshHostId,
    });
  },

  // Vault
  async vaultList(): Promise<VaultItemMeta[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<VaultItemMeta[]>('vault_list', {});
  },

  vaultGet(kind: VaultKind, name: string): Promise<VaultItem> {
    return callCommand<VaultItem>('vault_get', { kind, name });
  },

  vaultUpsert(params: {
    kind: VaultKind;
    name: string;
    tags: string[];
    description: string;
    content: string;
  }): Promise<VaultItemMeta> {
    return callCommand<VaultItemMeta>('vault_upsert', {
      kind: params.kind,
      name: params.name,
      tags: params.tags,
      description: params.description,
      content: params.content,
    });
  },

  vaultDelete(kind: VaultKind, name: string): Promise<void> {
    return callCommand<void>('vault_delete', { kind, name });
  },

  vaultImportGitHubRepos(
    reposInput: string
  ): Promise<GitHubBulkImportResponse> {
    return callCommand<GitHubBulkImportResponse>(
      'vault_import_github_repos',
      { reposInput }
    );
  },

  async vaultListGitHubSources(): Promise<GitHubVaultSource[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<GitHubVaultSource[]>('vault_list_github_sources', {});
  },

  vaultSyncGitHubSources(): Promise<GitHubBulkImportResponse> {
    return callCommand<GitHubBulkImportResponse>(
      'vault_sync_github_sources',
      {}
    );
  },

  vaultRemoveGitHubSource(sourceId: string): Promise<GitHubVaultSource[]> {
    return callCommand<GitHubVaultSource[]>('vault_remove_github_source', {
      sourceId,
    });
  },

  // Universal GitHub / Design / Skill Ingest & Security Quarantine
  stageAndScanUrl(rawUrl: string): Promise<StagedIngestReport> {
    return callCommand<StagedIngestReport>('stage_and_scan_url', { rawUrl });
  },

  auditStagedRunWithOllama(stagedRunId: string): Promise<StagedIngestReport> {
    return callCommand<StagedIngestReport>('audit_staged_run_with_ollama', {
      stagedRunId,
    });
  },

  integrateStagedRun(
    stagedRunId: string,
    choice: StagedIntegrationChoice
  ): Promise<IntegrationOutcome> {
    return callCommand<IntegrationOutcome>('integrate_staged_run', {
      stagedRunId,
      choice,
    });
  },

  discardStagedRun(stagedRunId: string): Promise<void> {
    return callCommand<void>('discard_staged_run', { stagedRunId });
  },

  openIngestedWorkspace(
    stagedRunId: string,
    destinationParent: string | null = null
  ): Promise<string> {
    return callCommand<string>('open_ingested_workspace', {
      stagedRunId,
      destinationParent,
    });
  },

  // Voice
  async listVoiceModels(): Promise<VoiceModelCatalogItem[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<VoiceModelCatalogItem[]>('list_voice_models', {});
  },

  downloadVoiceModel(modelId: string): Promise<VoiceModelCatalogItem> {
    return callCommand<VoiceModelCatalogItem>('download_voice_model', {
      modelId,
    });
  },

  async voiceStatus(): Promise<VoiceStatusInfo> {
    if (!isTauriRuntime()) return FALLBACK_VOICE_STATUS;
    return callCommand<VoiceStatusInfo>('voice_status', {});
  },

  voiceStart(): Promise<void> {
    return callCommand<void>('voice_start', {});
  },

  voiceStopAndTranscribe(): Promise<string> {
    return callCommand<string>('voice_stop_and_transcribe', {});
  },

  voiceStopAndRoute(params: {
    workdir: string;
    useRouter: boolean;
    directTarget: string | null;
    skills: string[];
    sshHostId: string | null;
    isolationMode?: WorkspaceIsolationMode | null;
  }): Promise<VoiceRouteResponse> {
    return callCommand<VoiceRouteResponse>('voice_stop_and_route', {
      workdir: params.workdir,
      useRouter: params.useRouter,
      directTarget: params.directTarget,
      skills: params.skills,
      sshHostId: params.sshHostId,
      isolationMode: params.isolationMode ?? null,
    });
  },

  // Events & Channels
  onTabCreated(handler: (tab: TabInfo) => void): Promise<UnlistenFn> {
    return subscribeEvent<TabInfo>('tab:created', handler);
  },

  async attachTabStream(
    tabId: string,
    onChunk: (chunk: PtyChunkPayload) => void
  ): Promise<() => void> {
    if (!isTauriRuntime()) {
      return () => {};
    }
    let active = true;
    const channel = new Channel<PtyChunkPayload>((chunk) => {
      if (active) {
        onChunk(chunk);
      }
    });
    await invoke('attach_tab_stream', { tabId, onOutput: channel });
    return () => {
      active = false;
      channel.onmessage = () => {};
    };
  },

  async subscribePipeline(
    runId: string | null,
    onEvent: (event: PipelineEventPayload) => void
  ): Promise<() => void> {
    if (!isTauriRuntime()) {
      return () => {};
    }
    let active = true;
    const channel = new Channel<PipelineEventPayload>((event) => {
      if (active) {
        onEvent(event);
      }
    });
    await invoke('subscribe_pipeline', { runId, onEvent: channel });
    return () => {
      active = false;
      channel.onmessage = () => {};
    };
  },

  async listPipelineRuns(
    limit: number | null = 30
  ): Promise<PipelineRunSummary[]> {
    if (!isTauriRuntime()) return [];
    return callCommand<PipelineRunSummary[]>('list_pipeline_runs', { limit });
  },

  getPipelineRunDetail(runId: string): Promise<PipelineRunDetail> {
    return callCommand<PipelineRunDetail>('get_pipeline_run_detail', { runId });
  },

  onTabStatus(handler: (evt: TabStatusEvent) => void): Promise<UnlistenFn> {
    return subscribeEvent<TabStatusEvent>('tab:status', handler);
  },

  onTabLimitReached(
    handler: (evt: TabLimitReachedEvent) => void
  ): Promise<UnlistenFn> {
    return subscribeEvent<TabLimitReachedEvent>('tab:limit_reached', handler);
  },

  onVoiceState(handler: (evt: VoiceStateEvent) => void): Promise<UnlistenFn> {
    return subscribeEvent<VoiceStateEvent>('voice:state', handler);
  },

  onVoicePartial(
    handler: (evt: VoicePartialEvent) => void
  ): Promise<UnlistenFn> {
    return subscribeEvent<VoicePartialEvent>('voice:partial', handler);
  },
};
