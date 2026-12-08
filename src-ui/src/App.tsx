import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Cpu, Globe, Laptop, OctagonX, Plus, Server, Terminal, X } from 'lucide-react';
import { CommandBar } from './components/CommandBar';
import { GitHubIngestModal } from './components/GitHubIngestModal';
import { ImportAccountsModal } from './components/ImportAccountsModal';
import { PipelineMiniStepper } from './components/PipelineMiniStepper';
import { PipelineView } from './components/PipelineView';
import { QuickApiModal } from './components/QuickApiModal';
import { SettingsView, type SettingsTabId } from './components/SettingsView';
import { Sidebar, type AppView } from './components/Sidebar';
import { TerminalPane } from './components/TerminalPane';
import { VaultDrawer } from './components/VaultDrawer';
import { VoicePanel } from './components/VoicePanel';
import {
  FALLBACK_PROVIDERS,
  FALLBACK_SETTINGS,
  FALLBACK_VOICE_STATUS,
  formatError,
  isTauriRuntime,
  tauriApi,
} from './lib/tauri';
import {
  TAB_STATUS_STYLES,
  type AccountProfile,
  type ApiProviderConfig,
  type AppSettings,
  type BrowserProviderConfig,
  type DispatchMode,
  type PipelineEventPayload,
  type PipelineRunSummary,
  type PipelineStageRecord,
  type ProviderConfig,
  type ProviderInfo,
  type StageId,
  type TabInfo,
  type TabLimitReachedEvent,
  type VaultItemMeta,
  type VaultKind,
  type VoiceHistoryEntry,
  type VoiceStatusInfo,
  type WorkspaceIsolationMode,
} from './types/harness';

const WORKSPACES_STORAGE_KEY = 'ai-harness.workspaces';
const LEGACY_WINDOWS_DEFAULT = 'c:\\coding\\coding harness\\ai-harness';
const DEFAULT_WORKDIR = '/home';

function isWindowsDrivePath(p: string): boolean {
  return /^[a-zA-Z]:\\/.test(p.trim());
}

function loadInitialWorkspaces(): string[] {
  try {
    const raw = localStorage.getItem(WORKSPACES_STORAGE_KEY);
    if (raw) {
      const parsed: unknown = JSON.parse(raw);
      if (
        Array.isArray(parsed) &&
        parsed.length > 0 &&
        parsed.every((v) => typeof v === 'string' && v.trim().length > 0)
      ) {
        return parsed;
      }
    }
  } catch {
    // Ignore storage errors
  }
  return [DEFAULT_WORKDIR];
}

