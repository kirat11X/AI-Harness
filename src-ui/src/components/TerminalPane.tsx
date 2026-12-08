import React, { useEffect, useRef } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebglAddon } from '@xterm/addon-webgl';
import {
  CornerDownRight,
  Cpu,
  Globe,
  Laptop,
  Server,
  Terminal as TerminalIcon,
} from 'lucide-react';
import { AccountSwitchBanner } from './AccountSwitchBanner';
import { BrowserToolbar } from './BrowserToolbar';
import { decodeBase64Bytes, tauriApi } from '../lib/tauri';
import {
  TAB_STATUS_STYLES,
  type AccountProfile,
  type SshHostConfig,
  type TabInfo,
  type TabLimitReachedEvent,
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
}) => {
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
