import React, { useMemo, useState } from 'react';
import {
  Archive,
  Check,
  ChevronDown,
  ChevronUp,
  Cpu,
  Eye,
  FolderOpen,
  FolderPlus,
  Mic,
  Plus,
  Send,
  Server,
  Sparkles,
  Square,
  X,
} from 'lucide-react';
import {
  vaultItemRef,
  type ProviderInfo,
  type RoutedTask,
  type SshHostConfig,
  type VaultItemMeta,
  type VoiceStatusInfo,
} from '../types/harness';

interface CommandBarProps {
  prompt: string;
  onPromptChange: (value: string) => void;
  promptInputRef: React.RefObject<HTMLTextAreaElement | null>;
  workspaces: string[];
  activeWorkdir: string;
  onSelectWorkdir: (path: string) => void;
  onBrowseWorkdir: () => Promise<void>;
  sshHosts: SshHostConfig[];
  activeSshHostId: string | null;
  onSelectExecutionTarget: (sshHostId: string | null) => void;
  onOpenSshSettings: () => void;
  routerModel: string;
  providers: ProviderInfo[];
  useRouter: boolean;
  onUseRouterChange: (useRouter: boolean) => void;
  directTarget: string;
  onDirectTargetChange: (targetId: string) => void;
  vaultItems: VaultItemMeta[];
  selectedSkills: string[];
  onToggleSkill: (skillRef: string) => void;
  onOpenVault: () => void;
  onPreviewRoute: (prompt: string) => Promise<RoutedTask[]>;
  onDispatch: () => Promise<void>;
  dispatching: boolean;
  spawnNotice: { message: string; isFallback: boolean } | null;
  onDismissNotice: () => void;
  voiceStatus: VoiceStatusInfo;
  voiceBusy: boolean;
  onVoicePushToTalk: () => Promise<void>;
  tauriAvailable: boolean;
}

