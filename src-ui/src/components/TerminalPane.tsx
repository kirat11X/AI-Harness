import React, { useEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebglAddon } from '@xterm/addon-webgl';
import {
  CornerDownRight,
  Cpu,
  GitBranch,
  GitMerge,
  Globe,
  Laptop,
  RefreshCw,
  Server,
  Terminal as TerminalIcon,
  Trash2,
  X,
} from 'lucide-react';
import { AccountSwitchBanner } from './AccountSwitchBanner';
import { BrowserToolbar } from './BrowserToolbar';
import { decodeBase64Bytes, formatError, tauriApi } from '../lib/tauri';
import {
  TAB_STATUS_STYLES,
  type AccountProfile,
  type SshHostConfig,
  type TabInfo,
  type TabLimitReachedEvent,
  type WorktreeDiffSummary,
} from '../types/harness';

interface TerminalPaneProps {
  tab: TabInfo;
  isActive: boolean;
  isWorkspaceVisible: boolean;
  limitInfo: TabLimitReachedEvent | undefined;
  profiles: AccountProfile[];
  sshHosts: SshHostConfig[];
  activeSshHostId: string | null;
  onSwitchAccount: (tabId: string, nextProfileId: string) => Promise<void>;
  onWriteInput: (tabId: string, data: string) => Promise<void>;
  onResize: (tabId: string, cols: number, rows: number) => Promise<void>;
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
  onContinueInCommandBar?: (tabId: string) => void;
  onTabUpdated?: (tab: TabInfo) => void;
}

