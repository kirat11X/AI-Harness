import React, { useEffect, useState } from 'react';
import {
  Check,
  ChevronDown,
  ChevronUp,
  Cloud,
  Download,
  Eye,
  EyeOff,
  Mic,
  Plus,
  Trash2,
} from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import type {
  AppSettings,
  CustomVoiceApiConfig,
  SecretMetadata,
  VoiceApiProvider,
  VoiceModelCatalogItem,
  VoiceStatusInfo,
} from '../types/harness';

interface VoiceModelDropdownProps {
  settings: AppSettings;
  voiceStatus: VoiceStatusInfo;
  onSaveSettings: (next: AppSettings) => Promise<void>;
  align?: 'left' | 'right';
}

const VOICE_API_PRESETS: Record<
  Exclude<VoiceApiProvider, 'custom'>,
  { label: string; baseUrl: string; model: string }
> = {
  groq: {
    label: 'Groq Whisper',
    baseUrl: 'https://api.groq.com/openai/v1',
    model: 'whisper-large-v3-turbo',
  },
  openai: {
    label: 'OpenAI Whisper',
    baseUrl: 'https://api.openai.com/v1',
    model: 'whisper-1',
  },
  sarvam: {
    label: 'Sarvam AI (Hindi)',
    baseUrl: 'https://api.sarvam.ai/speech-to-text',
    model: 'saaras:v3',
  },
};

