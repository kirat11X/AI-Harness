import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertCircle,
  Archive,
  Check,
  CheckCircle2,
  Clock,
  Download,
  FilePlus2,
  FolderGit2,
  GitBranch,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  X,
} from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import {
  vaultItemRef,
  type GitHubBulkImportResponse,
  type GitHubVaultSource,
  type VaultItem,
  type VaultItemMeta,
  type VaultKind,
} from '../types/harness';

interface VaultDrawerProps {
  isOpen: boolean;
  onClose: () => void;
  items: VaultItemMeta[];
  selectedSkills: string[];
  onToggleSkill: (skillRef: string) => void;
  onGetItem: (kind: VaultKind, name: string) => Promise<VaultItem>;
  onUpsertItem: (params: {
    kind: VaultKind;
    name: string;
    tags: string[];
    description: string;
    content: string;
  }) => Promise<VaultItemMeta>;
  onDeleteItem: (kind: VaultKind, name: string) => Promise<void>;
  onRefreshVault: () => Promise<void>;
  onOpenGitHubIngest: (initialUrl?: string) => void;
}

type DrawerMode = 'library' | 'github';
type FilterTab = 'all' | VaultKind;

const BULK_PLACEHOLDER = `https://github.com/anthropics/skills
https://github.com/owner/design-system
owner/my-claude-skills`;

function formatSyncTimestamp(iso: string): string {
  if (!iso) return 'Never';
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return iso;
  return parsed.toLocaleString();
}

