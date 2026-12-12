import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  Archive,
  CheckCircle2,
  ChevronsLeft,
  ChevronsRight,
  Cpu,
  Download,
  ExternalLink,
  FolderGit2,
  FolderPlus,
  Globe,
  Keyboard,
  LayoutGrid,
  Mic,
  OctagonX,
  Plus,
  RefreshCw,
  Server,
  Settings,
  Terminal,
  UserPlus,
  Workflow,
  X,
} from 'lucide-react';
import {
  TAB_STATUS_STYLES,
  type AccountProfile,
  type PipelineRunStatus,
  type ProviderInfo,
  type SshHostConfig,
  type TabInfo,
  type VoiceStatusInfo,
} from '../types/harness';

export type AppView = 'workspace' | 'pipeline' | 'settings';

interface SidebarProps {
  activeView: AppView;
  onSelectView: (view: AppView) => void;
  activePipelineStatus?: PipelineRunStatus | null;
  workspaces: string[];
  activeWorkdir: string;
  onSelectWorkdir: (path: string) => void;
  onAddWorkdir: (path: string) => void;
  onBrowseWorkdir: () => Promise<void>;
  onRemoveWorkdir: (path: string) => void;
  sshHosts: SshHostConfig[];
  activeSshHostId: string | null;
  onSelectSshHost: (hostId: string) => void;
  onOpenSshSettings: () => void;
  tabs: TabInfo[];
  activeTabId: string | null;
  onSelectTab: (tabId: string) => void;
  onNewTab: () => void;
  providers: ProviderInfo[];
  profiles: AccountProfile[];
  onCreateProfile: (providerId: string, accountName: string) => Promise<void>;
  onMarkProfileReady: (profileId: string) => Promise<void>;
  onOpenBrowserLogin: (
    providerId: string,
    profileId: string | null
  ) => Promise<void>;
  vaultCount: number;
  vaultOpen: boolean;
  onToggleVault: () => void;
  voiceStatus: VoiceStatusInfo;
  voiceOpen: boolean;
  onToggleVoice: () => void;
  onRequestForceStop: () => void;
  onOpenImportAccounts: () => void;
}

function shortenPath(path: string): string {
  const normalized = path.replace(/\\/g, '/').replace(/\/+$/, '');
  const parts = normalized.split('/').filter(Boolean);
  if (parts.length <= 2) return path;
  return `…/${parts.slice(-2).join('/')}`;
}

const SIDEBAR_WIDTH_STORAGE_KEY = 'ai-harness.sidebarWidth';
const DEFAULT_SIDEBAR_WIDTH = 288;
const EXTENDED_SIDEBAR_WIDTH = 460;
const MIN_SIDEBAR_WIDTH = 260;
const MAX_SIDEBAR_WIDTH = 640;

function readInitialSidebarWidth(): number {
  try {
    const raw = window.localStorage.getItem(SIDEBAR_WIDTH_STORAGE_KEY);
    if (!raw) return DEFAULT_SIDEBAR_WIDTH;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return DEFAULT_SIDEBAR_WIDTH;
    return Math.min(MAX_SIDEBAR_WIDTH, Math.max(MIN_SIDEBAR_WIDTH, Math.round(parsed)));
  } catch {
    return DEFAULT_SIDEBAR_WIDTH;
  }
}