export const App: React.FC = () => {
  const tauriAvailable = isTauriRuntime();

  const [activeView, setActiveView] = useState<AppView>('workspace');
  const [settingsTab, setSettingsTab] = useState<SettingsTabId>('models');
  const [settings, setSettings] = useState<AppSettings>(FALLBACK_SETTINGS);

  const [workspaces, setWorkspaces] = useState<string[]>(loadInitialWorkspaces);
  const [activeWorkdir, setActiveWorkdir] = useState<string>(
    () => loadInitialWorkspaces()[0] ?? DEFAULT_WORKDIR
  );
  const [activeSshHostId, setActiveSshHostId] = useState<string | null>(null);

  const [providers, setProviders] =
    useState<ProviderInfo[]>(FALLBACK_PROVIDERS);
  const [profiles, setProfiles] = useState<AccountProfile[]>([]);
  const [tabs, setTabs] = useState<TabInfo[]>([]);
  const [activeTabId, setActiveTabId] = useState<string | null>(null);
  const [limitInfoByTab, setLimitInfoByTab] = useState<
    Record<string, TabLimitReachedEvent>
  >({});

  // CommandBar state
  const [prompt, setPrompt] = useState('');
  const [dispatchMode, setDispatchMode] = useState<DispatchMode>('router');
  const [directTarget, setDirectTarget] = useState('cli:claude');
  const [continueTabId, setContinueTabId] = useState<string | null>(null);
  const [selectedSkills, setSelectedSkills] = useState<string[]>([]);
  const [isolationMode, setIsolationMode] =
    useState<WorkspaceIsolationMode>('auto');
  const [dispatching, setDispatching] = useState(false);
  const [spawnNotice, setSpawnNotice] = useState<{
    message: string;
    isFallback: boolean;
  } | null>(null);
  const promptInputRef = useRef<HTMLTextAreaElement | null>(null);

  // Vault state
  const [vaultItems, setVaultItems] = useState<VaultItemMeta[]>([]);
  const [vaultOpen, setVaultOpen] = useState(false);

  // Voice state
  const [voiceStatus, setVoiceStatus] = useState<VoiceStatusInfo>(
    FALLBACK_VOICE_STATUS
  );
  const [voiceOpen, setVoiceOpen] = useState(false);
  const [voiceBusy, setVoiceBusy] = useState(false);
  const [voiceError, setVoiceError] = useState<string | null>(null);
  const [voiceHistory, setVoiceHistory] = useState<VoiceHistoryEntry[]>([]);
  const [liveTranscript, setLiveTranscript] = useState('');
  const [voiceAudioLevel, setVoiceAudioLevel] = useState(0);
  const manualStopInFlightRef = useRef(false);
  const promptRef = useRef(prompt);
  const promptBaseBeforeVoiceRef = useRef<string | null>(null);

  useEffect(() => {
    promptRef.current = prompt;
  }, [prompt]);

  // Keep continueTabId pointing at a live open tab, and fall back from continue_tab if none remain.
  useEffect(() => {
    const continuable = tabs.filter((t) => t.status !== 'exited');
    if (continuable.length === 0) {
      if (continueTabId !== null) setContinueTabId(null);
      if (dispatchMode === 'continue_tab') setDispatchMode('router');
      return;
    }
    if (!continueTabId || !continuable.some((t) => t.tab_id === continueTabId)) {
      const preferred =
        continuable.find((t) => t.tab_id === activeTabId) ?? continuable[0];
      setContinueTabId(preferred.tab_id);
    }
  }, [tabs, activeTabId, continueTabId, dispatchMode]);

  // Quick Custom API, Force Shutdown, Browser Account Import, and Quarantine Ingest modals
  const [quickApiOpen, setQuickApiOpen] = useState(false);
  const [forceStopOpen, setForceStopOpen] = useState(false);
  const [forceStopBusy, setForceStopBusy] = useState(false);
  const [importAccountsOpen, setImportAccountsOpen] = useState(false);
  const [ingestModalOpen, setIngestModalOpen] = useState(false);
  const [ingestInitialUrl, setIngestInitialUrl] = useState<string | null>(null);

  // Pipeline state for MiniStepper & PipelineView coordination
  const [latestPipelineRun, setLatestPipelineRun] =
    useState<PipelineRunSummary | null>(null);
  const [latestPipelineStages, setLatestPipelineStages] = useState<
    PipelineStageRecord[]
  >([]);
  const [selectedPipelineRunId, setSelectedPipelineRunId] = useState<
    string | null
  >(null);
  const [pipelineInspectorStageId, setPipelineInspectorStageId] =
    useState<StageId | null>(null);
  const latestPipelineRunIdRef = useRef<string | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem(WORKSPACES_STORAGE_KEY, JSON.stringify(workspaces));
    } catch {
      // Ignore storage errors
    }
  }, [workspaces]);

  const ensureWorkspacePresent = useCallback((workdir: string) => {
    const trimmed = workdir.trim();
    if (!trimmed) return;
    setWorkspaces((prev) =>
      prev.includes(trimmed) ? prev : [...prev, trimmed]
    );
  }, []);

  const refreshProfilesForProviders = useCallback(
    async (providerList: ProviderInfo[]) => {
      const results = await Promise.allSettled(
        providerList.map((p) => tauriApi.listProfiles(p.id))
      );
      const merged: AccountProfile[] = [];
      for (const res of results) {
        if (res.status === 'fulfilled') {
          merged.push(...res.value);
        }
      }
      setProfiles(merged);
    },
    []
  );

  const refreshProviderProfiles = useCallback(async (providerId: string) => {
    try {
      const updated = await tauriApi.listProfiles(providerId);
      setProfiles((prev) => [
        ...prev.filter((p) => p.provider_id !== providerId),
        ...updated,
      ]);
    } catch {
      // Non-fatal
    }
  }, []);

  const refreshVault = useCallback(async () => {
    try {
      const list = await tauriApi.vaultList();
      setVaultItems(list);
    } catch {
      // Non-fatal
    }
  }, []);

  // Initial load
  useEffect(() => {
    let cancelled = false;

    const bootstrap = async () => {
      const [
        loadedSettings,
        loadedProviders,
        loadedTabs,
        loadedVault,
        loadedVoice,
        defaultWorkdir,
      ] = await Promise.all([
        tauriApi.getSettings().catch(() => FALLBACK_SETTINGS),
        tauriApi.listProviders().catch(() => FALLBACK_PROVIDERS),
        tauriApi.listTabs().catch(() => [] as TabInfo[]),
        tauriApi.vaultList().catch(() => [] as VaultItemMeta[]),
        tauriApi.voiceStatus().catch(() => FALLBACK_VOICE_STATUS),
        tauriApi.getDefaultWorkdir().catch(() => DEFAULT_WORKDIR),
      ]);

      if (cancelled) return;

      // On POSIX/Linux hosts, replace stale legacy Windows default workdir with the real host path.
      const isPosixHost = defaultWorkdir.startsWith('/');
      setWorkspaces((prev) => {
        const cleaned = isPosixHost
          ? prev.filter(
              (w) =>
                w.toLowerCase() !== LEGACY_WINDOWS_DEFAULT &&
                w !== DEFAULT_WORKDIR &&
                !isWindowsDrivePath(w)
            )
          : prev;
        if (cleaned.length === 0) {
          return [defaultWorkdir];
        }
        return cleaned;
      });
      setActiveWorkdir((prev) => {
        if (
          isPosixHost &&
          (prev.toLowerCase() === LEGACY_WINDOWS_DEFAULT ||
            prev === DEFAULT_WORKDIR ||
            isWindowsDrivePath(prev))
        ) {
          return defaultWorkdir;
        }
        return prev;
      });

      setSettings(loadedSettings);
      setIsolationMode(loadedSettings.workspace_isolation ?? 'auto');

      const resolvedProviders =
        loadedProviders.length > 0 ? loadedProviders : FALLBACK_PROVIDERS;
      setProviders(resolvedProviders);
      if (
        resolvedProviders.length > 0 &&
        !resolvedProviders.some((p) => p.target_id === directTarget)
      ) {
        setDirectTarget(resolvedProviders[0].target_id);
      }

      setTabs(loadedTabs);
      if (loadedTabs.length > 0) {
        setActiveTabId((prev) => prev ?? loadedTabs[0].tab_id);
        for (const t of loadedTabs) {
          if (t.execution_target?.kind !== 'ssh_remote') {
            ensureWorkspacePresent(t.worktree_repo_root ?? t.workdir);
          }
        }
      }

      setVaultItems(loadedVault);
      setVoiceStatus(loadedVoice);

      const recentRuns = await tauriApi.listPipelineRuns(1).catch(() => []);
      if (!cancelled && recentRuns.length > 0) {
        const latest = recentRuns[0];
        latestPipelineRunIdRef.current = latest.run_id;
        setLatestPipelineRun(latest);
        setSelectedPipelineRunId((prev) => prev ?? latest.run_id);
        const detail = await tauriApi
          .getPipelineRunDetail(latest.run_id)
          .catch(() => null);
        if (!cancelled && detail) {
          setLatestPipelineStages(detail.stages);
        }
      }

      await refreshProfilesForProviders(resolvedProviders);
    };

    void bootstrap();

    return () => {
      cancelled = true;
    };
  }, [ensureWorkspacePresent, refreshProfilesForProviders, directTarget]);

  const joinPromptAndSpeech = useCallback((base: string, speech: string) => {
    if (!speech) return base;
    if (!base) return speech;
    const needsSeparator = !/\s$/.test(base);
    return needsSeparator ? `${base} ${speech}` : `${base}${speech}`;
  }, []);

  const appendVerbatimTranscript = useCallback(
    (transcript: string, replaceLiveSession = false) => {
      if (!transcript) return;
      if (replaceLiveSession && promptBaseBeforeVoiceRef.current !== null) {
        const base = promptBaseBeforeVoiceRef.current;
        promptBaseBeforeVoiceRef.current = null;
        setPrompt(joinPromptAndSpeech(base, transcript));
      } else {
        setPrompt((prev) => joinPromptAndSpeech(prev, transcript));
      }
      setLiveTranscript('');
      setVoiceAudioLevel(0);
      setVoiceHistory((prev) => [
        {
          id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
          transcript,
          timestamp: new Date().toLocaleTimeString(),
        },
        ...prev,
      ]);
    },
    [joinPromptAndSpeech]
  );

  // Subscribe to Tauri v2 backend events
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];

    const bind = async () => {
      const u1 = await tauriApi.onTabCreated((tab) => {
        if (!active) return;
        if (tab.execution_target?.kind !== 'ssh_remote') {
          ensureWorkspacePresent(tab.worktree_repo_root ?? tab.workdir);
        }
        setTabs((prev) => {
          const exists = prev.some((t) => t.tab_id === tab.tab_id);
          return exists
            ? prev.map((t) => (t.tab_id === tab.tab_id ? tab : t))
            : [...prev, tab];
        });
        setActiveTabId(tab.tab_id);
      });

      const u3 = await tauriApi.onTabStatus((evt) => {
        if (!active) return;
        setTabs((prev) =>
          prev.map((t) =>
            t.tab_id === evt.tab_id ? { ...t, status: evt.status } : t
          )
        );
        if (evt.status !== 'limit_reached') {
          setLimitInfoByTab((prev) => {
            if (!(evt.tab_id in prev)) return prev;
            const next = { ...prev };
            delete next[evt.tab_id];
            return next;
          });
        }
      });

      const u4 = await tauriApi.onTabLimitReached((evt) => {
        if (!active) return;
        setLimitInfoByTab((prev) => ({ ...prev, [evt.tab_id]: evt }));
        setTabs((prev) =>
          prev.map((t) =>
            t.tab_id === evt.tab_id ? { ...t, status: 'limit_reached' } : t
          )
        );
        void refreshProviderProfiles(evt.provider_id);
      });

      const u5 = await tauriApi.onVoiceState((evt) => {
        if (!active) return;
        setVoiceStatus((prev) => ({ ...prev, recording: evt.recording }));
        if (evt.recording && promptBaseBeforeVoiceRef.current === null) {
          promptBaseBeforeVoiceRef.current = promptRef.current;
          setLiveTranscript('');
        }
        if (evt.error) {
          setVoiceError(evt.error);
          if (!evt.recording) {
            setLiveTranscript('');
            setVoiceAudioLevel(0);
            promptBaseBeforeVoiceRef.current = null;
          }
        }
        if (evt.transcript && !manualStopInFlightRef.current) {
          appendVerbatimTranscript(evt.transcript, true);
        } else if (!evt.recording && !manualStopInFlightRef.current) {
          setLiveTranscript('');
          setVoiceAudioLevel(0);
          promptBaseBeforeVoiceRef.current = null;
        }
      });

      const u6 = await tauriApi.onVoicePartial((evt) => {
        if (!active) return;
        setVoiceAudioLevel(evt.recording ? evt.audio_level : 0);
        if (!evt.recording) return;
        if (evt.text && evt.text.trim()) {
          const text = evt.text.trim();
          setLiveTranscript(text);
          if (promptBaseBeforeVoiceRef.current === null) {
            promptBaseBeforeVoiceRef.current = promptRef.current;
          }
          setPrompt(joinPromptAndSpeech(promptBaseBeforeVoiceRef.current, text));
        }
      });

      const u7 = await tauriApi.subscribePipeline(
        null,
        (payload: PipelineEventPayload) => {
          if (!active) return;
          if (payload.kind === 'run_updated') {
            const run = payload.run;
            const isNewRun = latestPipelineRunIdRef.current !== run.run_id;
            latestPipelineRunIdRef.current = run.run_id;
            setLatestPipelineRun(run);
            if (isNewRun) {
              setLatestPipelineStages([]);
              setSelectedPipelineRunId(run.run_id);
            }
          } else if (payload.kind === 'stage_updated') {
            if (latestPipelineRunIdRef.current !== payload.run_id) {
              latestPipelineRunIdRef.current = payload.run_id;
              setLatestPipelineStages([payload.stage]);
            } else {
              setLatestPipelineStages((prev) => {
                const exists = prev.some(
                  (s) => s.stage_id === payload.stage.stage_id
                );
                return exists
                  ? prev.map((s) =>
                      s.stage_id === payload.stage.stage_id ? payload.stage : s
                    )
                  : [...prev, payload.stage].sort(
                      (a, b) => a.ordinal - b.ordinal
                    );
              });
            }
          }
        }
      );

      unlisteners.push(u1, u3, u4, u5, u6, u7);
    };

    void bind();

    return () => {
      active = false;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [
    appendVerbatimTranscript,
    ensureWorkspacePresent,
    joinPromptAndSpeech,
    refreshProviderProfiles,
  ]);

  const applySpawnResult = useCallback(
    (tabsSpawned: TabInfo[], note: string | null, usedFallback: boolean) => {
      if (tabsSpawned.length > 0) {
        setTabs((prev) => {
          const next = [...prev];
          for (const spawned of tabsSpawned) {
            const idx = next.findIndex((t) => t.tab_id === spawned.tab_id);
            if (idx >= 0) {
              next[idx] = spawned;
            } else {
              next.push(spawned);
            }
          }
          return next;
        });
        setActiveTabId(tabsSpawned[0].tab_id);
        setActiveView('workspace');
        for (const spawned of tabsSpawned) {
          if (spawned.execution_target?.kind !== 'ssh_remote') {
            ensureWorkspacePresent(
              spawned.worktree_repo_root ?? spawned.workdir
            );
          }
        }
      }
      if (note) {
        setSpawnNotice({ message: note, isFallback: usedFallback });
      }
    },
    [ensureWorkspacePresent]
  );

  const handleDispatch = async () => {
    if (!prompt.trim() || dispatching) return;
    setDispatching(true);
    setSpawnNotice(null);
    try {
      if (dispatchMode === 'continue_tab') {
        const continuable = tabs.filter((t) => t.status !== 'exited');
        const targetTab =
          continuable.find((t) => t.tab_id === continueTabId) ??
          continuable.find((t) => t.tab_id === activeTabId) ??
          continuable[0];
        if (!targetTab) {
          throw new Error(
            'No running tab selected — switch to Lossless Router or Direct Target to open a new tab.'
          );
        }
        const updated = await tauriApi.sendPromptToTab({
          tabId: targetTab.tab_id,
          prompt,
          skills: selectedSkills,
        });
        setTabs((prev) =>
          prev.map((t) => (t.tab_id === updated.tab_id ? updated : t))
        );
        setActiveTabId(updated.tab_id);
        setActiveView('workspace');
        setPrompt('');
        setSpawnNotice({
          message:
            updated.kind === 'browser'
              ? `Staged follow-up in ${updated.display_name} (${updated.profile_label}) — press Enter in the browser window.`
              : `Sent follow-up into ${updated.display_name} (${updated.profile_label}).`,
          isFallback: false,
        });
      } else {
        const useRouterMode = dispatchMode === 'router';
        const result = await tauriApi.routeAndSpawn({
          prompt,
          workdir: activeWorkdir,
          useRouter: useRouterMode,
          directTarget: useRouterMode ? null : directTarget,
          skills: selectedSkills,
          sshHostId: activeSshHostId,
          isolationMode,
        });

        applySpawnResult(result.tabs, result.note, result.used_fallback);
        setPrompt('');
        await refreshProfilesForProviders(providers);
      }
    } catch (err) {
      setSpawnNotice({
        message: formatError(err),
        isFallback: true,
      });
    } finally {
      setDispatching(false);
    }
  };

  const handleKillTab = async (tabId: string) => {
    try {
      await tauriApi.killTab(tabId);
    } catch {
      // Remove tab locally even if already exited
    }
    setLimitInfoByTab((prev) => {
      const next = { ...prev };
      delete next[tabId];
      return next;
    });

    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.tab_id === tabId);
      const filtered = prev.filter((t) => t.tab_id !== tabId);
      setActiveTabId((curr) => {
        if (curr !== tabId) return curr;
        if (filtered.length === 0) return null;
        const fallbackIdx = Math.min(idx, filtered.length - 1);
        return filtered[Math.max(0, fallbackIdx)].tab_id;
      });
      return filtered;
    });
  };

  const handleSwitchAccount = async (tabId: string, nextProfileId: string) => {
    const updatedTab = await tauriApi.switchTabAccount(tabId, nextProfileId);
    setTabs((prev) =>
      prev.map((t) => (t.tab_id === updatedTab.tab_id ? updatedTab : t))
    );
    setLimitInfoByTab((prev) => {
      const next = { ...prev };
      delete next[tabId];
      return next;
    });
    await refreshProviderProfiles(updatedTab.provider_id);
  };

  const handleCreateProfile = async (
    providerId: string,
    accountName: string
  ) => {
    const created = await tauriApi.createProfile(providerId, accountName);
    setProfiles((prev) => [
      ...prev.filter((p) => p.id !== created.id),
      created,
    ]);
  };

  const handleMarkProfileReady = async (profileId: string) => {
    const updated = await tauriApi.markProfileReady(profileId);
    setProfiles((prev) =>
      prev.map((p) => (p.id === updated.id ? updated : p))
    );
  };

  const handleVoicePushToTalk = async () => {
    setVoiceBusy(true);
    setVoiceError(null);
    try {
      if (voiceStatus.recording) {
        manualStopInFlightRef.current = true;
        try {
          const transcript = await tauriApi.voiceStopAndTranscribe();
          setVoiceStatus((prev) => ({ ...prev, recording: false }));
          if (transcript) {
            appendVerbatimTranscript(transcript, true);
          } else {
            if (promptBaseBeforeVoiceRef.current !== null && !liveTranscript) {
              setPrompt(promptBaseBeforeVoiceRef.current);
            }
            promptBaseBeforeVoiceRef.current = null;
            setLiveTranscript('');
            setVoiceAudioLevel(0);
          }
        } finally {
          manualStopInFlightRef.current = false;
        }
      } else {
        promptBaseBeforeVoiceRef.current = promptRef.current;
        setLiveTranscript('');
        setVoiceAudioLevel(0);
        await tauriApi.voiceStart();
        setVoiceStatus((prev) => ({ ...prev, recording: true }));
      }
    } catch (err) {
      setVoiceError(formatError(err));
      setVoiceStatus((prev) => ({ ...prev, recording: false }));
      setLiveTranscript('');
      setVoiceAudioLevel(0);
      promptBaseBeforeVoiceRef.current = null;
    } finally {
      setVoiceBusy(false);
    }
  };

  const handleVoiceStopAndRoute = async () => {
    setVoiceBusy(true);
    setVoiceError(null);
    manualStopInFlightRef.current = true;
    try {
      const continuable = tabs.filter((t) => t.status !== 'exited');
      const continueTarget =
        dispatchMode === 'continue_tab'
          ? (continuable.find((t) => t.tab_id === continueTabId) ??
            continuable.find((t) => t.tab_id === activeTabId) ??
            continuable[0] ??
            null)
          : null;

      if (continueTarget) {
        const transcript = await tauriApi.voiceStopAndTranscribe();
        setVoiceStatus((prev) => ({ ...prev, recording: false }));
        if (promptBaseBeforeVoiceRef.current !== null) {
          setPrompt(promptBaseBeforeVoiceRef.current);
          promptBaseBeforeVoiceRef.current = null;
        }
        setLiveTranscript('');
        setVoiceAudioLevel(0);
        if (transcript && transcript.trim()) {
          setVoiceHistory((prev) => [
            {
              id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
              transcript,
              timestamp: new Date().toLocaleTimeString(),
            },
            ...prev,
          ]);
          const updated = await tauriApi.sendPromptToTab({
            tabId: continueTarget.tab_id,
            prompt: transcript,
            skills: selectedSkills,
          });
          setTabs((prev) =>
            prev.map((t) => (t.tab_id === updated.tab_id ? updated : t))
          );
          setActiveTabId(updated.tab_id);
          setActiveView('workspace');
          setSpawnNotice({
            message: `Voice follow-up sent into ${updated.display_name} (${updated.profile_label}).`,
            isFallback: false,
          });
        }
        setVoiceOpen(false);
      } else {
        const useRouterMode = dispatchMode === 'router';
        const res = await tauriApi.voiceStopAndRoute({
          workdir: activeWorkdir,
          useRouter: useRouterMode,
          directTarget: useRouterMode ? null : directTarget,
          skills: selectedSkills,
          sshHostId: activeSshHostId,
          isolationMode,
        });
        setVoiceStatus((prev) => ({ ...prev, recording: false }));
        if (promptBaseBeforeVoiceRef.current !== null) {
          setPrompt(promptBaseBeforeVoiceRef.current);
          promptBaseBeforeVoiceRef.current = null;
        }
        setLiveTranscript('');
        setVoiceAudioLevel(0);
        if (res.transcript) {
          setVoiceHistory((prev) => [
            {
              id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
              transcript: res.transcript,
              timestamp: new Date().toLocaleTimeString(),
            },
            ...prev,
          ]);
        }
        applySpawnResult(
          res.routed.tabs,
          res.routed.note,
          res.routed.used_fallback
        );
        setVoiceOpen(false);
        await refreshProfilesForProviders(providers);
      }
    } catch (err) {
      setVoiceError(formatError(err));
      setVoiceStatus((prev) => ({ ...prev, recording: false }));
    } finally {
      manualStopInFlightRef.current = false;
      setVoiceBusy(false);
    }
  };

  const handleToggleSkill = (skillRef: string) => {
    setSelectedSkills((prev) =>
      prev.includes(skillRef)
        ? prev.filter((s) => s !== skillRef)
        : [...prev, skillRef]
    );
  };

  const handleSaveResearch = async (params: {
    tabId: string;
    workdir: string;
    slug: string;
    addToVault: boolean;
    markdownOverride: string | null;
    sshHostId: string | null;
  }): Promise<string> => {
    const savedPath = await tauriApi.saveResearchToVault(params);
    if (params.addToVault) {
      await refreshVault();
    }
    return savedPath;
  };

  const handleUpsertVaultItem = async (params: {
    kind: VaultKind;
    name: string;
    tags: string[];
    description: string;
    content: string;
  }): Promise<VaultItemMeta> => {
    const saved = await tauriApi.vaultUpsert(params);
    await refreshVault();
    return saved;
  };

  const handleDeleteVaultItem = async (kind: VaultKind, name: string) => {
    await tauriApi.vaultDelete(kind, name);
    await refreshVault();
  };

  const handleSaveSettings = async (next: AppSettings) => {
    await tauriApi.saveSettings(next);
    setSettings(next);
    if (
      activeSshHostId &&
      !next.ssh_hosts.some((h) => h.id === activeSshHostId)
    ) {
      setActiveSshHostId(null);
    }
    const updatedVoice = await tauriApi
      .voiceStatus()
      .catch(() => voiceStatus);
    setVoiceStatus(updatedVoice);
  };

  const handleRegisterCliProvider = async (
    config: ProviderConfig
  ): Promise<ProviderInfo> => {
    const info = await tauriApi.registerCliProvider(config);
    const updatedProviders = await tauriApi
      .listProviders()
      .catch(() => [...providers.filter((p) => p.id !== info.id), info]);
    setProviders(updatedProviders);
    await refreshProviderProfiles(info.id);
    return info;
  };

  const handleRegisterApiProvider = async (config: ApiProviderConfig) => {
    const updatedProviders = await tauriApi.registerApiProvider(config);
    setProviders(updatedProviders);
    setSettings((prev) => ({
      ...prev,
      custom_api_providers: [
        ...(prev.custom_api_providers ?? []).filter((p) => p.id !== config.id),
        config,
      ],
    }));
    await refreshProfilesForProviders(updatedProviders);
  };

  const handleRemoveApiProvider = async (providerId: string) => {
    const updatedProviders = await tauriApi.removeApiProvider(providerId);
    setProviders(updatedProviders);
    setSettings((prev) => ({
      ...prev,
      custom_api_providers: (prev.custom_api_providers ?? []).filter(
        (p) => p.id !== providerId && `api:${p.id}` !== providerId
      ),
    }));
  };

  const handleRegisterBrowserProvider = async (
    config: BrowserProviderConfig
  ) => {
    const updatedProviders = await tauriApi.registerBrowserProvider(config);
    setProviders(updatedProviders);
    setSettings((prev) => ({
      ...prev,
      custom_browser_providers: [
        ...(prev.custom_browser_providers ?? []).filter(
          (p) => p.id !== config.id
        ),
        config,
      ],
    }));
    await refreshProfilesForProviders(updatedProviders);
  };

  const handleRemoveBrowserProvider = async (providerId: string) => {
    const updatedProviders = await tauriApi.removeBrowserProvider(providerId);
    setProviders(updatedProviders);
    setSettings((prev) => ({
      ...prev,
      custom_browser_providers: (prev.custom_browser_providers ?? []).filter(
        (p) => p.id !== providerId && `browser:${p.id}` !== providerId
      ),
    }));
  };

  const handleOpenBrowserLogin = async (
    providerId: string,
    profileId: string | null
  ) => {
    const tab = await tauriApi.openBrowserLogin(providerId, profileId);
    setTabs((prev) => {
      const exists = prev.some((t) => t.tab_id === tab.tab_id);
      return exists
        ? prev.map((t) => (t.tab_id === tab.tab_id ? tab : t))
        : [...prev, tab];
    });
    setActiveTabId(tab.tab_id);
    await refreshProviderProfiles(tab.provider_id);
  };

  const handleBrowseWorkdir = async () => {
    try {
      const picked = await tauriApi.pickLocalFolder(activeWorkdir);
      if (picked) {
        ensureWorkspacePresent(picked);
        setActiveSshHostId(null);
        setActiveWorkdir(picked);
        setActiveView('workspace');
      }
    } catch (err) {
      setSpawnNotice({
        message: `Could not open folder picker: ${formatError(err)}`,
        isFallback: true,
      });
    }
  };

  const handleOpenSshSettings = () => {
    setSettingsTab('ssh');
    setActiveView('settings');
  };

  const handleOpenVoiceSettings = () => {
    setSettingsTab('voice');
    setActiveView('settings');
  };

  const handleQuickAddApi = async (config: ApiProviderConfig) => {
    await handleRegisterApiProvider(config);
    setDispatchMode('direct');
    setDirectTarget(`api:${config.id}`);
    setActiveView('workspace');
    requestAnimationFrame(() => promptInputRef.current?.focus());
  };

  const handleContinueInCommandBar = (tabId: string) => {
    setActiveTabId(tabId);
    setContinueTabId(tabId);
    setDispatchMode('continue_tab');
    setActiveView('workspace');
    requestAnimationFrame(() => promptInputRef.current?.focus());
  };

  const handleStopAllTabs = async () => {
    setForceStopBusy(true);
    try {
      await tauriApi.killAllTabs();
      setLimitInfoByTab({});
      setTabs([]);
      setActiveTabId(null);
      setForceStopOpen(false);
    } finally {
      setForceStopBusy(false);
    }
  };

  const handleForceShutdownApp = async () => {
    setForceStopBusy(true);
    try {
      await tauriApi.forceShutdown();
    } catch {
      window.close();
    } finally {
      setForceStopBusy(false);
    }
  };

  const handleImportSharedAccount = async (label: string) => {
    await tauriApi.importSharedBrowserAccount(label);
    await refreshProfilesForProviders(providers);
  };

  const handleOpenSharedGoogleLogin = async (label: string) => {
    await tauriApi.openSharedGoogleLogin(label);
    await refreshProfilesForProviders(providers);
  };

  const handleOpenGitHubIngest = useCallback((initialUrl?: string) => {
    setIngestInitialUrl(initialUrl?.trim() ? initialUrl.trim() : null);
    setIngestModalOpen(true);
  }, []);

  return (
    <div className="h-screen w-screen bg-[#0d0f12] text-[#e5e7eb] flex overflow-hidden">
      {/* Left Sidebar */}
      <Sidebar
        activeView={activeView}
        onSelectView={(view) => {
          if (view === 'pipeline') {
            setPipelineInspectorStageId(null);
          }
          setActiveView(view);
        }}
        activePipelineStatus={latestPipelineRun?.status ?? null}
        workspaces={workspaces}
        activeWorkdir={activeWorkdir}
        onSelectWorkdir={(path) => {
          setActiveSshHostId(null);
          setActiveWorkdir(path);
          setActiveView('workspace');
        }}
        onAddWorkdir={(path) => {
          ensureWorkspacePresent(path);
          setActiveSshHostId(null);
          setActiveWorkdir(path);
          setActiveView('workspace');
        }}
        onBrowseWorkdir={handleBrowseWorkdir}
        onRemoveWorkdir={(path) => {
          setWorkspaces((prev) => {
            const next = prev.filter((w) => w !== path);
            if (activeWorkdir === path && next.length > 0) {
              setActiveWorkdir(next[0]);
            }
            return next;
          });
        }}
        sshHosts={settings.ssh_hosts}
        activeSshHostId={activeSshHostId}
        onSelectSshHost={(hostId) => {
          setActiveSshHostId(hostId);
          setActiveView('workspace');
        }}
        onOpenSshSettings={handleOpenSshSettings}
        tabs={tabs}
        activeTabId={activeTabId}
        onSelectTab={(tabId) => {
          setActiveTabId(tabId);
          setContinueTabId(tabId);
          setActiveView('workspace');
          const selected = tabs.find((t) => t.tab_id === tabId);
          if (selected?.execution_target?.kind === 'ssh_remote') {
            setActiveSshHostId(selected.execution_target.host_id);
          } else if (selected?.workdir) {
            setActiveSshHostId(null);
            setActiveWorkdir(selected.worktree_repo_root ?? selected.workdir);
          }
        }}
        onNewTab={() => {
          if (dispatchMode === 'continue_tab') {
            setDispatchMode('router');
          }
          setActiveView('workspace');
          requestAnimationFrame(() => promptInputRef.current?.focus());
        }}
        providers={providers}
        profiles={profiles}
        onCreateProfile={handleCreateProfile}
        onMarkProfileReady={handleMarkProfileReady}
        onOpenBrowserLogin={handleOpenBrowserLogin}
        vaultCount={vaultItems.length}
        vaultOpen={vaultOpen}
        onToggleVault={() => setVaultOpen((v) => !v)}
        voiceStatus={voiceStatus}
        voiceOpen={voiceOpen}
        onToggleVoice={() => setVoiceOpen((v) => !v)}
        onRequestForceStop={() => setForceStopOpen(true)}
        onOpenImportAccounts={() => setImportAccountsOpen(true)}
      />

      {/* Right Main Column: Keep Workspace mounted via CSS hidden so xterm scrollback survives view switches! */}
      <div
        className={
          activeView === 'workspace'
            ? 'flex-1 min-w-0 flex flex-col min-h-0'
            : 'hidden'
        }
      >
        <CommandBar
          prompt={prompt}
          onPromptChange={setPrompt}
          promptInputRef={promptInputRef}
          workspaces={workspaces}
          activeWorkdir={activeWorkdir}
          onSelectWorkdir={(path) => {
            setActiveSshHostId(null);
            setActiveWorkdir(path);
          }}
          onBrowseWorkdir={handleBrowseWorkdir}
          sshHosts={settings.ssh_hosts}
          activeSshHostId={activeSshHostId}
          onSelectExecutionTarget={setActiveSshHostId}
          onOpenSshSettings={handleOpenSshSettings}
          routerModel={settings.models.router_model}
          providers={providers}
          dispatchMode={dispatchMode}
          onDispatchModeChange={(mode) => {
            setDispatchMode(mode);
            if (mode === 'continue_tab' && activeTabId) {
              setContinueTabId(activeTabId);
            }
          }}
          directTarget={directTarget}
          onDirectTargetChange={setDirectTarget}
          openTabs={tabs}
          continueTabId={continueTabId}
          onContinueTabIdChange={(tabId) => {
            setContinueTabId(tabId);
            setActiveTabId(tabId);
          }}
          vaultItems={vaultItems}
          selectedSkills={selectedSkills}
          onToggleSkill={handleToggleSkill}
          onOpenVault={() => setVaultOpen(true)}
          onPreviewRoute={(p) => tauriApi.previewRoute(p)}
          onDispatch={handleDispatch}
          dispatching={dispatching}
          spawnNotice={spawnNotice}
          onDismissNotice={() => setSpawnNotice(null)}
          settings={settings}
          onSaveSettings={handleSaveSettings}
          voiceStatus={voiceStatus}
          voiceBusy={voiceBusy}
          voiceAudioLevel={voiceAudioLevel}
          liveTranscript={liveTranscript}
          voiceError={voiceError}
          onDismissVoiceError={() => setVoiceError(null)}
          onOpenVoiceSettings={handleOpenVoiceSettings}
          onOpenQuickAddApi={() => setQuickApiOpen(true)}
          onOpenGitHubIngest={handleOpenGitHubIngest}
          onVoicePushToTalk={handleVoicePushToTalk}
          isolationMode={isolationMode}
          onIsolationModeChange={setIsolationMode}
          tauriAvailable={tauriAvailable}
        />

        <PipelineMiniStepper
          run={latestPipelineRun}
          stages={latestPipelineStages}
          onViewPipeline={(runId) => {
            setSelectedPipelineRunId(runId);
            setPipelineInspectorStageId(null);
            setActiveView('pipeline');
          }}
          onReviewQuarantine={(runId) => {
            setSelectedPipelineRunId(runId);
            setPipelineInspectorStageId('quarantine_scan');
            setActiveView('pipeline');
          }}
        />

        {/* Tab Strip */}
        <div className="h-10 bg-[#13161b] border-b border-[#232730] px-2 flex items-center gap-1 overflow-x-auto shrink-0">
          {tabs.length === 0 ? (
            <span className="px-2 text-xs text-[#6b7280]">
              No active agent tabs — dispatch a prompt above to spawn Local,
              SSH Remote, or Browser Research tabs.
            </span>
          ) : (
            tabs.map((tab) => {
              const isActive = tab.tab_id === activeTabId;
              const style = TAB_STATUS_STYLES[tab.status];
              const isSsh = tab.execution_target?.kind === 'ssh_remote';
              const sshLabel =
                tab.ssh_host_label ??
                (tab.execution_target?.kind === 'ssh_remote'
                  ? tab.execution_target.host
                  : null);

              return (
                <div
                  key={tab.tab_id}
                  onClick={() => {
                    setActiveTabId(tab.tab_id);
                    if (tab.status !== 'exited') {
                      setContinueTabId(tab.tab_id);
                    }
                  }}
                  className={`group flex items-center gap-1.5 px-2.5 py-1 rounded-md border text-xs cursor-pointer shrink-0 transition-colors ${
                    isActive
                      ? 'bg-[#1a1e26] border-[#3b82f6]/55 text-white'
                      : 'bg-[#0d0f12]/60 border-[#232730] text-[#9ca3af] hover:text-white hover:border-[#323846]'
                  }`}
                >
                  {tab.kind === 'browser' ? (
                    <Globe className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
                  ) : tab.kind === 'api' ? (
                    <Cpu className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
                  ) : (
                    <Terminal className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
                  )}

                  <span className="font-medium">{tab.display_name}</span>

                  {isSsh ? (
                    <span className="inline-flex items-center gap-1 text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#a855f7]/15 border border-[#a855f7]/40 text-[#c084fc]">
                      <Server className="w-2.5 h-2.5" />
                      SSH · {sshLabel}
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1 text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                      <Laptop className="w-2.5 h-2.5 text-[#3b82f6]" />
                      Local
                    </span>
                  )}

                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
                    {tab.profile_label}
                  </span>

                  <span
                    className={`inline-flex items-center gap-1 px-1.5 py-0.2 rounded-full border text-[10px] font-medium ${style.badgeClass}`}
                  >
                    <span className={`w-1.5 h-1.5 rounded-full ${style.dotClass}`} />
                    {style.label}
                  </span>

                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      void handleKillTab(tab.tab_id);
                    }}
                    title="Kill & close tab"
                    className="ml-0.5 p-0.5 rounded text-[#6b7280] hover:text-white hover:bg-[#232730] cursor-pointer"
                  >
                    <X className="w-3 h-3" />
                  </button>
                </div>
              );
            })
          )}
        </div>

        {/* Center Multi-Tab Terminal & Research Area */}
        <main className="flex-1 min-h-0 flex flex-col bg-[#0d0f12] relative">
          {tabs.length === 0 ? (
            <div className="flex-1 flex items-center justify-center p-6 overflow-y-auto">
              <div className="max-w-2xl w-full rounded-xl bg-[#13161b] border border-[#232730] p-6 space-y-5">
                <div className="space-y-1">
                  <h1 className="text-base font-semibold text-white">
                    AI Harness Workspace Ready
                  </h1>
                  <p className="text-xs text-[#9ca3af] leading-relaxed">
                    Dispatch compound prompts via the{' '}
                    <span className="text-white font-medium">
                      Lossless Router ({settings.models.router_model})
                    </span>{' '}
                    across Local repositories, Remote Linux SSH targets, Custom
                    APIs, or pick a direct target below to type or dictate your
                    query.
                  </p>
                </div>

                {/* CLI & API Agents */}
                <div className="space-y-2">
                  <div className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                    CLI & API Agents
                  </div>
                  <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
                    {providers
                      .filter((p) => p.kind === 'cli' || p.kind === 'api')
                      .map((p) => {
                        const missingCli = p.kind === 'cli' && p.installed === false;
                        return (
                          <button
                            key={p.target_id}
                            type="button"
                            onClick={() => {
                              setDispatchMode('direct');
                              setDirectTarget(p.target_id);
                              promptInputRef.current?.focus();
                            }}
                            title={
                              missingCli
                                ? `'${p.binary ?? p.id}' was not found on PATH locally (install it or target a Remote Linux SSH worker)`
                                : `Target ${p.display_name}`
                            }
                            className={`flex items-center justify-between gap-2 px-3 py-2 rounded-lg bg-[#1a1e26] hover:bg-[#222732] border text-left transition-colors cursor-pointer ${
                              missingCli
                                ? 'border-[#f59e0b]/35 opacity-80'
                                : 'border-[#232730]'
                            }`}
                          >
                            <div className="flex items-center gap-2 min-w-0">
                              {p.kind === 'api' ? (
                                <Cpu className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
                              ) : (
                                <Terminal className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
                              )}
                              <div className="min-w-0">
                                <div className="text-xs font-medium text-white truncate">
                                  {p.display_name}
                                </div>
                                <div className="text-[10px] font-mono text-[#6b7280] truncate">
                                  {p.target_id}
                                </div>
                              </div>
                            </div>
                            {p.kind === 'cli' && (
                              missingCli ? (
                                <span className="shrink-0 px-1.5 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-[9px] font-mono text-[#fbbf24]">
                                  Not on PATH
                                </span>
                              ) : (
                                <span
                                  className="shrink-0 w-2 h-2 rounded-full bg-[#10b981]"
                                  title="Installed on local PATH"
                                />
                              )
                            )}
                          </button>
                        );
                      })}
                    <button
                      type="button"
                      onClick={() => setQuickApiOpen(true)}
                      className="flex items-center gap-2 px-3 py-2 rounded-lg bg-[#c084fc]/10 hover:bg-[#c084fc]/20 border border-dashed border-[#c084fc]/45 text-left transition-colors cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-[#e9d5ff] truncate">
                          Add Custom API
                        </div>
                        <div className="text-[10px] font-mono text-[#a78bfa] truncate">
                          Paste API key & run
                        </div>
                      </div>
                    </button>
                  </div>
                </div>

                {/* Web Browser Deep Research */}
                <div className="pt-3 border-t border-[#232730] space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="inline-flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-[#38bdf8]">
                      <Globe className="w-3.5 h-3.5" />
                      Web Browser Deep Research
                    </div>
                    <span className="text-[10px] text-[#6b7280]">
                      Persistent sessions • Human-in-the-loop (no auto-submit)
                    </span>
                  </div>
                  <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
                    {providers
                      .filter((p) => p.kind === 'browser')
                      .map((p) => (
                        <button
                          key={p.target_id}
                          type="button"
                          onClick={() => {
                            setDispatchMode('direct');
                            setDirectTarget(p.target_id);
                            promptInputRef.current?.focus();
                          }}
                          className="flex items-center gap-2 px-3 py-2 rounded-lg bg-[#1a1e26] hover:bg-[#1e2633] border border-[#232730] hover:border-[#38bdf8]/45 text-left transition-colors cursor-pointer"
                        >
                          <Globe className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
                          <div className="min-w-0">
                            <div className="text-xs font-medium text-white truncate">
                              {p.display_name}
                            </div>
                            <div className="text-[10px] font-mono text-[#6b7280] truncate">
                              {p.target_id}
                            </div>
                          </div>
                        </button>
                      ))}
                  </div>
                </div>
              </div>
            </div>
          ) : (
            tabs.map((tab) => (
              <TerminalPane
                key={tab.tab_id}
                tab={tab}
                isActive={tab.tab_id === activeTabId}
                isWorkspaceVisible={activeView === 'workspace'}
                limitInfo={limitInfoByTab[tab.tab_id]}
                profiles={profiles}
                sshHosts={settings.ssh_hosts}
                activeSshHostId={activeSshHostId}
                onSwitchAccount={handleSwitchAccount}
                onWriteInput={tauriApi.writeTabInput}
                onResize={tauriApi.resizeTab}
                onOpenBrowserLogin={handleOpenBrowserLogin}
                onSaveResearchToVault={handleSaveResearch}
                onContinueInCommandBar={handleContinueInCommandBar}
                onTabUpdated={(updatedTab) => {
                  setTabs((prev) =>
                    prev.map((t) =>
                      t.tab_id === updatedTab.tab_id ? updatedTab : t
                    )
                  );
                }}
              />
            ))
          )}
        </main>
      </div>

      {/* Live Pipeline DAG & Telemetry View */}
      {activeView === 'pipeline' && (
        <PipelineView
          tabs={tabs}
          selectedRunId={selectedPipelineRunId}
          onSelectRunId={setSelectedPipelineRunId}
          initialInspectorStageId={pipelineInspectorStageId}
          onJumpToTab={(tabId) => {
            setActiveTabId(tabId);
            setContinueTabId(tabId);
            setActiveView('workspace');
          }}
          onBackToWorkspace={() => setActiveView('workspace')}
        />
      )}

      {/* Settings View */}
      {activeView === 'settings' && (
        <SettingsView
          initialTab={settingsTab}
          settings={settings}
          providers={providers}
          profiles={profiles}
          onSaveSettings={handleSaveSettings}
          onListOllamaModels={tauriApi.listOllamaModels}
          onTestSshHost={tauriApi.testSshHost}
          onRegisterCliProvider={handleRegisterCliProvider}
          onRegisterApiProvider={handleRegisterApiProvider}
          onRemoveApiProvider={handleRemoveApiProvider}
          onRegisterBrowserProvider={handleRegisterBrowserProvider}
          onRemoveBrowserProvider={handleRemoveBrowserProvider}
          onOpenBrowserLogin={handleOpenBrowserLogin}
          onCreateProfile={handleCreateProfile}
          onMarkProfileReady={handleMarkProfileReady}
          onBackToWorkspace={() => {
            setActiveView('workspace');
            void tauriApi
              .voiceStatus()
              .then(setVoiceStatus)
              .catch(() => {});
          }}
        />
      )}

      {/* Slide-Over Vault Manager Drawer */}
      <VaultDrawer
        isOpen={vaultOpen}
        onClose={() => setVaultOpen(false)}
        items={vaultItems}
        selectedSkills={selectedSkills}
        onToggleSkill={handleToggleSkill}
        onGetItem={tauriApi.vaultGet}
        onUpsertItem={handleUpsertVaultItem}
        onDeleteItem={handleDeleteVaultItem}
        onRefreshVault={refreshVault}
        onOpenGitHubIngest={handleOpenGitHubIngest}
      />

      {/* Voice HUD Modal */}
      <VoicePanel
        isOpen={voiceOpen}
        onClose={() => setVoiceOpen(false)}
        settings={settings}
        onSaveSettings={handleSaveSettings}
        voiceStatus={voiceStatus}
        voiceBusy={voiceBusy}
        voiceAudioLevel={voiceAudioLevel}
        liveTranscript={liveTranscript}
        voiceError={voiceError}
        history={voiceHistory}
        onPushToTalk={handleVoicePushToTalk}
        onStopAndRoute={handleVoiceStopAndRoute}
        onInsertTranscript={appendVerbatimTranscript}
        continueTabLabel={
          dispatchMode === 'continue_tab'
            ? (tabs.find(
                (t) =>
                  t.tab_id === (continueTabId ?? activeTabId) &&
                  t.status !== 'exited'
              )?.display_name ?? null)
            : null
        }
      />

      {/* Quick Add Custom API Modal */}
      <QuickApiModal
        isOpen={quickApiOpen}
        onClose={() => setQuickApiOpen(false)}
        onSaveAndSelect={handleQuickAddApi}
      />

      {/* Import Browser & Shared Google Accounts Modal */}
      <ImportAccountsModal
        isOpen={importAccountsOpen}
        onClose={() => setImportAccountsOpen(false)}
        onImportSharedAccount={handleImportSharedAccount}
        onOpenSharedGoogleLogin={handleOpenSharedGoogleLogin}
      />

      {/* Universal GitHub / Design / Skill Ingest & Quarantine Review Modal */}
      <GitHubIngestModal
        isOpen={ingestModalOpen}
        initialUrl={ingestInitialUrl}
        activeWorkdir={activeWorkdir}
        onClose={() => {
          setIngestModalOpen(false);
          setIngestInitialUrl(null);
        }}
        onIntegrated={async (outcome) => {
          await refreshVault();
          const total =
            outcome.integrated_skills.length +
            outcome.integrated_designs.length +
            outcome.integrated_instructions.length;
          setSpawnNotice({
            message: `Integrated ${total} quarantined artifact${total === 1 ? '' : 's'} into Vault & agent paths.`,
            isFallback: false,
          });
        }}
        onOpenWorkspace={(workdirPath) => {
          ensureWorkspacePresent(workdirPath);
          setActiveSshHostId(null);
          setActiveWorkdir(workdirPath);
          setActiveView('workspace');
          setSpawnNotice({
            message: `Opened ingested repository workspace: ${workdirPath}`,
            isFallback: false,
          });
        }}
      />

      {/* Force Stop / Shutdown Confirmation Modal */}
      {forceStopOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4">
          <div className="w-full max-w-md rounded-xl bg-[#13161b] border border-[#ef4444]/45 shadow-2xl overflow-hidden">
            <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between">
              <div className="flex items-center gap-2">
                <OctagonX className="w-4 h-4 text-[#ef4444]" />
                <h2 className="text-sm font-semibold text-white">
                  Force Stop / Shutdown
                </h2>
              </div>
              <button
                type="button"
                onClick={() => setForceStopOpen(false)}
                disabled={forceStopBusy}
                className="p-1 rounded text-[#9ca3af] hover:text-white cursor-pointer"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="p-4 space-y-3 text-xs text-[#d1d5db]">
              <p>
                Do you want to forcefully shut down{' '}
                <strong className="text-white">AI Harness</strong>? Any running
                CLI sessions, API streams, and research browser windows will be
                terminated immediately.
              </p>
              {tabs.length > 0 && (
                <p className="text-[11px] text-[#fbbf24]">
                  {tabs.length} active agent tab{tabs.length === 1 ? '' : 's'}{' '}
                  currently running.
                </p>
              )}
            </div>
            <div className="px-4 py-3 bg-[#0d0f12] border-t border-[#232730] flex flex-wrap items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setForceStopOpen(false)}
                disabled={forceStopBusy}
                className="px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs text-[#d1d5db] hover:text-white cursor-pointer"
              >
                Cancel
              </button>
              {tabs.length > 0 && (
                <button
                  type="button"
                  onClick={() => void handleStopAllTabs()}
                  disabled={forceStopBusy}
                  className="px-3 py-1.5 rounded-md bg-[#f59e0b]/20 hover:bg-[#f59e0b]/30 border border-[#f59e0b]/50 text-xs font-medium text-[#fbbf24] cursor-pointer disabled:opacity-50"
                >
                  Stop All Tabs ({tabs.length})
                </button>
              )}
              <button
                type="button"
                onClick={() => void handleForceShutdownApp()}
                disabled={forceStopBusy}
                className="px-3.5 py-1.5 rounded-md bg-[#ef4444] hover:bg-[#dc2626] text-xs font-semibold text-white cursor-pointer disabled:opacity-50"
              >
                {forceStopBusy ? 'Shutting down…' : 'Yes, Force Close'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};

export default App;