export const VaultDrawer: React.FC<VaultDrawerProps> = ({
  isOpen,
  onClose,
  items,
  selectedSkills,
  onToggleSkill,
  onGetItem,
  onUpsertItem,
  onDeleteItem,
  onRefreshVault,
  onOpenGitHubIngest,
}) => {
  const [mode, setMode] = useState<DrawerMode>('library');
  const [filter, setFilter] = useState<FilterTab>('all');
  const [search, setSearch] = useState('');

  // Editor state
  const [editingKind, setEditingKind] = useState<VaultKind>('skill');
  const [name, setName] = useState('');
  const [tagsText, setTagsText] = useState('');
  const [description, setDescription] = useState('');
  const [content, setContent] = useState('');
  const [selectedRef, setSelectedRef] = useState<string | null>(null);
  const [loadingItem, setLoadingItem] = useState(false);
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // GitHub bulk import & auto-sync state
  const [quickScanUrl, setQuickScanUrl] = useState('');
  const [reposInput, setReposInput] = useState('');
  const [githubSources, setGithubSources] = useState<GitHubVaultSource[]>([]);
  const [loadingSources, setLoadingSources] = useState(false);
  const [importing, setImporting] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [removingSourceId, setRemovingSourceId] = useState<string | null>(null);
  const [importResponse, setImportResponse] =
    useState<GitHubBulkImportResponse | null>(null);
  const [githubError, setGithubError] = useState<string | null>(null);

  const loadGitHubSources = useCallback(async () => {
    setLoadingSources(true);
    try {
      const list = await tauriApi.vaultListGitHubSources();
      setGithubSources(list);
    } catch (err) {
      setGithubError(formatError(err));
    } finally {
      setLoadingSources(false);
    }
  }, []);

  useEffect(() => {
    if (!isOpen) {
      setError(null);
      setStatusMessage(null);
      setGithubError(null);
      return;
    }
    void loadGitHubSources();
  }, [isOpen, loadGitHubSources]);

  const filteredItems = useMemo(() => {
    const q = search.trim().toLowerCase();
    return items.filter((item) => {
      if (filter !== 'all' && item.kind !== filter) return false;
      if (!q) return true;
      return (
        item.name.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.tags.some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [items, filter, search]);

  const resetToNew = (kind: 'skill' | 'design' = 'skill') => {
    setMode('library');
    setSelectedRef(null);
    setEditingKind(kind);
    setName('');
    setTagsText('');
    setDescription('');
    setContent(
      kind === 'skill'
        ? '# Skill Title\n\nDescribe rules, conventions, and verification steps.\n'
        : '# Design System\n\nSpecify palette tokens, typography, and layout rules.\n'
    );
    setError(null);
    setStatusMessage(null);
  };

  const handleSelectItem = async (meta: VaultItemMeta) => {
    setLoadingItem(true);
    setError(null);
    setStatusMessage(null);
    try {
      const full = await onGetItem(meta.kind, meta.name);
      setSelectedRef(vaultItemRef(full.meta));
      setEditingKind(full.meta.kind);
      setName(full.meta.name);
      setTagsText(full.meta.tags.join(', '));
      setDescription(full.meta.description);
      setContent(full.content);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setLoadingItem(false);
    }
  };

  const handleOpenImportedItem = async (meta: VaultItemMeta) => {
    setMode('library');
    await handleSelectItem(meta);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = name.trim();
    if (!cleanName) return;
    setSaving(true);
    setError(null);
    setStatusMessage(null);
    try {
      const parsedTags = tagsText
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean);
      const saved = await onUpsertItem({
        kind: editingKind === 'research' ? 'skill' : editingKind,
        name: cleanName,
        tags: parsedTags,
        description: description.trim(),
        content,
      });
      setSelectedRef(vaultItemRef(saved));
      setName(saved.name);
      setEditingKind(saved.kind);
      setStatusMessage(`Saved ${vaultItemRef(saved)}`);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    if (!name.trim()) return;
    setDeleting(true);
    setError(null);
    setStatusMessage(null);
    try {
      await onDeleteItem(editingKind, name.trim());
      resetToNew('skill');
      setStatusMessage('Deleted Vault item.');
    } catch (err) {
      setError(formatError(err));
    } finally {
      setDeleting(false);
    }
  };

  const handleImportGitHub = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = reposInput.trim();
    if (!trimmed || importing || syncing) return;
    setImporting(true);
    setGithubError(null);
    try {
      const response = await tauriApi.vaultImportGitHubRepos(trimmed);
      setImportResponse(response);
      setGithubSources(response.sources);
      if (response.results.every((r) => r.ok)) {
        setReposInput('');
      }
      await onRefreshVault();
    } catch (err) {
      setGithubError(formatError(err));
    } finally {
      setImporting(false);
    }
  };

  const handleSyncAllGitHub = async () => {
    if (syncing || importing || githubSources.length === 0) return;
    setSyncing(true);
    setGithubError(null);
    try {
      const response = await tauriApi.vaultSyncGitHubSources();
      setImportResponse(response);
      setGithubSources(response.sources);
      await onRefreshVault();
    } catch (err) {
      setGithubError(formatError(err));
    } finally {
      setSyncing(false);
    }
  };

  const handleRemoveGitHubSource = async (sourceId: string) => {
    setRemovingSourceId(sourceId);
    setGithubError(null);
    try {
      const updated = await tauriApi.vaultRemoveGitHubSource(sourceId);
      setGithubSources(updated);
      await onRefreshVault();
    } catch (err) {
      setGithubError(formatError(err));
    } finally {
      setRemovingSourceId(null);
    }
  };

  if (!isOpen) return null;

  return (
    <div className="fixed inset-0 z-40 flex justify-end bg-black/55 backdrop-blur-[1px]">
      <div className="w-full max-w-4xl h-full bg-[#13161b] border-l border-[#232730] shadow-2xl flex flex-col">
        {/* Drawer Header */}
        <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <Archive className="w-4 h-4 text-[#3b82f6] shrink-0" />
            <h2 className="text-sm font-semibold text-white truncate">
              Skill, Design & Research Vault
            </h2>
            <span className="text-[11px] font-mono px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af] shrink-0">
              {items.length} items
            </span>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {/* Mode Toggle: Library | GitHub Import */}
            <div className="inline-flex items-center p-0.5 rounded-md bg-[#0d0f12] border border-[#232730]">
              <button
                type="button"
                onClick={() => setMode('library')}
                className={`px-2.5 py-1 rounded text-xs font-medium transition-colors cursor-pointer ${
                  mode === 'library'
                    ? 'bg-[#3b82f6] text-white'
                    : 'text-[#9ca3af] hover:text-white'
                }`}
              >
                Library
              </button>
              <button
                type="button"
                onClick={() => setMode('github')}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-xs font-medium transition-colors cursor-pointer ${
                  mode === 'github'
                    ? 'bg-[#3b82f6] text-white'
                    : 'text-[#9ca3af] hover:text-white'
                }`}
              >
                <FolderGit2 className="w-3.5 h-3.5" />
                <span>GitHub Import</span>
                <span
                  className={`text-[10px] font-mono px-1.5 py-0.2 rounded-full border ${
                    mode === 'github'
                      ? 'bg-white/15 border-white/25 text-white'
                      : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af]'
                  }`}
                >
                  {githubSources.length}
                </span>
              </button>
            </div>

            <button
              type="button"
              onClick={() => resetToNew('skill')}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs font-medium text-white cursor-pointer"
            >
              <FilePlus2 className="w-3.5 h-3.5 text-[#3b82f6]" />
              New Item
            </button>

            <button
              type="button"
              onClick={onClose}
              className="p-1.5 rounded text-[#9ca3af] hover:text-white hover:bg-[#1a1e26] cursor-pointer"
              title="Close Vault Drawer"
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        {mode === 'library' ? (
          /* Two-column body: Catalog list + Markdown editor */
          <div className="flex-1 min-h-0 grid grid-cols-1 md:grid-cols-12">
            {/* Left Catalog */}
            <div className="md:col-span-5 border-b md:border-b-0 md:border-r border-[#232730] flex flex-col min-h-0">
              <div className="p-3 border-b border-[#232730] space-y-2.5 shrink-0">
                {/* Filter Tabs */}
                <div className="grid grid-cols-4 gap-1 p-0.5 rounded-md bg-[#0d0f12] border border-[#232730]">
                  {(
                    [
                      { id: 'all', label: 'All' },
                      { id: 'skill', label: 'Skills' },
                      { id: 'design', label: 'Designs' },
                      { id: 'research', label: 'Research' },
                    ] as const
                  ).map((tab) => (
                    <button
                      key={tab.id}
                      type="button"
                      onClick={() => setFilter(tab.id)}
                      className={`py-1 rounded text-[11px] font-medium transition-colors cursor-pointer ${
                        filter === tab.id
                          ? 'bg-[#3b82f6] text-white'
                          : 'text-[#9ca3af] hover:text-white'
                      }`}
                    >
                      {tab.label}
                    </button>
                  ))}
                </div>

                {/* Search */}
                <div className="relative">
                  <Search className="w-3.5 h-3.5 text-[#6b7280] absolute left-2.5 top-1/2 -translate-y-1/2" />
                  <input
                    type="text"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder="Search name, tag, or description…"
                    className="w-full pl-8 pr-3 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
                  />
                </div>
              </div>

              <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5">
                {filteredItems.length === 0 ? (
                  <div className="p-4 text-center text-xs text-[#6b7280]">
                    No Vault entries match the current filter.
                  </div>
                ) : (
                  filteredItems.map((item) => {
                    const ref = vaultItemRef(item);
                    const isSelected = selectedRef === ref;
                    const isAttached = selectedSkills.includes(ref);
                    return (
                      <div
                        key={ref}
                        className={`p-2.5 rounded-md border transition-colors ${
                          isSelected
                            ? 'bg-[#3b82f6]/12 border-[#3b82f6]/45'
                            : 'bg-[#1a1e26] border-[#232730] hover:border-[#323846]'
                        }`}
                      >
                        <div className="flex items-start justify-between gap-2">
                          <button
                            type="button"
                            onClick={() => void handleSelectItem(item)}
                            className="text-left min-w-0 flex-1 cursor-pointer"
                          >
                            <div className="flex items-center gap-1.5">
                              <span className="text-xs font-semibold text-white truncate">
                                {item.name}
                              </span>
                              <span className="text-[10px] font-mono uppercase px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                                {item.kind}
                              </span>
                            </div>
                            {item.description && (
                              <p className="mt-1 text-[11px] text-[#9ca3af] line-clamp-2">
                                {item.description}
                              </p>
                            )}
                          </button>

                          <button
                            type="button"
                            onClick={() => onToggleSkill(ref)}
                            title="Attach or detach from prompt .harness-context/"
                            className={`shrink-0 inline-flex items-center gap-1 px-2 py-1 rounded text-[10px] font-medium border transition-colors cursor-pointer ${
                              isAttached
                                ? 'bg-[#10b981]/15 border-[#10b981]/40 text-[#34d399]'
                                : 'bg-[#0d0f12] border-[#232730] text-[#d1d5db] hover:border-[#3b82f6]/50 hover:text-white'
                            }`}
                          >
                            {isAttached ? (
                              <>
                                <Check className="w-3 h-3" />
                                Attached
                              </>
                            ) : (
                              <>
                                <Plus className="w-3 h-3" />
                                Attach to Prompt
                              </>
                            )}
                          </button>
                        </div>

                        {item.tags.length > 0 && (
                          <div className="mt-2 flex flex-wrap gap-1">
                            {item.tags.map((tag) => (
                              <span
                                key={tag}
                                className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] text-[#6b7280] border border-[#232730]/70"
                              >
                                #{tag}
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>

            {/* Right Editor */}
            <form
              onSubmit={(e) => void handleSave(e)}
              className="md:col-span-7 flex flex-col min-h-0 p-4 space-y-3 overflow-y-auto"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-white">
                  {selectedRef ? `Editing: ${selectedRef}` : 'Create Vault Item'}
                </span>
                {loadingItem && (
                  <span className="text-[11px] text-[#38bdf8]">Loading…</span>
                )}
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
                <div>
                  <label className="block text-[11px] text-[#9ca3af] mb-1">
                    Kind
                  </label>
                  <select
                    value={editingKind === 'research' ? 'skill' : editingKind}
                    disabled={editingKind === 'research'}
                    onChange={(e) =>
                      setEditingKind(e.target.value as 'skill' | 'design')
                    }
                    className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white disabled:opacity-60"
                  >
                    <option value="skill">skill (SKILL.md)</option>
                    <option value="design">design (DESIGN.md)</option>
                  </select>
                </div>

                <div className="sm:col-span-2">
                  <label className="block text-[11px] text-[#9ca3af] mb-1">
                    Name (slug)
                  </label>
                  <input
                    type="text"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder="rust-traits or dark-workspace-ui"
                    required
                    className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
                  />
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                <div>
                  <label className="block text-[11px] text-[#9ca3af] mb-1">
                    Tags (comma-separated)
                  </label>
                  <input
                    type="text"
                    value={tagsText}
                    onChange={(e) => setTagsText(e.target.value)}
                    placeholder="rust, tauri, architecture"
                    className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
                  />
                </div>

                <div>
                  <label className="block text-[11px] text-[#9ca3af] mb-1">
                    Description
                  </label>
                  <input
                    type="text"
                    value={description}
                    onChange={(e) => setDescription(e.target.value)}
                    placeholder="Concise summary for injection context"
                    className="w-full px-2.5 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
                  />
                </div>
              </div>

              <div className="flex-1 flex flex-col min-h-[220px]">
                <label className="block text-[11px] text-[#9ca3af] mb-1">
                  {editingKind === 'design'
                    ? 'DESIGN.md Content'
                    : editingKind === 'research'
                      ? 'Research Markdown'
                      : 'SKILL.md Content'}
                </label>
                <textarea
                  value={content}
                  onChange={(e) => setContent(e.target.value)}
                  readOnly={editingKind === 'research'}
                  placeholder="# Instructions..."
                  className="flex-1 w-full min-h-[220px] px-3 py-2 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-[#e5e7eb] placeholder-[#6b7280] resize-none leading-relaxed"
                />
              </div>

              {error && (
                <div className="px-3 py-1.5 rounded bg-[#f59e0b]/10 border border-[#f59e0b]/35 text-xs text-[#fbbf24]">
                  {error}
                </div>
              )}

              {statusMessage && (
                <div className="px-3 py-1.5 rounded bg-[#10b981]/10 border border-[#10b981]/35 text-xs text-[#34d399]">
                  {statusMessage}
                </div>
              )}

              <div className="flex items-center justify-between gap-2 pt-1">
                <div className="flex items-center gap-2">
                  {selectedRef && (
                    <button
                      type="button"
                      onClick={() => void handleDelete()}
                      disabled={deleting}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-xs font-medium text-[#f87171] cursor-pointer disabled:opacity-50"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                      {deleting ? 'Deleting…' : 'Delete'}
                    </button>
                  )}
                </div>

                <div className="flex items-center gap-2">
                  {selectedRef && (
                    <button
                      type="button"
                      onClick={() => onToggleSkill(selectedRef)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#222732] border border-[#232730] text-xs font-medium text-[#d1d5db] cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5 text-[#38bdf8]" />
                      {selectedSkills.includes(selectedRef)
                        ? 'Attached to Prompt'
                        : '+ Attach to Prompt'}
                    </button>
                  )}

                  {editingKind !== 'research' && (
                    <button
                      type="submit"
                      disabled={saving || !name.trim()}
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white cursor-pointer"
                    >
                      {saving ? 'Saving…' : 'Save Item'}
                    </button>
                  )}
                </div>
              </div>
            </form>
          </div>
        ) : (
          /* GitHub Bulk Import & Auto-Sync View */
          <div className="flex-1 min-h-0 overflow-y-auto p-5 space-y-6">
            {/* 0. Quick Link Scan & Quarantine Install */}
            <form
              onSubmit={(e) => {
                e.preventDefault();
                const trimmed = quickScanUrl.trim();
                onOpenGitHubIngest(trimmed || undefined);
              }}
              className="rounded-xl bg-[#1a1e26]/85 border border-[#3b82f6]/35 p-4 space-y-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <ShieldCheck className="w-4 h-4 text-[#38bdf8]" />
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-white">
                    Quick Link Scan &amp; Quarantine Install
                  </h3>
                </div>
                <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                  Repo · Tree · Blob · Release · Gist · getdesign.md · .md
                </span>
              </div>

              <div className="flex flex-wrap sm:flex-nowrap items-center gap-2">
                <input
                  type="text"
                  value={quickScanUrl}
                  onChange={(e) => setQuickScanUrl(e.target.value)}
                  placeholder="https://github.com/owner/repo, getdesign.md/..., or raw SKILL.md URL"
                  className="flex-1 min-w-0 px-3 py-2 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-[#e5e7eb] placeholder-[#6b7280]"
                />
                <button
                  type="submit"
                  className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] text-xs font-semibold text-white transition-colors cursor-pointer shrink-0"
                >
                  <ShieldCheck className="w-3.5 h-3.5" />
                  <span>Scan &amp; Review</span>
                </button>
              </div>
            </form>

            {/* 1. Bulk Paste Textarea */}
            <form
              onSubmit={(e) => void handleImportGitHub(e)}
              className="rounded-xl bg-[#1a1e26]/70 border border-[#232730] p-4 space-y-3"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <FolderGit2 className="w-4 h-4 text-[#3b82f6]" />
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-white">
                    Bulk GitHub Skill & Design Import
                  </h3>
                </div>
              </div>

              <textarea
                value={reposInput}
                onChange={(e) => setReposInput(e.target.value)}
                rows={4}
                placeholder={BULK_PLACEHOLDER}
                disabled={importing}
                className="w-full px-3 py-2.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-[#e5e7eb] placeholder-[#6b7280] leading-relaxed resize-y disabled:opacity-60"
              />

              <p className="text-[11px] text-[#9ca3af] leading-relaxed">
                Paste 1 or more GitHub repository URLs (one per line,
                comma-separated, or{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  owner/repo
                </code>
                ). AI Harness automatically clones them, discovers all{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  SKILL.md
                </code>
                ,{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  DESIGN.md
                </code>
                ,{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  skills/*.md
                </code>
                ,{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  AGENTS.md
                </code>
                , and{' '}
                <code className="px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] font-mono text-[#d1d5db]">
                  CLAUDE.md
                </code>{' '}
                files, indexes them into your Vault, and makes them immediately
                available to the router and agents.
              </p>

              {githubError && (
                <div className="flex items-start gap-2 px-3 py-2 rounded-md bg-[#f59e0b]/10 border border-[#f59e0b]/35 text-xs text-[#fbbf24]">
                  <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
                  <span>{githubError}</span>
                </div>
              )}

              <div className="flex items-center justify-end">
                <button
                  type="submit"
                  disabled={!reposInput.trim() || importing || syncing}
                  className="inline-flex items-center gap-2 px-4 py-2 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white transition-colors cursor-pointer"
                >
                  {importing ? (
                    <>
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      Cloning & Importing…
                    </>
                  ) : (
                    <>
                      <Download className="w-3.5 h-3.5" />
                      Clone & Import All Skills
                    </>
                  )}
                </button>
              </div>
            </form>

            {/* 2. Import Results Summary */}
            {importResponse && (
              <div className="rounded-xl bg-[#1a1e26]/50 border border-[#232730] p-4 space-y-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <CheckCircle2 className="w-4 h-4 text-[#34d399]" />
                    <h3 className="text-xs font-semibold text-white">
                      Import Results Summary
                    </h3>
                    <span className="text-[11px] font-mono px-1.5 py-0.5 rounded bg-[#10b981]/15 border border-[#10b981]/35 text-[#34d399]">
                      {importResponse.total_imported} imported across{' '}
                      {importResponse.results.length} repo
                      {importResponse.results.length === 1 ? '' : 's'}
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => setImportResponse(null)}
                    className="p-1 rounded text-[#6b7280] hover:text-white hover:bg-[#232730] cursor-pointer"
                    title="Dismiss results"
                  >
                    <X className="w-3.5 h-3.5" />
                  </button>
                </div>

                <div className="space-y-2.5">
                  {importResponse.results.map((res, idx) => {
                    const statusBadgeClass = !res.ok
                      ? 'bg-[#ef4444]/15 border-[#ef4444]/40 text-[#f87171]'
                      : res.action === 'cloned'
                        ? 'bg-[#3b82f6]/15 border-[#3b82f6]/40 text-[#60a5fa]'
                        : 'bg-[#10b981]/15 border-[#10b981]/40 text-[#34d399]';
                    const statusLabel = !res.ok
                      ? 'failed'
                      : res.action || 'updated';

                    return (
                      <div
                        key={`${res.source_id || res.repo_input}-${idx}`}
                        className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-2"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="min-w-0 flex items-center gap-2">
                            <span className="text-xs font-mono font-medium text-white truncate">
                              {res.repo_url || res.repo_input}
                            </span>
                            <span
                              className={`text-[10px] font-mono uppercase px-1.5 py-0.5 rounded border ${statusBadgeClass}`}
                            >
                              {statusLabel}
                            </span>
                          </div>
                          <span className="text-[11px] font-mono text-[#9ca3af]">
                            {res.imported_count} skill
                            {res.imported_count === 1 ? '' : 's'}/design
                            {res.imported_count === 1 ? '' : 's'}
                          </span>
                        </div>

                        {res.error && (
                          <div className="px-2.5 py-1.5 rounded bg-[#ef4444]/10 border border-[#ef4444]/30 text-[11px] text-[#f87171]">
                            {res.error}
                          </div>
                        )}

                        {res.imported_items.length > 0 && (
                          <div className="flex flex-wrap gap-1.5 pt-0.5">
                            {res.imported_items.map((meta) => {
                              const ref = vaultItemRef(meta);
                              const isAttached = selectedSkills.includes(ref);
                              return (
                                <div
                                  key={ref}
                                  className={`inline-flex items-center rounded-md border text-[11px] transition-colors overflow-hidden ${
                                    isAttached
                                      ? 'bg-[#10b981]/15 border-[#10b981]/40 text-[#34d399]'
                                      : 'bg-[#1a1e26] border-[#232730] text-[#e5e7eb]'
                                  }`}
                                >
                                  <button
                                    type="button"
                                    onClick={() =>
                                      void handleOpenImportedItem(meta)
                                    }
                                    title={`Open ${ref} in Vault Library`}
                                    className="px-2 py-1 hover:bg-white/5 font-mono cursor-pointer"
                                  >
                                    {meta.name}
                                    <span className="ml-1 text-[10px] text-[#9ca3af]">
                                      ({meta.kind})
                                    </span>
                                  </button>
                                  <button
                                    type="button"
                                    onClick={() => onToggleSkill(ref)}
                                    title={
                                      isAttached
                                        ? `Detach ${ref} from prompt`
                                        : `Attach ${ref} to prompt`
                                    }
                                    className={`px-1.5 py-1 border-l cursor-pointer transition-colors ${
                                      isAttached
                                        ? 'border-[#10b981]/35 hover:bg-[#10b981]/20 text-[#34d399]'
                                        : 'border-[#232730] hover:bg-[#232730] text-[#9ca3af] hover:text-white'
                                    }`}
                                  >
                                    {isAttached ? (
                                      <Check className="w-3 h-3" />
                                    ) : (
                                      <Plus className="w-3 h-3" />
                                    )}
                                  </button>
                                </div>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            {/* 3. Connected GitHub Skill Repos (Auto-Sync) */}
            <div className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-[#d1d5db]">
                    Connected GitHub Skill Repos (Auto-Sync)
                  </h3>
                  <span className="text-[11px] font-mono px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                    {githubSources.length}
                  </span>
                </div>

                <button
                  type="button"
                  onClick={() => void handleSyncAllGitHub()}
                  disabled={
                    syncing || importing || githubSources.length === 0
                  }
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] disabled:opacity-50 border border-[#3b82f6]/45 text-xs font-semibold text-[#60a5fa] hover:text-white transition-colors cursor-pointer"
                >
                  <RefreshCw
                    className={`w-3.5 h-3.5 ${syncing ? 'animate-spin' : ''}`}
                  />
                  {syncing ? 'Syncing All Repos…' : 'Sync All Repos'}
                </button>
              </div>

              {loadingSources ? (
                <div className="p-6 rounded-lg bg-[#0d0f12] border border-[#232730] flex items-center justify-center gap-2 text-xs text-[#9ca3af]">
                  <Loader2 className="w-4 h-4 animate-spin text-[#3b82f6]" />
                  Loading connected GitHub repositories…
                </div>
              ) : githubSources.length === 0 ? (
                <div className="p-6 rounded-lg bg-[#0d0f12] border border-[#232730] text-center text-xs text-[#6b7280]">
                  No GitHub skill repositories connected yet. Paste one or more
                  URLs above to clone and index them into your Vault.
                </div>
              ) : (
                <div className="space-y-2">
                  {githubSources.map((source) => {
                    const isRemoving = removingSourceId === source.id;
                    return (
                      <div
                        key={source.id}
                        className="p-3 rounded-lg bg-[#1a1e26] border border-[#232730] flex items-center justify-between gap-3"
                      >
                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-xs font-mono font-medium text-white truncate">
                              {source.repo_url}
                            </span>
                            {source.branch && (
                              <span className="inline-flex items-center gap-1 text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                                <GitBranch className="w-2.5 h-2.5 text-[#38bdf8]" />
                                {source.branch}
                              </span>
                            )}
                            {source.subpath && (
                              <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                                /{source.subpath}
                              </span>
                            )}
                          </div>

                          <div className="flex flex-wrap items-center gap-3 text-[11px] text-[#9ca3af]">
                            <span className="font-mono text-[#34d399]">
                              {source.imported_refs.length} imported skill
                              {source.imported_refs.length === 1 ? '' : 's'}
                            </span>
                            <span className="inline-flex items-center gap-1 text-[#6b7280]">
                              <Clock className="w-3 h-3" />
                              Last synced:{' '}
                              {formatSyncTimestamp(source.last_synced_at)}
                            </span>
                          </div>
                        </div>

                        <button
                          type="button"
                          onClick={() =>
                            void handleRemoveGitHubSource(source.id)
                          }
                          disabled={isRemoving || syncing || importing}
                          title="Remove connected GitHub source"
                          className="shrink-0 inline-flex items-center gap-1 px-2.5 py-1.5 rounded-md bg-[#0d0f12] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-xs font-medium text-[#f87171] disabled:opacity-50 cursor-pointer"
                        >
                          {isRemoving ? (
                            <Loader2 className="w-3.5 h-3.5 animate-spin" />
                          ) : (
                            <Trash2 className="w-3.5 h-3.5" />
                          )}
                          Remove
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
