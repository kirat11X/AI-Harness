import React, { useState } from 'react';
import { Cpu, Eye, EyeOff, KeyRound, Plus, X } from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import type { ApiProviderConfig } from '../types/harness';

interface QuickApiModalProps {
  isOpen: boolean;
  onClose: () => void;
  onSaveAndSelect: (config: ApiProviderConfig) => Promise<void>;
}

type PresetId = 'openai' | 'openrouter' | 'gemini' | 'deepseek' | 'groq' | 'custom';

const PRESETS: Record<
  PresetId,
  {
    label: string;
    id: string;
    displayName: string;
    baseUrl: string;
    model: string;
  }
> = {
  openai: {
    label: 'OpenAI',
    id: 'openai',
    displayName: 'OpenAI',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-4o',
  },
  openrouter: {
    label: 'OpenRouter',
    id: 'openrouter',
    displayName: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    model: 'anthropic/claude-3.5-sonnet',
  },
  gemini: {
    label: 'Gemini API',
    id: 'gemini-api',
    displayName: 'Gemini API',
    baseUrl: 'https://generativelanguage.googleapis.com/v1beta/openai',
    model: 'gemini-2.5-flash',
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
  custom: {
    label: 'Custom',
    id: '',
    displayName: '',
    baseUrl: '',
    model: '',
  },
};

function slugify(input: string): string {
  return input
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

export const QuickApiModal: React.FC<QuickApiModalProps> = ({
  isOpen,
  onClose,
  onSaveAndSelect,
}) => {
  const [preset, setPreset] = useState<PresetId>('openai');
  const [displayName, setDisplayName] = useState(PRESETS.openai.displayName);
  const [baseUrl, setBaseUrl] = useState(PRESETS.openai.baseUrl);
  const [model, setModel] = useState(PRESETS.openai.model);
  const [apiKey, setApiKey] = useState('');
  const [showKey, setShowKey] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!isOpen) return null;

  const applyPreset = (next: PresetId) => {
    setPreset(next);
    const p = PRESETS[next];
    setDisplayName(p.displayName);
    setBaseUrl(p.baseUrl);
    setModel(p.model);
    setError(null);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = displayName.trim();
    const cleanUrl = baseUrl.trim();
    const cleanModel = model.trim();
    const cleanKey = apiKey.trim();

    if (!cleanName || !cleanUrl || !cleanModel) {
      setError('Display Name, Base URL, and Model are required.');
      return;
    }
    if (!cleanKey) {
      setError('Please paste your API key.');
      return;
    }

    const id = slugify(preset !== 'custom' && cleanName === PRESETS[preset].displayName ? PRESETS[preset].id : cleanName) || `api-${Date.now()}`;
    const secretRef = `api:${id}`;

    setBusy(true);
    setError(null);
    try {
      await tauriApi.setSecret(secretRef, cleanKey);
      await onSaveAndSelect({
        id,
        display_name: cleanName,
        base_url: cleanUrl,
        model: cleanModel,
        api_key: '',
        secret_ref: secretRef,
        system_prompt: null,
      });
      setApiKey('');
      onClose();
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4">
      <div className="w-full max-w-lg rounded-xl bg-[#13161b] border border-[#232730] shadow-2xl overflow-hidden">
        <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Cpu className="w-4 h-4 text-[#c084fc]" />
            <h2 className="text-sm font-semibold text-white">
              Add Custom API Provider
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="p-1.5 rounded text-[#9ca3af] hover:text-white hover:bg-[#1a1e26] cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <form onSubmit={(e) => void handleSubmit(e)} className="p-4 space-y-4">
          <div className="space-y-1.5">
            <label className="block text-[11px] font-medium text-[#9ca3af]">
              Quick Preset
            </label>
            <div className="flex flex-wrap gap-1.5">
              {(Object.keys(PRESETS) as PresetId[]).map((pid) => (
                <button
                  key={pid}
                  type="button"
                  onClick={() => applyPreset(pid)}
                  className={`px-2.5 py-1 rounded-md text-xs font-medium border transition-colors cursor-pointer ${
                    preset === pid
                      ? 'bg-[#c084fc]/20 border-[#c084fc]/55 text-white'
                      : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                  }`}
                >
                  {PRESETS[pid].label}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-1">
            <label className="block text-[11px] font-medium text-[#9ca3af]">
              API Key
            </label>
            <div className="relative">
              <KeyRound className="w-3.5 h-3.5 text-[#c084fc] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                type={showKey ? 'text' : 'password'}
                value={apiKey}
                onChange={(e) => setApiKey(e.target.value)}
                placeholder="Paste your API key (sk-..., AIza..., gsk_..., etc.)"
                autoFocus
                className="w-full pl-8 pr-9 py-2 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#c084fc] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
              />
              <button
                type="button"
                onClick={() => setShowKey((v) => !v)}
                className="absolute right-2 top-1/2 -translate-y-1/2 p-1 text-[#9ca3af] hover:text-white cursor-pointer"
                title={showKey ? 'Hide API key' : 'Show API key'}
              >
                {showKey ? (
                  <EyeOff className="w-3.5 h-3.5" />
                ) : (
                  <Eye className="w-3.5 h-3.5" />
                )}
              </button>
            </div>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="block text-[11px] font-medium text-[#9ca3af]">
                Display Name
              </label>
              <input
                type="text"
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
                placeholder="My API"
                className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
              />
            </div>

            <div className="space-y-1">
              <label className="block text-[11px] font-medium text-[#9ca3af]">
                Model ID
              </label>
              <input
                type="text"
                value={model}
                onChange={(e) => setModel(e.target.value)}
                placeholder="gpt-4o / gemini-2.5-flash"
                className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
              />
            </div>
          </div>

          <div className="space-y-1">
            <label className="block text-[11px] font-medium text-[#9ca3af]">
              OpenAI-Compatible Base URL
            </label>
            <input
              type="text"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="https://api.openai.com/v1"
              className="w-full px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
            />
          </div>

          {error && (
            <div className="px-3 py-2 rounded-md bg-[#ef4444]/10 border border-[#ef4444]/40 text-xs text-[#fca5a5]">
              {error}
            </div>
          )}

          <div className="flex items-center justify-end gap-2 pt-2 border-t border-[#232730]">
            <button
              type="button"
              onClick={onClose}
              className="px-3 py-1.5 rounded-md text-xs text-[#9ca3af] hover:text-white cursor-pointer"
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={busy}
              className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#a855f7] hover:bg-[#9333ea] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
            >
              <Plus className="w-3.5 h-3.5" />
              {busy ? 'Saving…' : 'Save & Use API'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