export const Sidebar: React.FC<SidebarProps> = ({
  activeView,
  onSelectView,
  activePipelineStatus = null,
  workspaces,
  activeWorkdir,
  onSelectWorkdir,
  onAddWorkdir,
  onBrowseWorkdir,
  onRemoveWorkdir,
  sshHosts,
  activeSshHostId,
  onSelectSshHost,
  onOpenSshSettings,
  tabs,
  activeTabId,
  onSelectTab,
  onNewTab,
  providers,
  profiles,
  onCreateProfile,
  onMarkProfileReady,
  onOpenBrowserLogin,
  vaultCount,
  vaultOpen,
  onToggleVault,
  voiceStatus,
  voiceOpen,
  onToggleVoice,
  onRequestForceStop,
  onOpenImportAccounts,
}) => {
  const [addingWorkspace, setAddingWorkspace] = useState(false);
  const [newWorkspacePath, setNewWorkspacePath] = useState('');

  const [selectedProviderFilter, setSelectedProviderFilter] =
    useState<string>('all');
  const [addingAccount, setAddingAccount] = useState(false);
  const [newAccountProvider, setNewAccountProvider] = useState<string>(
    providers[0]?.id ?? 'claude'
  );
  const [newAccountName, setNewAccountName] = useState('');
  const [accountBusy, setAccountBusy] = useState(false);
  const [accountError, setAccountError] = useState<string | null>(null);
  const [resettingProfileId, setResettingProfileId] = useState<string | null>(
    null
  );
  const [signingInKey, setSigningInKey] = useState<string | null>(null);
  const [sidebarWidth, setSidebarWidth] = useState<number>(readInitialSidebarWidth);
  const [isResizing, setIsResizing] = useState(false);
  const cleanupResizeRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    try {
      window.localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(sidebarWidth));
    } catch {
      // Ignore storage errors in restricted environments
    }
  }, [sidebarWidth]);

  useEffect(() => {
    return () => {
      cleanupResizeRef.current?.();
    };
  }, []);

  const handleResizeMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
    e.preventDefault();
    cleanupResizeRef.current?.();

    const startX = e.clientX;
    const startWidth = sidebarWidth;
    const prevCursor = document.body.style.cursor;
    document.body.style.cursor = 'col-resize';
    setIsResizing(true);

    const handleMouseMove = (moveEvent: MouseEvent) => {
      const maxWidth = Math.max(
        MIN_SIDEBAR_WIDTH,
        Math.min(MAX_SIDEBAR_WIDTH, Math.floor(window.innerWidth * 0.55))
      );
      const nextWidth = Math.min(
        maxWidth,
        Math.max(
          MIN_SIDEBAR_WIDTH,
          Math.round(startWidth + (moveEvent.clientX - startX))
        )
      );
      setSidebarWidth(nextWidth);
    };

    const cleanup = () => {
      window.removeEventListener('mousemove', handleMouseMove);
      window.removeEventListener('mouseup', handleMouseUp);
      document.body.style.cursor = prevCursor;
      setIsResizing(false);
      cleanupResizeRef.current = null;
    };

    const handleMouseUp = () => {
      cleanup();
    };

    cleanupResizeRef.current = cleanup;
    window.addEventListener('mousemove', handleMouseMove);
    window.addEventListener('mouseup', handleMouseUp);
  };

  const isExtended = sidebarWidth >= 400;

  const { localTabsByWorkdir, sshTabsByHostId } = useMemo(() => {
    const localMap = new Map<string, TabInfo[]>();
    for (const ws of workspaces) {
      localMap.set(ws, []);
    }
    const sshMap = new Map<string, TabInfo[]>();
    for (const host of sshHosts) {
      sshMap.set(host.id, []);
    }

    for (const tab of tabs) {
      if (tab.execution_target?.kind === 'ssh_remote') {
        const hostId = tab.execution_target.host_id;
        const list = sshMap.get(hostId) ?? [];
        list.push(tab);
        sshMap.set(hostId, list);
      } else {
        const key = tab.workdir || activeWorkdir;
        const list = localMap.get(key) ?? [];
        list.push(tab);
        localMap.set(key, list);
      }
    }
    return { localTabsByWorkdir: localMap, sshTabsByHostId: sshMap };
  }, [workspaces, sshHosts, tabs, activeWorkdir]);

  const groupedProviders = useMemo(
    () => ({
      cli: providers.filter((p) => p.kind === 'cli'),
      api: providers.filter((p) => p.kind === 'api'),
      browser: providers.filter((p) => p.kind === 'browser'),
    }),
    [providers]
  );

  const isBrowserProviderId = (providerId: string) =>
    providerId.startsWith('browser:') ||
    providers.some(
      (p) =>
        (p.id === providerId || p.target_id === providerId) &&
        p.kind === 'browser'
    );

  const filteredProfiles = useMemo(() => {
    if (selectedProviderFilter === 'all') return profiles;
    const matched = providers.find((p) => p.id === selectedProviderFilter);
    return profiles.filter(
      (p) =>
        p.provider_id === selectedProviderFilter ||
        (matched && p.provider_id === matched.target_id)
    );
  }, [profiles, providers, selectedProviderFilter]);

  const handleAddWorkspaceSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = newWorkspacePath.trim();
    if (!trimmed) return;
    onAddWorkdir(trimmed);
    setNewWorkspacePath('');
    setAddingWorkspace(false);
  };

  const handleCreateAccountSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = newAccountName.trim();
    if (!trimmed) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onCreateProfile(newAccountProvider, trimmed);
      setNewAccountName('');
      setAddingAccount(false);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleResetReady = async (profileId: string) => {
    setResettingProfileId(profileId);
    setAccountError(null);
    try {
      await onMarkProfileReady(profileId);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setResettingProfileId(null);
    }
  };

  const handleBrowserSignIn = async (
    providerId: string,
    profileId: string | null
  ) => {
    const key = profileId ?? `provider:${providerId}`;
    setSigningInKey(key);
    setAccountError(null);
    try {
      await onOpenBrowserLogin(providerId, profileId);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setSigningInKey(null);
    }
  };

  const renderNestedTabButton = (tab: TabInfo) => {
    const statusStyle = TAB_STATUS_STYLES[tab.status];
    const isActiveTab =
      activeView === 'workspace' && tab.tab_id === activeTabId;
    return (
      <button
        key={tab.tab_id}
        type="button"
        onClick={() => onSelectTab(tab.tab_id)}
        className={`w-full flex items-center justify-between gap-2 px-2 py-1.5 rounded text-left transition-colors cursor-pointer ${
          isActiveTab
            ? 'bg-[#3b82f6]/15 border border-[#3b82f6]/40 text-white'
            : 'border border-transparent hover:bg-[#232730]/60 text-[#d1d5db]'
        }`}
      >
        <div className="flex items-center gap-1.5 min-w-0">
          <span
            className={`w-2 h-2 rounded-full shrink-0 ${statusStyle.dotClass}`}
            title={statusStyle.label}
          />
          {tab.kind === 'browser' ? (
            <Globe className="w-3 h-3 shrink-0 text-[#38bdf8]" />
          ) : tab.kind === 'api' ? (
            <Cpu className="w-3 h-3 shrink-0 text-[#c084fc]" />
          ) : (
            <Terminal className="w-3 h-3 shrink-0 text-[#9ca3af]" />
          )}
          <span className="text-[11px] font-medium truncate">
            {tab.display_name}
          </span>
        </div>
        <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af] truncate max-w-[82px]">
          {tab.profile_label}
        </span>
      </button>
    );
  };

  return (
    <aside
      style={{ width: `${sidebarWidth}px` }}
      className="relative shrink-0 h-full bg-[#13161b] border-r border-[#232730] flex flex-col select-none"
    >
      {/* Brand Header */}
      <div className="h-12 px-3.5 border-b border-[#232730] flex items-center justify-between shrink-0">
        <div className="flex items-center gap-2 min-w-0">
          <div className="w-6 h-6 rounded-md bg-[#3b82f6]/15 border border-[#3b82f6]/40 flex items-center justify-center text-[#3b82f6] font-mono text-xs font-bold">
            AH
          </div>
          <div className="truncate">
            <div className="text-xs font-semibold tracking-tight text-white">
              AI Harness
            </div>
            <div className="text-[10px] text-[#6b7280] leading-none mt-0.5">
              Multi-Agent Orchestrator
            </div>
          </div>
        </div>
        <div className="flex items-center gap-1.5 shrink-0">
          <button
            type="button"
            onClick={() =>
              setSidebarWidth(
                isExtended ? DEFAULT_SIDEBAR_WIDTH : EXTENDED_SIDEBAR_WIDTH
              )
            }
            title={
              isExtended
                ? 'Reset left column width (or drag right edge)'
                : 'Extend left column to view full model & browser accounts (or drag right edge)'
            }
            aria-label={
              isExtended
                ? 'Reset left column width'
                : 'Extend left column width'
            }
            className="inline-flex items-center justify-center p-1.5 rounded bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[#9ca3af] hover:text-white transition-colors cursor-pointer"
          >
            {isExtended ? (
              <ChevronsLeft className="w-3.5 h-3.5" />
            ) : (
              <ChevronsRight className="w-3.5 h-3.5" />
            )}
          </button>
          <button
            type="button"
            onClick={onNewTab}
            title="Focus Command Bar to spawn a new tab"
            className="inline-flex items-center gap-1 px-2 py-1 rounded bg-[#3b82f6] hover:bg-[#2563eb] text-white text-[11px] font-medium transition-colors cursor-pointer"
          >
            <Plus className="w-3.5 h-3.5" />
            New Tab
          </button>
          <button
            type="button"
            onClick={onRequestForceStop}
            title="Force Stop / Close AI Harness"
            aria-label="Force Stop / Close AI Harness"
            className="inline-flex items-center justify-center p-1.5 rounded bg-[#ef4444]/15 hover:bg-[#ef4444]/30 border border-[#ef4444]/50 text-[#f87171] hover:text-white transition-colors cursor-pointer"
          >
            <OctagonX className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Workspace | Pipeline | Settings View Switcher */}
      <div className="px-2.5 pt-2.5 pb-1 shrink-0">
        <div className="grid grid-cols-3 gap-1 p-0.5 rounded-lg bg-[#0d0f12] border border-[#232730]">
          <button
            type="button"
            onClick={() => onSelectView('workspace')}
            className={`inline-flex items-center justify-center gap-1 py-1.5 px-1 rounded-md text-[11px] font-medium transition-colors cursor-pointer ${
              activeView === 'workspace'
                ? 'bg-[#1a1e26] text-white border border-[#2e3440]'
                : 'text-[#9ca3af] hover:text-white border border-transparent'
            }`}
          >
            <LayoutGrid className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
            <span className="truncate">Workspace</span>
          </button>
          <button
            type="button"
            onClick={() => onSelectView('pipeline')}
            className={`relative inline-flex items-center justify-center gap-1 py-1.5 px-1 rounded-md text-[11px] font-medium transition-colors cursor-pointer ${
              activeView === 'pipeline'
                ? 'bg-[#1a1e26] text-white border border-[#2e3440]'
                : 'text-[#9ca3af] hover:text-white border border-transparent'
            }`}
            title="Live Pipeline DAG & Telemetry"
          >
            <Workflow className="w-3.5 h-3.5 text-[#10b981] shrink-0" />
            <span className="truncate">Pipeline</span>
            {(activePipelineStatus === 'running' ||
              activePipelineStatus === 'waiting_approval') && (
              <span
                className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                  activePipelineStatus === 'waiting_approval'
                    ? 'bg-[#f59e0b] animate-pulse'
                    : 'bg-[#10b981] animate-pulse'
                }`}
                title={
                  activePipelineStatus === 'waiting_approval'
                    ? 'Pipeline waiting for quarantine approval'
                    : 'Pipeline run active'
                }
              />
            )}
          </button>
          <button
            type="button"
            onClick={() => onSelectView('settings')}
            className={`inline-flex items-center justify-center gap-1 py-1.5 px-1 rounded-md text-[11px] font-medium transition-colors cursor-pointer ${
              activeView === 'settings'
                ? 'bg-[#1a1e26] text-white border border-[#2e3440]'
                : 'text-[#9ca3af] hover:text-white border border-transparent'
            }`}
          >
            <Settings className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
            <span className="truncate">Settings</span>
          </button>
        </div>
      </div>

      {/* Scrollable Workspace, SSH Hosts & Accounts Body */}
      <div className="flex-1 overflow-y-auto px-2.5 py-3 space-y-5">
        {/* Local Workspaces Section */}
        <section>
          <div className="px-1.5 mb-2 flex items-center justify-between gap-1">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
              Local Workspaces
            </span>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => setAddingWorkspace((v) => !v)}
                className="p-0.5 text-[#6b7280] hover:text-white transition-colors cursor-pointer"
                title="Type or paste a folder path manually"
              >
                <Keyboard className="w-3 h-3" />
              </button>
              <button
                type="button"
                onClick={() => void onBrowseWorkdir()}
                className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-[11px] text-[#d1d5db] hover:text-white transition-colors cursor-pointer"
                title="Browse and add a local folder"
              >
                <FolderPlus className="w-3 h-3 text-[#3b82f6]" />
                Add
              </button>
            </div>
          </div>

          {addingWorkspace && (
            <form
              onSubmit={handleAddWorkspaceSubmit}
              className="mb-2 p-2 rounded-md bg-[#1a1e26] border border-[#232730] space-y-1.5"
            >
              <input
                type="text"
                value={newWorkspacePath}
                onChange={(e) => setNewWorkspacePath(e.target.value)}
                placeholder="/home/user/projects/my-repo"
                autoFocus
                className="w-full px-2 py-1 rounded bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280]"
              />
              <div className="flex items-center justify-end gap-1.5">
                <button
                  type="button"
                  onClick={() => setAddingWorkspace(false)}
                  className="px-2 py-0.5 rounded text-[11px] text-[#9ca3af] hover:text-white cursor-pointer"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="px-2 py-0.5 rounded bg-[#3b82f6] hover:bg-[#2563eb] text-[11px] font-medium text-white cursor-pointer"
                >
                  Save
                </button>
              </div>
            </form>
          )}

          <div className="space-y-1.5">
            {Array.from(localTabsByWorkdir.entries()).map(
              ([wsPath, wsTabs]) => {
                const isSelected =
                  activeSshHostId === null && wsPath === activeWorkdir;
                return (
                  <div
                    key={wsPath}
                    className={`rounded-md border transition-colors ${
                      isSelected
                        ? 'bg-[#1a1e26]/90 border-[#3b82f6]/55'
                        : 'bg-[#13161b] border-[#232730]/70 hover:border-[#2e3440]'
                    }`}
                  >
                    <div className="group flex items-center justify-between gap-1 px-2 py-1.5">
                      <button
                        type="button"
                        onClick={() => onSelectWorkdir(wsPath)}
                        className="flex items-center gap-2 min-w-0 flex-1 text-left cursor-pointer"
                        title={wsPath}
                      >
                        <FolderGit2
                          className={`w-3.5 h-3.5 shrink-0 ${
                            isSelected ? 'text-[#3b82f6]' : 'text-[#6b7280]'
                          }`}
                        />
                        <span
                          className={`text-xs font-mono truncate ${
                            isSelected
                              ? 'text-white font-medium'
                              : 'text-[#d1d5db]'
                          }`}
                        >
                          {shortenPath(wsPath)}
                        </span>
                      </button>
                      {workspaces.length > 1 && wsTabs.length === 0 && (
                        <button
                          type="button"
                          onClick={() => onRemoveWorkdir(wsPath)}
                          title="Remove workspace from list"
                          className="opacity-0 group-hover:opacity-100 p-0.5 text-[#6b7280] hover:text-white transition-opacity cursor-pointer"
                        >
                          <X className="w-3 h-3" />
                        </button>
                      )}
                    </div>

                    {wsTabs.length > 0 && (
                      <div className="px-1.5 pb-1.5 space-y-0.5">
                        {wsTabs.map(renderNestedTabButton)}
                      </div>
                    )}
                  </div>
                );
              }
            )}
          </div>
        </section>

        {/* Remote Linux SSH Hosts Section */}
        <section>
          <div className="px-1.5 mb-2 flex items-center justify-between">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
              Remote Linux SSH Hosts
            </span>
            <button
              type="button"
              onClick={onOpenSshSettings}
              className="text-[11px] text-[#9ca3af] hover:text-white transition-colors cursor-pointer"
              title="Configure SSH Targets in Settings"
            >
              Configure
            </button>
          </div>

          {sshHosts.length === 0 ? (
            <button
              type="button"
              onClick={onOpenSshSettings}
              className="w-full px-2.5 py-2 rounded-md bg-[#1a1e26]/50 hover:bg-[#1a1e26] border border-dashed border-[#232730] text-left text-[11px] text-[#6b7280] hover:text-[#d1d5db] transition-colors cursor-pointer"
            >
              + Add a Linux SSH worker in Settings
            </button>
          ) : (
            <div className="space-y-1.5">
              {sshHosts.map((host) => {
                const isSelected = activeSshHostId === host.id;
                const hostTabs = sshTabsByHostId.get(host.id) ?? [];
                return (
                  <div
                    key={host.id}
                    className={`rounded-md border transition-colors ${
                      isSelected
                        ? 'bg-[#1a1e26]/95 border-[#a855f7]/60'
                        : 'bg-[#13161b] border-[#232730]/70 hover:border-[#2e3440]'
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => onSelectSshHost(host.id)}
                      className="w-full flex items-center justify-between gap-2 px-2 py-1.5 text-left cursor-pointer"
                      title={`${host.user}@${host.host}:${host.port} (${host.remote_workdir})`}
                    >
                      <div className="flex items-center gap-2 min-w-0">
                        <Server
                          className={`w-3.5 h-3.5 shrink-0 ${
                            isSelected ? 'text-[#c084fc]' : 'text-[#6b7280]'
                          }`}
                        />
                        <div className="min-w-0">
                          <div
                            className={`text-xs truncate ${
                              isSelected
                                ? 'text-white font-medium'
                                : 'text-[#d1d5db]'
                            }`}
                          >
                            {host.label}
                          </div>
                          <div className="text-[10px] font-mono text-[#6b7280] truncate">
                            {host.user}@{host.host}
                          </div>
                        </div>
                      </div>
                      <span
                        className={`shrink-0 px-1.5 py-0.5 rounded text-[9px] font-mono font-semibold border ${
                          isSelected
                            ? 'bg-[#10b981]/15 border-[#10b981]/45 text-[#34d399]'
                            : 'bg-[#a855f7]/15 border-[#a855f7]/40 text-[#c084fc]'
                        }`}
                      >
                        SSH
                      </span>
                    </button>

                    {hostTabs.length > 0 && (
                      <div className="px-1.5 pb-1.5 space-y-0.5">
                        {hostTabs.map(renderNestedTabButton)}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </section>

        {/* Account Profiles Section */}
        <section>
          <div className="px-1.5 mb-2 flex items-center justify-between gap-1">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
              Account Profiles
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={onOpenImportAccounts}
                title="Import browser Google accounts & share one Google login across web AI providers"
                className="inline-flex items-center gap-1 text-[11px] text-[#38bdf8] hover:text-white transition-colors cursor-pointer"
              >
                <Download className="w-3 h-3" />
                Import
              </button>
              <button
                type="button"
                onClick={() => {
                  if (
                    selectedProviderFilter !== 'all' &&
                    providers.some((p) => p.id === selectedProviderFilter)
                  ) {
                    setNewAccountProvider(selectedProviderFilter);
                  }
                  setAddingAccount((v) => !v);
                  setAccountError(null);
                }}
                className="inline-flex items-center gap-1 text-[11px] text-[#9ca3af] hover:text-white transition-colors cursor-pointer"
              >
                <UserPlus className="w-3 h-3" />
                Add
              </button>
            </div>
          </div>

          {/* Prominent Import Google / Browser Accounts action */}
          <button
            type="button"
            onClick={onOpenImportAccounts}
            title="Scan Firefox, Chrome, Brave, Chromium & Vivaldi profiles and share one Google login across web AI providers"
            className="mb-2 w-full inline-flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-md bg-[#38bdf8]/12 hover:bg-[#38bdf8]/22 border border-[#38bdf8]/40 text-[11px] font-medium text-[#bae6fd] hover:text-white transition-colors cursor-pointer"
          >
            <Download className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
            <span className="truncate">Import from Firefox / Browsers</span>
          </button>

          {/* Provider filter */}
          <div className="mb-2 flex items-center gap-1 flex-wrap px-0.5">
            <button
              type="button"
              onClick={() => setSelectedProviderFilter('all')}
              className={`px-2 py-0.5 rounded text-[10px] font-medium border transition-colors cursor-pointer ${
                selectedProviderFilter === 'all'
                  ? 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-[#60a5fa]'
                  : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
              }`}
            >
              All
            </button>
            {providers.map((p) => (
              <button
                key={p.id}
                type="button"
                onClick={() => setSelectedProviderFilter(p.id)}
                className={`px-2 py-0.5 rounded text-[10px] font-medium border transition-colors cursor-pointer ${
                  selectedProviderFilter === p.id
                    ? 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-[#60a5fa]'
                    : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                }`}
              >
                {p.id.replace(/^browser:/, 'web:')}
              </button>
            ))}
          </div>

          {selectedProviderFilter !== 'all' &&
            isBrowserProviderId(selectedProviderFilter) && (
              <button
                type="button"
                disabled={signingInKey === `provider:${selectedProviderFilter}`}
                onClick={() =>
                  void handleBrowserSignIn(selectedProviderFilter, null)
                }
                className="mb-2 w-full inline-flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-md bg-[#38bdf8]/12 hover:bg-[#38bdf8]/20 border border-[#38bdf8]/40 disabled:opacity-50 text-[11px] font-medium text-[#7dd3fc] hover:text-white transition-colors cursor-pointer"
              >
                <Globe className="w-3.5 h-3.5 text-[#38bdf8]" />
                {signingInKey === `provider:${selectedProviderFilter}`
                  ? 'Opening Browser…'
                  : `Sign In to ${
                      providers.find((p) => p.id === selectedProviderFilter)
                        ?.display_name ?? selectedProviderFilter
                    }`}
              </button>
            )}

          {addingAccount && (
            <form
              onSubmit={handleCreateAccountSubmit}
              className="mb-2 p-2.5 rounded-md bg-[#1a1e26] border border-[#232730] space-y-2"
            >
              <div>
                <label className="block text-[10px] text-[#9ca3af] mb-1">
                  Provider
                </label>
                <select
                  value={newAccountProvider}
                  onChange={(e) => setNewAccountProvider(e.target.value)}
                  className="w-full px-2 py-1 rounded bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white"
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
              <div>
                <label className="block text-[10px] text-[#9ca3af] mb-1">
                  Account Label
                </label>
                <input
                  type="text"
                  value={newAccountName}
                  onChange={(e) => setNewAccountName(e.target.value)}
                  placeholder="work-2 or personal"
                  autoFocus
                  className="w-full px-2 py-1 rounded bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
                />
              </div>
              <div className="flex items-center justify-end gap-1.5">
                <button
                  type="button"
                  onClick={() => setAddingAccount(false)}
                  className="px-2 py-1 rounded text-[11px] text-[#9ca3af] hover:text-white cursor-pointer"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={accountBusy || !newAccountName.trim()}
                  className="px-2.5 py-1 rounded bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-[11px] font-medium text-white cursor-pointer"
                >
                  {accountBusy ? 'Creating…' : 'Create'}
                </button>
              </div>
              <div className="pt-2 border-t border-[#232730]">
                <button
                  type="button"
                  onClick={() => {
                    setAddingAccount(false);
                    onOpenImportAccounts();
                  }}
                  className="w-full inline-flex items-center justify-center gap-1.5 px-2 py-1 rounded bg-[#0d0f12] hover:bg-[#232730] border border-[#38bdf8]/35 text-[11px] text-[#7dd3fc] hover:text-white cursor-pointer"
                >
                  <Globe className="w-3 h-3 text-[#38bdf8]" />
                  Import Google accounts from Firefox / Chrome / Brave…
                </button>
              </div>
            </form>
          )}

          {accountError && (
            <div className="mb-2 px-2 py-1.5 rounded bg-[#f59e0b]/10 border border-[#f59e0b]/35 text-[11px] text-[#fbbf24]">
              {accountError}
            </div>
          )}

          <div className="space-y-1">
            {filteredProfiles.length === 0 ? (
              <div className="px-2 py-2.5 rounded-md bg-[#1a1e26]/50 border border-[#232730]/60 text-[11px] text-[#6b7280]">
                No account profiles loaded yet.
              </div>
            ) : (
              filteredProfiles.map((profile) => {
                const isReady = profile.status === 'ready';
                const isLimited = profile.status === 'rate_limited';
                const isBrowser = isBrowserProviderId(profile.provider_id);
                return (
                  <div
                    key={profile.id}
                    className="px-2 py-1.5 rounded-md bg-[#1a1e26] border border-[#232730] flex items-center justify-between gap-2"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span
                          className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                            isReady
                              ? 'bg-[#10b981]'
                              : isLimited
                                ? 'bg-[#f59e0b]'
                                : 'bg-[#6b7280]'
                          }`}
                        />
                        <span
                          className="text-[11px] font-medium text-white truncate"
                          title={`${profile.label} — ${profile.provider_id}`}
                        >
                          {profile.label}
                        </span>
                        <span className="px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[10px] font-mono text-[#9ca3af] shrink-0">
                          {profile.provider_id}
                        </span>
                      </div>
                      <div className="mt-0.5 flex items-center gap-2 text-[10px]">
                        <span
                          className={
                            isReady
                              ? 'text-[#34d399]'
                              : isLimited
                                ? 'text-[#fbbf24]'
                                : 'text-[#9ca3af]'
                          }
                        >
                          {isReady
                            ? 'Ready'
                            : isLimited
                              ? 'RateLimited'
                              : 'Disabled'}
                        </span>
                        <span className="text-[#6b7280]">
                          • {profile.requests_count} req
                        </span>
                      </div>
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      {isBrowser && (
                        <button
                          type="button"
                          onClick={() =>
                            void handleBrowserSignIn(
                              profile.provider_id,
                              profile.id
                            )
                          }
                          disabled={signingInKey === profile.id}
                          title="Open persistent browser window to sign in & save session"
                          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#38bdf8]/15 hover:bg-[#38bdf8]/25 border border-[#38bdf8]/40 text-[10px] font-medium text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
                        >
                          <ExternalLink className="w-2.5 h-2.5" />
                          {signingInKey === profile.id ? 'Opening…' : 'Sign In'}
                        </button>
                      )}

                      {!isReady ? (
                        <button
                          type="button"
                          onClick={() => handleResetReady(profile.id)}
                          disabled={resettingProfileId === profile.id}
                          title="Reset profile status back to Ready"
                          className="shrink-0 inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#f59e0b]/15 hover:bg-[#f59e0b]/25 border border-[#f59e0b]/40 text-[10px] font-medium text-[#fbbf24] cursor-pointer disabled:opacity-50"
                        >
                          <RefreshCw
                            className={`w-2.5 h-2.5 ${
                              resettingProfileId === profile.id
                                ? 'animate-spin'
                                : ''
                            }`}
                          />
                          Reset Ready
                        </button>
                      ) : (
                        <CheckCircle2 className="w-3.5 h-3.5 text-[#10b981]/80 shrink-0" />
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </section>
      </div>

      {/* Footer Bar: Vault & Voice Toggles */}
      <div className="p-2.5 border-t border-[#232730] bg-[#13161b] grid grid-cols-2 gap-2 shrink-0">
        <button
          type="button"
          onClick={onToggleVault}
          className={`flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-md border text-xs font-medium transition-colors cursor-pointer ${
            vaultOpen
              ? 'bg-[#3b82f6]/15 border-[#3b82f6]/50 text-white'
              : 'bg-[#1a1e26] border-[#232730] text-[#d1d5db] hover:border-[#323846] hover:text-white'
          }`}
        >
          <Archive className="w-3.5 h-3.5 text-[#3b82f6]" />
          <span>Vault</span>
          <span className="px-1.5 py-0.2 rounded-full bg-[#0d0f12] border border-[#232730] text-[10px] font-mono text-[#9ca3af]">
            {vaultCount}
          </span>
        </button>

        <button
          type="button"
          onClick={onToggleVoice}
          className={`flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-md border text-xs font-medium transition-colors cursor-pointer ${
            voiceOpen || voiceStatus.recording
              ? 'bg-[#3b82f6]/15 border-[#3b82f6]/50 text-white'
              : 'bg-[#1a1e26] border-[#232730] text-[#d1d5db] hover:border-[#323846] hover:text-white'
          }`}
        >
          <Mic
            className={`w-3.5 h-3.5 ${
              voiceStatus.recording
                ? 'text-[#f59e0b] animate-pulse'
                : 'text-[#38bdf8]'
            }`}
          />
          <span>{voiceStatus.recording ? 'Listening' : 'Voice'}</span>
        </button>
      </div>

      {/* Drag-resize handle */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize sidebar"
        onMouseDown={handleResizeMouseDown}
        onDoubleClick={() => setSidebarWidth(DEFAULT_SIDEBAR_WIDTH)}
        title="Drag to resize left column (double-click to reset)"
        className={`absolute top-0 right-0 w-1.5 h-full cursor-col-resize z-20 transition-colors ${
          isResizing ? 'bg-[#3b82f6]' : 'hover:bg-[#3b82f6]/50'
        }`}
      />
    </aside>
  );
};
