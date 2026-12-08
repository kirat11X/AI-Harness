import React, { useMemo } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  GitBranch,
  Loader2,
  ShieldAlert,
  Workflow,
  XCircle,
} from 'lucide-react';
import type {
  PipelineRunSummary,
  PipelineStageRecord,
  StageId,
  StageStatus,
} from '../types/harness';

interface PipelineMiniStepperProps {
  run: PipelineRunSummary | null;
  stages: PipelineStageRecord[];
  onViewPipeline: (runId: string) => void;
  onReviewQuarantine: (runId: string) => void;
}

const CANONICAL_STAGES: Array<{ id: StageId; title: string; shortLabel: string }> = [
  { id: 'intake', title: 'Intake', shortLabel: 'Intake' },
  { id: 'github_fetch', title: 'GitHub Fetch & Extract', shortLabel: 'Fetch' },
  { id: 'quarantine_scan', title: 'Security Quarantine', shortLabel: 'Quarantine' },
  { id: 'skill_integration', title: 'Skill & Vault Integration', shortLabel: 'Skills' },
  { id: 'span_routing', title: 'Lossless Span Routing', shortLabel: 'Routing' },
  { id: 'workspace_isolation', title: 'Workspace Isolation', shortLabel: 'Isolate' },
  { id: 'execution', title: 'Execution & Failover', shortLabel: 'Execute' },
];

function stageDotClass(status: StageStatus): string {
  switch (status) {
    case 'completed':
      return 'bg-[#10b981] border-[#10b981]/60';
    case 'running':
      return 'bg-[#3b82f6] border-[#60a5fa] animate-pulse';
    case 'waiting_approval':
      return 'bg-[#f59e0b] border-[#fbbf24] animate-pulse';
    case 'failed':
      return 'bg-[#ef4444] border-[#f87171]';
    case 'skipped':
      return 'bg-[#374151] border-[#4b5563]';
    case 'pending':
    default:
      return 'bg-[#1a1e26] border-[#323846]';
  }
}

