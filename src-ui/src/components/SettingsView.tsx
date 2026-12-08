import React, { useEffect, useMemo, useState } from 'react';
import {
  ArrowLeft,
  CheckCircle2,
  Cpu,
  Download,
  Edit3,
  ExternalLink,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Mic,
  Plus,
  RefreshCw,
  Save,
  Server,
  ShieldAlert,
  Terminal,
  Trash2,
  Upload,
  UserPlus,
  Wifi,
  XCircle,
  Zap,
} from 'lucide-react';
import { check, type Update } from '@tauri-apps/plugin-updater';
import { formatError, isTauriRuntime, tauriApi } from '../lib/tauri';
import type {
  AccountProfile,
  ApiProviderConfig,
  AppSettings,
  BrowserProviderConfig,
  CustomVoiceApiConfig,
  MoonshineArchKind,
  ProviderConfig,
  ProviderInfo,
  SecretMetadata,
  SshHostConfig,
  SshTestResult,
  StoredSshKeyInfo,
  VoiceApiProvider,
  VoiceModelCatalogItem,
} from '../types/harness';

export type SettingsTabId = 'models' | 'voice' | 'ssh' | 'providers';

interface SettingsViewProps {
  initialTab?: SettingsTabId;
  settings: AppSettings;
  providers: ProviderInfo[];
  profiles: AccountProfile[];
  onSaveSettings: (next: AppSettings) => Promise<void>;
  onListOllamaModels: (ollamaUrl: string | null) => Promise<string[]>;
  onTestSshHost: (host: SshHostConfig) => Promise<SshTestResult>;
  onRegisterCliProvider: (config: ProviderConfig) => Promise<ProviderInfo>;
  onRegisterApiProvider: (config: ApiProviderConfig) => Promise<void>;
  onRemoveApiProvider: (providerId: string) => Promise<void>;
  onRegisterBrowserProvider: (config: BrowserProviderConfig) => Promise<void>;
  onRemoveBrowserProvider: (providerId: string) => Promise<void>;
  onOpenBrowserLogin: (
    providerId: string,
    profileId: string | null
  ) => Promise<void>;
  onCreateProfile: (providerId: string, accountName: string) => Promise<void>;
  onMarkProfileReady: (profileId: string) => Promise<void>;
  onBackToWorkspace: () => void;
}

const ROUTER_MODEL_PRESETS = [
  'qwen2.5:3b',
  'qwen2.5:7b',
  'qwen2.5:14b',
  'qwen3:8b',
  'qwen3:14b',
];

const API_PRESETS: Record<
  Exclude<VoiceApiProvider, 'custom'>,
  { label: string; baseUrl: string; model: string }
> = {
  groq: {
    label: 'Groq',
    baseUrl: 'https://api.groq.com/openai/v1',
    model: 'whisper-large-v3-turbo',
  },
  openai: {
    label: 'OpenAI',
    baseUrl: 'https://api.openai.com/v1',
    model: 'whisper-1',
  },
  sarvam: {
    label: 'Sarvam AI (Hindi / Indic)',
    baseUrl: 'https://api.sarvam.ai/speech-to-text',
    model: 'saaras:v3',
  },
};

type CustomApiPresetId =
  | 'openrouter'
  | 'deepseek'
  | 'groq'
  | 'openai'
  | 'custom';

const CUSTOM_API_PRESETS: Record<
  CustomApiPresetId,
  {
    label: string;
    id: string;
    displayName: string;
    baseUrl: string;
    model: string;
  }
> = {
  openrouter: {
    label: 'OpenRouter',
    id: 'openrouter',
    displayName: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    model: 'anthropic/claude-3.5-sonnet',
  },
  deepseek: {
    label: 'DeepSeek',
    id: 'deepseek',
    displayName: 'DeepSeek',
    baseUrl: 'https://api.deepseek.com/v1',
    model: 'deepseek-chat',
  },
  groq: {
    label: 'Groq',
    id: 'groq',
    displayName: 'Groq',
    baseUrl: 'https://api.groq.com/openai/v1',
    model: 'llama-3.3-70b-versatile',
  },
  openai: {
    label: 'OpenAI',
    id: 'openai',
    displayName: 'OpenAI',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-4o',
  },
  custom: {
    label: 'Custom',
    id: '',
    displayName: '',
    baseUrl: '',
    model: '',
  },
};

const EMPTY_SSH_FORM: SshHostConfig = {
  id: '',
  label: '',
  host: '',
  user: 'ubuntu',
  port: 22,
  key_path: '~/.ssh/id_ed25519',
  remote_workdir: '~/projects',
  remote_profiles_root: '~/.harness/profiles',
};

