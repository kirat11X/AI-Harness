import React, { useMemo, useState } from 'react';
import {
  CheckCircle2,
  ClipboardCheck,
  ExternalLink,
  FileText,
  FolderOpen,
  Globe,
  Save,
  Server,
  ShieldCheck,
} from 'lucide-react';
import type { SshHostConfig, TabInfo } from '../types/harness';

interface BrowserToolbarProps {
  tab: TabInfo;
  sshHosts: SshHostConfig[];
  activeSshHostId: string | null;
  onOpenBrowserLogin: (
    providerId: string,
    profileId: string | null
  ) => Promise<void>;
  onSaveResearchToVault: (params: {
    tabId: string;
    workdir: string;
    slug: string;
    addToVault: boolean;
    markdownOverride: string | null;
    sshHostId: string | null;
  }) => Promise<string>;
}

export const BrowserToolbar: React.FC<BrowserToolbarProps> = ({
  tab,
  sshHosts,
  activeSshHostId,
  onOpenBrowserLogin,
  onSaveResearchToVault,
}) => {
  const [slug, setSlug] = useState('deep-research-notes');
  const [markdownOverride, setMarkdownOverride] = useState('');
  const [addToVault, setAddToVault] = useState(true);
  const [saving, setSaving] = useState(false);
  const [savedPath, setSavedPath] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [focusing, setFocusing] = useState(false);
  const [focusError, setFocusError] = useState<string | null>(null);

  const tabSshHostId =
    tab.execution_target?.kind === 'ssh_remote'
      ? tab.execution_target.host_id
      : activeSshHostId;

  const targetSshHost = useMemo(
    () => sshHosts.find((h) => h.id === tabSshHostId) ?? null,
    [sshHosts, tabSshHostId]
  );

  const cleanPreviewSlug = slug.trim() || 'deep-research-notes';

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanSlug = slug.trim();
    if (!cleanSlug) return;
    setSaving(true);
    setError(null);
    setSavedPath(null);
    try {
      const path = await onSaveResearchToVault({
        tabId: tab.tab_id,
        workdir: tab.workdir,
        slug: cleanSlug,
        addToVault,
        markdownOverride: markdownOverride.trim()
          ? markdownOverride
          : null,
        sshHostId: targetSshHost?.id ?? null,
      });
      setSavedPath(path);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="p-4 space-y-4 overflow-y-auto h-full">
      {/* Human-in-the-loop Ready Banner */}
      <div className="p-4 rounded-lg bg-[#38bdf8]/10 border border-[#38bdf8]/35 space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-[#38bdf8]/20 border border-[#38bdf8]/45 text-xs font-semibold text-[#38bdf8]">
              <Globe className="w-3.5 h-3.5" />
              Ready — Press Enter
            </span>
            <span className="text-xs font-mono text-[#9ca3af]">
              {tab.display_name} • profile:{' '}
              <span className="text-white">{tab.profile_label}</span>
            </span>
          </div>
          <span className="inline-flex items-center gap-1 text-[11px] text-[#34d399]">
            <ShieldCheck className="w-3.5 h-3.5" />
            Human-in-the-Loop Safe (No Auto-Submit)
          </span>
        </div>

        <p className="text-xs text-[#d1d5db] leading-relaxed">
          Your verbatim prompt was staged into the persistent {tab.display_name}{' '}
          browser window and copied to the system clipboard. Review the prompt
          inside the {tab.display_name} window and press{' '}
          <kbd className="px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[11px] text-[#38bdf8]">
            Enter
          </kbd>{' '}
          yourself when ready.
        </p>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-0.5">
          <div className="flex flex-wrap items-center gap-3 text-[11px] font-mono text-[#9ca3af]">
            <span className="inline-flex items-center gap-1">
              <ClipboardCheck className="w-3.5 h-3.5 text-[#38bdf8]" />
              Clipboard synced
            </span>
            <span>•</span>
            <span>Workdir: {tab.workdir}</span>
            {tab.skills.length > 0 && (
              <>
                <span>•</span>
                <span>Skills: {tab.skills.join(', ')}</span>
              </>
            )}
          </div>

          <button
            type="button"
            disabled={focusing}
            onClick={async () => {
              setFocusing(true);
              setFocusError(null);
              try {
                await onOpenBrowserLogin(tab.provider_id, tab.profile_id);
              } catch (err) {
                setFocusError(
                  err instanceof Error ? err.message : String(err)
                );
              } finally {
                setFocusing(false);
              }
            }}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#38bdf8]/15 hover:bg-[#38bdf8]/25 border border-[#38bdf8]/45 disabled:opacity-50 text-xs font-medium text-[#7dd3fc] hover:text-white transition-colors cursor-pointer"
          >
            <ExternalLink className="w-3.5 h-3.5" />
            {focusing ? 'Opening…' : 'Re-open / Focus Browser Window'}
          </button>
        </div>

        {focusError && (
          <div className="text-xs text-[#fbbf24] font-mono">{focusError}</div>
        )}
      </div>

      {/* Save Research to Vault Form */}
      <form
        onSubmit={(e) => void handleSave(e)}
        className="p-4 rounded-lg bg-[#13161b] border border-[#232730] space-y-3.5"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <FileText className="w-4 h-4 text-[#3b82f6]" />
            <h3 className="text-sm font-semibold text-white">
              Save Research to Vault
            </h3>
          </div>

          {targetSshHost ? (
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#a855f7]/15 border border-[#a855f7]/40 text-[11px] font-mono text-[#e9d5ff]">
              <Server className="w-3.5 h-3.5 text-[#c084fc]" />
              SSH/SCP sync → {targetSshHost.label}:{' '}
              {targetSshHost.remote_workdir}/research/{cleanPreviewSlug}.md
            </span>
          ) : (
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#1a1e26] border border-[#232730] text-[11px] font-mono text-[#9ca3af]">
              <FolderOpen className="w-3.5 h-3.5 text-[#3b82f6]" />
              Local save → {tab.workdir}/docs/research/{cleanPreviewSlug}.md
            </span>
          )}
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div>
            <label className="block text-[11px] font-medium text-[#9ca3af] mb-1">
              Research Slug
            </label>
            <input
              type="text"
              value={slug}
              onChange={(e) => setSlug(e.target.value)}
              placeholder="auth-architecture-research"
              required
              className="w-full px-3 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
            />
          </div>

          <div className="flex items-end pb-1">
            <label className="inline-flex items-center gap-2 text-xs text-[#d1d5db] cursor-pointer select-none">
              <input
                type="checkbox"
                checked={addToVault}
                onChange={(e) => setAddToVault(e.target.checked)}
                className="w-4 h-4 rounded border-[#232730] bg-[#1a1e26] accent-[#3b82f6]"
              />
              Also add to Vault
            </label>
          </div>
        </div>

        <div>
          <label className="block text-[11px] font-medium text-[#9ca3af] mb-1">
            Markdown Paste Override{' '}
            <span className="text-[#6b7280]">
              (optional — leave blank to read from clipboard)
            </span>
          </label>
          <textarea
            value={markdownOverride}
            onChange={(e) => setMarkdownOverride(e.target.value)}
            rows={10}
            placeholder={`# Research Summary\n\nPaste ${tab.display_name} Markdown output here if not using clipboard...`}
            className="w-full px-3 py-2 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280] resize-y leading-relaxed"
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3">
          <button
            type="submit"
            disabled={saving || !slug.trim()}
            className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            <Save className="w-3.5 h-3.5" />
            {saving
              ? 'Saving…'
              : targetSshHost
                ? 'Save & Sync via SSH/SCP'
                : 'Save Research'}
          </button>

          {savedPath && (
            <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#10b981]/15 border border-[#10b981]/35 text-xs text-[#34d399]">
              <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
              <span className="font-mono truncate max-w-md" title={savedPath}>
                Saved: {savedPath}
              </span>
            </div>
          )}

          {error && (
            <div className="text-xs text-[#fbbf24] font-mono">{error}</div>
          )}
        </div>
      </form>
    </div>
  );
};
