import React, { useEffect, useMemo, useState } from 'react';
import { AlertTriangle, ArrowRightLeft } from 'lucide-react';
import type { AccountProfile, TabInfo } from '../types/harness';

interface AccountSwitchBannerProps {
  tab: TabInfo;
  matchedLine: string | null;
  nextProfileId: string | null;
  profiles: AccountProfile[];
  onSwitchAccount: (tabId: string, nextProfileId: string) => Promise<void>;
}

export const AccountSwitchBanner: React.FC<AccountSwitchBannerProps> = ({
  tab,
  matchedLine,
  nextProfileId,
  profiles,
  onSwitchAccount,
}) => {
  const providerProfiles = useMemo(
    () =>
      profiles.filter(
        (p) => p.provider_id === tab.provider_id && p.id !== tab.profile_id
      ),
    [profiles, tab.provider_id, tab.profile_id]
  );

  const defaultSelection = useMemo(() => {
    if (
      nextProfileId &&
      providerProfiles.some((p) => p.id === nextProfileId)
    ) {
      return nextProfileId;
    }
    const firstReady = providerProfiles.find((p) => p.status === 'ready');
    return firstReady?.id ?? providerProfiles[0]?.id ?? '';
  }, [nextProfileId, providerProfiles]);

  const [selectedId, setSelectedId] = useState<string>(defaultSelection);
  const [switching, setSwitching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setSelectedId(defaultSelection);
  }, [defaultSelection]);

  const handleSwitch = async () => {
    if (!selectedId) return;
    setSwitching(true);
    setError(null);
    try {
      await onSwitchAccount(tab.tab_id, selectedId);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSwitching(false);
    }
  };

  return (
    <div className="mx-3 mt-3 p-3 rounded-lg bg-[#f59e0b]/12 border border-[#f59e0b]/45 text-[#fde68a] shrink-0 space-y-2">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-2.5 min-w-0 flex-1">
          <AlertTriangle className="w-4 h-4 text-[#f59e0b] shrink-0 mt-0.5" />
          <div className="min-w-0 space-y-1">
            <div className="text-xs font-semibold text-[#fbbf24]">
              Account Limit Reached ({tab.profile_label})
            </div>
            <p className="text-xs text-[#fde68a]/90">
              This account reached its limit. Switch to another isolated account
              profile in the same workspace.
            </p>
            {matchedLine && (
              <div className="px-2 py-1 rounded bg-[#0d0f12]/80 border border-[#f59e0b]/30 text-[11px] font-mono text-[#fcd34d] truncate">
                {matchedLine}
              </div>
            )}
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {providerProfiles.length > 0 ? (
            <>
              <select
                value={selectedId}
                onChange={(e) => setSelectedId(e.target.value)}
                className="px-2.5 py-1.5 rounded-md bg-[#0d0f12] border border-[#f59e0b]/40 focus:border-[#f59e0b] outline-none text-xs font-mono text-white"
              >
                {providerProfiles.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.label} ({p.status})
                  </option>
                ))}
              </select>
              <button
                type="button"
                onClick={() => void handleSwitch()}
                disabled={switching || !selectedId}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#f59e0b] hover:bg-[#d97706] disabled:opacity-50 text-xs font-semibold text-[#0d0f12] transition-colors cursor-pointer"
              >
                <ArrowRightLeft className="w-3.5 h-3.5" />
                {switching ? 'Switching…' : 'Switch Account'}
              </button>
            </>
          ) : (
            <span className="text-[11px] text-[#fcd34d]/80">
              Add another {tab.provider_id} account in the sidebar to switch.
            </span>
          )}
        </div>
      </div>

      {error && (
        <div className="text-[11px] text-[#fca5a5] font-mono">
          Switch failed: {error}
        </div>
      )}
    </div>
  );
};