function slugifyId(input: string): string {
  return input
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

function formatSecretBackend(backend: string): string {
  switch (backend) {
    case 'os_keyring':
      return 'OS Keyring';
    case 'encrypted_file':
      return 'Encrypted Vault';
    case 'memory':
      return 'Memory Store';
    case 'preview':
      return 'Preview';
    default:
      return backend || 'Vault';
  }
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  initialTab,
  settings,
  providers,
  profiles,
  onSaveSettings,
  onListOllamaModels,
  onTestSshHost,
  onRegisterCliProvider,
  onRegisterApiProvider,
  onRemoveApiProvider,
  onRegisterBrowserProvider,
  onRemoveBrowserProvider,
  onOpenBrowserLogin,
  onCreateProfile,
  onMarkProfileReady,
  onBackToWorkspace,
}) => {
  const [activeTab, setActiveTab] = useState<SettingsTabId>(
    initialTab ?? 'models'
  );
  useEffect(() => {
    if (initialTab) {
      setActiveTab(initialTab);
    }
  }, [initialTab]);
  const [draft, setDraft] = useState<AppSettings>(settings);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveToast, setSaveToast] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  // Models & GitHub PAT state
  const [fetchingModels, setFetchingModels] = useState(false);
  const [installedModels, setInstalledModels] = useState<string[]>([]);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [githubPatInput, setGithubPatInput] = useState('');
  const [showGithubPat, setShowGithubPat] = useState(false);
  const [githubPatBusy, setGithubPatBusy] = useState(false);
  const [githubPatError, setGithubPatError] = useState<string | null>(null);
  const [githubPatNotice, setGithubPatNotice] = useState<string | null>(null);

  // App Updater state
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [availableUpdate, setAvailableUpdate] = useState<Update | null>(null);
  const [updateStatus, setUpdateStatus] = useState<string | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);

  // Zero-return secret metadata cache (ref_id -> SecretMetadata)
  const [secretMetaByRef, setSecretMetaByRef] = useState<
    Record<string, SecretMetadata>
  >({});

  // Voice state
  const [showApiKey, setShowApiKey] = useState(false);
  const [voiceModels, setVoiceModels] = useState<VoiceModelCatalogItem[]>([]);
  const [downloadingModelId, setDownloadingModelId] = useState<string | null>(
    null
  );
  const [voiceModelError, setVoiceModelError] = useState<string | null>(null);
  const [addingVoiceApi, setAddingVoiceApi] = useState(false);
  const [editingVoiceApiId, setEditingVoiceApiId] = useState<string | null>(
    null
  );
  const [voiceApiLabel, setVoiceApiLabel] = useState('Groq Whisper');
  const [voiceApiProvider, setVoiceApiProvider] =
    useState<VoiceApiProvider>('groq');
  const [voiceApiBaseUrl, setVoiceApiBaseUrl] = useState(
    API_PRESETS.groq.baseUrl
  );
  const [voiceApiModel, setVoiceApiModel] = useState(API_PRESETS.groq.model);
  const [voiceApiKey, setVoiceApiKey] = useState('');
  const [voiceApiFormError, setVoiceApiFormError] = useState<string | null>(
    null
  );

  const refreshVoiceModels = async () => {
    try {
      const list = await tauriApi.listVoiceModels();
      setVoiceModels(list);
    } catch {
      // Non-fatal in browser preview
    }
  };

  useEffect(() => {
    if (activeTab === 'voice') {
      void refreshVoiceModels();
    }
  }, [activeTab]);

  const handleSelectCatalogModel = (item: VoiceModelCatalogItem) => {
    updateDraft((prev) => ({
      ...prev,
      voice:
        item.engine === 'moonshine'
          ? {
              ...prev.voice,
              engine: 'moonshine',
              moonshine_model_dir: item.local_path,
              moonshine_arch: 'base',
            }
          : {
              ...prev.voice,
              engine: 'whisper_large',
              whisper_model_path: item.local_path,
            },
    }));
  };

  const handleDownloadCatalogModel = async (item: VoiceModelCatalogItem) => {
    setDownloadingModelId(item.id);
    setVoiceModelError(null);
    try {
      await tauriApi.downloadVoiceModel(item.id);
      await refreshVoiceModels();
    } catch (err) {
      setVoiceModelError(formatError(err));
    } finally {
      setDownloadingModelId(null);
    }
  };

  // SSH state
  const [sshForm, setSshForm] = useState<SshHostConfig>(EMPTY_SSH_FORM);
  const [editingSshId, setEditingSshId] = useState<string | null>(null);
  const [sshIdTouched, setSshIdTouched] = useState(false);
  const [testingHostId, setTestingHostId] = useState<string | null>(null);
  const [sshTestResults, setSshTestResults] = useState<
    Record<string, SshTestResult>
  >({});
  const [storedSshKeys, setStoredSshKeys] = useState<StoredSshKeyInfo[]>([]);
  const [sshKeyBusy, setSshKeyBusy] = useState(false);
  const [sshKeyError, setSshKeyError] = useState<string | null>(null);
  const [sshKeyNotice, setSshKeyNotice] = useState<string | null>(null);

  const refreshStoredSshKeys = async () => {
    try {
      const list = await tauriApi.listStoredSshKeys();
      setStoredSshKeys(list);
    } catch {
      // Non-fatal in browser preview
    }
  };

  useEffect(() => {
    if (activeTab === 'ssh') {
      void refreshStoredSshKeys();
    }
  }, [activeTab]);

  const handlePickAndImportSshKey = async () => {
    setSshKeyBusy(true);
    setSshKeyError(null);
    setSshKeyNotice(null);
    try {
      const stored = await tauriApi.pickAndImportSshKey();
      if (stored) {
        setSshForm((prev) => ({ ...prev, key_path: stored.path }));
        setSshKeyNotice(
          `Uploaded '${stored.name}' into ~/.harness/ssh_keys/ (chmod 600).`
        );
        await refreshStoredSshKeys();
      }
    } catch (err) {
      setSshKeyError(formatError(err));
    } finally {
      setSshKeyBusy(false);
    }
  };

  const handleUploadSshKeyFileInput = async (
    e: React.ChangeEvent<HTMLInputElement>
  ) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    setSshKeyBusy(true);
    setSshKeyError(null);
    setSshKeyNotice(null);
    try {
      const content = await file.text();
      const stored = await tauriApi.importSshKeyContent(file.name, content);
      setSshForm((prev) => ({ ...prev, key_path: stored.path }));
      setSshKeyNotice(
        `Uploaded '${stored.name}' into ~/.harness/ssh_keys/ (chmod 600).`
      );
      await refreshStoredSshKeys();
    } catch (err) {
      setSshKeyError(formatError(err));
    } finally {
      setSshKeyBusy(false);
    }
  };

  const handleDeleteStoredSshKey = async (name: string) => {
    setSshKeyError(null);
    try {
      const updated = await tauriApi.deleteStoredSshKey(name);
      setStoredSshKeys(updated);
    } catch (err) {
      setSshKeyError(formatError(err));
    }
  };

  // Providers & Accounts state
  const [addingProvider, setAddingProvider] = useState(false);
  const [provId, setProvId] = useState('');
  const [provDisplayName, setProvDisplayName] = useState('');
  const [provBinary, setProvBinary] = useState('');
  const [provDefaultArgs, setProvDefaultArgs] = useState('');
  const [provEnvKey, setProvEnvKey] = useState('');
  const [provBusy, setProvBusy] = useState(false);
  const [provError, setProvError] = useState<string | null>(null);

  const [newAcctProvider, setNewAcctProvider] = useState(
    providers[0]?.id ?? 'claude'
  );
  const [newAcctLabel, setNewAcctLabel] = useState('');
  const [acctBusy, setAcctBusy] = useState(false);
  const [acctError, setAcctError] = useState<string | null>(null);
  const [resettingProfileId, setResettingProfileId] = useState<string | null>(
    null
  );

  // Custom API Providers state
  const [addingApi, setAddingApi] = useState(false);
  const [apiPreset, setApiPreset] = useState<CustomApiPresetId>('openrouter');
  const [apiId, setApiId] = useState(CUSTOM_API_PRESETS.openrouter.id);
  const [apiDisplayName, setApiDisplayName] = useState(
    CUSTOM_API_PRESETS.openrouter.displayName
  );
  const [apiBaseUrl, setApiBaseUrl] = useState(
    CUSTOM_API_PRESETS.openrouter.baseUrl
  );
  const [apiModel, setApiModel] = useState(CUSTOM_API_PRESETS.openrouter.model);
  const [apiKey, setApiKey] = useState('');
  const [showCustomApiKey, setShowCustomApiKey] = useState(false);
  const [apiSystemPrompt, setApiSystemPrompt] = useState('');
  const [apiBusy, setApiBusy] = useState(false);
  const [apiRemovingId, setApiRemovingId] = useState<string | null>(null);
  const [apiError, setApiError] = useState<string | null>(null);
  const [replacingApiKeyId, setReplacingApiKeyId] = useState<string | null>(
    null
  );
  const [replaceApiKeyValue, setReplaceApiKeyValue] = useState('');
  const [showReplaceApiKey, setShowReplaceApiKey] = useState(false);
  const [apiSecretBusyRef, setApiSecretBusyRef] = useState<string | null>(null);

  // Web Research Browsers state
  const [addingBrowser, setAddingBrowser] = useState(false);
  const [browserId, setBrowserId] = useState('');
  const [browserDisplayName, setBrowserDisplayName] = useState('');
  const [browserTargetUrl, setBrowserTargetUrl] = useState('');
  const [browserBusy, setBrowserBusy] = useState(false);
  const [browserRemovingId, setBrowserRemovingId] = useState<string | null>(
    null
  );
  const [browserOpeningKey, setBrowserOpeningKey] = useState<string | null>(
    null
  );
  const [browserError, setBrowserError] = useState<string | null>(null);

  const groupedProviders = useMemo(
    () => ({
      cli: providers.filter((p) => p.kind === 'cli'),
      api: providers.filter((p) => p.kind === 'api'),
      browser: providers.filter((p) => p.kind === 'browser'),
    }),
    [providers]
  );

  const refreshSecretMetadata = async (refs: string[]) => {
    const uniqueRefs = Array.from(new Set(refs.filter((r) => r.trim().length > 0)));
    if (uniqueRefs.length === 0) return;
    const results = await Promise.all(
      uniqueRefs.map(async (refId) => {
        try {
          const meta = await tauriApi.getSecretMetadata(refId);
          return [refId, meta] as const;
        } catch {
          return null;
        }
      })
    );
    setSecretMetaByRef((prev) => {
      const next = { ...prev };
      for (const entry of results) {
        if (entry) next[entry[0]] = entry[1];
      }
      return next;
    });
  };

  useEffect(() => {
    const refs: string[] = [
      draft.models.github_pat_secret_ref ?? 'github:pat',
    ];
    if (draft.voice.api_secret_ref) {
      refs.push(draft.voice.api_secret_ref);
    }
    for (const api of draft.voice.custom_voice_apis ?? []) {
      refs.push(api.secret_ref ?? `voice:custom:${api.id}`);
    }
    for (const cfg of draft.custom_api_providers ?? []) {
      refs.push(cfg.secret_ref ?? `api:${cfg.id}`);
    }
    for (const p of groupedProviders.api) {
      refs.push(p.target_id.startsWith('api:') ? p.target_id : `api:${p.id}`);
    }
    void refreshSecretMetadata(refs);
  }, [
    activeTab,
    draft.models.github_pat_secret_ref,
    draft.voice.api_secret_ref,
    draft.voice.custom_voice_apis,
    draft.custom_api_providers,
    groupedProviders.api,
  ]);

  const mergedApiProviders = useMemo(() => {
    const byId = new Map<
      string,
      {
        id: string;
        targetId: string;
        displayName: string;
        baseUrl: string;
        model: string;
        secretRef: string;
        hasKey: boolean;
        secretMeta?: SecretMetadata;
      }
    >();

    for (const cfg of draft.custom_api_providers ?? []) {
      const secretRef = cfg.secret_ref ?? `api:${cfg.id}`;
      const meta = secretMetaByRef[secretRef];
      byId.set(cfg.id, {
        id: cfg.id,
        targetId: `api:${cfg.id}`,
        displayName: cfg.display_name,
        baseUrl: cfg.base_url,
        model: cfg.model,
        secretRef,
        hasKey: Boolean(meta?.configured),
        secretMeta: meta,
      });
    }

    for (const p of groupedProviders.api) {
      const bareId = p.id.replace(/^api:/, '');
      if (!byId.has(bareId) && !byId.has(p.id)) {
        const secretRef = p.target_id.startsWith('api:')
          ? p.target_id
          : `api:${bareId}`;
        const meta = secretMetaByRef[secretRef];
        byId.set(p.id, {
          id: p.id,
          targetId: p.target_id,
          displayName: p.display_name,
          baseUrl: p.target_url ?? '',
          model: p.model ?? '',
          secretRef,
          hasKey: Boolean(meta?.configured),
          secretMeta: meta,
        });
      }
    }

    return Array.from(byId.values());
  }, [draft.custom_api_providers, groupedProviders.api, secretMetaByRef]);

  useEffect(() => {
    setDraft(settings);
    setDirty(false);
  }, [settings]);

  const updateDraft = (updater: (prev: AppSettings) => AppSettings) => {
    setDraft((prev) => updater(prev));
    setDirty(true);
    setSaveToast(null);
    setSaveError(null);
  };

  const handleSaveAll = async () => {
    setSaving(true);
    setSaveError(null);
    setSaveToast(null);
    try {
      await onSaveSettings(draft);
      setDirty(false);
      setSaveToast('Settings saved & applied.');
    } catch (err) {
      setSaveError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleFetchModels = async () => {
    setFetchingModels(true);
    setModelsError(null);
    try {
      const models = await onListOllamaModels(
        draft.models.ollama_url.trim() || null
      );
      setInstalledModels(models);
      if (models.length === 0) {
        setModelsError('No models returned from Ollama.');
      }
    } catch (err) {
      setModelsError(formatError(err));
    } finally {
      setFetchingModels(false);
    }
  };

  const handleSaveGithubPat = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanPat = githubPatInput.trim();
    if (!cleanPat) {
      setGithubPatError('Please paste a GitHub Personal Access Token.');
      return;
    }
    const refId = 'github:pat';
    setGithubPatBusy(true);
    setGithubPatError(null);
    setGithubPatNotice(null);
    try {
      const meta = await tauriApi.setSecret(refId, cleanPat);
      setSecretMetaByRef((prev) => ({ ...prev, [refId]: meta }));
      const nextSettings: AppSettings = {
        ...draft,
        models: {
          ...draft.models,
          github_pat_secret_ref: refId,
        },
      };
      setDraft(nextSettings);
      await onSaveSettings(nextSettings);
      setDirty(false);
      setGithubPatInput('');
      setGithubPatNotice(
        `GitHub PAT stored in ${formatSecretBackend(meta.backend)}.`
      );
    } catch (err) {
      setGithubPatError(formatError(err));
    } finally {
      setGithubPatBusy(false);
    }
  };

  const handleClearGithubPat = async () => {
    const refId = draft.models.github_pat_secret_ref ?? 'github:pat';
    setGithubPatBusy(true);
    setGithubPatError(null);
    setGithubPatNotice(null);
    try {
      await tauriApi.deleteSecret(refId);
      await refreshSecretMetadata([refId, 'github:pat']);
      const nextSettings: AppSettings = {
        ...draft,
        models: {
          ...draft.models,
          github_pat_secret_ref: null,
        },
      };
      setDraft(nextSettings);
      await onSaveSettings(nextSettings);
      setDirty(false);
      setGithubPatNotice('GitHub PAT cleared from secret vault.');
    } catch (err) {
      setGithubPatError(formatError(err));
    } finally {
      setGithubPatBusy(false);
    }
  };

  const handleCheckForUpdates = async () => {
    setCheckingUpdate(true);
    setUpdateStatus(null);
    setUpdateError(null);
    if (!isTauriRuntime()) {
      setCheckingUpdate(false);
      setUpdateStatus(
        'Auto-updater is available only inside the Tauri desktop runtime.'
      );
      return;
    }
    try {
      const found = await check();
      setAvailableUpdate(found);
      if (found) {
        setUpdateStatus(
          `Update v${found.version} available (current v${found.currentVersion}).`
        );
      } else {
        setUpdateStatus('You are running the latest version (v1.0.0).');
      }
    } catch (err) {
      setUpdateError(formatError(err));
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleInstallUpdate = async () => {
    if (!availableUpdate || !isTauriRuntime()) return;
    setInstallingUpdate(true);
    setUpdateError(null);
    try {
      let downloadedBytes = 0;
      await availableUpdate.downloadAndInstall((event) => {
        if (event.event === 'Started') {
          setUpdateStatus('Downloading update package…');
        } else if (event.event === 'Progress') {
          downloadedBytes += event.data.chunkLength;
          setUpdateStatus(
            `Downloading update… (${Math.round(downloadedBytes / 1024)} KB)`
          );
        } else if (event.event === 'Finished') {
          setUpdateStatus('Update installed — restart AI Harness to apply.');
        }
      });
    } catch (err) {
      setUpdateError(formatError(err));
    } finally {
      setInstallingUpdate(false);
    }
  };

  const handleVoiceApiPresetPick = (provider: VoiceApiProvider) => {
    setVoiceApiProvider(provider);
    if (provider !== 'custom') {
      setVoiceApiLabel(API_PRESETS[provider].label);
      setVoiceApiBaseUrl(API_PRESETS[provider].baseUrl);
      setVoiceApiModel(API_PRESETS[provider].model);
    } else if (!editingVoiceApiId) {
      setVoiceApiLabel('');
    }
  };

  const resetVoiceApiForm = () => {
    setAddingVoiceApi(false);
    setEditingVoiceApiId(null);
    setVoiceApiProvider('groq');
    setVoiceApiLabel(API_PRESETS.groq.label);
    setVoiceApiBaseUrl(API_PRESETS.groq.baseUrl);
    setVoiceApiModel(API_PRESETS.groq.model);
    setVoiceApiKey('');
    setVoiceApiFormError(null);
  };

  const handleSelectSavedVoiceApi = async (api: CustomVoiceApiConfig) => {
    const secretRef = api.secret_ref ?? `voice:custom:${api.id}`;
    const nextSettings: AppSettings = {
      ...draft,
      voice: {
        ...draft.voice,
        engine: 'api',
        active_voice_api_id: api.id,
        api_provider: api.provider,
        api_base_url: api.base_url,
        api_model: api.model,
        api_key: '',
        api_secret_ref: secretRef,
      },
    };
    setDraft(nextSettings);
    try {
      await onSaveSettings(nextSettings);
      setDirty(false);
      setSaveToast(`Switched Voice STT to '${api.label}'.`);
    } catch (err) {
      setDirty(true);
      setSaveError(formatError(err));
    }
  };

  const handleSaveCustomVoiceApi = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanLabel =
      voiceApiLabel.trim() || voiceApiModel.trim() || 'Custom Voice API';
    const cleanUrl = voiceApiBaseUrl.trim();
    const cleanModel = voiceApiModel.trim();
    const cleanKey = voiceApiKey.trim();

    if (!cleanUrl || !cleanModel) {
      setVoiceApiFormError('API Base URL and Model Name are required.');
      return;
    }

    const existingList = draft.voice.custom_voice_apis ?? [];
    let resolvedId = editingVoiceApiId;
    if (!resolvedId) {
      const base = slugifyId(cleanLabel) || 'voice-api';
      let candidate = base;
      let idx = 2;
      while (existingList.some((a) => a.id === candidate)) {
        candidate = `${base}-${idx++}`;
      }
      resolvedId = candidate;
    }

    const existingItem = editingVoiceApiId
      ? existingList.find((a) => a.id === editingVoiceApiId)
      : undefined;
    const secretRef = existingItem?.secret_ref ?? `voice:custom:${resolvedId}`;
    const hasExistingSecret = Boolean(secretMetaByRef[secretRef]?.configured);

    if (!cleanKey && (!editingVoiceApiId || !hasExistingSecret)) {
      setVoiceApiFormError('Please paste your API key.');
      return;
    }

    try {
      if (cleanKey) {
        const meta = await tauriApi.setSecret(secretRef, cleanKey);
        setSecretMetaByRef((prev) => ({ ...prev, [secretRef]: meta }));
      }
    } catch (err) {
      setVoiceApiFormError(formatError(err));
      return;
    }

    const entry: CustomVoiceApiConfig = {
      id: resolvedId,
      label: cleanLabel,
      provider: voiceApiProvider,
      base_url: cleanUrl,
      model: cleanModel,
      api_key: '',
      secret_ref: secretRef,
    };

    const nextList = editingVoiceApiId
      ? existingList.map((a) => (a.id === editingVoiceApiId ? entry : a))
      : [...existingList, entry];

    const nextSettings: AppSettings = {
      ...draft,
      voice: {
        ...draft.voice,
        engine: 'api',
        custom_voice_apis: nextList,
        active_voice_api_id: entry.id,
        api_provider: entry.provider,
        api_base_url: entry.base_url,
        api_model: entry.model,
        api_key: '',
        api_secret_ref: secretRef,
      },
    };

    setDraft(nextSettings);
    resetVoiceApiForm();
    try {
      await onSaveSettings(nextSettings);
      setDirty(false);
      setSaveToast(`Saved Voice API '${entry.label}' securely.`);
    } catch (err) {
      setDirty(true);
      setSaveError(formatError(err));
    }
  };

  const handleClearVoiceApiKey = async (api: CustomVoiceApiConfig) => {
    const secretRef = api.secret_ref ?? `voice:custom:${api.id}`;
    setVoiceModelError(null);
    try {
      await tauriApi.deleteSecret(secretRef);
      await refreshSecretMetadata([secretRef]);
      setSaveToast(`Cleared stored key for '${api.label}'.`);
    } catch (err) {
      setVoiceModelError(formatError(err));
    }
  };

  const handleDeleteCustomVoiceApi = async (apiId: string) => {
    const existingList = draft.voice.custom_voice_apis ?? [];
    const targetApi = existingList.find((a) => a.id === apiId);
    const deletedRef = targetApi?.secret_ref ?? `voice:custom:${apiId}`;
    const remaining = existingList.filter((a) => a.id !== apiId);
    const deletingActive =
      draft.voice.engine === 'api' && draft.voice.active_voice_api_id === apiId;
    const fallbackApi = remaining[0] ?? null;

    await tauriApi.deleteSecret(deletedRef).catch(() => {});

    const nextVoice = deletingActive
      ? fallbackApi
        ? {
            ...draft.voice,
            engine: 'api' as const,
            custom_voice_apis: remaining,
            active_voice_api_id: fallbackApi.id,
            api_provider: fallbackApi.provider,
            api_base_url: fallbackApi.base_url,
            api_model: fallbackApi.model,
            api_key: '',
            api_secret_ref:
              fallbackApi.secret_ref ?? `voice:custom:${fallbackApi.id}`,
          }
        : {
            ...draft.voice,
            engine: 'moonshine' as const,
            custom_voice_apis: remaining,
            active_voice_api_id: null,
            api_key: '',
            api_secret_ref: null,
          }
      : {
          ...draft.voice,
          custom_voice_apis: remaining,
        };

    const nextSettings: AppSettings = { ...draft, voice: nextVoice };
    setDraft(nextSettings);
    if (editingVoiceApiId === apiId) {
      resetVoiceApiForm();
    }
    try {
      await onSaveSettings(nextSettings);
      await refreshSecretMetadata([deletedRef]);
      setDirty(false);
      setSaveToast('Deleted saved Voice API.');
    } catch (err) {
      setDirty(true);
      setSaveError(formatError(err));
    }
  };

  const handleUpsertSshHost = async (e: React.FormEvent) => {
    e.preventDefault();
    const resolvedId = (sshForm.id || slugifyId(sshForm.label)).trim();
    if (!resolvedId || !sshForm.host.trim() || !sshForm.user.trim()) return;

    const normalized: SshHostConfig = {
      id: resolvedId,
      label: sshForm.label.trim() || resolvedId,
      host: sshForm.host.trim(),
      user: sshForm.user.trim(),
      port: Number(sshForm.port) > 0 ? Number(sshForm.port) : 22,
      key_path: sshForm.key_path?.trim() ? sshForm.key_path.trim() : null,
      remote_workdir: sshForm.remote_workdir.trim() || '~',
      remote_profiles_root:
        sshForm.remote_profiles_root.trim() || '~/.harness/profiles',
    };

    const targetId = editingSshId ?? normalized.id;
    const exists = draft.ssh_hosts.some((h) => h.id === targetId);
    const nextHosts = exists
      ? draft.ssh_hosts.map((h) => (h.id === targetId ? normalized : h))
      : [...draft.ssh_hosts, normalized];
    const nextSettings: AppSettings = { ...draft, ssh_hosts: nextHosts };

    setDraft(nextSettings);
    setSshForm(EMPTY_SSH_FORM);
    setEditingSshId(null);
    setSshIdTouched(false);
    setSshKeyNotice(null);

    try {
      await onSaveSettings(nextSettings);
      setDirty(false);
      setSaveToast(`Saved SSH host '${normalized.label}'.`);
    } catch (err) {
      setDirty(true);
      setSaveError(formatError(err));
    }
  };

  const handleRemoveSshHost = async (hostId: string) => {
    const nextSettings: AppSettings = {
      ...draft,
      ssh_hosts: draft.ssh_hosts.filter((h) => h.id !== hostId),
    };
    setDraft(nextSettings);
    if (editingSshId === hostId) {
      setSshForm(EMPTY_SSH_FORM);
      setEditingSshId(null);
      setSshIdTouched(false);
    }
    try {
      await onSaveSettings(nextSettings);
      setDirty(false);
    } catch (err) {
      setDirty(true);
      setSaveError(formatError(err));
    }
  };

  const handleTestSsh = async (host: SshHostConfig) => {
    setTestingHostId(host.id);
    try {
      const res = await onTestSshHost(host);
      setSshTestResults((prev) => ({ ...prev, [host.id]: res }));
    } catch (err) {
      setSshTestResults((prev) => ({
        ...prev,
        [host.id]: {
          ok: false,
          message: formatError(err),
          remote_hostname: null,
          workdir_exists: false,
        },
      }));
    } finally {
      setTestingHostId(null);
    }
  };

  const handleRegisterProviderSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const id = slugifyId(provId);
    if (!id || !provDisplayName.trim() || !provBinary.trim()) return;
    setProvBusy(true);
    setProvError(null);
    try {
      const parsedArgs = provDefaultArgs
        .split(/\s+/)
        .map((s) => s.trim())
        .filter(Boolean);
      const config: ProviderConfig = {
        id,
        display_name: provDisplayName.trim(),
        binary: provBinary.trim(),
        default_args: parsedArgs,
        env_config_key:
          provEnvKey.trim() || `${id.toUpperCase().replace(/-/g, '_')}_HOME`,
      };
      await onRegisterCliProvider(config);
      updateDraft((prev) => ({
        ...prev,
        custom_providers: [
          ...prev.custom_providers.filter((p) => p.id !== config.id),
          config,
        ],
      }));
      setProvId('');
      setProvDisplayName('');
      setProvBinary('');
      setProvDefaultArgs('');
      setProvEnvKey('');
      setAddingProvider(false);
    } catch (err) {
      setProvError(formatError(err));
    } finally {
      setProvBusy(false);
    }
  };

  const handleCreateAccountSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newAcctLabel.trim()) return;
    setAcctBusy(true);
    setAcctError(null);
    try {
      await onCreateProfile(newAcctProvider, newAcctLabel.trim());
      setNewAcctLabel('');
    } catch (err) {
      setAcctError(formatError(err));
    } finally {
      setAcctBusy(false);
    }
  };

  const applyCustomApiPreset = (presetId: CustomApiPresetId) => {
    const preset = CUSTOM_API_PRESETS[presetId];
    setApiPreset(presetId);
    setApiId(preset.id);
    setApiDisplayName(preset.displayName);
    setApiBaseUrl(preset.baseUrl);
    setApiModel(preset.model);
  };

  const handleRegisterApiSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const id = slugifyId(apiId.replace(/^api:/, ''));
    if (
      !id ||
      !apiDisplayName.trim() ||
      !apiBaseUrl.trim() ||
      !apiModel.trim() ||
      !apiKey.trim()
    ) {
      return;
    }
    const secretRef = `api:${id}`;
    setApiBusy(true);
    setApiError(null);
    try {
      const meta = await tauriApi.setSecret(secretRef, apiKey.trim());
      setSecretMetaByRef((prev) => ({ ...prev, [secretRef]: meta }));
      const config: ApiProviderConfig = {
        id,
        display_name: apiDisplayName.trim(),
        base_url: apiBaseUrl.trim(),
        model: apiModel.trim(),
        api_key: '',
        secret_ref: secretRef,
        system_prompt: apiSystemPrompt.trim() ? apiSystemPrompt.trim() : null,
      };
      await onRegisterApiProvider(config);
      applyCustomApiPreset('openrouter');
      setApiKey('');
      setApiSystemPrompt('');
      setAddingApi(false);
    } catch (err) {
      setApiError(formatError(err));
    } finally {
      setApiBusy(false);
    }
  };

  const handleReplaceApiSecret = async (
    e: React.FormEvent,
    secretRef: string
  ) => {
    e.preventDefault();
    const cleanKey = replaceApiKeyValue.trim();
    if (!cleanKey) {
      setApiError('Please paste a new API key.');
      return;
    }
    setApiSecretBusyRef(secretRef);
    setApiError(null);
    try {
      const meta = await tauriApi.setSecret(secretRef, cleanKey);
      setSecretMetaByRef((prev) => ({ ...prev, [secretRef]: meta }));
      setReplacingApiKeyId(null);
      setReplaceApiKeyValue('');
      setShowReplaceApiKey(false);
      setSaveToast(
        `Updated secret (${meta.masked_hint ?? '••••'}) in ${formatSecretBackend(meta.backend)}.`
      );
    } catch (err) {
      setApiError(formatError(err));
    } finally {
      setApiSecretBusyRef(null);
    }
  };

  const handleClearApiSecret = async (secretRef: string) => {
    setApiSecretBusyRef(secretRef);
    setApiError(null);
    try {
      await tauriApi.deleteSecret(secretRef);
      await refreshSecretMetadata([secretRef]);
      if (replacingApiKeyId === secretRef) {
        setReplacingApiKeyId(null);
        setReplaceApiKeyValue('');
      }
      setSaveToast('Cleared API key from secret vault.');
    } catch (err) {
      setApiError(formatError(err));
    } finally {
      setApiSecretBusyRef(null);
    }
  };

  const handleRemoveApi = async (providerId: string) => {
    setApiRemovingId(providerId);
    setApiError(null);
    try {
      await onRemoveApiProvider(providerId);
      const bare = providerId.replace(/^api:/, '');
      await refreshSecretMetadata([`api:${bare}`]);
    } catch (err) {
      setApiError(formatError(err));
    } finally {
      setApiRemovingId(null);
    }
  };

  const handleRegisterBrowserSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const id = slugifyId(browserId.replace(/^browser:/, ''));
    if (!id || !browserDisplayName.trim() || !browserTargetUrl.trim()) return;
    setBrowserBusy(true);
    setBrowserError(null);
    try {
      const config: BrowserProviderConfig = {
        id,
        display_name: browserDisplayName.trim(),
        target_url: browserTargetUrl.trim(),
      };
      await onRegisterBrowserProvider(config);
      setBrowserId('');
      setBrowserDisplayName('');
      setBrowserTargetUrl('');
      setAddingBrowser(false);
    } catch (err) {
      setBrowserError(formatError(err));
    } finally {
      setBrowserBusy(false);
    }
  };

  const handleRemoveBrowser = async (providerId: string) => {
    setBrowserRemovingId(providerId);
    setBrowserError(null);
    try {
      await onRemoveBrowserProvider(providerId);
    } catch (err) {
      setBrowserError(formatError(err));
    } finally {
      setBrowserRemovingId(null);
    }
  };

  const handleOpenBrowserLogin = async (
    providerId: string,
    profileId: string | null
  ) => {
    const key = profileId ?? `provider:${providerId}`;
    setBrowserOpeningKey(key);
    setBrowserError(null);
    setAcctError(null);
    try {
      await onOpenBrowserLogin(providerId, profileId);
    } catch (err) {
      const msg = formatError(err);
      if (profileId) {
        setAcctError(msg);
      } else {
        setBrowserError(msg);
      }
    } finally {
      setBrowserOpeningKey(null);
    }
  };

  const isBrowserProfile = (providerId: string) =>
    providerId.startsWith('browser:') ||
    providers.some(
      (p) =>
        (p.id === providerId || p.target_id === providerId) &&
        p.kind === 'browser'
    );

  const navItems: Array<{
    id: SettingsTabId;
    label: string;
    subtitle: string;
    icon: React.ReactNode;
  }> = [
    {
      id: 'models',
      label: 'Models',
      subtitle: 'Ollama URL & Lossless Router',
      icon: <Cpu className="w-4 h-4" />,
    },
    {
      id: 'voice',
      label: 'Voice',
      subtitle: 'Moonshine / Whisper / API',
      icon: <Mic className="w-4 h-4" />,
    },
    {
      id: 'ssh',
      label: 'SSH Targets',
      subtitle: 'Remote Linux Workers',
      icon: <Server className="w-4 h-4" />,
    },
    {
      id: 'providers',
      label: 'Accounts & Providers',
      subtitle: 'CLI, APIs, Browsers & Profiles',
      icon: <KeyRound className="w-4 h-4" />,
    },
  ];

  return (
    <div className="flex-1 min-h-0 flex flex-col bg-[#0d0f12] text-[#e5e7eb]">
      {/* Sticky Top Settings Bar */}
      <header className="h-14 px-5 bg-[#13161b] border-b border-[#232730] flex items-center justify-between gap-3 shrink-0">
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={onBackToWorkspace}
            className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs font-medium text-[#d1d5db] hover:text-white transition-colors cursor-pointer"
          >
            <ArrowLeft className="w-3.5 h-3.5" />
            Workspace
          </button>
          <div>
            <h1 className="text-sm font-semibold text-white leading-tight">
              Harness Settings
            </h1>
            <p className="text-[11px] text-[#9ca3af] leading-tight">
              Configure local Ollama routing, 3-tier Voice STT, SSH Linux
              workers, and CLI providers
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2.5">
          {saveToast && (
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#10b981]/15 border border-[#10b981]/35 text-xs text-[#34d399]">
              <CheckCircle2 className="w-3.5 h-3.5" />
              {saveToast}
            </span>
          )}
          {saveError && (
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-xs text-[#fbbf24]">
              <XCircle className="w-3.5 h-3.5" />
              {saveError}
            </span>
          )}
          {dirty && !saveToast && (
            <span className="text-[11px] font-medium text-[#fbbf24]">
              Unsaved changes
            </span>
          )}
          <button
            type="button"
            onClick={() => void handleSaveAll()}
            disabled={saving}
            className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            <Save className="w-3.5 h-3.5" />
            {saving ? 'Saving…' : 'Save Settings'}
          </button>
        </div>
      </header>

      {/* Open WebUI / Ollama GUI-inspired 2-column Settings Layout */}
      <div className="flex-1 min-h-0 flex overflow-hidden">
        {/* Left Settings Tab Rail */}
        <nav className="w-60 shrink-0 bg-[#13161b]/60 border-r border-[#232730] p-3 space-y-1 overflow-y-auto">
          {navItems.map((item) => {
            const active = activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setActiveTab(item.id)}
                className={`w-full flex items-start gap-2.5 px-3 py-2.5 rounded-lg border text-left transition-colors cursor-pointer ${
                  active
                    ? 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-white'
                    : 'bg-transparent border-transparent hover:bg-[#1a1e26] text-[#d1d5db]'
                }`}
              >
                <span
                  className={`mt-0.5 shrink-0 ${
                    active ? 'text-[#3b82f6]' : 'text-[#9ca3af]'
                  }`}
                >
                  {item.icon}
                </span>
                <div className="min-w-0">
                  <div className="text-xs font-semibold">{item.label}</div>
                  <div className="text-[10px] text-[#9ca3af] truncate">
                    {item.subtitle}
                  </div>
                </div>
              </button>
            );
          })}
        </nav>

        {/* Right Modular Settings Pane */}
        <div className="flex-1 min-w-0 overflow-y-auto p-6">
          <div className="max-w-3xl space-y-6 pb-8">
            {/* TAB 1: MODELS */}
            {activeTab === 'models' && (
              <section className="space-y-5">
                <div>
                  <h2 className="text-base font-semibold text-white">
                    Ollama Router Models
                  </h2>
                  <p className="text-xs text-[#9ca3af] mt-0.5">
                    Configure the local Ollama endpoint and lossless span-index
                    model used to split compound prompts across agents and SSH
                    projects.
                  </p>
                </div>

                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-4">
                  <div>
                    <label className="block text-xs font-medium text-[#d1d5db] mb-1.5">
                      Ollama Base URL
                    </label>
                    <input
                      type="text"
                      value={draft.models.ollama_url}
                      onChange={(e) =>
                        updateDraft((prev) => ({
                          ...prev,
                          models: { ...prev.models, ollama_url: e.target.value },
                        }))
                      }
                      placeholder="http://127.0.0.1:11434"
                      className="w-full px-3 py-2 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                    />
                  </div>

                  <div className="space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <label className="text-xs font-medium text-[#d1d5db]">
                        Router Model
                      </label>
                      <button
                        type="button"
                        onClick={() => void handleFetchModels()}
                        disabled={fetchingModels}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[11px] font-medium text-[#38bdf8] cursor-pointer disabled:opacity-50"
                      >
                        <RefreshCw
                          className={`w-3 h-3 ${
                            fetchingModels ? 'animate-spin' : ''
                          }`}
                        />
                        {fetchingModels
                          ? 'Fetching…'
                          : 'Fetch Installed Models'}
                      </button>
                    </div>

                    <input
                      type="text"
                      value={draft.models.router_model}
                      onChange={(e) =>
                        updateDraft((prev) => ({
                          ...prev,
                          models: {
                            ...prev.models,
                            router_model: e.target.value,
                          },
                        }))
                      }
                      placeholder="qwen2.5:3b"
                      className="w-full px-3 py-2 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                    />

                    {/* Quick-pick model pills */}
                    <div className="flex flex-wrap items-center gap-1.5 pt-1">
                      <span className="text-[10px] uppercase tracking-wider text-[#6b7280] mr-1">
                        Quick Picks:
                      </span>
                      {ROUTER_MODEL_PRESETS.map((preset) => {
                        const selected = draft.models.router_model === preset;
                        return (
                          <button
                            key={preset}
                            type="button"
                            onClick={() =>
                              updateDraft((prev) => ({
                                ...prev,
                                models: { ...prev.models, router_model: preset },
                              }))
                            }
                            className={`px-2.5 py-1 rounded-md text-[11px] font-mono border transition-colors cursor-pointer ${
                              selected
                                ? 'bg-[#3b82f6]/20 border-[#3b82f6]/50 text-[#60a5fa]'
                                : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                            }`}
                          >
                            {preset}
                          </button>
                        );
                      })}
                    </div>

                    {/* Installed models fetched from Ollama */}
                    {installedModels.length > 0 && (
                      <div className="pt-2 space-y-1.5">
                        <div className="text-[11px] text-[#34d399]">
                          Installed on Ollama ({installedModels.length}):
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {installedModels.map((modelName) => {
                            const selected =
                              draft.models.router_model === modelName;
                            return (
                              <button
                                key={modelName}
                                type="button"
                                onClick={() =>
                                  updateDraft((prev) => ({
                                    ...prev,
                                    models: {
                                      ...prev.models,
                                      router_model: modelName,
                                    },
                                  }))
                                }
                                className={`px-2 py-1 rounded text-[11px] font-mono border cursor-pointer ${
                                  selected
                                    ? 'bg-[#10b981]/20 border-[#10b981]/45 text-[#34d399]'
                                    : 'bg-[#0d0f12] border-[#232730] text-[#d1d5db] hover:border-[#3b82f6]'
                                }`}
                              >
                                {modelName}
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    )}

                    {modelsError && (
                      <div className="text-xs text-[#fbbf24] font-mono">
                        {modelsError}
                      </div>
                    )}
                  </div>
                </div>

                {/* Lossless Span-Index Routing Note */}
                <div className="p-3.5 rounded-lg bg-[#38bdf8]/10 border border-[#38bdf8]/30 flex items-start gap-2.5">
                  <ShieldAlert className="w-4 h-4 text-[#38bdf8] shrink-0 mt-0.5" />
                  <p className="text-xs text-[#d1d5db] leading-relaxed">
                    <span className="font-semibold text-white">
                      Lossless Span-Index Guarantee:
                    </span>{' '}
                    The router model only emits JSON byte-offset spans (
                    <code className="font-mono text-[#38bdf8]">
                      [start, end]
                    </code>
                    ) and target IDs. Larger 7B–14B models leverage a high-RAM
                    Windows host for sharper multi-project and SSH target
                    routing while never rewriting a single character of your
                    prompt prose.
                  </p>
                </div>

                {/* GitHub Personal Access Token (PAT) */}
                {(() => {
                  const patRef =
                    draft.models.github_pat_secret_ref ?? 'github:pat';
                  const patMeta = secretMetaByRef[patRef];
                  const isConfigured = Boolean(patMeta?.configured);
                  return (
                    <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3">
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div>
                          <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                            <KeyRound className="w-4 h-4 text-[#10b981]" />
                            GitHub Personal Access Token (Optional)
                          </h3>
                          <p className="text-xs text-[#9ca3af] mt-0.5">
                            Increases GitHub API rate limits from 60 to 5,000
                            requests/hour for repository, issue, and PR
                            ingestion. Stored in OS Keyring / Encrypted Vault
                            (never in{' '}
                            <code className="font-mono text-[#d1d5db]">
                              settings.json
                            </code>
                            ).
                          </p>
                        </div>

                        {isConfigured ? (
                          <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#10b981]/15 border border-[#10b981]/35 text-[11px] font-medium text-[#34d399]">
                            <CheckCircle2 className="w-3.5 h-3.5" />
                            Configured ({patMeta?.masked_hint ?? '••••'}) ·{' '}
                            {formatSecretBackend(patMeta?.backend ?? 'vault')}
                          </span>
                        ) : (
                          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[#1a1e26] border border-[#232730] text-[11px] text-[#9ca3af]">
                            Not configured
                          </span>
                        )}
                      </div>

                      <form
                        onSubmit={(e) => void handleSaveGithubPat(e)}
                        className="flex flex-wrap items-center gap-2"
                      >
                        <div className="relative flex-1 min-w-[240px]">
                          <input
                            type={showGithubPat ? 'text' : 'password'}
                            value={githubPatInput}
                            onChange={(e) => setGithubPatInput(e.target.value)}
                            placeholder={
                              isConfigured
                                ? 'Paste new PAT to replace stored token (ghp_... / github_pat_...)'
                                : 'Paste GitHub PAT (ghp_... or github_pat_...)'
                            }
                            className="w-full pl-3 pr-9 py-2 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
                          />
                          <button
                            type="button"
                            onClick={() => setShowGithubPat((v) => !v)}
                            className="absolute right-2.5 top-1/2 -translate-y-1/2 text-[#9ca3af] hover:text-white cursor-pointer"
                            title={
                              showGithubPat
                                ? 'Hide GitHub PAT'
                                : 'Show GitHub PAT'
                            }
                          >
                            {showGithubPat ? (
                              <EyeOff className="w-3.5 h-3.5" />
                            ) : (
                              <Eye className="w-3.5 h-3.5" />
                            )}
                          </button>
                        </div>

                        <button
                          type="submit"
                          disabled={githubPatBusy || !githubPatInput.trim()}
                          className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                        >
                          <KeyRound className="w-3.5 h-3.5" />
                          {githubPatBusy
                            ? 'Saving…'
                            : isConfigured
                              ? 'Replace Key'
                              : 'Save PAT'}
                        </button>

                        {isConfigured && (
                          <button
                            type="button"
                            disabled={githubPatBusy}
                            onClick={() => void handleClearGithubPat()}
                            className="inline-flex items-center gap-1 px-3 py-2 rounded-lg bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-xs text-[#d1d5db] hover:text-[#f87171] cursor-pointer disabled:opacity-50"
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                            Clear Key
                          </button>
                        )}
                      </form>

                      {githubPatNotice && (
                        <div className="text-xs text-[#34d399]">
                          {githubPatNotice}
                        </div>
                      )}
                      {githubPatError && (
                        <div className="text-xs text-[#fca5a5] font-mono">
                          {githubPatError}
                        </div>
                      )}
                    </div>
                  );
                })()}

                {/* Updates (v1.0.0) */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                        <Download className="w-4 h-4 text-[#38bdf8]" />
                        Updates (v1.0.0)
                      </h3>
                      <p className="text-xs text-[#9ca3af] mt-0.5">
                        Signed desktop release updates via GitHub Releases (
                        <code className="font-mono text-[#d1d5db]">
                          latest.json
                        </code>
                        ).
                      </p>
                    </div>
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        disabled={checkingUpdate || installingUpdate}
                        onClick={() => void handleCheckForUpdates()}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs font-medium text-[#38bdf8] cursor-pointer disabled:opacity-50"
                      >
                        <RefreshCw
                          className={`w-3.5 h-3.5 ${
                            checkingUpdate ? 'animate-spin' : ''
                          }`}
                        />
                        {checkingUpdate ? 'Checking…' : 'Check for Updates'}
                      </button>
                      {availableUpdate && (
                        <button
                          type="button"
                          disabled={installingUpdate}
                          onClick={() => void handleInstallUpdate()}
                          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[#10b981] hover:bg-[#059669] text-xs font-semibold text-[#0d0f12] cursor-pointer disabled:opacity-50"
                        >
                          <Download className="w-3.5 h-3.5" />
                          {installingUpdate
                            ? 'Installing…'
                            : `Install v${availableUpdate.version}`}
                        </button>
                      )}
                    </div>
                  </div>

                  {updateStatus && (
                    <div className="text-xs text-[#34d399] font-mono">
                      {updateStatus}
                    </div>
                  )}
                  {availableUpdate?.body && (
                    <div className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] text-[11px] text-[#d1d5db] whitespace-pre-wrap">
                      {availableUpdate.body}
                    </div>
                  )}
                  {updateError && (
                    <div className="text-xs text-[#fca5a5] font-mono">
                      {updateError}
                    </div>
                  )}
                </div>
              </section>
            )}

            {/* TAB 2: VOICE */}
            {activeTab === 'voice' && (
              <section className="space-y-5">
                <div className="flex items-start justify-between gap-3">
                  <div>
                    <h2 className="text-base font-semibold text-white">
                      Voice Dictation Models (Local + Online API)
                    </h2>
                    <p className="text-xs text-[#9ca3af] mt-0.5">
                      Choose between 4 local offline models (Moonshine + 3
                      Whisper RAM tiers) or an Online API below. Transcripts are
                      always inserted verbatim.
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={() => void refreshVoiceModels()}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs text-[#d1d5db] cursor-pointer shrink-0"
                  >
                    <RefreshCw className="w-3.5 h-3.5" />
                    Refresh
                  </button>
                </div>

                {voiceModelError && (
                  <div className="p-2.5 rounded-lg bg-red-500/10 border border-red-500/35 text-xs text-red-300 font-mono">
                    {voiceModelError}
                  </div>
                )}

                {/* Quick Voice-to-Text Model Selector Dropdown */}
                <div className="p-3.5 rounded-xl bg-[#13161b] border border-[#232730] flex flex-wrap items-center justify-between gap-3">
                  <div>
                    <label className="block text-xs font-semibold text-white">
                      Quick Select Voice-to-Text Model
                    </label>
                    <p className="text-[11px] text-[#9ca3af]">
                      Switch between local models or any Cloud Voice APIs you
                      have added below.
                    </p>
                  </div>
                  <select
                    value={
                      draft.voice.engine === 'api' &&
                      draft.voice.active_voice_api_id &&
                      (draft.voice.custom_voice_apis ?? []).some(
                        (a) => a.id === draft.voice.active_voice_api_id
                      )
                        ? `saved-api:${draft.voice.active_voice_api_id}`
                        : draft.voice.engine === 'moonshine'
                          ? 'moonshine-base-en'
                          : voiceModels.find(
                              (m) =>
                                m.engine === 'whisper_large' &&
                                draft.voice.whisper_model_path
                                  .toLowerCase()
                                  .endsWith(
                                    m.local_path
                                      .split(/[\\/]/)
                                      .pop()
                                      ?.toLowerCase() ?? '___'
                                  )
                            )?.id ?? 'moonshine-base-en'
                    }
                    onChange={(e) => {
                      const val = e.target.value;
                      if (val.startsWith('saved-api:')) {
                        const apiId = val.slice('saved-api:'.length);
                        const foundApi = (
                          draft.voice.custom_voice_apis ?? []
                        ).find((a) => a.id === apiId);
                        if (foundApi) {
                          void handleSelectSavedVoiceApi(foundApi);
                        }
                        return;
                      }
                      const found = voiceModels.find((m) => m.id === val);
                      if (found) {
                        handleSelectCatalogModel(found);
                      }
                    }}
                    className="px-3 py-1.5 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white min-w-[240px]"
                  >
                    <optgroup label="Local Open-Source Models">
                      {voiceModels.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.label} (
                          {m.installed
                            ? 'Downloaded'
                            : `Not downloaded · ${m.size_label}`}
                          )
                        </option>
                      ))}
                    </optgroup>
                    {(draft.voice.custom_voice_apis ?? []).length > 0 && (
                      <optgroup label="Added Cloud Voice APIs">
                        {(draft.voice.custom_voice_apis ?? []).map((api) => (
                          <option key={api.id} value={`saved-api:${api.id}`}>
                            {api.label} ({api.model})
                          </option>
                        ))}
                      </optgroup>
                    )}
                  </select>
                </div>

                {/* 4 Local Offline Voice Models: 1 Moonshine + 3 Whisper RAM Tiers */}
                <div className="space-y-2.5">
                  <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                    Local On-Device Models (Moonshine + 3 Whisper RAM Tiers)
                  </div>

                  {voiceModels.map((item, idx) => {
                    const isSelected =
                      item.engine === 'moonshine'
                        ? draft.voice.engine === 'moonshine'
                        : draft.voice.engine === 'whisper_large' &&
                          draft.voice.whisper_model_path
                            .toLowerCase()
                            .endsWith(
                              item.local_path
                                .split(/[\\/]/)
                                .pop()
                                ?.toLowerCase() ?? ''
                            );
                    const isDownloading = downloadingModelId === item.id;
                    const badgeClass =
                      item.engine === 'moonshine'
                        ? 'bg-[#10b981]/15 text-[#34d399] border-[#10b981]/35'
                        : idx === 1
                          ? 'bg-[#38bdf8]/15 text-[#38bdf8] border-[#38bdf8]/35'
                          : idx === 2
                            ? 'bg-[#3b82f6]/15 text-[#60a5fa] border-[#3b82f6]/35'
                            : 'bg-[#f59e0b]/15 text-[#fbbf24] border-[#f59e0b]/35';

                    return (
                      <div
                        key={item.id}
                        onClick={() => handleSelectCatalogModel(item)}
                        className={`p-3.5 rounded-xl border transition-colors cursor-pointer space-y-2 ${
                          isSelected
                            ? 'bg-[#1a1e26] border-[#3b82f6]/60'
                            : 'bg-[#13161b] border-[#232730] hover:border-[#323846]'
                        }`}
                      >
                        <div className="flex items-start justify-between gap-3">
                          <div className="flex items-start gap-2.5 min-w-0">
                            <input
                              type="radio"
                              name="voice-model-choice"
                              checked={isSelected}
                              onChange={() => handleSelectCatalogModel(item)}
                              className="mt-1 accent-[#3b82f6]"
                            />
                            <div className="min-w-0">
                              <div className="flex flex-wrap items-center gap-2">
                                <span className="text-xs font-semibold text-white">
                                  {item.label}
                                </span>
                                <span
                                  className={`px-2 py-0.5 rounded-full border text-[10px] font-semibold ${badgeClass}`}
                                >
                                  {item.ram_tier}
                                </span>
                                <span className="text-[10px] font-mono text-[#9ca3af]">
                                  {item.size_label}
                                </span>
                              </div>
                              <div className="text-[11px] text-[#9ca3af] mt-0.5">
                                {item.description}
                              </div>
                              <div className="text-[10px] font-mono text-[#6b7280] mt-1 truncate">
                                {item.local_path}
                              </div>
                            </div>
                          </div>

                          <div
                            className="flex items-center gap-2 shrink-0"
                            onClick={(e) => e.stopPropagation()}
                          >
                            {item.installed ? (
                              <span className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[#10b981]/15 border border-[#10b981]/35 text-[11px] font-medium text-[#34d399]">
                                <CheckCircle2 className="w-3.5 h-3.5" />
                                Downloaded
                              </span>
                            ) : (
                              <button
                                type="button"
                                disabled={downloadingModelId !== null}
                                onClick={() =>
                                  void handleDownloadCatalogModel(item)
                                }
                                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-white text-[11px] font-medium cursor-pointer"
                              >
                                <Download className="w-3.5 h-3.5" />
                                {isDownloading ? 'Downloading…' : 'Download'}
                              </button>
                            )}
                          </div>
                        </div>

                        {isSelected && item.engine === 'moonshine' && (
                          <div
                            className="pt-2 border-t border-[#232730] grid grid-cols-1 sm:grid-cols-3 gap-3"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <div className="sm:col-span-2">
                              <label className="block text-[11px] text-[#9ca3af] mb-1">
                                Moonshine ONNX Model Directory
                              </label>
                              <input
                                type="text"
                                value={draft.voice.moonshine_model_dir}
                                onChange={(e) =>
                                  updateDraft((prev) => ({
                                    ...prev,
                                    voice: {
                                      ...prev.voice,
                                      moonshine_model_dir: e.target.value,
                                    },
                                  }))
                                }
                                className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                              />
                            </div>
                            <div>
                              <label className="block text-[11px] text-[#9ca3af] mb-1">
                                Architecture
                              </label>
                              <select
                                value={draft.voice.moonshine_arch}
                                onChange={(e) =>
                                  updateDraft((prev) => ({
                                    ...prev,
                                    voice: {
                                      ...prev.voice,
                                      moonshine_arch: e.target
                                        .value as MoonshineArchKind,
                                    },
                                  }))
                                }
                                className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                              >
                                <option value="tiny">tiny</option>
                                <option value="base">base</option>
                              </select>
                            </div>
                          </div>
                        )}

                        {isSelected && item.engine === 'whisper_large' && (
                          <div
                            className="pt-2 border-t border-[#232730]"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <label className="block text-[11px] text-[#9ca3af] mb-1">
                              Whisper GGML Model File Path
                            </label>
                            <input
                              type="text"
                              value={draft.voice.whisper_model_path}
                              onChange={(e) =>
                                updateDraft((prev) => ({
                                  ...prev,
                                  voice: {
                                    ...prev.voice,
                                    whisper_model_path: e.target.value,
                                  },
                                }))
                              }
                              className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                            />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>

                {/* Below Local Models: Persistent Multi-API Cloud Voice Transcription */}
                <div className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                        Online API Transcription (Multiple Custom APIs)
                      </div>
                      <p className="text-[11px] text-[#6b7280] mt-0.5">
                        Add multiple Cloud / Custom STT APIs (Groq, OpenAI,
                        Sarvam Hindi, or custom endpoints). Every added API is
                        saved persistently, appears in the model dropdown above,
                        and can be deleted anytime.
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        if (addingVoiceApi) {
                          resetVoiceApiForm();
                        } else {
                          setEditingVoiceApiId(null);
                          setVoiceApiProvider('groq');
                          setVoiceApiLabel(API_PRESETS.groq.label);
                          setVoiceApiBaseUrl(API_PRESETS.groq.baseUrl);
                          setVoiceApiModel(API_PRESETS.groq.model);
                          setVoiceApiKey('');
                          setVoiceApiFormError(null);
                          setAddingVoiceApi(true);
                        }
                      }}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#a855f7]/18 hover:bg-[#a855f7]/30 border border-[#a855f7]/50 text-xs font-medium text-[#e9d5ff] hover:text-white cursor-pointer shrink-0"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      {addingVoiceApi ? 'Cancel' : 'Add Cloud Voice API'}
                    </button>
                  </div>

                  {/* List of Saved Persistent Cloud Voice APIs */}
                  {(draft.voice.custom_voice_apis ?? []).length === 0 &&
                  !addingVoiceApi ? (
                    <button
                      type="button"
                      onClick={() => setAddingVoiceApi(true)}
                      className="w-full p-4 rounded-xl bg-[#13161b] hover:bg-[#1a1e26] border border-dashed border-[#a855f7]/40 text-left flex items-center justify-between gap-3 cursor-pointer transition-colors"
                    >
                      <div className="flex items-center gap-2.5">
                        <span className="w-7 h-7 rounded-lg bg-[#a855f7]/15 border border-[#a855f7]/40 flex items-center justify-center text-[#c084fc] shrink-0">
                          <Plus className="w-4 h-4" />
                        </span>
                        <div>
                          <div className="text-xs font-semibold text-white">
                            Add a Persistent Cloud / Custom Voice API
                          </div>
                          <div className="text-[11px] text-[#9ca3af]">
                            Click + to add Groq, OpenAI, Sarvam AI (Hindi), or
                            any OpenAI-compatible Whisper API key. Saved
                            persistently &amp; removable anytime.
                          </div>
                        </div>
                      </div>
                    </button>
                  ) : (
                    <div className="space-y-2">
                      {(draft.voice.custom_voice_apis ?? []).map((api) => {
                        const isSelected =
                          draft.voice.engine === 'api' &&
                          draft.voice.active_voice_api_id === api.id;
                        const secretRef =
                          api.secret_ref ?? `voice:custom:${api.id}`;
                        const secretMeta = secretMetaByRef[secretRef];
                        const hasKey = Boolean(secretMeta?.configured);
                        return (
                          <div
                            key={api.id}
                            onClick={() => void handleSelectSavedVoiceApi(api)}
                            className={`p-3.5 rounded-xl border transition-colors cursor-pointer flex items-start justify-between gap-3 ${
                              isSelected
                                ? 'bg-[#1a1e26] border-[#a855f7]/60'
                                : 'bg-[#13161b] border-[#232730] hover:border-[#323846]'
                            }`}
                          >
                            <div className="flex items-start gap-2.5 min-w-0">
                              <input
                                type="radio"
                                name="voice-model-choice"
                                checked={isSelected}
                                onChange={() =>
                                  void handleSelectSavedVoiceApi(api)
                                }
                                className="mt-1 accent-[#a855f7]"
                              />
                              <div className="min-w-0">
                                <div className="flex flex-wrap items-center gap-2">
                                  <span className="text-xs font-semibold text-white">
                                    {api.label}
                                  </span>
                                  <span className="px-2 py-0.5 rounded-full border text-[10px] font-semibold bg-[#a855f7]/15 text-[#c084fc] border-[#a855f7]/35 uppercase">
                                    {api.provider}
                                  </span>
                                  {hasKey ? (
                                    <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#10b981]/15 border border-[#10b981]/30 text-[10px] text-[#34d399]">
                                      <CheckCircle2 className="w-2.5 h-2.5" />
                                      Configured (
                                      {secretMeta?.masked_hint ?? '••••'}) ·{' '}
                                      {formatSecretBackend(
                                        secretMeta?.backend ?? 'vault'
                                      )}
                                    </span>
                                  ) : (
                                    <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/35 text-[10px] text-[#fbbf24]">
                                      Key not configured
                                    </span>
                                  )}
                                </div>
                                <div className="text-[11px] font-mono text-[#d1d5db] mt-1 truncate">
                                  model: {api.model}
                                </div>
                                <div className="text-[10px] font-mono text-[#6b7280] truncate">
                                  {api.base_url}
                                </div>
                              </div>
                            </div>

                            <div
                              className="flex items-center gap-1.5 shrink-0"
                              onClick={(e) => e.stopPropagation()}
                            >
                              {hasKey && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    void handleClearVoiceApiKey(api)
                                  }
                                  title={`Clear stored key for ${api.label}`}
                                  className="px-2 py-1 rounded-md bg-[#0d0f12] hover:bg-[#f59e0b]/15 border border-[#232730] hover:border-[#f59e0b]/40 text-[10px] text-[#9ca3af] hover:text-[#fbbf24] cursor-pointer"
                                >
                                  Clear Key
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={() => {
                                  setEditingVoiceApiId(api.id);
                                  setVoiceApiLabel(api.label);
                                  setVoiceApiProvider(api.provider);
                                  setVoiceApiBaseUrl(api.base_url);
                                  setVoiceApiModel(api.model);
                                  setVoiceApiKey('');
                                  setVoiceApiFormError(null);
                                  setAddingVoiceApi(true);
                                }}
                                title={
                                  hasKey
                                    ? `Edit or replace key for ${api.label}`
                                    : `Set key for ${api.label}`
                                }
                                className="p-1.5 rounded-md bg-[#0d0f12] hover:bg-[#232730] border border-[#232730] text-[#9ca3af] hover:text-white cursor-pointer"
                              >
                                <Edit3 className="w-3.5 h-3.5" />
                              </button>
                              <button
                                type="button"
                                onClick={() =>
                                  void handleDeleteCustomVoiceApi(api.id)
                                }
                                title={`Delete ${api.label}`}
                                className="p-1.5 rounded-md bg-[#0d0f12] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-[#9ca3af] hover:text-[#f87171] cursor-pointer"
                              >
                                <Trash2 className="w-3.5 h-3.5" />
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {/* Inline Add / Edit Persistent Cloud Voice API Form */}
                  {addingVoiceApi && (
                    <form
                      onSubmit={(e) => void handleSaveCustomVoiceApi(e)}
                      className="p-4 rounded-xl bg-[#1a1e26] border border-[#a855f7]/50 space-y-3"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-white">
                          {editingVoiceApiId
                            ? 'Edit Saved Cloud Voice API'
                            : 'Add New Persistent Cloud Voice API'}
                        </span>
                        <span className="text-[10px] text-[#c084fc]">
                          Persisted in ~/.harness/settings.json · Deletable
                          anytime
                        </span>
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1.5">
                          Provider Preset
                        </label>
                        <div className="flex flex-wrap gap-1.5">
                          {(
                            [
                              { id: 'groq', label: 'Groq' },
                              { id: 'openai', label: 'OpenAI' },
                              { id: 'sarvam', label: 'Sarvam AI (Hindi)' },
                              { id: 'custom', label: 'Custom' },
                            ] as const
                          ).map((p) => (
                            <button
                              key={p.id}
                              type="button"
                              onClick={() => handleVoiceApiPresetPick(p.id)}
                              className={`px-3 py-1 rounded-md text-xs font-medium border cursor-pointer ${
                                voiceApiProvider === p.id
                                  ? 'bg-[#a855f7]/20 border-[#a855f7]/55 text-white'
                                  : 'bg-[#0d0f12] border-[#232730] text-[#9ca3af] hover:text-white'
                              }`}
                            >
                              {p.label}
                            </button>
                          ))}
                        </div>
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Display Name
                          </label>
                          <input
                            type="text"
                            value={voiceApiLabel}
                            onChange={(e) => setVoiceApiLabel(e.target.value)}
                            placeholder="e.g. My Groq Whisper / Sarvam Hindi"
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#a855f7] outline-none text-xs text-white"
                          />
                        </div>

                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Model Name
                          </label>
                          <input
                            type="text"
                            value={voiceApiModel}
                            onChange={(e) => setVoiceApiModel(e.target.value)}
                            placeholder="whisper-large-v3-turbo / saaras:v3"
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                          />
                        </div>
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          API Base URL
                        </label>
                        <input
                          type="text"
                          value={voiceApiBaseUrl}
                          onChange={(e) => setVoiceApiBaseUrl(e.target.value)}
                          placeholder="https://api.groq.com/openai/v1 or https://api.sarvam.ai/speech-to-text"
                          className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                        />
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          {editingVoiceApiId
                            ? 'Replace API Key (leave blank to keep stored key)'
                            : 'API Key'}
                        </label>
                        <div className="relative">
                          <input
                            type={showApiKey ? 'text' : 'password'}
                            value={voiceApiKey}
                            onChange={(e) => setVoiceApiKey(e.target.value)}
                            placeholder={
                              editingVoiceApiId
                                ? 'Paste new key to replace existing vaulted secret'
                                : 'gsk_... or sk-... or Sarvam subscription key'
                            }
                            className="w-full pl-2.5 pr-9 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                          />
                          <button
                            type="button"
                            onClick={() => setShowApiKey((v) => !v)}
                            className="absolute right-2 top-1/2 -translate-y-1/2 text-[#9ca3af] hover:text-white cursor-pointer"
                            title={showApiKey ? 'Hide API Key' : 'Show API Key'}
                          >
                            {showApiKey ? (
                              <EyeOff className="w-3.5 h-3.5" />
                            ) : (
                              <Eye className="w-3.5 h-3.5" />
                            )}
                          </button>
                        </div>
                      </div>

                      {voiceApiFormError && (
                        <div className="text-xs text-[#fca5a5]">
                          {voiceApiFormError}
                        </div>
                      )}

                      <div className="flex items-center justify-end gap-2 pt-1">
                        <button
                          type="button"
                          onClick={resetVoiceApiForm}
                          className="px-3 py-1.5 rounded-md text-xs text-[#9ca3af] hover:text-white cursor-pointer"
                        >
                          Cancel
                        </button>
                        <button
                          type="submit"
                          className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#a855f7] hover:bg-[#9333ea] text-xs font-semibold text-white cursor-pointer"
                        >
                          <Plus className="w-3.5 h-3.5" />
                          {editingVoiceApiId
                            ? 'Update & Save API'
                            : 'Add & Save Persistently'}
                        </button>
                      </div>
                    </form>
                  )}
                </div>

                {/* Shared Hotkey & Language */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div>
                    <label className="block text-xs font-medium text-[#d1d5db] mb-1">
                      Push-to-Talk Hotkey
                    </label>
                    <input
                      type="text"
                      value={draft.voice.hotkey}
                      onChange={(e) =>
                        updateDraft((prev) => ({
                          ...prev,
                          voice: { ...prev.voice, hotkey: e.target.value },
                        }))
                      }
                      placeholder="Ctrl+Shift+Space"
                      className="w-full px-3 py-1.5 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                    />
                  </div>

                  <div>
                    <label className="block text-xs font-medium text-[#d1d5db] mb-1">
                      Language Code (blank/auto = auto-detect, hi = Hindi, en = English)
                    </label>
                    <input
                      type="text"
                      value={draft.voice.language ?? ''}
                      onChange={(e) =>
                        updateDraft((prev) => ({
                          ...prev,
                          voice: {
                            ...prev.voice,
                            language: e.target.value.trim()
                              ? e.target.value.trim()
                              : null,
                          },
                        }))
                      }
                      placeholder="auto / en / hi"
                      className="w-full px-3 py-1.5 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                    />
                    <div className="flex flex-wrap gap-1.5 mt-1.5">
                      {(
                        [
                          { code: null, label: 'Auto-Detect' },
                          { code: 'en', label: 'English (en)' },
                          { code: 'hi', label: 'Hindi (hi)' },
                        ] as const
                      ).map((lang) => (
                        <button
                          key={lang.label}
                          type="button"
                          onClick={() =>
                            updateDraft((prev) => ({
                              ...prev,
                              voice: { ...prev.voice, language: lang.code },
                            }))
                          }
                          className={`px-2 py-0.5 rounded text-[10px] border cursor-pointer ${
                            (lang.code === null && !draft.voice.language) ||
                            draft.voice.language === lang.code
                              ? 'bg-[#10b981]/20 border-[#10b981]/45 text-[#34d399]'
                              : 'bg-[#0d0f12] border-[#232730] text-[#9ca3af] hover:text-white'
                          }`}
                        >
                          {lang.label}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>
              </section>
            )}

            {/* TAB 3: SSH TARGETS */}
            {activeTab === 'ssh' && (
              <section className="space-y-5">
                <div>
                  <h2 className="text-base font-semibold text-white">
                    Remote Linux SSH Targets
                  </h2>
                  <p className="text-xs text-[#9ca3af] mt-0.5">
                    Configure Linux worker machines for remote CLI execution,
                    isolated remote account profiles, and SCP research syncing.
                  </p>
                </div>

                {/* Configured Hosts List */}
                <div className="space-y-2.5">
                  {draft.ssh_hosts.length === 0 ? (
                    <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] text-xs text-[#6b7280]">
                      No SSH hosts configured yet. Add a remote Linux worker
                      below.
                    </div>
                  ) : (
                    draft.ssh_hosts.map((host) => {
                      const testRes = sshTestResults[host.id];
                      const testing = testingHostId === host.id;
                      return (
                        <div
                          key={host.id}
                          className="p-3.5 rounded-xl bg-[#13161b] border border-[#232730] space-y-2"
                        >
                          <div className="flex flex-wrap items-start justify-between gap-3">
                            <div className="min-w-0 space-y-1">
                              <div className="flex items-center gap-2">
                                <span className="px-1.5 py-0.5 rounded bg-[#a855f7]/15 border border-[#a855f7]/40 text-[10px] font-mono font-semibold text-[#c084fc]">
                                  SSH
                                </span>
                                <span className="text-xs font-semibold text-white">
                                  {host.label}
                                </span>
                                <span className="text-[11px] font-mono text-[#6b7280]">
                                  ({host.id})
                                </span>
                              </div>
                              <div className="text-[11px] font-mono text-[#d1d5db]">
                                {host.user}@{host.host}:{host.port} • workdir:{' '}
                                <span className="text-[#38bdf8]">
                                  {host.remote_workdir}
                                </span>
                              </div>
                              {host.key_path && (
                                <div className="text-[10px] font-mono text-[#6b7280]">
                                  key: {host.key_path} • profiles:{' '}
                                  {host.remote_profiles_root}
                                </div>
                              )}
                            </div>

                            <div className="flex items-center gap-1.5 shrink-0">
                              <button
                                type="button"
                                onClick={() => void handleTestSsh(host)}
                                disabled={testing}
                                className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[11px] font-medium text-[#38bdf8] cursor-pointer disabled:opacity-50"
                              >
                                <Wifi
                                  className={`w-3 h-3 ${
                                    testing ? 'animate-pulse' : ''
                                  }`}
                                />
                                {testing ? 'Testing…' : 'Test SSH'}
                              </button>
                              <button
                                type="button"
                                onClick={() => {
                                  setSshForm(host);
                                  setEditingSshId(host.id);
                                  setSshIdTouched(true);
                                }}
                                className="p-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[#9ca3af] hover:text-white cursor-pointer"
                                title="Edit host"
                              >
                                <Edit3 className="w-3.5 h-3.5" />
                              </button>
                              <button
                                type="button"
                                onClick={() => handleRemoveSshHost(host.id)}
                                className="p-1.5 rounded-md bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-[#9ca3af] hover:text-[#f87171] cursor-pointer"
                                title="Remove host"
                              >
                                <Trash2 className="w-3.5 h-3.5" />
                              </button>
                            </div>
                          </div>

                          {testRes && (
                            <div
                              className={`px-2.5 py-1.5 rounded-md border text-[11px] flex flex-wrap items-center justify-between gap-2 ${
                                testRes.ok
                                  ? 'bg-[#10b981]/10 border-[#10b981]/35 text-[#34d399]'
                                  : 'bg-[#ef4444]/10 border-[#ef4444]/35 text-[#f87171]'
                              }`}
                            >
                              <span className="inline-flex items-center gap-1.5">
                                {testRes.ok ? (
                                  <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
                                ) : (
                                  <XCircle className="w-3.5 h-3.5 shrink-0" />
                                )}
                                <span>{testRes.message}</span>
                              </span>
                              <span className="font-mono text-[10px]">
                                {testRes.remote_hostname
                                  ? `host: ${testRes.remote_hostname} • `
                                  : ''}
                                workdir:{' '}
                                {testRes.workdir_exists ? 'exists' : 'missing'}
                              </span>
                            </div>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>

                {/* Add / Edit SSH Host Form */}
                <form
                  onSubmit={handleUpsertSshHost}
                  className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3"
                >
                  <div className="flex items-center justify-between">
                    <h3 className="text-xs font-semibold text-white">
                      {editingSshId
                        ? `Edit SSH Host (${editingSshId})`
                        : 'Add SSH Host'}
                    </h3>
                    {editingSshId && (
                      <button
                        type="button"
                        onClick={() => {
                          setSshForm(EMPTY_SSH_FORM);
                          setEditingSshId(null);
                          setSshIdTouched(false);
                        }}
                        className="text-[11px] text-[#9ca3af] hover:text-white cursor-pointer"
                      >
                        Cancel Edit
                      </button>
                    )}
                  </div>

                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <div>
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        Display Label
                      </label>
                      <input
                        type="text"
                        value={sshForm.label}
                        onChange={(e) => {
                          const label = e.target.value;
                          setSshForm((prev) => ({
                            ...prev,
                            label,
                            id: sshIdTouched ? prev.id : slugifyId(label),
                          }));
                        }}
                        placeholder="Linux Build Box"
                        required
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white"
                      />
                    </div>

                    <div>
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        Host ID (slug)
                      </label>
                      <input
                        type="text"
                        value={sshForm.id}
                        onChange={(e) => {
                          setSshIdTouched(true);
                          setSshForm((prev) => ({ ...prev, id: e.target.value }));
                        }}
                        placeholder="linux-box"
                        required
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                      />
                    </div>

                    <div>
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        Port
                      </label>
                      <input
                        type="number"
                        value={sshForm.port}
                        onChange={(e) =>
                          setSshForm((prev) => ({
                            ...prev,
                            port: Number(e.target.value) || 22,
                          }))
                        }
                        min={1}
                        max={65535}
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                      />
                    </div>
                  </div>

                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <div className="sm:col-span-2">
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        Hostname / IP
                      </label>
                      <input
                        type="text"
                        value={sshForm.host}
                        onChange={(e) =>
                          setSshForm((prev) => ({
                            ...prev,
                            host: e.target.value,
                          }))
                        }
                        placeholder="192.168.1.50 or dev.example.com"
                        required
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                      />
                    </div>

                    <div>
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        SSH User
                      </label>
                      <input
                        type="text"
                        value={sshForm.user}
                        onChange={(e) =>
                          setSshForm((prev) => ({
                            ...prev,
                            user: e.target.value,
                          }))
                        }
                        placeholder="ubuntu"
                        required
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                      />
                    </div>
                  </div>

                  <div className="space-y-3">
                    <div className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-2.5">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div>
                          <label className="block text-[11px] font-medium text-[#d1d5db]">
                            Private Key / AWS <code className="font-mono text-[#38bdf8]">.pem</code> Permission File
                          </label>
                          <p className="text-[10px] text-[#6b7280]">
                            Uploaded keys are saved permanently in{' '}
                            <code className="font-mono">~/.harness/ssh_keys/</code>{' '}
                            with strict <code className="font-mono">chmod 600</code> permissions.
                          </p>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={sshKeyBusy}
                            onClick={() => void handlePickAndImportSshKey()}
                            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#3b82f6]/15 hover:bg-[#3b82f6]/25 border border-[#3b82f6]/45 text-[11px] font-medium text-[#93c5fd] hover:text-white cursor-pointer disabled:opacity-50"
                          >
                            <Upload className="w-3 h-3" />
                            {sshKeyBusy ? 'Uploading…' : 'Upload .pem File'}
                          </button>
                          <label className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[11px] text-[#d1d5db] hover:text-white cursor-pointer">
                            <span>Browse</span>
                            <input
                              type="file"
                              accept=".pem,.key,.ppk,*"
                              onChange={(e) => void handleUploadSshKeyFileInput(e)}
                              className="hidden"
                            />
                          </label>
                        </div>
                      </div>

                      <input
                        type="text"
                        value={sshForm.key_path ?? ''}
                        onChange={(e) =>
                          setSshForm((prev) => ({
                            ...prev,
                            key_path: e.target.value || null,
                          }))
                        }
                        placeholder="~/.harness/ssh_keys/aws-key.pem or ~/.ssh/id_ed25519"
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                      />

                      {sshKeyNotice && (
                        <div className="text-[11px] text-[#34d399]">
                          {sshKeyNotice}
                        </div>
                      )}
                      {sshKeyError && (
                        <div className="text-[11px] text-[#fca5a5]">
                          {sshKeyError}
                        </div>
                      )}

                      {storedSshKeys.length > 0 && (
                        <div className="pt-1 space-y-1">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                            Stored Keys ({storedSshKeys.length}) — click to select
                          </div>
                          <div className="flex flex-wrap gap-1.5">
                            {storedSshKeys.map((k) => {
                              const selected = sshForm.key_path === k.path;
                              return (
                                <div
                                  key={k.name}
                                  className={`inline-flex items-center gap-1 rounded-md border text-[11px] font-mono ${
                                    selected
                                      ? 'bg-[#10b981]/15 border-[#10b981]/50 text-[#34d399]'
                                      : 'bg-[#1a1e26] border-[#232730] text-[#d1d5db]'
                                  }`}
                                >
                                  <button
                                    type="button"
                                    onClick={() =>
                                      setSshForm((prev) => ({
                                        ...prev,
                                        key_path: k.path,
                                      }))
                                    }
                                    title={k.path}
                                    className="inline-flex items-center gap-1 px-2 py-1 hover:text-white cursor-pointer"
                                  >
                                    <KeyRound className="w-3 h-3 shrink-0" />
                                    <span>{k.name}</span>
                                  </button>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      void handleDeleteStoredSshKey(k.name)
                                    }
                                    title={`Delete stored key ${k.name}`}
                                    className="pr-1.5 text-[#6b7280] hover:text-[#f87171] cursor-pointer"
                                  >
                                    <Trash2 className="w-3 h-3" />
                                  </button>
                                </div>
                              );
                            })}
                          </div>
                        </div>
                      )}
                    </div>

                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          Remote Workdir
                        </label>
                        <input
                          type="text"
                          value={sshForm.remote_workdir}
                          onChange={(e) =>
                            setSshForm((prev) => ({
                              ...prev,
                              remote_workdir: e.target.value,
                            }))
                          }
                          placeholder="~/projects/app"
                          required
                          className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                        />
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          Remote Profiles Root
                        </label>
                        <input
                          type="text"
                          value={sshForm.remote_profiles_root}
                          onChange={(e) =>
                            setSshForm((prev) => ({
                              ...prev,
                              remote_profiles_root: e.target.value,
                            }))
                          }
                          placeholder="~/.harness/profiles"
                          required
                          className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                        />
                      </div>
                    </div>
                  </div>

                  <div className="flex justify-end pt-1">
                    <button
                      type="submit"
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] text-xs font-semibold text-white cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      {editingSshId ? 'Update SSH Host' : 'Add SSH Host'}
                    </button>
                  </div>
                </form>
              </section>
            )}

            {/* TAB 4: ACCOUNTS & PROVIDERS */}
            {activeTab === 'providers' && (
              <section className="space-y-6">
                <div>
                  <h2 className="text-base font-semibold text-white">
                    Accounts & Providers
                  </h2>
                  <p className="text-xs text-[#9ca3af] mt-0.5">
                    Manage local CLI agents, OpenAI-compatible Custom APIs,
                    persistent Web Research Browsers, and isolated account
                    profiles.
                  </p>
                </div>

                {/* Card 1: CLI Providers */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                        <Terminal className="w-4 h-4 text-[#3b82f6]" />
                        CLI Providers
                      </h3>
                      <p className="text-xs text-[#9ca3af] mt-0.5">
                        All CLI agents share one unified PTY runner configured
                        declaratively via ProviderConfig.
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => setAddingProvider((v) => !v)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] text-xs font-semibold text-white cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      Add CLI Provider
                    </button>
                  </div>

                  {addingProvider && (
                    <form
                      onSubmit={(e) => void handleRegisterProviderSubmit(e)}
                      className="p-3.5 rounded-lg bg-[#0d0f12] border border-[#3b82f6]/45 space-y-3"
                    >
                      <div className="text-xs font-semibold text-white">
                        Register Custom CLI Provider
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Provider ID
                          </label>
                          <input
                            type="text"
                            value={provId}
                            onChange={(e) => setProvId(e.target.value)}
                            placeholder="aider"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Display Name
                          </label>
                          <input
                            type="text"
                            value={provDisplayName}
                            onChange={(e) => setProvDisplayName(e.target.value)}
                            placeholder="Aider CLI"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Binary Command
                          </label>
                          <input
                            type="text"
                            value={provBinary}
                            onChange={(e) => setProvBinary(e.target.value)}
                            placeholder="aider"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                          />
                        </div>
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Default Args (space-separated)
                          </label>
                          <input
                            type="text"
                            value={provDefaultArgs}
                            onChange={(e) => setProvDefaultArgs(e.target.value)}
                            placeholder="--no-auto-commits --dark-mode"
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Isolated Profile Env Key
                          </label>
                          <input
                            type="text"
                            value={provEnvKey}
                            onChange={(e) => setProvEnvKey(e.target.value)}
                            placeholder="AIDER_HOME"
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
                          />
                        </div>
                      </div>

                      {provError && (
                        <div className="text-xs text-[#fbbf24] font-mono">
                          {provError}
                        </div>
                      )}

                      <div className="flex justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => setAddingProvider(false)}
                          className="px-3 py-1.5 rounded text-xs text-[#9ca3af] hover:text-white cursor-pointer"
                        >
                          Cancel
                        </button>
                        <button
                          type="submit"
                          disabled={provBusy}
                          className="px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                        >
                          {provBusy ? 'Registering…' : 'Register Provider'}
                        </button>
                      </div>
                    </form>
                  )}

                  <div className="rounded-lg bg-[#0d0f12] border border-[#232730] overflow-hidden">
                    <table className="w-full text-left border-collapse text-xs">
                      <thead>
                        <tr className="border-b border-[#232730] bg-[#1a1e26]/70 text-[10px] uppercase tracking-wider text-[#9ca3af]">
                          <th className="px-3.5 py-2">Provider</th>
                          <th className="px-3.5 py-2">Target ID</th>
                          <th className="px-3.5 py-2">Binary</th>
                          <th className="px-3.5 py-2">Env Config Key</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[#232730]">
                        {groupedProviders.cli.map((p) => (
                          <tr key={p.id} className="hover:bg-[#1a1e26]/40">
                            <td className="px-3.5 py-2 font-medium text-white">
                              <span className="inline-flex items-center gap-1.5">
                                <Terminal className="w-3.5 h-3.5 text-[#3b82f6]" />
                                {p.display_name}
                              </span>
                            </td>
                            <td className="px-3.5 py-2 font-mono text-[#60a5fa]">
                              {p.target_id}
                            </td>
                            <td className="px-3.5 py-2 font-mono text-[#d1d5db]">
                              {p.binary ?? '—'}
                            </td>
                            <td className="px-3.5 py-2 font-mono text-[#9ca3af]">
                              {p.env_config_key}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>

                {/* Card 2: Custom API Providers */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                        <Zap className="w-4 h-4 text-[#c084fc]" />
                        Custom API Providers
                      </h3>
                      <p className="text-xs text-[#9ca3af] mt-0.5">
                        Route tasks directly to OpenRouter, DeepSeek, Groq,
                        OpenAI, or any OpenAI-compatible endpoint (
                        <code className="font-mono text-[#c084fc]">api:*</code>
                        ).
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setAddingApi((v) => !v);
                        setApiError(null);
                      }}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#a855f7] hover:bg-[#9333ea] text-xs font-semibold text-white cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      Add Custom API
                    </button>
                  </div>

                  {addingApi && (
                    <form
                      onSubmit={(e) => void handleRegisterApiSubmit(e)}
                      className="p-3.5 rounded-lg bg-[#0d0f12] border border-[#a855f7]/45 space-y-3"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-white">
                          Register Custom API Provider
                        </span>
                        <div className="flex flex-wrap items-center gap-1.5">
                          {(
                            [
                              'openrouter',
                              'deepseek',
                              'groq',
                              'openai',
                              'custom',
                            ] as const
                          ).map((presetKey) => (
                            <button
                              key={presetKey}
                              type="button"
                              onClick={() => applyCustomApiPreset(presetKey)}
                              className={`px-2.5 py-1 rounded-md text-[11px] font-medium border cursor-pointer transition-colors ${
                                apiPreset === presetKey
                                  ? 'bg-[#a855f7]/20 border-[#a855f7]/55 text-[#e9d5ff]'
                                  : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                              }`}
                            >
                              {CUSTOM_API_PRESETS[presetKey].label}
                            </button>
                          ))}
                        </div>
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Provider ID (slug)
                          </label>
                          <input
                            type="text"
                            value={apiId}
                            onChange={(e) => setApiId(e.target.value)}
                            placeholder="openrouter"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Display Name
                          </label>
                          <input
                            type="text"
                            value={apiDisplayName}
                            onChange={(e) => setApiDisplayName(e.target.value)}
                            placeholder="OpenRouter"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs text-white"
                          />
                        </div>
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Base URL
                          </label>
                          <input
                            type="text"
                            value={apiBaseUrl}
                            onChange={(e) => setApiBaseUrl(e.target.value)}
                            placeholder="https://openrouter.ai/api/v1"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Model Name
                          </label>
                          <input
                            type="text"
                            value={apiModel}
                            onChange={(e) => setApiModel(e.target.value)}
                            placeholder="anthropic/claude-3.5-sonnet"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                          />
                        </div>
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          API Key
                        </label>
                        <div className="relative">
                          <input
                            type={showCustomApiKey ? 'text' : 'password'}
                            value={apiKey}
                            onChange={(e) => setApiKey(e.target.value)}
                            placeholder="sk-..."
                            required
                            className="w-full pl-2.5 pr-9 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                          />
                          <button
                            type="button"
                            onClick={() => setShowCustomApiKey((v) => !v)}
                            className="absolute right-2 top-1/2 -translate-y-1/2 text-[#9ca3af] hover:text-white cursor-pointer"
                            title={
                              showCustomApiKey ? 'Hide API Key' : 'Show API Key'
                            }
                          >
                            {showCustomApiKey ? (
                              <EyeOff className="w-3.5 h-3.5" />
                            ) : (
                              <Eye className="w-3.5 h-3.5" />
                            )}
                          </button>
                        </div>
                      </div>

                      <div>
                        <label className="block text-[11px] text-[#9ca3af] mb-1">
                          System Prompt{' '}
                          <span className="text-[#6b7280]">(optional)</span>
                        </label>
                        <textarea
                          value={apiSystemPrompt}
                          onChange={(e) => setApiSystemPrompt(e.target.value)}
                          rows={2}
                          placeholder="Optional system instruction prepended to API requests..."
                          className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white resize-y"
                        />
                      </div>

                      <div className="flex justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => setAddingApi(false)}
                          className="px-3 py-1.5 rounded text-xs text-[#9ca3af] hover:text-white cursor-pointer"
                        >
                          Cancel
                        </button>
                        <button
                          type="submit"
                          disabled={apiBusy}
                          className="px-3.5 py-1.5 rounded-md bg-[#a855f7] hover:bg-[#9333ea] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                        >
                          {apiBusy ? 'Registering…' : 'Register Custom API'}
                        </button>
                      </div>
                    </form>
                  )}

                  {apiError && (
                    <div className="text-xs text-[#fbbf24] font-mono">
                      {apiError}
                    </div>
                  )}

                  {mergedApiProviders.length === 0 ? (
                    <div className="px-3 py-3 rounded-lg bg-[#0d0f12] border border-[#232730] text-xs text-[#6b7280]">
                      No Custom API providers configured yet. Click{' '}
                      <span className="text-[#d1d5db]">+ Add Custom API</span> to
                      add OpenRouter, DeepSeek, Groq, OpenAI, or any
                      OpenAI-compatible endpoint.
                    </div>
                  ) : (
                    <div className="space-y-2">
                      {mergedApiProviders.map((api) => {
                        const isReplacing =
                          replacingApiKeyId === api.secretRef;
                        const secretBusy = apiSecretBusyRef === api.secretRef;
                        return (
                          <div
                            key={api.id}
                            className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-2.5"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-3">
                              <div className="min-w-0 space-y-0.5">
                                <div className="flex flex-wrap items-center gap-2">
                                  <Cpu className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
                                  <span className="text-xs font-semibold text-white">
                                    {api.displayName}
                                  </span>
                                  <span className="px-1.5 py-0.2 rounded bg-[#a855f7]/15 border border-[#a855f7]/35 text-[10px] font-mono text-[#e9d5ff]">
                                    {api.targetId}
                                  </span>
                                  {api.model && (
                                    <span className="px-1.5 py-0.2 rounded bg-[#1a1e26] border border-[#232730] text-[10px] font-mono text-[#7dd3fc]">
                                      {api.model}
                                    </span>
                                  )}
                                  {api.hasKey ? (
                                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#10b981]/15 border border-[#10b981]/30 text-[10px] text-[#34d399]">
                                      <CheckCircle2 className="w-2.5 h-2.5" />
                                      Configured (
                                      {api.secretMeta?.masked_hint ?? '••••'}) ·{' '}
                                      {formatSecretBackend(
                                        api.secretMeta?.backend ?? 'vault'
                                      )}
                                    </span>
                                  ) : (
                                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/35 text-[10px] text-[#fbbf24]">
                                      Key not configured
                                    </span>
                                  )}
                                </div>
                                {api.baseUrl && (
                                  <div className="text-[11px] font-mono text-[#6b7280] truncate">
                                    {api.baseUrl}
                                  </div>
                                )}
                              </div>

                              <div className="flex items-center gap-1.5 shrink-0">
                                <button
                                  type="button"
                                  disabled={secretBusy}
                                  onClick={() => {
                                    if (isReplacing) {
                                      setReplacingApiKeyId(null);
                                      setReplaceApiKeyValue('');
                                      setShowReplaceApiKey(false);
                                    } else {
                                      setReplacingApiKeyId(api.secretRef);
                                      setReplaceApiKeyValue('');
                                      setShowReplaceApiKey(false);
                                    }
                                  }}
                                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[11px] text-[#d1d5db] hover:text-white cursor-pointer disabled:opacity-50"
                                >
                                  <KeyRound className="w-3 h-3 text-[#c084fc]" />
                                  {isReplacing
                                    ? 'Cancel'
                                    : api.hasKey
                                      ? 'Replace Key'
                                      : 'Set Key'}
                                </button>

                                {api.hasKey && (
                                  <button
                                    type="button"
                                    disabled={secretBusy}
                                    onClick={() =>
                                      void handleClearApiSecret(api.secretRef)
                                    }
                                    title="Clear stored API key"
                                    className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[#1a1e26] hover:bg-[#f59e0b]/15 border border-[#232730] hover:border-[#f59e0b]/40 text-[11px] text-[#9ca3af] hover:text-[#fbbf24] cursor-pointer disabled:opacity-50"
                                  >
                                    Clear Key
                                  </button>
                                )}

                                <button
                                  type="button"
                                  disabled={apiRemovingId === api.id}
                                  onClick={() => void handleRemoveApi(api.id)}
                                  title="Remove Custom API provider"
                                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-[11px] text-[#9ca3af] hover:text-[#f87171] cursor-pointer disabled:opacity-50"
                                >
                                  <Trash2 className="w-3.5 h-3.5" />
                                  {apiRemovingId === api.id
                                    ? 'Removing…'
                                    : 'Remove'}
                                </button>
                              </div>
                            </div>

                            {isReplacing && (
                              <form
                                onSubmit={(e) =>
                                  void handleReplaceApiSecret(e, api.secretRef)
                                }
                                className="pt-2 border-t border-[#232730] flex flex-wrap items-center gap-2"
                              >
                                <div className="relative flex-1 min-w-[200px]">
                                  <input
                                    type={
                                      showReplaceApiKey ? 'text' : 'password'
                                    }
                                    value={replaceApiKeyValue}
                                    onChange={(e) =>
                                      setReplaceApiKeyValue(e.target.value)
                                    }
                                    placeholder="Paste new API key (sk-...)"
                                    autoFocus
                                    className="w-full pl-2.5 pr-8 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#a855f7] outline-none text-xs font-mono text-white"
                                  />
                                  <button
                                    type="button"
                                    onClick={() =>
                                      setShowReplaceApiKey((v) => !v)
                                    }
                                    className="absolute right-2 top-1/2 -translate-y-1/2 text-[#9ca3af] hover:text-white cursor-pointer"
                                    title={
                                      showReplaceApiKey
                                        ? 'Hide API key'
                                        : 'Show API key'
                                    }
                                  >
                                    {showReplaceApiKey ? (
                                      <EyeOff className="w-3.5 h-3.5" />
                                    ) : (
                                      <Eye className="w-3.5 h-3.5" />
                                    )}
                                  </button>
                                </div>
                                <button
                                  type="submit"
                                  disabled={
                                    secretBusy || !replaceApiKeyValue.trim()
                                  }
                                  className="px-3 py-1.5 rounded-md bg-[#a855f7] hover:bg-[#9333ea] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                                >
                                  {secretBusy ? 'Saving…' : 'Save Key'}
                                </button>
                              </form>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Card 3: Web Research Browsers (Persistent Login) */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                        <Globe className="w-4 h-4 text-[#38bdf8]" />
                        Web Research Browsers (Persistent Login)
                      </h3>
                      <p className="text-xs text-[#9ca3af] mt-0.5">
                        Open any persistent WebView2 research browser to sign in
                        and save cookies per account, or register custom web AI
                        URLs.
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setAddingBrowser((v) => !v);
                        setBrowserError(null);
                      }}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#0284c7] hover:bg-[#0369a1] text-xs font-semibold text-white cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      Add Web Browser
                    </button>
                  </div>

                  {addingBrowser && (
                    <form
                      onSubmit={(e) => void handleRegisterBrowserSubmit(e)}
                      className="p-3.5 rounded-lg bg-[#0d0f12] border border-[#38bdf8]/45 space-y-3"
                    >
                      <div className="text-xs font-semibold text-white">
                        Register Custom Web Research Browser
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Browser ID (slug)
                          </label>
                          <input
                            type="text"
                            value={browserId}
                            onChange={(e) => setBrowserId(e.target.value)}
                            placeholder="grok"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#38bdf8] outline-none text-xs font-mono text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Display Name
                          </label>
                          <input
                            type="text"
                            value={browserDisplayName}
                            onChange={(e) =>
                              setBrowserDisplayName(e.target.value)
                            }
                            placeholder="Grok Web"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#38bdf8] outline-none text-xs text-white"
                          />
                        </div>
                        <div>
                          <label className="block text-[11px] text-[#9ca3af] mb-1">
                            Target URL
                          </label>
                          <input
                            type="url"
                            value={browserTargetUrl}
                            onChange={(e) =>
                              setBrowserTargetUrl(e.target.value)
                            }
                            placeholder="https://grok.com"
                            required
                            className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#38bdf8] outline-none text-xs font-mono text-white"
                          />
                        </div>
                      </div>

                      <div className="flex justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => setAddingBrowser(false)}
                          className="px-3 py-1.5 rounded text-xs text-[#9ca3af] hover:text-white cursor-pointer"
                        >
                          Cancel
                        </button>
                        <button
                          type="submit"
                          disabled={browserBusy}
                          className="px-3.5 py-1.5 rounded-md bg-[#0284c7] hover:bg-[#0369a1] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                        >
                          {browserBusy ? 'Registering…' : 'Register Browser'}
                        </button>
                      </div>
                    </form>
                  )}

                  {browserError && (
                    <div className="text-xs text-[#fbbf24] font-mono">
                      {browserError}
                    </div>
                  )}

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                    {groupedProviders.browser.map((p) => {
                      const customMatch = (
                        draft.custom_browser_providers ?? []
                      ).find(
                        (cb) =>
                          cb.id === p.id ||
                          `browser:${cb.id}` === p.id ||
                          `browser:${cb.id}` === p.target_id
                      );
                      const opening =
                        browserOpeningKey === `provider:${p.id}`;
                      const targetUrl =
                        p.target_url ?? customMatch?.target_url ?? null;

                      return (
                        <div
                          key={p.target_id}
                          className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] flex items-center justify-between gap-2.5"
                        >
                          <div className="min-w-0">
                            <div className="flex items-center gap-1.5">
                              <Globe className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
                              <span className="text-xs font-semibold text-white truncate">
                                {p.display_name}
                              </span>
                              {customMatch && (
                                <span className="px-1.5 py-0.2 rounded bg-[#38bdf8]/15 border border-[#38bdf8]/35 text-[9px] font-mono text-[#7dd3fc]">
                                  Custom
                                </span>
                              )}
                            </div>
                            <div className="text-[10px] font-mono text-[#6b7280] mt-0.5 truncate">
                              {p.target_id}
                              {targetUrl ? ` • ${targetUrl}` : ''}
                            </div>
                          </div>

                          <div className="flex items-center gap-1.5 shrink-0">
                            <button
                              type="button"
                              disabled={opening}
                              onClick={() =>
                                void handleOpenBrowserLogin(p.id, null)
                              }
                              title="Open browser session to sign in & persist cookies"
                              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[#38bdf8]/15 hover:bg-[#38bdf8]/25 border border-[#38bdf8]/40 text-[11px] font-medium text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
                            >
                              <ExternalLink className="w-3 h-3" />
                              {opening ? 'Opening…' : 'Sign In / Open'}
                            </button>

                            {customMatch && (
                              <button
                                type="button"
                                disabled={browserRemovingId === customMatch.id}
                                onClick={() =>
                                  void handleRemoveBrowser(customMatch.id)
                                }
                                title="Remove custom web browser"
                                className="p-1.5 rounded-md bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-[#9ca3af] hover:text-[#f87171] cursor-pointer disabled:opacity-50"
                              >
                                <Trash2 className="w-3.5 h-3.5" />
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Card 4: Isolated Account Profiles Management */}
                <div className="p-4 rounded-xl bg-[#13161b] border border-[#232730] space-y-3.5">
                  <div>
                    <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                      <KeyRound className="w-4 h-4 text-[#10b981]" />
                      Isolated Account Profiles
                    </h3>
                    <p className="text-xs text-[#9ca3af] mt-0.5">
                      Each profile receives an isolated config or browser
                      session directory so rate-limited accounts can switch
                      cleanly mid-session.
                    </p>
                  </div>

                  <form
                    onSubmit={(e) => void handleCreateAccountSubmit(e)}
                    className="p-3.5 rounded-lg bg-[#0d0f12] border border-[#232730] flex flex-wrap items-end gap-3"
                  >
                    <div className="w-56">
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        Provider
                      </label>
                      <select
                        value={newAcctProvider}
                        onChange={(e) => setNewAcctProvider(e.target.value)}
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white"
                      >
                        {groupedProviders.cli.length > 0 && (
                          <optgroup label="CLI Agents">
                            {groupedProviders.cli.map((p) => (
                              <option key={p.id} value={p.id}>
                                {p.display_name} ({p.id})
                              </option>
                            ))}
                          </optgroup>
                        )}
                        {groupedProviders.api.length > 0 && (
                          <optgroup label="Custom APIs">
                            {groupedProviders.api.map((p) => (
                              <option key={p.id} value={p.id}>
                                {p.display_name} ({p.id})
                              </option>
                            ))}
                          </optgroup>
                        )}
                        {groupedProviders.browser.length > 0 && (
                          <optgroup label="Web Research Browsers">
                            {groupedProviders.browser.map((p) => (
                              <option key={p.id} value={p.id}>
                                {p.display_name} ({p.id})
                              </option>
                            ))}
                          </optgroup>
                        )}
                      </select>
                    </div>
                    <div className="flex-1 min-w-[180px]">
                      <label className="block text-[11px] text-[#9ca3af] mb-1">
                        New Account Profile Label
                      </label>
                      <input
                        type="text"
                        value={newAcctLabel}
                        onChange={(e) => setNewAcctLabel(e.target.value)}
                        placeholder="work-2 or team-alpha"
                        className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white"
                      />
                    </div>
                    <button
                      type="submit"
                      disabled={acctBusy || !newAcctLabel.trim()}
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                    >
                      <UserPlus className="w-3.5 h-3.5" />
                      {acctBusy ? 'Creating…' : 'Create Profile'}
                    </button>
                  </form>

                  {acctError && (
                    <div className="text-xs text-[#fbbf24] font-mono">
                      {acctError}
                    </div>
                  )}

                  {profiles.length === 0 ? (
                    <div className="px-3 py-3 rounded-lg bg-[#0d0f12] border border-[#232730] text-xs text-[#6b7280]">
                      No isolated account profiles created yet.
                    </div>
                  ) : (
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                      {profiles.map((profile) => {
                        const isReady = profile.status === 'ready';
                        const isLimited = profile.status === 'rate_limited';
                        const isBrowser = isBrowserProfile(profile.provider_id);
                        const openingProfile =
                          browserOpeningKey === profile.id;
                        return (
                          <div
                            key={profile.id}
                            className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] flex items-center justify-between gap-2"
                          >
                            <div className="min-w-0">
                              <div className="flex items-center gap-1.5">
                                <span
                                  className={`w-2 h-2 rounded-full shrink-0 ${
                                    isReady
                                      ? 'bg-[#10b981]'
                                      : isLimited
                                        ? 'bg-[#f59e0b]'
                                        : 'bg-[#6b7280]'
                                  }`}
                                />
                                <span className="text-xs font-semibold text-white truncate">
                                  {profile.label}
                                </span>
                                <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#1a1e26] border border-[#232730] text-[#9ca3af] truncate">
                                  {profile.provider_id}
                                </span>
                              </div>
                              <div className="text-[10px] font-mono text-[#6b7280] mt-1 truncate">
                                {profile.config_dir}
                              </div>
                            </div>

                            <div className="flex items-center gap-1.5 shrink-0">
                              {isBrowser && (
                                <button
                                  type="button"
                                  disabled={openingProfile}
                                  onClick={() =>
                                    void handleOpenBrowserLogin(
                                      profile.provider_id,
                                      profile.id
                                    )
                                  }
                                  title="Open persistent browser window for this profile"
                                  className="inline-flex items-center gap-1 px-2 py-1 rounded bg-[#38bdf8]/15 hover:bg-[#38bdf8]/25 border border-[#38bdf8]/40 text-[11px] font-medium text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
                                >
                                  <ExternalLink className="w-3 h-3" />
                                  {openingProfile ? 'Opening…' : 'Open Login'}
                                </button>
                              )}

                              {!isReady ? (
                                <button
                                  type="button"
                                  disabled={resettingProfileId === profile.id}
                                  onClick={async () => {
                                    setResettingProfileId(profile.id);
                                    try {
                                      await onMarkProfileReady(profile.id);
                                    } finally {
                                      setResettingProfileId(null);
                                    }
                                  }}
                                  className="shrink-0 inline-flex items-center gap-1 px-2 py-1 rounded bg-[#f59e0b]/15 hover:bg-[#f59e0b]/25 border border-[#f59e0b]/40 text-[11px] font-medium text-[#fbbf24] cursor-pointer disabled:opacity-50"
                                >
                                  <RefreshCw
                                    className={`w-3 h-3 ${
                                      resettingProfileId === profile.id
                                        ? 'animate-spin'
                                        : ''
                                    }`}
                                  />
                                  Reset Ready
                                </button>
                              ) : (
                                <span className="text-[11px] font-medium text-[#34d399] shrink-0">
                                  Ready
                                </span>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </section>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
