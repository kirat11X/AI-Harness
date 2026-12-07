import React, { useEffect, useMemo, useState } from 'react';
import {
  CheckCircle2,
  Download,
  ExternalLink,
  Globe,
  Info,
  RefreshCw,
  Star,
  UserPlus,
  X,
} from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import type { DiscoveredBrowserAccount } from '../types/harness';

interface ImportAccountsModalProps {
  isOpen: boolean;
  onClose: () => void;
  onImportSharedAccount: (label: string) => Promise<void>;
  onOpenSharedGoogleLogin: (label: string) => Promise<void>;
}

export const ImportAccountsModal: React.FC<ImportAccountsModalProps> = ({
  isOpen,
  onClose,
  onImportSharedAccount,
  onOpenSharedGoogleLogin,
}) => {
  const [scanning, setScanning] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredBrowserAccount[]>([]);
  const [browserFilter, setBrowserFilter] = useState<string>('all');
  const [selectedLabels, setSelectedLabels] = useState<string[]>([]);
  const [manualLabel, setManualLabel] = useState('');
  const [busyLabel, setBusyLabel] = useState<string | null>(null);
  const [batchBusy, setBatchBusy] = useState(false);
  const [importedLabels, setImportedLabels] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);

  const runScan = async () => {
    setScanning(true);
    setError(null);
    try {
      const results = await tauriApi.discoverBrowserAccounts();
      setDiscovered(results);
      // Pre-select discovered accounts with detected emails by default.
      setSelectedLabels(
        Array.from(
          new Set(
            results
              .filter((r) => r.email !== null || r.is_default_browser)
              .map((r) => r.display_label)
          )
        )
      );
    } catch (err) {
      setError(formatError(err));
    } finally {
      setScanning(false);
    }
  };

  useEffect(() => {
    if (isOpen) {
      setBrowserFilter('all');
      void runScan();
    }
  }, [isOpen]);

  const browsersFound = useMemo(() => {
    const map = new Map<string, { name: string; isDefault: boolean; count: number }>();
    for (const a of discovered) {
      const cur = map.get(a.browser);
      if (cur) {
        cur.count += 1;
        cur.isDefault = cur.isDefault || a.is_default_browser;
      } else {
        map.set(a.browser, {
          name: a.browser,
          isDefault: a.is_default_browser,
          count: 1,
        });
      }
    }
    return Array.from(map.values()).sort(
      (a, b) => Number(b.isDefault) - Number(a.isDefault) || a.name.localeCompare(b.name)
    );
  }, [discovered]);

  const visibleAccounts = useMemo(
    () =>
      browserFilter === 'all'
        ? discovered
        : discovered.filter((a) => a.browser === browserFilter),
    [discovered, browserFilter]
  );

  if (!isOpen) return null;

  const toggleSelected = (label: string) => {
    setSelectedLabels((prev) =>
      prev.includes(label) ? prev.filter((l) => l !== label) : [...prev, label]
    );
  };

  const handleImport = async (label: string, openGoogleLogin: boolean) => {
    const trimmed = label.trim();
    if (!trimmed) return;
    setBusyLabel(trimmed);
    setError(null);
    try {
      await onImportSharedAccount(trimmed);
      setImportedLabels((prev) =>
        prev.includes(trimmed) ? prev : [...prev, trimmed]
      );
      if (openGoogleLogin) {
        await onOpenSharedGoogleLogin(trimmed);
      }
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusyLabel(null);
    }
  };

  const handleBatchImport = async () => {
    if (selectedLabels.length === 0) return;
    setBatchBusy(true);
    setError(null);
    try {
      for (const label of selectedLabels) {
        await onImportSharedAccount(label);
        setImportedLabels((prev) =>
          prev.includes(label) ? prev : [...prev, label]
        );
      }
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBatchBusy(false);
    }
  };

  const handleManualSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!manualLabel.trim()) return;
    await handleImport(manualLabel.trim(), true);
    setManualLabel('');
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4">
      <div className="w-full max-w-2xl rounded-xl bg-[#13161b] border border-[#232730] shadow-2xl overflow-hidden flex flex-col max-h-[85vh]">
        <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between shrink-0">
          <div className="flex items-center gap-2">
            <Globe className="w-4 h-4 text-[#38bdf8]" />
            <h2 className="text-sm font-semibold text-white">
              Import Accounts from Firefox, Chrome, Brave & Other Browsers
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

        <div className="p-4 overflow-y-auto space-y-4">
          <div className="p-3 rounded-lg bg-[#38bdf8]/8 border border-[#38bdf8]/30 text-xs text-[#bae6fd] flex items-start gap-2.5">
            <Info className="w-4 h-4 text-[#38bdf8] shrink-0 mt-0.5" />
            <div className="space-y-1 leading-relaxed">
              <p>
                <strong>How Browser Import works:</strong> AI Harness discovers
                your profile names &amp; Google account emails from Firefox,
                Brave, Chrome, Chromium, Vivaldi, Edge, Zen, and LibreWolf
                (without reading passwords or decrypting keyring cookies).
              </p>
              <p className="text-[#93c5fd]">
                Importing links each account to a{' '}
                <strong>Shared Google SSO Session</strong> across all 6 Web AI
                providers (ChatGPT, Claude, Gemini, Perplexity, Kimi, Qwen) —
                click <strong>Sign In Once</strong> per account so you never
                have to re-enter passwords on every site.
              </p>
            </div>
          </div>

          {/* Browser filter pills + Rescan / Import Selected */}
          <div className="space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => setBrowserFilter('all')}
                  className={`px-2 py-0.5 rounded text-[11px] font-medium border cursor-pointer ${
                    browserFilter === 'all'
                      ? 'bg-[#3b82f6]/20 border-[#3b82f6]/50 text-white'
                      : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                  }`}
                >
                  All Browsers ({discovered.length})
                </button>
                {browsersFound.map((b) => (
                  <button
                    key={b.name}
                    type="button"
                    onClick={() => setBrowserFilter(b.name)}
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded text-[11px] font-medium border cursor-pointer ${
                      browserFilter === b.name
                        ? 'bg-[#38bdf8]/20 border-[#38bdf8]/50 text-white'
                        : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                    }`}
                  >
                    {b.isDefault && (
                      <Star className="w-2.5 h-2.5 text-[#fbbf24] fill-[#fbbf24]" />
                    )}
                    <span>{b.name}</span>
                    <span className="text-[10px] opacity-75">({b.count})</span>
                  </button>
                ))}
              </div>

              <div className="flex items-center gap-2">
                {selectedLabels.length > 0 && (
                  <button
                    type="button"
                    disabled={batchBusy || busyLabel !== null}
                    onClick={() => void handleBatchImport()}
                    className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-[11px] font-medium text-white cursor-pointer"
                  >
                    <Download className="w-3 h-3" />
                    {batchBusy
                      ? 'Importing…'
                      : `Import Selected (${selectedLabels.length})`}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => void runScan()}
                  disabled={scanning}
                  className="inline-flex items-center gap-1 text-xs text-[#38bdf8] hover:text-white cursor-pointer disabled:opacity-50"
                >
                  <RefreshCw
                    className={`w-3 h-3 ${scanning ? 'animate-spin' : ''}`}
                  />
                  {scanning ? 'Scanning…' : 'Rescan'}
                </button>
              </div>
            </div>

            {visibleAccounts.length === 0 ? (
              <div className="p-3 rounded-lg bg-[#0d0f12] border border-[#232730] text-xs text-[#9ca3af]">
                {scanning
                  ? 'Scanning Firefox, Brave, Chrome, Chromium, Vivaldi, Edge, Zen & LibreWolf profiles…'
                  : 'No profiles found for this filter. Add any Google email manually below.'}
              </div>
            ) : (
              <div className="space-y-1.5 max-h-60 overflow-y-auto">
                {visibleAccounts.map((acct) => {
                  const key = `${acct.browser}:${acct.profile_name}:${acct.display_label}`;
                  const isImported = importedLabels.includes(acct.display_label);
                  const isSelected = selectedLabels.includes(acct.display_label);
                  const isBusy = busyLabel === acct.display_label;
                  return (
                    <div
                      key={key}
                      className="p-2.5 rounded-lg bg-[#1a1e26] border border-[#232730] flex items-center justify-between gap-2"
                    >
                      <label className="flex items-center gap-2.5 min-w-0 flex-1 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={isSelected}
                          onChange={() => toggleSelected(acct.display_label)}
                          className="accent-[#3b82f6] shrink-0"
                        />
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span className="text-xs font-medium text-white truncate">
                              {acct.display_label}
                            </span>
                            {acct.is_default_browser && (
                              <span className="px-1.5 py-0.2 rounded bg-[#fbbf24]/15 border border-[#fbbf24]/40 text-[9px] font-semibold text-[#fbbf24] shrink-0">
                                Default Browser
                              </span>
                            )}
                          </div>
                          <div className="text-[10px] text-[#9ca3af] truncate">
                            {acct.browser} · Profile: {acct.profile_name}
                            {acct.email ? '' : ' · (no email in browser catalog)'}
                          </div>
                        </div>
                      </label>
                      <div className="flex items-center gap-1.5 shrink-0">
                        {isImported && (
                          <span className="inline-flex items-center gap-1 text-[10px] text-[#34d399]">
                            <CheckCircle2 className="w-3 h-3" />
                            Imported
                          </span>
                        )}
                        <button
                          type="button"
                          disabled={isBusy || batchBusy}
                          onClick={() =>
                            void handleImport(acct.display_label, false)
                          }
                          className="inline-flex items-center gap-1 px-2 py-1 rounded bg-[#0d0f12] hover:bg-[#232730] border border-[#232730] text-[11px] text-[#d1d5db] hover:text-white cursor-pointer disabled:opacity-50"
                        >
                          <Download className="w-3 h-3" />
                          Import
                        </button>
                        <button
                          type="button"
                          disabled={isBusy || batchBusy}
                          onClick={() =>
                            void handleImport(acct.display_label, true)
                          }
                          className="inline-flex items-center gap-1 px-2 py-1 rounded bg-[#38bdf8]/15 hover:bg-[#38bdf8]/25 border border-[#38bdf8]/45 text-[11px] font-medium text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
                        >
                          <ExternalLink className="w-3 h-3" />
                          {isBusy ? 'Opening…' : 'Sign In Once'}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* Add any Google account manually */}
          <form
            onSubmit={(e) => void handleManualSubmit(e)}
            className="pt-3 border-t border-[#232730] space-y-2"
          >
            <label className="block text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af]">
              Add Any Google Account (Shared Across All Web AI Providers)
            </label>
            <div className="flex items-center gap-2">
              <input
                type="text"
                value={manualLabel}
                onChange={(e) => setManualLabel(e.target.value)}
                placeholder="you@gmail.com or personal-google"
                className="flex-1 px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#38bdf8] outline-none text-xs text-white placeholder-[#6b7280]"
              />
              <button
                type="submit"
                disabled={!manualLabel.trim() || busyLabel !== null || batchBusy}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-medium text-white cursor-pointer"
              >
                <UserPlus className="w-3.5 h-3.5" />
                Create &amp; Sign In with Google
              </button>
            </div>
          </form>

          {error && (
            <div className="px-3 py-2 rounded-md bg-[#ef4444]/10 border border-[#ef4444]/40 text-xs text-[#fca5a5]">
              {error}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