export const CommandBar: React.FC<CommandBarProps> = ({
  prompt,
  onPromptChange,
  promptInputRef,
  workspaces,
  activeWorkdir,
  onSelectWorkdir,
  onBrowseWorkdir,
  sshHosts,
  activeSshHostId,
  onSelectExecutionTarget,
  onOpenSshSettings,
  routerModel,
  providers,
  useRouter,
  onUseRouterChange,
  directTarget,
  onDirectTargetChange,
  vaultItems,
  selectedSkills,
  onToggleSkill,
  onOpenVault,
  onPreviewRoute,
  onDispatch,
  dispatching,
  spawnNotice,
  onDismissNotice,
  voiceStatus,
  voiceBusy,
  onVoicePushToTalk,
  tauriAvailable,
}) => {
  const [skillMenuOpen, setSkillMenuOpen] = useState(false);
  const [targetMenuOpen, setTargetMenuOpen] = useState(false);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewTasks, setPreviewTasks] = useState<RoutedTask[] | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);

  const injectableVaultItems = useMemo(
    () =>
      vaultItems.filter(
        (item) => item.kind === 'skill' || item.kind === 'design'
      ),
    [vaultItems]
  );

  const activeSshHost = useMemo(
    () => sshHosts.find((h) => h.id === activeSshHostId) ?? null,
    [sshHosts, activeSshHostId]
  );

  const groupedProviders = useMemo(
    () => ({
      cli: providers.filter((p) => p.kind === 'cli'),
      api: providers.filter((p) => p.kind === 'api'),
      browser: providers.filter((p) => p.kind === 'browser'),
    }),
    [providers]
  );

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      if (prompt.trim() && !dispatching) {
        void onDispatch();
      }
    }
  };

  const handlePreview = async () => {
    if (!prompt.trim()) return;
    setPreviewLoading(true);
    setPreviewError(null);
    try {
      const tasks = await onPreviewRoute(prompt);
      setPreviewTasks(tasks);
    } catch (err) {
      setPreviewError(err instanceof Error ? err.message : String(err));
      setPreviewTasks(null);
    } finally {
      setPreviewLoading(false);
    }
  };

  return (
    <header className="bg-[#13161b] border-b border-[#232730] px-4 py-3 shrink-0 space-y-2.5">
      {/* Top Controls Row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          {/* Mode Toggle: Lossless 3B+ Router vs Direct Target */}
          <div className="inline-flex rounded-md bg-[#0d0f12] border border-[#232730] p-0.5">
            <button
              type="button"
              onClick={() => onUseRouterChange(true)}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-xs font-medium transition-colors cursor-pointer ${
                useRouter
                  ? 'bg-[#3b82f6] text-white'
                  : 'text-[#9ca3af] hover:text-white'
              }`}
            >
              <Cpu className="w-3.5 h-3.5" />
              <span>Lossless Router</span>
              <span className="text-[10px] font-mono opacity-85">
                ({routerModel})
              </span>
            </button>
            <button
              type="button"
              onClick={() => onUseRouterChange(false)}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-xs font-medium transition-colors cursor-pointer ${
                !useRouter
                  ? 'bg-[#3b82f6] text-white'
                  : 'text-[#9ca3af] hover:text-white'
              }`}
            >
              Direct Target
            </button>
          </div>

          {!useRouter && (
            <select
              value={directTarget}
              onChange={(e) => onDirectTargetChange(e.target.value)}
              className="px-2.5 py-1 rounded-md bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white"
            >
              {groupedProviders.cli.length > 0 && (
                <optgroup label="CLI Agents">
                  {groupedProviders.cli.map((p) => (
                    <option key={p.target_id} value={p.target_id}>
                      {p.target_id} — {p.display_name}
                    </option>
                  ))}
                </optgroup>
              )}
              {groupedProviders.api.length > 0 && (
                <optgroup label="Custom APIs">
                  {groupedProviders.api.map((p) => (
                    <option key={p.target_id} value={p.target_id}>
                      {p.target_id} — {p.display_name}
                      {p.model ? ` (${p.model})` : ''}
                    </option>
                  ))}
                </optgroup>
              )}
              {groupedProviders.browser.length > 0 && (
                <optgroup label="Web Research Browsers">
                  {groupedProviders.browser.map((p) => (
                    <option key={p.target_id} value={p.target_id}>
                      {p.target_id} — {p.display_name}
                    </option>
                  ))}
                </optgroup>
              )}
            </select>
          )}

          {/* Skill / Design Context Pills Dropdown */}
          <div className="relative">
            <button
              type="button"
              onClick={() => setSkillMenuOpen((v) => !v)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#1a1e26] hover:bg-[#202530] border border-[#232730] text-xs text-[#d1d5db] transition-colors cursor-pointer"
            >
              <Sparkles className="w-3.5 h-3.5 text-[#38bdf8]" />
              <span>Skills & Designs</span>
              {selectedSkills.length > 0 && (
                <span className="px-1.5 py-0.2 rounded-full bg-[#3b82f6]/20 text-[#60a5fa] font-mono text-[10px]">
                  {selectedSkills.length}
                </span>
              )}
              {skillMenuOpen ? (
                <ChevronUp className="w-3 h-3 text-[#9ca3af]" />
              ) : (
                <ChevronDown className="w-3 h-3 text-[#9ca3af]" />
              )}
            </button>

            {skillMenuOpen && (
              <div className="absolute left-0 mt-1.5 w-72 z-30 rounded-lg bg-[#1a1e26] border border-[#232730] shadow-xl p-2 space-y-1.5">
                <div className="flex items-center justify-between px-1 pb-1 border-b border-[#232730]">
                  <span className="text-[11px] font-medium text-[#9ca3af]">
                    Inject into .harness-context/
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setSkillMenuOpen(false);
                      onOpenVault();
                    }}
                    className="inline-flex items-center gap-1 text-[11px] text-[#3b82f6] hover:underline cursor-pointer"
                  >
                    <Archive className="w-3 h-3" />
                    Manage
                  </button>
                </div>

                {injectableVaultItems.length === 0 ? (
                  <div className="px-2 py-2 text-xs text-[#6b7280]">
                    No skills or designs in Vault yet.
                  </div>
                ) : (
                  <div className="max-h-52 overflow-y-auto space-y-1">
                    {injectableVaultItems.map((item) => {
                      const ref = vaultItemRef(item);
                      const checked = selectedSkills.includes(ref);
                      return (
                        <button
                          key={ref}
                          type="button"
                          onClick={() => onToggleSkill(ref)}
                          className={`w-full flex items-start justify-between gap-2 px-2 py-1.5 rounded text-left border transition-colors cursor-pointer ${
                            checked
                              ? 'bg-[#3b82f6]/15 border-[#3b82f6]/40 text-white'
                              : 'bg-[#0d0f12]/60 border-transparent hover:border-[#232730] text-[#d1d5db]'
                          }`}
                        >
                          <div className="min-w-0">
                            <div className="text-xs font-medium truncate">
                              {item.name}
                            </div>
                            {item.description && (
                              <div className="text-[10px] text-[#9ca3af] truncate">
                                {item.description}
                              </div>
                            )}
                          </div>
                          <span className="shrink-0 text-[10px] font-mono uppercase px-1.5 py-0.5 rounded bg-[#13161b] border border-[#232730] text-[#9ca3af]">
                            {item.kind}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>

        {/* Right Info: Active Execution Target Selector & Browser Preview Badge */}
        <div className="flex items-center gap-2 min-w-0">
          {!tauriAvailable && (
            <span className="px-2 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-[11px] text-[#fbbf24]">
              Browser Preview (IPC Offline)
            </span>
          )}

          <div className="relative">
            <button
              type="button"
              onClick={() => setTargetMenuOpen((v) => !v)}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border text-[11px] font-mono max-w-sm transition-colors cursor-pointer ${
                activeSshHost
                  ? 'bg-[#a855f7]/12 border-[#a855f7]/45 text-[#e9d5ff] hover:bg-[#a855f7]/20'
                  : 'bg-[#0d0f12] border-[#232730] text-[#d1d5db] hover:border-[#3b82f6]/50 hover:text-white'
              }`}
              title={
                activeSshHost
                  ? `Remote Linux SSH: ${activeSshHost.user}@${activeSshHost.host}:${activeSshHost.port} (${activeSshHost.remote_workdir})`
                  : `Local workspace: ${activeWorkdir}`
              }
            >
              {activeSshHost ? (
                <Server className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
              ) : (
                <FolderOpen className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
              )}
              <span className="truncate max-w-[240px]">
                {activeSshHost
                  ? `SSH: ${activeSshHost.label} (${activeSshHost.host})`
                  : `Local: ${activeWorkdir}`}
              </span>
              {targetMenuOpen ? (
                <ChevronUp className="w-3 h-3 shrink-0 opacity-75" />
              ) : (
                <ChevronDown className="w-3 h-3 shrink-0 opacity-75" />
              )}
            </button>

            {targetMenuOpen && (
              <>
                <div
                  className="fixed inset-0 z-20"
                  onClick={() => setTargetMenuOpen(false)}
                />
                <div className="absolute right-0 mt-1.5 w-80 z-30 rounded-lg bg-[#1a1e26] border border-[#232730] shadow-xl p-2 space-y-2">
                  {/* Local Workspaces */}
                  <div className="space-y-1">
                    <div className="flex items-center justify-between px-1">
                      <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                        Local Workspaces
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setTargetMenuOpen(false);
                          void onBrowseWorkdir();
                        }}
                        className="inline-flex items-center gap-1 text-[11px] text-[#3b82f6] hover:underline cursor-pointer"
                      >
                        <FolderPlus className="w-3 h-3" />
                        Browse Folder
                      </button>
                    </div>
                    <div className="max-h-40 overflow-y-auto space-y-0.5">
                      {workspaces.map((ws) => {
                        const selected =
                          activeSshHostId === null && activeWorkdir === ws;
                        return (
                          <button
                            key={ws}
                            type="button"
                            onClick={() => {
                              onSelectWorkdir(ws);
                              setTargetMenuOpen(false);
                            }}
                            className={`w-full flex items-center justify-between gap-2 px-2 py-1.5 rounded text-left text-xs font-mono transition-colors cursor-pointer ${
                              selected
                                ? 'bg-[#3b82f6]/15 border border-[#3b82f6]/40 text-white'
                                : 'border border-transparent hover:bg-[#232730]/70 text-[#d1d5db]'
                            }`}
                            title={ws}
                          >
                            <span className="truncate">{ws}</span>
                            {selected && (
                              <Check className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />
                            )}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {/* Remote Linux SSH Hosts */}
                  <div className="pt-1.5 border-t border-[#232730] space-y-1">
                    <div className="flex items-center justify-between px-1">
                      <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
                        Remote Linux SSH Hosts
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setTargetMenuOpen(false);
                          onOpenSshSettings();
                        }}
                        className="inline-flex items-center gap-1 text-[11px] text-[#c084fc] hover:underline cursor-pointer"
                      >
                        <Plus className="w-3 h-3" />
                        Configure
                      </button>
                    </div>
                    {sshHosts.length === 0 ? (
                      <button
                        type="button"
                        onClick={() => {
                          setTargetMenuOpen(false);
                          onOpenSshSettings();
                        }}
                        className="w-full px-2 py-1.5 rounded text-left text-xs text-[#9ca3af] hover:text-white hover:bg-[#232730]/70 transition-colors cursor-pointer"
                      >
                        No SSH hosts yet — click to add a Linux worker
                      </button>
                    ) : (
                      <div className="max-h-40 overflow-y-auto space-y-0.5">
                        {sshHosts.map((h) => {
                          const selected = activeSshHostId === h.id;
                          return (
                            <button
                              key={h.id}
                              type="button"
                              onClick={() => {
                                onSelectExecutionTarget(h.id);
                                setTargetMenuOpen(false);
                              }}
                              className={`w-full flex items-center justify-between gap-2 px-2 py-1.5 rounded text-left text-xs transition-colors cursor-pointer ${
                                selected
                                  ? 'bg-[#a855f7]/15 border border-[#a855f7]/45 text-white'
                                  : 'border border-transparent hover:bg-[#232730]/70 text-[#d1d5db]'
                              }`}
                              title={`${h.user}@${h.host}:${h.port} (${h.remote_workdir})`}
                            >
                              <div className="min-w-0">
                                <div className="font-medium truncate">
                                  {h.label}
                                </div>
                                <div className="text-[10px] font-mono text-[#9ca3af] truncate">
                                  {h.user}@{h.host}:{h.remote_workdir}
                                </div>
                              </div>
                              {selected && (
                                <Check className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />
                              )}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </div>
              </>
            )}
          </div>
        </div>
      </div>

      {/* Selected Skill Pills */}
      {selectedSkills.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[10px] uppercase tracking-wider text-[#6b7280] mr-1">
            Context:
          </span>
          {selectedSkills.map((skillRef) => (
            <span
              key={skillRef}
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#3b82f6]/15 border border-[#3b82f6]/35 text-[11px] font-mono text-[#93c5fd]"
            >
              {skillRef}
              <button
                type="button"
                onClick={() => onToggleSkill(skillRef)}
                className="hover:text-white cursor-pointer"
                title="Remove from prompt context"
              >
                <X className="w-3 h-3" />
              </button>
            </span>
          ))}
        </div>
      )}

      {/* Compound Prompt Input + Action Buttons */}
      <div className="flex items-stretch gap-2">
        <div className="relative flex-1">
          <textarea
            ref={promptInputRef}
            value={prompt}
            onChange={(e) => {
              onPromptChange(e.target.value);
              if (previewTasks) setPreviewTasks(null);
            }}
            onKeyDown={handleKeyDown}
            rows={3}
            placeholder="Describe multi-paragraph tasks or route across local/SSH agents… (Ctrl+Enter to dispatch)"
            className="w-full h-full min-h-[76px] max-h-44 px-3 py-2 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs sm:text-sm font-mono text-white placeholder-[#6b7280] resize-y leading-relaxed"
          />
        </div>

        <div className="flex flex-col justify-between gap-1.5 shrink-0 w-44">
          <button
            type="button"
            onClick={() => void onVoicePushToTalk()}
            disabled={voiceBusy}
            className={`flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-md border text-xs font-medium transition-colors cursor-pointer disabled:opacity-50 ${
              voiceStatus.recording
                ? 'bg-[#f59e0b]/20 border-[#f59e0b]/60 text-[#fbbf24]'
                : 'bg-[#1a1e26] hover:bg-[#222732] border-[#232730] text-[#e5e7eb]'
            }`}
            title="Push-to-talk dictation"
          >
            <span className="inline-flex items-center gap-1.5">
              {voiceStatus.recording ? (
                <Square className="w-3.5 h-3.5 fill-current animate-pulse" />
              ) : (
                <Mic className="w-3.5 h-3.5 text-[#38bdf8]" />
              )}
              <span>
                {voiceStatus.recording ? 'Stop & Insert' : 'Dictate'}
              </span>
            </span>
            <kbd className="text-[9px] font-mono px-1 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[#9ca3af]">
              {voiceStatus.hotkey}
            </kbd>
          </button>

          <div className="grid grid-cols-2 gap-1.5">
            <button
              type="button"
              onClick={() => void handlePreview()}
              disabled={previewLoading || !prompt.trim()}
              title="Inspect lossless byte-offset routing spans before spawning"
              className="inline-flex items-center justify-center gap-1 px-2 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#222732] border border-[#232730] disabled:opacity-45 text-xs font-medium text-[#d1d5db] cursor-pointer"
            >
              <Eye className="w-3.5 h-3.5 text-[#38bdf8]" />
              <span>{previewLoading ? '…' : 'Preview'}</span>
            </button>

            <button
              type="button"
              onClick={() => void onDispatch()}
              disabled={dispatching || !prompt.trim()}
              className="inline-flex items-center justify-center gap-1 px-2 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-45 text-xs font-semibold text-white cursor-pointer"
            >
              <Send className="w-3.5 h-3.5" />
              <span>{dispatching ? 'Spawning' : 'Dispatch'}</span>
            </button>
          </div>
        </div>
      </div>

      {/* Preview Route Lossless Span Breakdown */}
      {previewError && (
        <div className="flex items-center justify-between gap-2 px-3 py-2 rounded-md bg-[#f59e0b]/10 border border-[#f59e0b]/35 text-xs text-[#fbbf24]">
          <span>Preview error: {previewError}</span>
          <button
            type="button"
            onClick={() => setPreviewError(null)}
            className="hover:text-white cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {previewTasks && (
        <div className="rounded-lg bg-[#0d0f12] border border-[#232730] p-3 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <span className="text-xs font-semibold text-white">
                Lossless Route Preview
              </span>
              <span className="text-[11px] px-1.5 py-0.5 rounded bg-[#10b981]/15 border border-[#10b981]/30 text-[#34d399]">
                Verbatim byte-slice verified ({previewTasks.length} span
                {previewTasks.length === 1 ? '' : 's'})
              </span>
            </div>
            <button
              type="button"
              onClick={() => setPreviewTasks(null)}
              className="text-[#9ca3af] hover:text-white cursor-pointer"
              title="Close route preview"
            >
              <X className="w-4 h-4" />
            </button>
          </div>

          <div className="grid gap-2 max-h-56 overflow-y-auto">
            {previewTasks.map((task, idx) => (
              <div
                key={`${task.target}-${idx}`}
                className="p-2.5 rounded-md bg-[#13161b] border border-[#232730] space-y-1.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2 flex-wrap">
                    <span className="px-2 py-0.5 rounded bg-[#3b82f6]/15 border border-[#3b82f6]/35 text-[11px] font-mono text-[#60a5fa]">
                      {task.target}
                    </span>
                    {task.ssh_project && (
                      <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#a855f7]/15 border border-[#a855f7]/40 text-[11px] font-mono text-[#c084fc]">
                        <Server className="w-3 h-3" />
                        ssh:{task.ssh_project}
                      </span>
                    )}
                    <span className="text-[11px] font-mono text-[#9ca3af]">
                      bytes [{task.chunk_range[0]}..{task.chunk_range[1]}]
                    </span>
                  </div>
                  {task.skills.length > 0 && (
                    <div className="flex items-center gap-1 flex-wrap">
                      {task.skills.map((s) => (
                        <span
                          key={s}
                          className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[#1a1e26] border border-[#232730] text-[#9ca3af]"
                        >
                          +{s}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
                <pre className="text-xs font-mono text-[#e5e7eb] whitespace-pre-wrap break-words bg-[#0d0f12] p-2 rounded border border-[#232730]/80">
                  {task.verbatim_prompt}
                </pre>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Dispatch / Fallback Note */}
      {spawnNotice && (
        <div
          className={`flex items-center justify-between gap-2 px-3 py-1.5 rounded-md border text-xs ${
            spawnNotice.isFallback
              ? 'bg-[#f59e0b]/10 border-[#f59e0b]/35 text-[#fbbf24]'
              : 'bg-[#10b981]/10 border-[#10b981]/35 text-[#34d399]'
          }`}
        >
          <span>{spawnNotice.message}</span>
          <button
            type="button"
            onClick={onDismissNotice}
            className="hover:text-white cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}
    </header>
  );
};