function slugifyId(input: string): string {
  return input
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

function activeVoiceLabel(
  settings: AppSettings,
  catalog: VoiceModelCatalogItem[]
): string {
  const v = settings.voice;
  if (v.engine === 'api') {
    const saved = (v.custom_voice_apis ?? []).find(
      (a) => a.id === v.active_voice_api_id
    );
    if (saved) return `API: ${saved.label}`;
    return `API: ${v.api_model || 'Custom STT'}`;
  }
  if (v.engine === 'moonshine') {
    return 'Moonshine Base EN';
  }
  const lowerPath = v.whisper_model_path.toLowerCase();
  const matched = catalog.find(
    (c) =>
      c.engine === 'whisper_large' &&
      lowerPath.endsWith(
        c.local_path.split(/[\\/]/).pop()?.toLowerCase() ?? '___'
      )
  );
  if (matched) return matched.label;
  return v.whisper_model_path.split(/[\\/]/).pop() || 'Whisper Local';
}

export const VoiceModelDropdown: React.FC<VoiceModelDropdownProps> = ({
  settings,
  voiceStatus,
  onSaveSettings,
  align = 'left',
}) => {
  const [open, setOpen] = useState(false);
  const [catalog, setCatalog] = useState<VoiceModelCatalogItem[]>([]);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Add new persistent Cloud Voice API form state
  const [showAddForm, setShowAddForm] = useState(false);
  const [apiLabel, setApiLabel] = useState(VOICE_API_PRESETS.groq.label);
  const [apiProvider, setApiProvider] = useState<VoiceApiProvider>('groq');
  const [apiBaseUrl, setApiBaseUrl] = useState(VOICE_API_PRESETS.groq.baseUrl);
  const [apiModel, setApiModel] = useState(VOICE_API_PRESETS.groq.model);
  const [apiKey, setApiKey] = useState('');
  const [showKey, setShowKey] = useState(false);
  const [secretMetaByRef, setSecretMetaByRef] = useState<
    Record<string, SecretMetadata>
  >({});

  const savedApis = settings.voice.custom_voice_apis ?? [];

  const loadSecretMetadata = async (apis: CustomVoiceApiConfig[]) => {
    const refs = Array.from(
      new Set(apis.map((a) => a.secret_ref ?? `voice:custom:${a.id}`))
    );
    if (refs.length === 0) return;
    const entries = await Promise.all(
      refs.map(async (refId) => {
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
      for (const entry of entries) {
        if (entry) next[entry[0]] = entry[1];
      }
      return next;
    });
  };

  const loadCatalog = async () => {
    try {
      const list = await tauriApi.listVoiceModels();
      setCatalog(list);
    } catch {
      // Non-fatal in browser preview
    }
  };

  useEffect(() => {
    void loadCatalog();
    void loadSecretMetadata(savedApis);
  }, [settings.voice.engine, settings.voice.whisper_model_path, savedApis]);

  useEffect(() => {
    if (open) {
      void loadCatalog();
      void loadSecretMetadata(savedApis);
      setError(null);
    }
  }, [open]);

  const handleSelectLocalModel = async (item: VoiceModelCatalogItem) => {
    setSaving(true);
    setError(null);
    try {
      const next: AppSettings = {
        ...settings,
        voice:
          item.engine === 'moonshine'
            ? {
                ...settings.voice,
                engine: 'moonshine',
                moonshine_model_dir: item.local_path,
                moonshine_arch: 'base',
              }
            : {
                ...settings.voice,
                engine: 'whisper_large',
                whisper_model_path: item.local_path,
              },
      };
      await onSaveSettings(next);
      setShowAddForm(false);
      setOpen(false);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDownloadModel = async (item: VoiceModelCatalogItem) => {
    setDownloadingId(item.id);
    setError(null);
    try {
      await tauriApi.downloadVoiceModel(item.id);
      await loadCatalog();
      await handleSelectLocalModel(item);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setDownloadingId(null);
    }
  };

  const handleSelectSavedApi = async (api: CustomVoiceApiConfig) => {
    setSaving(true);
    setError(null);
    try {
      const secretRef = api.secret_ref ?? `voice:custom:${api.id}`;
      const next: AppSettings = {
        ...settings,
        voice: {
          ...settings.voice,
          engine: 'api',
          active_voice_api_id: api.id,
          api_provider: api.provider,
          api_base_url: api.base_url,
          api_model: api.model,
          api_key: '',
          api_secret_ref: secretRef,
        },
      };
      await onSaveSettings(next);
      setShowAddForm(false);
      setOpen(false);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteSavedApi = async (apiId: string) => {
    setSaving(true);
    setError(null);
    try {
      const targetApi = savedApis.find((a) => a.id === apiId);
      const deletedRef = targetApi?.secret_ref ?? `voice:custom:${apiId}`;
      const remaining = savedApis.filter((a) => a.id !== apiId);
      const deletingActive =
        settings.voice.engine === 'api' &&
        settings.voice.active_voice_api_id === apiId;
      const fallbackApi = remaining[0] ?? null;

      await tauriApi.deleteSecret(deletedRef).catch(() => {});

      const next: AppSettings = {
        ...settings,
        voice: deletingActive
          ? fallbackApi
            ? {
                ...settings.voice,
                engine: 'api',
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
                ...settings.voice,
                engine: 'moonshine',
                custom_voice_apis: remaining,
                active_voice_api_id: null,
                api_key: '',
                api_secret_ref: null,
              }
          : {
              ...settings.voice,
              custom_voice_apis: remaining,
            },
      };
      await onSaveSettings(next);
      await loadSecretMetadata(remaining);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handlePresetClick = (preset: VoiceApiProvider) => {
    setApiProvider(preset);
    if (preset !== 'custom') {
      setApiLabel(VOICE_API_PRESETS[preset].label);
      setApiBaseUrl(VOICE_API_PRESETS[preset].baseUrl);
      setApiModel(VOICE_API_PRESETS[preset].model);
    } else {
      setApiLabel('');
    }
  };

  const handleAddApi = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanLabel = apiLabel.trim() || apiModel.trim() || 'Custom Voice API';
    if (!apiKey.trim()) {
      setError('Please paste your Voice STT API key.');
      return;
    }
    if (!apiBaseUrl.trim() || !apiModel.trim()) {
      setError('Base URL and Model name are required.');
      return;
    }

    const baseId = slugifyId(cleanLabel) || 'voice-api';
    let id = baseId;
    let suffix = 2;
    while (savedApis.some((a) => a.id === id)) {
      id = `${baseId}-${suffix++}`;
    }

    const secretRef = `voice:custom:${id}`;
    const created: CustomVoiceApiConfig = {
      id,
      label: cleanLabel,
      provider: apiProvider,
      base_url: apiBaseUrl.trim(),
      model: apiModel.trim(),
      api_key: '',
      secret_ref: secretRef,
    };

    setSaving(true);
    setError(null);
    try {
      const meta = await tauriApi.setSecret(secretRef, apiKey.trim());
      setSecretMetaByRef((prev) => ({ ...prev, [secretRef]: meta }));
      const next: AppSettings = {
        ...settings,
        voice: {
          ...settings.voice,
          engine: 'api',
          custom_voice_apis: [...savedApis, created],
          active_voice_api_id: created.id,
          api_provider: created.provider,
          api_base_url: created.base_url,
          api_model: created.model,
          api_key: '',
          api_secret_ref: secretRef,
        },
      };
      await onSaveSettings(next);
      setApiKey('');
      setShowAddForm(false);
      setOpen(false);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleSelectLanguage = async (lang: string | null) => {
    setSaving(true);
    setError(null);
    try {
      await onSaveSettings({
        ...settings,
        voice: {
          ...settings.voice,
          language: lang,
        },
      });
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const currentLabel = activeVoiceLabel(settings, catalog);

  return (
    <div className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        title="Select Voice-to-Text (STT) model or add persistent Cloud Voice APIs"
        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#202530] border border-[#232730] text-xs text-[#d1d5db] hover:text-white transition-colors cursor-pointer"
      >
        <span
          className={`w-1.5 h-1.5 rounded-full shrink-0 ${
            voiceStatus.ready ? 'bg-[#10b981]' : 'bg-[#f59e0b]'
          }`}
        />
        <Mic className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
        <span className="truncate max-w-[165px]">{currentLabel}</span>
        {open ? (
          <ChevronUp className="w-3 h-3 text-[#9ca3af] shrink-0" />
        ) : (
          <ChevronDown className="w-3 h-3 text-[#9ca3af] shrink-0" />
        )}
      </button>

      {open && (
        <>
          <div className="fixed inset-0 z-20" onClick={() => setOpen(false)} />
          <div
            className={`absolute ${
              align === 'right' ? 'right-0' : 'left-0'
            } mt-1.5 w-80 z-30 rounded-xl bg-[#1a1e26] border border-[#232730] shadow-2xl p-2.5 space-y-2.5 max-h-[80vh] overflow-y-auto`}
          >
            {/* Local Open-Source Models */}
            <div className="space-y-1">
              <div className="px-1 text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                Local Open-Source STT Models
              </div>
              {catalog.map((item) => {
                const isSelected =
                  item.engine === 'moonshine'
                    ? settings.voice.engine === 'moonshine'
                    : settings.voice.engine === 'whisper_large' &&
                      settings.voice.whisper_model_path
                        .toLowerCase()
                        .endsWith(
                          item.local_path
                            .split(/[\\/]/)
                            .pop()
                            ?.toLowerCase() ?? '___'
                        );
                const isDownloading = downloadingId === item.id;
                return (
                  <div
                    key={item.id}
                    className={`flex items-center justify-between gap-2 px-2 py-1.5 rounded-md border transition-colors ${
                      isSelected
                        ? 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-white'
                        : 'bg-[#0d0f12]/60 border-transparent hover:border-[#232730] text-[#d1d5db]'
                    }`}
                  >
                    <button
                      type="button"
                      disabled={saving || !item.installed}
                      onClick={() => void handleSelectLocalModel(item)}
                      className="flex-1 min-w-0 text-left cursor-pointer disabled:cursor-not-allowed disabled:opacity-65"
                    >
                      <div className="flex items-center gap-1.5">
                        <span className="text-xs font-medium truncate">
                          {item.label}
                        </span>
                        <span className="text-[10px] font-mono text-[#9ca3af] shrink-0">
                          {item.size_label}
                        </span>
                      </div>
                      <div className="text-[10px] text-[#6b7280] truncate">
                        {item.ram_tier}
                      </div>
                    </button>

                    {item.installed ? (
                      isSelected ? (
                        <Check className="w-3.5 h-3.5 text-[#34d399] shrink-0" />
                      ) : (
                        <button
                          type="button"
                          disabled={saving}
                          onClick={() => void handleSelectLocalModel(item)}
                          className="px-2 py-0.5 rounded bg-[#13161b] hover:bg-[#232730] border border-[#232730] text-[10px] text-[#d1d5db] cursor-pointer shrink-0"
                        >
                          Use
                        </button>
                      )
                    ) : (
                      <button
                        type="button"
                        disabled={downloadingId !== null}
                        onClick={() => void handleDownloadModel(item)}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-[10px] font-medium text-white cursor-pointer shrink-0"
                      >
                        <Download className="w-2.5 h-2.5" />
                        {isDownloading ? 'Downloading…' : 'Download'}
                      </button>
                    )}
                  </div>
                );
              })}
            </div>

            {/* Quick Language Selector (Auto / English / Hindi) */}
            <div className="pt-2 border-t border-[#232730] space-y-1.5">
              <div className="px-1 text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                Dictation Language (Whisper / Sarvam)
              </div>
              <div className="grid grid-cols-3 gap-1">
                {(
                  [
                    { code: null, label: 'Auto' },
                    { code: 'en', label: 'English (en)' },
                    { code: 'hi', label: 'Hindi (hi)' },
                  ] as const
                ).map((opt) => {
                  const active =
                    (opt.code === null &&
                      (!settings.voice.language ||
                        settings.voice.language.toLowerCase() === 'auto')) ||
                    settings.voice.language?.toLowerCase() === opt.code;
                  return (
                    <button
                      key={opt.label}
                      type="button"
                      disabled={saving}
                      onClick={() => void handleSelectLanguage(opt.code)}
                      className={`py-1 px-1.5 rounded text-[11px] font-medium border cursor-pointer transition-colors ${
                        active
                          ? 'bg-[#10b981]/20 border-[#10b981]/50 text-[#34d399]'
                          : 'bg-[#0d0f12] border-[#232730] text-[#9ca3af] hover:text-white'
                      }`}
                    >
                      {opt.label}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Added Persistent Cloud Voice APIs ONLY */}
            <div className="pt-2 border-t border-[#232730] space-y-2">
              <div className="flex items-center justify-between px-1">
                <span className="inline-flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-[#c084fc]">
                  <Cloud className="w-3 h-3" />
                  Added Cloud APIs ({savedApis.length})
                </span>
                <button
                  type="button"
                  onClick={() => setShowAddForm((v) => !v)}
                  className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#a855f7]/15 hover:bg-[#a855f7]/25 border border-[#a855f7]/45 text-[11px] font-medium text-[#d8b4fe] hover:text-white cursor-pointer"
                  title="Add a new persistent Cloud Voice API (can be deleted anytime)"
                >
                  <Plus className="w-3 h-3" />
                  <span>{showAddForm ? 'Cancel' : 'Add API'}</span>
                </button>
              </div>

              {savedApis.length === 0 && !showAddForm ? (
                <div className="px-2 py-2 rounded-md bg-[#0d0f12]/60 border border-dashed border-[#232730] text-[11px] text-[#9ca3af]">
                  No Cloud Voice APIs added yet. Click <strong>+ Add API</strong>{' '}
                  to save one persistently.
                </div>
              ) : (
                <div className="space-y-1">
                  {savedApis.map((api) => {
                    const isSelected =
                      settings.voice.engine === 'api' &&
                      settings.voice.active_voice_api_id === api.id;
                    const secretRef =
                      api.secret_ref ?? `voice:custom:${api.id}`;
                    const meta = secretMetaByRef[secretRef];
                    return (
                      <div
                        key={api.id}
                        className={`flex items-center justify-between gap-2 px-2 py-1.5 rounded-md border transition-colors ${
                          isSelected
                            ? 'bg-[#a855f7]/18 border-[#a855f7]/55 text-white'
                            : 'bg-[#0d0f12]/60 border-transparent hover:border-[#232730] text-[#d1d5db]'
                        }`}
                      >
                        <button
                          type="button"
                          disabled={saving}
                          onClick={() => void handleSelectSavedApi(api)}
                          className="flex-1 min-w-0 text-left cursor-pointer"
                        >
                          <div className="text-xs font-medium truncate">
                            {api.label}
                          </div>
                          <div className="text-[10px] font-mono text-[#9ca3af] truncate">
                            {api.model}
                            {meta?.configured
                              ? ` · ${meta.masked_hint ?? '••••'}`
                              : ' · Key missing'}
                          </div>
                        </button>
                        <div className="flex items-center gap-1 shrink-0">
                          {isSelected && (
                            <Check className="w-3.5 h-3.5 text-[#c084fc]" />
                          )}
                          <button
                            type="button"
                            disabled={saving}
                            onClick={() => void handleDeleteSavedApi(api.id)}
                            title={`Delete ${api.label}`}
                            className="p-1 rounded text-[#6b7280] hover:text-[#f87171] hover:bg-[#ef4444]/10 cursor-pointer"
                          >
                            <Trash2 className="w-3 h-3" />
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}

              {showAddForm && (
                <form
                  onSubmit={(e) => void handleAddApi(e)}
                  className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#a855f7]/35 space-y-2"
                >
                  <div className="text-[10px] text-[#9ca3af]">
                    Saved persistently in Settings — delete anytime.
                  </div>

                  <div className="grid grid-cols-2 gap-1">
                    {(
                      [
                        { id: 'groq', label: 'Groq' },
                        { id: 'openai', label: 'OpenAI' },
                        { id: 'sarvam', label: 'Sarvam (Hindi)' },
                        { id: 'custom', label: 'Custom' },
                      ] as const
                    ).map((p) => (
                      <button
                        key={p.id}
                        type="button"
                        onClick={() => handlePresetClick(p.id)}
                        className={`py-1 rounded text-[11px] font-medium border cursor-pointer ${
                          apiProvider === p.id
                            ? 'bg-[#a855f7]/20 border-[#a855f7]/55 text-white'
                            : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                        }`}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>

                  <input
                    type="text"
                    value={apiLabel}
                    onChange={(e) => setApiLabel(e.target.value)}
                    placeholder="Display Name (e.g. My Sarvam Hindi)"
                    className="w-full px-2.5 py-1.5 rounded bg-[#13161b] border border-[#232730] focus:border-[#a855f7] outline-none text-[11px] text-white placeholder-[#6b7280]"
                  />

                  <div className="relative">
                    <input
                      type={showKey ? 'text' : 'password'}
                      value={apiKey}
                      onChange={(e) => setApiKey(e.target.value)}
                      placeholder="Paste Voice API key (gsk_..., sk-...)"
                      className="w-full pl-2.5 pr-8 py-1.5 rounded bg-[#13161b] border border-[#232730] focus:border-[#a855f7] outline-none text-[11px] font-mono text-white placeholder-[#6b7280]"
                    />
                    <button
                      type="button"
                      onClick={() => setShowKey((v) => !v)}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-[#9ca3af] hover:text-white cursor-pointer"
                    >
                      {showKey ? (
                        <EyeOff className="w-3.5 h-3.5" />
                      ) : (
                        <Eye className="w-3.5 h-3.5" />
                      )}
                    </button>
                  </div>

                  <input
                    type="text"
                    value={apiBaseUrl}
                    onChange={(e) => setApiBaseUrl(e.target.value)}
                    placeholder="https://api.groq.com/openai/v1"
                    className="w-full px-2.5 py-1.5 rounded bg-[#13161b] border border-[#232730] focus:border-[#3b82f6] outline-none text-[11px] font-mono text-white placeholder-[#6b7280]"
                  />

                  <input
                    type="text"
                    value={apiModel}
                    onChange={(e) => setApiModel(e.target.value)}
                    placeholder="whisper-large-v3-turbo / saaras:v3"
                    className="w-full px-2.5 py-1.5 rounded bg-[#13161b] border border-[#232730] focus:border-[#3b82f6] outline-none text-[11px] font-mono text-white placeholder-[#6b7280]"
                  />

                  <button
                    type="submit"
                    disabled={saving}
                    className="w-full inline-flex items-center justify-center gap-1 py-1.5 rounded bg-[#a855f7] hover:bg-[#9333ea] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                  >
                    <Plus className="w-3.5 h-3.5" />
                    {saving ? 'Saving…' : 'Add & Activate Voice API'}
                  </button>
                </form>
              )}
            </div>

            {error && (
              <div className="px-2.5 py-1.5 rounded bg-[#ef4444]/10 border border-[#ef4444]/40 text-[11px] text-[#fca5a5]">
                {error}
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
};
