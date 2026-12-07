import React, { useState } from 'react';
import {
  Check,
  CheckCircle2,
  Clipboard,
  CornerDownLeft,
  Mic,
  Send,
  Square,
  X,
  XCircle,
} from 'lucide-react';
import { VoiceModelDropdown } from './VoiceModelDropdown';
import {
  VOICE_ENGINE_LABELS,
  type AppSettings,
  type VoiceHistoryEntry,
  type VoiceStatusInfo,
} from '../types/harness';

interface VoicePanelProps {
  isOpen: boolean;
  onClose: () => void;
  settings: AppSettings;
  onSaveSettings: (next: AppSettings) => Promise<void>;
  voiceStatus: VoiceStatusInfo;
  voiceBusy: boolean;
  voiceAudioLevel: number;
  liveTranscript: string;
  voiceError: string | null;
  history: VoiceHistoryEntry[];
  onPushToTalk: () => Promise<void>;
  onStopAndRoute: () => Promise<void>;
  onInsertTranscript: (transcript: string) => void;
  continueTabLabel?: string | null;
}

export const VoicePanel: React.FC<VoicePanelProps> = ({
  isOpen,
  onClose,
  settings,
  onSaveSettings,
  voiceStatus,
  voiceBusy,
  voiceAudioLevel,
  liveTranscript,
  voiceError,
  history,
  onPushToTalk,
  onStopAndRoute,
  onInsertTranscript,
  continueTabLabel = null,
}) => {
  const [copiedId, setCopiedId] = useState<string | null>(null);

  if (!isOpen) return null;

  const handleCopy = async (entry: VoiceHistoryEntry) => {
    try {
      await navigator.clipboard.writeText(entry.transcript);
      setCopiedId(entry.id);
      setTimeout(() => setCopiedId(null), 1500);
    } catch {
      // Clipboard write may be blocked in non-HTTPS preview
    }
  };

  const engineLabel =
    VOICE_ENGINE_LABELS[voiceStatus.engine] ?? voiceStatus.engine;

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/60 p-4">
      <div className="w-full max-w-xl rounded-xl bg-[#13161b] border border-[#232730] shadow-2xl overflow-hidden flex flex-col max-h-[82vh]">
        {/* Header */}
        <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between shrink-0">
          <div className="flex items-center gap-2">
            <Mic
              className={`w-4 h-4 ${
                voiceStatus.recording
                  ? 'text-[#f59e0b] animate-pulse'
                  : 'text-[#38bdf8]'
              }`}
            />
            <h2 className="text-sm font-semibold text-white">Voice HUD</h2>
            <span className="px-2 py-0.5 rounded bg-[#3b82f6]/15 border border-[#3b82f6]/35 text-[10px] font-mono text-[#60a5fa]">
              {engineLabel}
            </span>
            <kbd className="px-1.5 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[10px] font-mono text-[#9ca3af]">
              {voiceStatus.hotkey}
            </kbd>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="p-1.5 rounded text-[#9ca3af] hover:text-white hover:bg-[#1a1e26] cursor-pointer"
            title="Close Voice HUD"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Status Card */}
        <div className="p-4 border-b border-[#232730] space-y-3">
          <div className="p-3 rounded-lg bg-[#1a1e26] border border-[#232730] space-y-2 text-xs">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[#9ca3af]">Active STT Model</span>
              <VoiceModelDropdown
                settings={settings}
                voiceStatus={voiceStatus}
                onSaveSettings={onSaveSettings}
                align="right"
              />
            </div>

            <div className="flex items-center justify-between">
              <span className="text-[#9ca3af]">Engine Readiness</span>
              <span
                className={`inline-flex items-center gap-1 font-medium ${
                  voiceStatus.ready ? 'text-[#34d399]' : 'text-[#fbbf24]'
                }`}
              >
                {voiceStatus.ready ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    Ready
                  </>
                ) : (
                  <>
                    <XCircle className="w-3.5 h-3.5" />
                    Not Ready (check Settings → Voice)
                  </>
                )}
              </span>
            </div>

            <div className="flex items-center justify-between">
              <span className="text-[#9ca3af]">Local Model File / Dir</span>
              <span
                className={`inline-flex items-center gap-1 font-medium ${
                  voiceStatus.model_exists ? 'text-[#34d399]' : 'text-[#9ca3af]'
                }`}
              >
                {voiceStatus.model_exists ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    Present on disk
                  </>
                ) : voiceStatus.engine === 'api' ? (
                  'Cloud API mode'
                ) : (
                  <>
                    <XCircle className="w-3.5 h-3.5 text-[#fbbf24]" />
                    Not found locally
                  </>
                )}
              </span>
            </div>

            <div className="pt-1 border-t border-[#232730]">
              <div className="text-[10px] text-[#6b7280] mb-0.5">
                Model Path / Endpoint
              </div>
              <div className="font-mono text-[11px] text-[#d1d5db] break-all">
                {voiceStatus.model_path}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() => void onPushToTalk()}
              disabled={voiceBusy}
              className={`flex-1 flex items-center justify-center gap-2 px-4 py-2.5 rounded-lg border text-xs font-semibold transition-colors cursor-pointer disabled:opacity-50 ${
                voiceStatus.recording
                  ? 'bg-[#f59e0b]/20 border-[#f59e0b]/60 text-[#fbbf24]'
                  : 'bg-[#3b82f6] hover:bg-[#2563eb] border-[#3b82f6] text-white'
              }`}
            >
              {voiceStatus.recording ? (
                <>
                  <Square className="w-4 h-4 fill-current animate-pulse" />
                  Stop & Insert Verbatim
                </>
              ) : (
                <>
                  <Mic className="w-4 h-4" />
                  {voiceBusy ? 'Transcribing…' : 'Start Push-to-Talk Recording'}
                </>
              )}
            </button>

            {voiceStatus.recording && (
              <button
                type="button"
                onClick={() => void onStopAndRoute()}
                disabled={voiceBusy}
                className="inline-flex items-center justify-center gap-1.5 px-3.5 py-2.5 rounded-lg bg-[#10b981] hover:bg-[#059669] disabled:opacity-50 text-xs font-semibold text-[#0d0f12] cursor-pointer"
                title={
                  continueTabLabel
                    ? `Stop recording, transcribe verbatim, and send directly into ${continueTabLabel}`
                    : 'Stop recording, transcribe verbatim, and immediately route & spawn'
                }
              >
                <Send className="w-3.5 h-3.5" />
                {continueTabLabel
                  ? `Stop & Send to ${continueTabLabel}`
                  : 'Stop & Auto-Route'}
              </button>
            )}
          </div>

          {voiceStatus.recording && (
            <div className="p-3 rounded-lg bg-[#0d0f12] border border-[#f59e0b]/45 space-y-2">
              <div className="flex items-center justify-between gap-2 text-[11px] text-[#fbbf24]">
                <span className="inline-flex items-center gap-2 font-medium">
                  <span className="inline-flex items-end gap-0.5 h-3.5">
                    {[0.35, 0.7, 1.0, 0.75, 0.4].map((weight, i) => {
                      const h = Math.max(
                        20,
                        Math.min(100, Math.round(voiceAudioLevel * weight * 120))
                      );
                      return (
                        <span
                          key={i}
                          style={{ height: `${h}%` }}
                          className="w-1 rounded-full bg-[#fbbf24] transition-all duration-75"
                        />
                      );
                    })}
                  </span>
                  Live Transcript
                </span>
                <span className="text-[10px] text-[#9ca3af]">
                  Typing into prompt box…
                </span>
              </div>
              <p className="text-xs font-mono text-white whitespace-pre-wrap break-words min-h-[28px]">
                {liveTranscript || (
                  <span className="text-[#6b7280] italic">
                    Listening… start speaking to see words appear here in real time.
                  </span>
                )}
              </p>
            </div>
          )}

          {voiceError && (
            <div className="px-3 py-2 rounded-md bg-[#f59e0b]/10 border border-[#f59e0b]/35 text-xs text-[#fbbf24]">
              {voiceError}
            </div>
          )}
        </div>

        {/* Session Dictation History */}
        <div className="flex-1 overflow-y-auto p-4 space-y-2">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af]">
            Session Dictation History ({history.length})
          </div>

          {history.length === 0 ? (
            <div className="p-4 rounded-lg bg-[#0d0f12] border border-[#232730] text-center text-xs text-[#6b7280]">
              Dictated transcripts appear here verbatim and are inserted into
              the Command Bar.
            </div>
          ) : (
            history.map((entry) => (
              <div
                key={entry.id}
                className="p-3 rounded-lg bg-[#1a1e26] border border-[#232730] space-y-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[10px] font-mono text-[#6b7280]">
                    {entry.timestamp}
                  </span>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => void handleCopy(entry)}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#0d0f12] hover:bg-[#232730] border border-[#232730] text-[11px] text-[#d1d5db] cursor-pointer"
                    >
                      {copiedId === entry.id ? (
                        <>
                          <Check className="w-3 h-3 text-[#34d399]" />
                          Copied
                        </>
                      ) : (
                        <>
                          <Clipboard className="w-3 h-3" />
                          Copy
                        </>
                      )}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        onInsertTranscript(entry.transcript);
                        onClose();
                      }}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#3b82f6]/15 hover:bg-[#3b82f6]/25 border border-[#3b82f6]/40 text-[11px] text-[#60a5fa] cursor-pointer"
                    >
                      <CornerDownLeft className="w-3 h-3" />
                      Insert into Command Bar
                    </button>
                  </div>
                </div>
                <p className="text-xs font-mono text-[#e5e7eb] whitespace-pre-wrap break-words">
                  {entry.transcript}
                </p>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