function stageChipClass(status: StageStatus): string {
  switch (status) {
    case 'completed':
      return 'bg-[#10b981]/10 border-[#10b981]/30 text-[#6ee7b7]';
    case 'running':
      return 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-[#93c5fd]';
    case 'waiting_approval':
      return 'bg-[#f59e0b]/15 border-[#f59e0b]/45 text-[#fcd34d]';
    case 'failed':
      return 'bg-[#ef4444]/15 border-[#ef4444]/45 text-[#fca5a5]';
    case 'skipped':
      return 'bg-[#1a1e26]/50 border-[#232730] text-[#6b7280]';
    case 'pending':
    default:
      return 'bg-[#0d0f12] border-[#232730] text-[#6b7280]';
  }
}

export const PipelineMiniStepper: React.FC<PipelineMiniStepperProps> = ({
  run,
  stages,
  onViewPipeline,
  onReviewQuarantine,
}) => {
  const orderedStages = useMemo(() => {
    const byId = new Map<StageId, PipelineStageRecord>();
    for (const s of stages) {
      byId.set(s.stage_id, s);
    }
    return CANONICAL_STAGES.map((meta, idx) => {
      const existing = byId.get(meta.id);
      return {
        meta,
        record:
          existing ??
          ({
            run_id: run?.run_id ?? '',
            stage_id: meta.id,
            ordinal: idx,
            title: meta.title,
            status: 'pending',
            started_at: null,
            completed_at: null,
            elapsed_ms: null,
            summary_pill: null,
            metadata_json: '{}',
          } satisfies PipelineStageRecord),
      };
    });
  }, [stages, run?.run_id]);

  const highlightedStage = useMemo(() => {
    const running = orderedStages.find((s) => s.record.status === 'running');
    if (running) return running;
    const waiting = orderedStages.find(
      (s) => s.record.status === 'waiting_approval'
    );
    if (waiting) return waiting;
    const failed = orderedStages.find((s) => s.record.status === 'failed');
    if (failed) return failed;
    const completed = [...orderedStages]
      .reverse()
      .find((s) => s.record.status === 'completed');
    return completed ?? orderedStages[0];
  }, [orderedStages]);

  if (!run) return null;

  const isRunning = run.status === 'running';
  const isWaitingApproval = run.status === 'waiting_approval';
  const isFailed = run.status === 'failed';

  return (
    <div className="px-4 py-1.5 bg-[#0f1217] border-b border-[#232730] flex flex-wrap items-center justify-between gap-2 text-[11px] shrink-0">
      {/* Left: Run status + 7 stage chips */}
      <div className="flex items-center gap-2 min-w-0 flex-wrap">
        <div className="inline-flex items-center gap-1.5 text-[#9ca3af] font-medium shrink-0">
          {isRunning ? (
            <Loader2 className="w-3.5 h-3.5 text-[#3b82f6] animate-spin" />
          ) : isWaitingApproval ? (
            <AlertTriangle className="w-3.5 h-3.5 text-[#f59e0b]" />
          ) : isFailed ? (
            <XCircle className="w-3.5 h-3.5 text-[#ef4444]" />
          ) : (
            <CheckCircle2 className="w-3.5 h-3.5 text-[#10b981]" />
          )}
          <span className="text-[10px] font-mono uppercase tracking-wider text-[#9ca3af]">
            Pipeline
          </span>
        </div>

        <div className="flex items-center gap-1 flex-wrap">
          {orderedStages.map(({ meta, record }) => (
            <button
              key={meta.id}
              type="button"
              onClick={() => onViewPipeline(run.run_id)}
              title={`${meta.title}: ${record.status}${
                record.summary_pill ? ` — ${record.summary_pill}` : ''
              }${record.elapsed_ms !== null ? ` (${record.elapsed_ms}ms)` : ''}`}
              className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded border text-[10px] transition-colors cursor-pointer hover:brightness-125 ${stageChipClass(
                record.status
              )}`}
            >
              <span
                className={`w-1.5 h-1.5 rounded-full border shrink-0 ${stageDotClass(
                  record.status
                )}`}
              />
              <span className="hidden xl:inline">{meta.shortLabel}</span>
            </button>
          ))}
        </div>

        {/* Active Stage Label & Summary Pill */}
        {highlightedStage && (
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="text-[#d1d5db] font-medium truncate">
              {highlightedStage.meta.title}
            </span>
            {highlightedStage.record.summary_pill && (
              <span className="px-1.5 py-0.5 rounded bg-[#1a1e26] border border-[#232730] font-mono text-[10px] text-[#9ca3af] truncate max-w-[220px]">
                {highlightedStage.record.summary_pill}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Right: Lossless badge + Action buttons */}
      <div className="flex items-center gap-2 shrink-0">
        {run.dropped_bytes === 0 ? (
          <span className="hidden sm:inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#10b981]/10 border border-[#10b981]/30 text-[10px] font-mono text-[#34d399]">
            <GitBranch className="w-2.5 h-2.5" />0 Bytes Dropped
          </span>
        ) : (
          <span className="hidden sm:inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-[10px] font-mono text-[#fbbf24]">
            {run.dropped_bytes} B Dropped
          </span>
        )}

        {isWaitingApproval && (
          <button
            type="button"
            onClick={() => onReviewQuarantine(run.run_id)}
            className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#f59e0b]/20 hover:bg-[#f59e0b]/30 border border-[#f59e0b]/50 text-[10px] font-semibold text-[#fcd34d] transition-colors cursor-pointer"
          >
            <ShieldAlert className="w-3 h-3" />
            Review Quarantine
          </button>
        )}

        <button
          type="button"
          onClick={() => onViewPipeline(run.run_id)}
          className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#1a1e26] hover:bg-[#232730] border border-[#2e3440] text-[10px] font-medium text-[#d1d5db] hover:text-white transition-colors cursor-pointer"
        >
          <Workflow className="w-3 h-3 text-[#38bdf8]" />
          View Pipeline DAG
        </button>
      </div>
    </div>
  );
};