export const TerminalPane: React.FC<TerminalPaneProps> = ({
  tab,
  isActive,
  isWorkspaceVisible,
  limitInfo,
  profiles,
  sshHosts,
  activeSshHostId,
  onSwitchAccount,
  onWriteInput,
  onResize,
  onOpenBrowserLogin,
  onSaveResearchToVault,
  onContinueInCommandBar,
  onTabUpdated,
}) => {
  const [wtPopoverOpen, setWtPopoverOpen] = useState(false);
  const [wtLoading, setWtLoading] = useState(false);
  const [wtDiff, setWtDiff] = useState<WorktreeDiffSummary | null>(null);
  const [wtBusyAction, setWtBusyAction] = useState<'merge' | 'clean' | null>(
    null
  );
  const [wtNotice, setWtNotice] = useState<string | null>(null);
  const [wtError, setWtError] = useState<string | null>(null);

  const loadWorktreeDiff = async () => {
    setWtLoading(true);
    setWtError(null);
    try {
      const summary = await tauriApi.getTabWorktreeDiff(tab.tab_id);
      setWtDiff(summary);
    } catch (err) {
      setWtError(formatError(err));
    } finally {
      setWtLoading(false);
    }
  };

  const handleMergeWorktree = async () => {
    setWtBusyAction('merge');
    setWtError(null);
    setWtNotice(null);
    try {
      const summary = await tauriApi.mergeTabWorktree(tab.tab_id);
      setWtNotice(summary);
      await loadWorktreeDiff();
    } catch (err) {
      setWtError(formatError(err));
    } finally {
      setWtBusyAction(null);
    }
  };

  const handleCleanWorktree = async () => {
    setWtBusyAction('clean');
    setWtError(null);
    setWtNotice(null);
    try {
      const updated = await tauriApi.cleanupTabWorktree(tab.tab_id, true);
      onTabUpdated?.(updated);
      setWtPopoverOpen(false);
      setWtDiff(null);
    } catch (err) {
      setWtError(formatError(err));
    } finally {
      setWtBusyAction(null);
    }
  };
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const lastSizeRef = useRef<{ cols: number; rows: number }>({
    cols: 0,
    rows: 0,
  });

  const writeInputRef = useRef(onWriteInput);
  writeInputRef.current = onWriteInput;
  const resizeRef = useRef(onResize);
  resizeRef.current = onResize;

  useEffect(() => {
    if (tab.kind === 'browser') return;
    const container = hostRef.current;
    if (!container) return;

    const terminal = new Terminal({
      cursorBlink: true,
      cursorStyle: 'block',
      fontFamily: '"JetBrains Mono", "Cascadia Code", "Consolas", monospace',
      fontSize: 13,
      lineHeight: 1.28,
      scrollback: 10000,
      allowProposedApi: true,
      theme: {
        background: '#0d0f12',
        foreground: '#e5e7eb',
        cursor: '#3b82f6',
        cursorAccent: '#0d0f12',
        selectionBackground: 'rgba(59, 130, 246, 0.35)',
        black: '#13161b',
        red: '#ef4444',
        green: '#10b981',
        yellow: '#f59e0b',
        blue: '#3b82f6',
        magenta: '#a855f7',
        cyan: '#38bdf8',
        white: '#e5e7eb',
        brightBlack: '#6b7280',
        brightRed: '#f87171',
        brightGreen: '#34d399',
        brightYellow: '#fbbf24',
        brightBlue: '#60a5fa',
        brightMagenta: '#c084fc',
        brightCyan: '#7dd3fc',
        brightWhite: '#ffffff',
      },
    });

    const fitAddon = new FitAddon();
    terminal.loadAddon(fitAddon);
    terminal.open(container);

    // Gracefully attempt WebGL acceleration with automatic DOM/canvas fallback
    let webglAddon: WebglAddon | null = null;
    try {
      webglAddon = new WebglAddon();
      webglAddon.onContextLoss(() => {
        webglAddon?.dispose();
        webglAddon = null;
      });
      terminal.loadAddon(webglAddon);
    } catch {
      webglAddon = null;
    }

    termRef.current = terminal;
    fitRef.current = fitAddon;

    const fitAndSync = () => {
      if (
        !container ||
        container.clientWidth === 0 ||
        container.clientHeight === 0
      ) {
        return;
      }
      try {
        fitAddon.fit();
        const cols = terminal.cols;
        const rows = terminal.rows;
        if (
          cols > 0 &&
          rows > 0 &&
          (cols !== lastSizeRef.current.cols ||
            rows !== lastSizeRef.current.rows)
        ) {
          lastSizeRef.current = { cols, rows };
          void resizeRef.current(tab.tab_id, cols, rows).catch(() => {});
        }
      } catch {
        // Ignore transient fit errors while hidden or tearing down
      }
    };

    const dataDisposable = terminal.onData((data) => {
      void writeInputRef.current(tab.tab_id, data).catch(() => {});
    });

    // Linux/cross-platform clipboard shortcuts inside xterm.js:
    // Ctrl+Shift+C copies selection without sending SIGINT (^C), Ctrl+Shift+V pastes cleanly.
    terminal.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== 'keydown') return true;
      if (ev.ctrlKey && ev.shiftKey && !ev.altKey && !ev.metaKey) {
        const key = ev.key.toLowerCase();
        if (key === 'c') {
          const sel = terminal.getSelection();
          if (sel) {
            void navigator.clipboard?.writeText(sel).catch(() => {});
          }
          ev.preventDefault();
          return false;
        }
        if (key === 'v') {
          ev.preventDefault();
          void navigator.clipboard
            ?.readText()
            .then((text) => {
              if (text) {
                return writeInputRef.current(tab.tab_id, text);
              }
            })
            .catch(() => {});
          return false;
        }
      }
      return true;
    });

    const observer = new ResizeObserver(() => {
      fitAndSync();
    });
    observer.observe(container);

    let cancelled = false;
    let unlistenStream: (() => void) | null = null;
    void tauriApi
      .attachTabStream(tab.tab_id, (pkt) => {
        if (cancelled) return;
        try {
          terminal.write(decodeBase64Bytes(pkt.data_b64));
        } catch {
          // Ignore malformed base64 chunk
        }
      })
      .then((unlisten) => {
        if (cancelled) {
          unlisten();
        } else {
          unlistenStream = unlisten;
        }
      })
      .catch(() => {});

    requestAnimationFrame(() => {
      fitAndSync();
    });

    return () => {
      cancelled = true;
      unlistenStream?.();
      unlistenStream = null;
      observer.disconnect();
      dataDisposable.dispose();
      webglAddon?.dispose();
      terminal.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [tab.kind, tab.tab_id]);

  // Refit & focus when switching back to this tab OR returning from Settings view
  useEffect(() => {
    if (!isActive || !isWorkspaceVisible || tab.kind === 'browser') return;
    const container = hostRef.current;
    const terminal = termRef.current;
    const fitAddon = fitRef.current;
    if (!container || !terminal || !fitAddon) return;

    const rafId = requestAnimationFrame(() => {
      if (container.clientWidth > 0 && container.clientHeight > 0) {
        try {
          fitAddon.fit();
          const cols = terminal.cols;
          const rows = terminal.rows;
          if (
            cols > 0 &&
            rows > 0 &&
            (cols !== lastSizeRef.current.cols ||
              rows !== lastSizeRef.current.rows)
          ) {
            lastSizeRef.current = { cols, rows };
            void resizeRef.current(tab.tab_id, cols, rows).catch(() => {});
          }
          terminal.focus();
        } catch {
          // Ignore fit errors during transition
        }
      }
    });

    return () => cancelAnimationFrame(rafId);
  }, [isActive, isWorkspaceVisible, tab.kind, tab.tab_id]);

  const isSsh = tab.execution_target?.kind === 'ssh_remote';
  const sshLabel =
    tab.ssh_host_label ??
    (tab.execution_target?.kind === 'ssh_remote'
      ? tab.execution_target.host
      : null);
  const displayWorkdir =
    tab.execution_target?.kind === 'ssh_remote'
      ? tab.execution_target.remote_workdir
      : tab.workdir;
  const statusStyle = TAB_STATUS_STYLES[tab.status];

  return (
    <div
      className={
        isActive ? 'flex flex-col flex-1 min-h-0 h-full w-full' : 'hidden'
      }
    >
      {/* Crisp Terminal / Session Header Bar */}
      <div className="h-8 px-3 bg-[#13161b]/70 border-b border-[#232730] flex items-center justify-between gap-2 text-[11px] shrink-0">
        <div className="flex items-center gap-2 min-w-0">
          {tab.kind === 'browser' ? (
            <Globe className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
          ) : tab.kind === 'api' ? (
            <Cpu className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
          ) : (
            <TerminalIcon className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
          )}
          <span className="font-semibold text-white">{tab.display_name}</span>

          {isSsh ? (
            <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded bg-[#a855f7]/15 border border-[#a855f7]/40 text-[10px] font-mono text-[#c084fc]">
              <Server className="w-2.5 h-2.5" />
              SSH · {sshLabel}
            </span>
          ) : (
            <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded bg-[#1a1e26] border border-[#232730] text-[10px] font-mono text-[#9ca3af]">
              <Laptop className="w-2.5 h-2.5 text-[#3b82f6]" />
              Local
            </span>
          )}

          <span className="font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[10px] text-[#d1d5db]">
            profile: {tab.profile_label}
          </span>

          <span
            className="font-mono text-[#6b7280] truncate"
            title={displayWorkdir}
          >
            {displayWorkdir}
          </span>

          {tab.worktree_path && (
            <div className="relative shrink-0">
              <button
                type="button"
                onClick={() => {
                  const next = !wtPopoverOpen;
                  setWtPopoverOpen(next);
                  if (next) {
                    setWtNotice(null);
                    setWtError(null);
                    void loadWorktreeDiff();
                  }
                }}
                title={`Isolated Git Worktree (${tab.worktree_branch ?? 'worktree'}) — inspect Diff / Merge / Clean`}
                className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded bg-[#38bdf8]/12 hover:bg-[#38bdf8]/22 border border-[#38bdf8]/40 text-[10px] font-mono text-[#7dd3fc] hover:text-white transition-colors cursor-pointer"
              >
                <GitBranch className="w-2.5 h-2.5 shrink-0" />
                <span className="max-w-[160px] truncate">
                  {tab.worktree_branch ?? 'worktree'}
                </span>
                <span className="text-[#38bdf8]/80">· Diff / Merge / Clean</span>
              </button>

              {wtPopoverOpen && (
                <>
                  <div
                    className="fixed inset-0 z-30"
                    onClick={() => setWtPopoverOpen(false)}
                  />
                  <div className="absolute left-0 mt-1.5 w-96 z-40 rounded-lg bg-[#1a1e26] border border-[#232730] shadow-2xl p-3 space-y-2.5 text-xs">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="font-semibold text-white flex items-center gap-1.5">
                          <GitBranch className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />
                          <span className="truncate font-mono">
                            {tab.worktree_branch ?? 'Isolated Worktree'}
                          </span>
                        </div>
                        <div
                          className="text-[10px] font-mono text-[#9ca3af] truncate mt-0.5"
                          title={tab.worktree_path}
                        >
                          {tab.worktree_path}
                        </div>
                      </div>
                      <div className="flex items-center gap-1 shrink-0">
                        <button
                          type="button"
                          onClick={() => void loadWorktreeDiff()}
                          disabled={wtLoading}
                          title="Refresh worktree diff"
                          className="p-1 rounded bg-[#0d0f12] hover:bg-[#232730] border border-[#232730] text-[#9ca3af] hover:text-white cursor-pointer disabled:opacity-50"
                        >
                          <RefreshCw
                            className={`w-3 h-3 ${wtLoading ? 'animate-spin' : ''}`}
                          />
                        </button>
                        <button
                          type="button"
                          onClick={() => setWtPopoverOpen(false)}
                          className="p-1 rounded text-[#9ca3af] hover:text-white cursor-pointer"
                        >
                          <X className="w-3.5 h-3.5" />
                        </button>
                      </div>
                    </div>

                    <div className="rounded bg-[#0d0f12] border border-[#232730] p-2 space-y-1 max-h-44 overflow-y-auto">
                      {wtLoading && !wtDiff ? (
                        <div className="text-[11px] text-[#9ca3af]">
                          Loading worktree status…
                        </div>
                      ) : wtDiff ? (
                        <>
                          <div className="text-[10px] font-mono text-[#9ca3af]">
                            Changed files: {wtDiff.changed_files}
                          </div>
                          {wtDiff.diff_stat ? (
                            <pre className="text-[10px] font-mono text-[#e5e7eb] whitespace-pre-wrap break-words">
                              {wtDiff.diff_stat}
                            </pre>
                          ) : wtDiff.status_porcelain ? (
                            <pre className="text-[10px] font-mono text-[#e5e7eb] whitespace-pre-wrap break-words">
                              {wtDiff.status_porcelain}
                            </pre>
                          ) : (
                            <div className="text-[11px] text-[#6b7280]">
                              Working tree clean (no uncommitted edits).
                            </div>
                          )}
                        </>
                      ) : null}
                    </div>

                    {wtNotice && (
                      <div className="text-[11px] text-[#34d399] font-mono bg-[#10b981]/10 border border-[#10b981]/30 rounded px-2 py-1">
                        {wtNotice}
                      </div>
                    )}
                    {wtError && (
                      <div className="text-[11px] text-[#fca5a5] font-mono bg-[#ef4444]/10 border border-[#ef4444]/35 rounded px-2 py-1">
                        {wtError}
                      </div>
                    )}

                    <div className="flex items-center justify-end gap-2 pt-1 border-t border-[#232730]">
                      <button
                        type="button"
                        disabled={wtBusyAction !== null}
                        onClick={() => void handleMergeWorktree()}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-[#10b981]/15 hover:bg-[#10b981]/25 border border-[#10b981]/40 text-[11px] font-medium text-[#34d399] hover:text-white cursor-pointer disabled:opacity-50"
                      >
                        <GitMerge className="w-3 h-3" />
                        {wtBusyAction === 'merge'
                          ? 'Merging…'
                          : 'Merge into Base'}
                      </button>
                      <button
                        type="button"
                        disabled={wtBusyAction !== null}
                        onClick={() => void handleCleanWorktree()}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-[#ef4444]/15 hover:bg-[#ef4444]/25 border border-[#ef4444]/40 text-[11px] font-medium text-[#fca5a5] hover:text-white cursor-pointer disabled:opacity-50"
                      >
                        <Trash2 className="w-3 h-3" />
                        {wtBusyAction === 'clean' ? 'Cleaning…' : 'Clean'}
                      </button>
                    </div>
                  </div>
                </>
              )}
            </div>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {tab.status !== 'exited' && onContinueInCommandBar && (
            <button
              type="button"
              onClick={() => onContinueInCommandBar(tab.tab_id)}
              title="Type or voice-dictate a follow-up prompt in the Command Bar and send it directly into this tab"
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#10b981]/12 hover:bg-[#10b981]/22 border border-[#10b981]/40 text-[10px] font-medium text-[#34d399] hover:text-white transition-colors cursor-pointer"
            >
              <CornerDownRight className="w-3 h-3" />
              <span>Continue Here</span>
            </button>
          )}
          <span
            className={`inline-flex items-center gap-1 px-2 py-0.2 rounded-full border text-[10px] font-medium shrink-0 ${statusStyle.badgeClass}`}
          >
            <span className={`w-1.5 h-1.5 rounded-full ${statusStyle.dotClass}`} />
            {statusStyle.label}
          </span>
        </div>
      </div>

      {tab.status === 'limit_reached' && (
        <AccountSwitchBanner
          tab={tab}
          matchedLine={limitInfo?.matched_line ?? null}
          nextProfileId={limitInfo?.next_profile_id ?? null}
          profiles={profiles}
          onSwitchAccount={onSwitchAccount}
        />
      )}

      {tab.kind === 'browser' ? (
        <div className="flex-1 min-h-0">
          <BrowserToolbar
            tab={tab}
            sshHosts={sshHosts}
            activeSshHostId={activeSshHostId}
            onOpenBrowserLogin={onOpenBrowserLogin}
            onSaveResearchToVault={onSaveResearchToVault}
          />
        </div>
      ) : (
        <div className="flex-1 min-h-0 relative bg-[#0d0f12] p-1">
          <div ref={hostRef} className="w-full h-full" />
        </div>
      )}
    </div>
  );
};
