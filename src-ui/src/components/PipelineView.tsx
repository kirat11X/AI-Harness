import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Background,
  Controls,
  Handle,
  MarkerType,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeMouseHandler,
  type NodeProps,
  type NodeTypes,
} from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import { useVirtualizer } from '@tanstack/react-virtual';
import {
  AlertCircle,
  ArrowLeft,
  Clock,
  ExternalLink,
  FolderGit2,
  GitBranch,
  Globe,
  Layers,
  Loader2,
  Mic,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Terminal,
  Workflow,
  X,
} from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import {
  TAB_STATUS_STYLES,
  type PipelineEventPayload,
  type PipelineEventRecord,
  type PipelineRunDetail,
  type PipelineRunStatus,
  type PipelineRunSummary,
  type PipelineStageRecord,
  type StageId,
  type StageStatus,
  type TabInfo,
  type TabStatus,
} from '../types/harness';

interface PipelineViewProps {
  tabs: TabInfo[];
  selectedRunId: string | null;
  onSelectRunId: (runId: string | null) => void;
  initialInspectorStageId?: StageId | null;
  onJumpToTab: (tabId: string) => void;
  onBackToWorkspace: () => void;
}

type TimelineCategory = 'all' | 'errors' | 'security' | 'skills' | 'routing' | 'tabs';

const TIMELINE_CATEGORIES: Array<{ id: TimelineCategory; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'errors', label: 'Errors' },
  { id: 'security', label: 'Security' },
  { id: 'skills', label: 'Skills' },
  { id: 'routing', label: 'Routing' },
  { id: 'tabs', label: 'Tabs' },
];

const CANONICAL_STAGES: Array<{ id: StageId; title: string; ordinal: number }> = [
  { id: 'intake', title: 'Intake', ordinal: 0 },
  { id: 'github_fetch', title: 'GitHub Fetch & Extract', ordinal: 1 },
  { id: 'quarantine_scan', title: 'Security Quarantine', ordinal: 2 },
  { id: 'skill_integration', title: 'Skill & Vault Integration', ordinal: 3 },
  { id: 'span_routing', title: 'Lossless Span Routing', ordinal: 4 },
  { id: 'workspace_isolation', title: 'Workspace Isolation', ordinal: 5 },
  { id: 'execution', title: 'Execution & Failover', ordinal: 6 },
];

interface StageNodeData extends Record<string, unknown> {
  kind: 'stage';
  stage: PipelineStageRecord;
}

interface ChildTabNodeInfo {
  tab_id: string;
  provider: string;
  profile: string;
  status: TabStatus | string;
}

interface TabChildNodeData extends Record<string, unknown> {
  kind: 'tab';
  tab: ChildTabNodeInfo;
}

type InspectorTarget =
  | { kind: 'stage'; stage: PipelineStageRecord }
  | { kind: 'tab'; tab: ChildTabNodeInfo; stageMeta: Record<string, unknown> };

function safeParseJson(raw: string | null | undefined): Record<string, unknown> {
  if (!raw) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
    return { value: parsed };
  } catch {
    return {};
  }
}

function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return iso;
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 5) return 'just now';
  if (diffSec < 60) return `${diffSec}s ago`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  return new Date(ts).toLocaleDateString();
}

function formatTimeOfDay(iso: string): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return iso;
  return new Date(ts).toLocaleTimeString([], {
    hour12: false,
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  });
}

function runStatusBadge(status: PipelineRunStatus): {
  label: string;
  cls: string;
} {
  switch (status) {
    case 'running':
      return {
        label: 'Running',
        cls: 'bg-[#3b82f6]/15 border-[#3b82f6]/40 text-[#60a5fa]',
      };
    case 'waiting_approval':
      return {
        label: 'Quarantine',
        cls: 'bg-[#f59e0b]/15 border-[#f59e0b]/45 text-[#fbbf24]',
      };
    case 'completed':
      return {
        label: 'Completed',
        cls: 'bg-[#10b981]/15 border-[#10b981]/40 text-[#34d399]',
      };
    case 'failed':
      return {
        label: 'Failed',
        cls: 'bg-[#ef4444]/15 border-[#ef4444]/45 text-[#fca5a5]',
      };
    case 'aborted':
      return {
        label: 'Aborted',
        cls: 'bg-[#6b7280]/15 border-[#6b7280]/40 text-[#9ca3af]',
      };
  }
}

function stageVisual(status: StageStatus): {
  dot: string;
  border: string;
  badge: string;
  label: string;
} {
  switch (status) {
    case 'completed':
      return {
        dot: 'bg-[#10b981]',
        border: 'border-[#10b981]/45',
        badge: 'bg-[#10b981]/12 text-[#34d399]',
        label: 'Completed',
      };
    case 'running':
      return {
        dot: 'bg-[#3b82f6] animate-pulse',
        border: 'border-[#3b82f6]/70 shadow-[0_0_16px_rgba(59,130,246,0.2)]',
        badge: 'bg-[#3b82f6]/15 text-[#60a5fa]',
        label: 'Running',
      };
    case 'waiting_approval':
      return {
        dot: 'bg-[#f59e0b] animate-pulse',
        border: 'border-[#f59e0b]/65 shadow-[0_0_16px_rgba(245,158,11,0.18)]',
        badge: 'bg-[#f59e0b]/15 text-[#fbbf24]',
        label: 'Waiting Approval',
      };
    case 'failed':
      return {
        dot: 'bg-[#ef4444]',
        border: 'border-[#ef4444]/65',
        badge: 'bg-[#ef4444]/15 text-[#fca5a5]',
        label: 'Failed',
      };
    case 'skipped':
      return {
        dot: 'bg-[#4b5563]',
        border: 'border-[#232730] opacity-70',
        badge: 'bg-[#1a1e26] text-[#6b7280]',
        label: 'Skipped',
      };
    case 'pending':
    default:
      return {
        dot: 'bg-[#374151]',
        border: 'border-[#232730]',
        badge: 'bg-[#13161b] text-[#6b7280]',
        label: 'Pending',
      };
  }
}

function triggerIcon(kind: string): React.ReactNode {
  const normalized = kind.toLowerCase();
  if (normalized.includes('voice')) {
    return <Mic className="w-3.5 h-3.5 text-[#38bdf8] shrink-0" />;
  }
  if (normalized.includes('github') || normalized.includes('ingest')) {
    return <Globe className="w-3.5 h-3.5 text-[#c084fc] shrink-0" />;
  }
  return <Terminal className="w-3.5 h-3.5 text-[#3b82f6] shrink-0" />;
}

const StageNodeComponent: React.FC<NodeProps> = ({ data, selected }) => {
  const { stage } = data as StageNodeData;
  const vis = stageVisual(stage.status);

  return (
    <div
      className={`w-[224px] rounded-lg bg-[#13161b] border px-3 py-2.5 text-left transition-all ${
        selected
          ? 'border-[#38bdf8] ring-2 ring-[#38bdf8]/35'
          : vis.border
      }`}
    >
      {stage.ordinal > 0 && (
        <Handle
          type="target"
          position={Position.Left}
          className="!w-2 !h-2 !bg-[#3b82f6] !border-[#0d0f12]"
        />
      )}

      <div className="flex items-center justify-between gap-2 mb-1">
        <div className="flex items-center gap-1.5 min-w-0">
          <span className={`w-2 h-2 rounded-full shrink-0 ${vis.dot}`} />
          <span className="text-[10px] font-mono uppercase tracking-wider text-[#6b7280]">
            Stage {stage.ordinal + 1}
          </span>
        </div>
        <span className="text-[10px] font-mono text-[#9ca3af] shrink-0">
          {stage.elapsed_ms !== null ? `${stage.elapsed_ms} ms` : vis.label}
        </span>
      </div>

      <div className="text-xs font-semibold text-white truncate">
        {stage.title}
      </div>

      <div className="mt-1.5 flex items-center justify-between gap-1.5">
        {stage.summary_pill ? (
          <span
            className={`px-1.5 py-0.5 rounded text-[10px] font-mono truncate max-w-full ${vis.badge}`}
            title={stage.summary_pill}
          >
            {stage.summary_pill}
          </span>
        ) : (
          <span className="text-[10px] text-[#6b7280] font-mono">
            {vis.label}
          </span>
        )}
      </div>

      <Handle
        type="source"
        position={Position.Right}
        className="!w-2 !h-2 !bg-[#3b82f6] !border-[#0d0f12]"
      />
    </div>
  );
};

const TabChildNodeComponent: React.FC<NodeProps> = ({ data, selected }) => {
  const { tab } = data as TabChildNodeData;
  const knownStyle =
    tab.status in TAB_STATUS_STYLES
      ? TAB_STATUS_STYLES[tab.status as TabStatus]
      : null;

  return (
    <div
      className={`w-[216px] rounded-lg bg-[#161a22] border px-3 py-2 text-left transition-all ${
        selected
          ? 'border-[#38bdf8] ring-2 ring-[#38bdf8]/35'
          : 'border-[#2e3440] hover:border-[#3b82f6]/60'
      }`}
    >
      <Handle
        type="target"
        position={Position.Left}
        className="!w-2 !h-2 !bg-[#10b981] !border-[#0d0f12]"
      />

      <div className="flex items-center justify-between gap-1.5 mb-1">
        <div className="flex items-center gap-1.5 min-w-0">
          <Terminal className="w-3 h-3 text-[#38bdf8] shrink-0" />
          <span className="text-[11px] font-semibold text-white truncate">
            {tab.provider}
          </span>
        </div>
        <span
          className={`inline-flex items-center gap-1 px-1.5 py-0.2 rounded-full border text-[9px] font-medium shrink-0 ${
            knownStyle?.badgeClass ??
            'bg-[#1a1e26] border-[#323846] text-[#9ca3af]'
          }`}
        >
          <span
            className={`w-1.5 h-1.5 rounded-full ${
              knownStyle?.dotClass ?? 'bg-[#6b7280]'
            }`}
          />
          {knownStyle?.label ?? tab.status}
        </span>
      </div>

      <div className="flex items-center justify-between gap-1.5 text-[10px] font-mono text-[#9ca3af]">
        <span className="truncate" title={tab.profile}>
          {tab.profile}
        </span>
        <span className="text-[#6b7280] shrink-0" title={tab.tab_id}>
          {tab.tab_id.slice(0, 8)}
        </span>
      </div>
    </div>
  );
};

const NODE_TYPES: NodeTypes = {
  stageNode: StageNodeComponent,
  tabNode: TabChildNodeComponent,
};

function matchesTimelineCategory(
  ev: PipelineEventRecord,
  cat: TimelineCategory
): boolean {
  if (cat === 'all') return true;
  const sev = ev.severity.toLowerCase();
  const c = ev.category.toLowerCase();
  switch (cat) {
    case 'errors':
      return sev === 'error' || sev === 'warning' || c.includes('error');
    case 'security':
      return (
        c === 'quarantine' ||
        c === 'security' ||
        ev.stage_id === 'quarantine_scan'
      );
    case 'skills':
      return c === 'skills' || c === 'vault' || ev.stage_id === 'skill_integration';
    case 'routing':
      return c === 'router' || c === 'routing' || ev.stage_id === 'span_routing';
    case 'tabs':
      return c === 'tabs' || ev.stage_id === 'execution';
  }
}

export const PipelineView: React.FC<PipelineViewProps> = ({
  tabs,
  selectedRunId,
  onSelectRunId,
  initialInspectorStageId = null,
  onJumpToTab,
  onBackToWorkspace,
}) => {
  const [runs, setRuns] = useState<PipelineRunSummary[]>([]);
  const [loadingRuns, setLoadingRuns] = useState(true);
  const [detail, setDetail] = useState<PipelineRunDetail | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [timelineCategory, setTimelineCategory] =
    useState<TimelineCategory>('all');

  const selectedRunIdRef = useRef<string | null>(selectedRunId);
  selectedRunIdRef.current = selectedRunId;

  const timelineParentRef = useRef<HTMLDivElement | null>(null);

  const loadRuns = useCallback(async () => {
    setLoadingRuns(true);
    setError(null);
    try {
      const list = await tauriApi.listPipelineRuns(40);
      setRuns(list);
      if (!selectedRunIdRef.current && list.length > 0) {
        onSelectRunId(list[0].run_id);
      }
    } catch (err) {
      setError(formatError(err));
    } finally {
      setLoadingRuns(false);
    }
  }, [onSelectRunId]);

  // Initial fetch + live subscription across all pipeline runs
  useEffect(() => {
    void loadRuns();

    let cancelled = false;
    let unlistenFn: (() => void) | null = null;

    void tauriApi
      .subscribePipeline(null, (payload: PipelineEventPayload) => {
        if (cancelled) return;

        if (payload.kind === 'run_updated') {
          const updatedRun = payload.run;
          setRuns((prev) => {
            const exists = prev.some((r) => r.run_id === updatedRun.run_id);
            const next = exists
              ? prev.map((r) =>
                  r.run_id === updatedRun.run_id ? updatedRun : r
                )
              : [updatedRun, ...prev];
            return next.slice(0, 40);
          });
          if (!selectedRunIdRef.current) {
            onSelectRunId(updatedRun.run_id);
          }
          setDetail((prev) =>
            prev && prev.run.run_id === updatedRun.run_id
              ? { ...prev, run: updatedRun }
              : prev
          );
        } else if (payload.kind === 'stage_updated') {
          setDetail((prev) => {
            if (!prev || prev.run.run_id !== payload.run_id) return prev;
            const exists = prev.stages.some(
              (s) => s.stage_id === payload.stage.stage_id
            );
            const stages = exists
              ? prev.stages.map((s) =>
                  s.stage_id === payload.stage.stage_id ? payload.stage : s
                )
              : [...prev.stages, payload.stage].sort(
                  (a, b) => a.ordinal - b.ordinal
                );
            return { ...prev, stages };
          });
        } else if (payload.kind === 'event_logged') {
          setDetail((prev) => {
            if (!prev || prev.run.run_id !== payload.event.run_id) return prev;
            if (prev.events.some((e) => e.id === payload.event.id)) return prev;
            return { ...prev, events: [...prev.events, payload.event] };
          });
        }
      })
      .then((unlisten) => {
        if (cancelled) {
          unlisten();
        } else {
          unlistenFn = unlisten;
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      unlistenFn?.();
    };
  }, [loadRuns, onSelectRunId]);

  // Fetch full detail whenever selectedRunId changes
  useEffect(() => {
    if (!selectedRunId) {
      setDetail(null);
      return;
    }
    let cancelled = false;
    setLoadingDetail(true);
    setError(null);

    void tauriApi
      .getPipelineRunDetail(selectedRunId)
      .then((d) => {
        if (!cancelled) {
          setDetail(d);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setError(formatError(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingDetail(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [selectedRunId]);

  // Sync inspector selection if caller requested a specific initial stage (e.g. quarantine_scan)
  useEffect(() => {
    if (initialInspectorStageId) {
      setSelectedNodeId(`stage:${initialInspectorStageId}`);
    }
  }, [initialInspectorStageId, selectedRunId]);

  const normalizedStages = useMemo<PipelineStageRecord[]>(() => {
    const runId = detail?.run.run_id ?? selectedRunId ?? '';
    const map = new Map<StageId, PipelineStageRecord>();
    for (const s of detail?.stages ?? []) {
      map.set(s.stage_id, s);
    }
    return CANONICAL_STAGES.map((c) => {
      const found = map.get(c.id);
      if (found) return found;
      return {
        run_id: runId,
        stage_id: c.id,
        ordinal: c.ordinal,
        title: c.title,
        status: 'pending',
        started_at: null,
        completed_at: null,
        elapsed_ms: null,
        summary_pill: null,
        metadata_json: '{}',
      };
    });
  }, [detail?.stages, detail?.run.run_id, selectedRunId]);

  // Extract child tabs spawned during Stage 7 (Execution) from metadata + live tabs + events
  const childTabNodes = useMemo<ChildTabNodeInfo[]>(() => {
    if (!detail) return [];
    const execStage = normalizedStages.find((s) => s.stage_id === 'execution');
    const execMeta = safeParseJson(execStage?.metadata_json);

    const byTabId = new Map<string, ChildTabNodeInfo>();

    const registerId = (
      tabId: string,
      partial?: Partial<ChildTabNodeInfo>
    ) => {
      if (!tabId) return;
      const existing = byTabId.get(tabId);
      byTabId.set(tabId, {
        tab_id: tabId,
        provider: partial?.provider ?? existing?.provider ?? 'Agent Tab',
        profile: partial?.profile ?? existing?.profile ?? 'default',
        status: partial?.status ?? existing?.status ?? 'running',
      });
    };

    // 1. Metadata `tabs` array of objects or `tab_ids` array of strings
    const rawTabs = execMeta.tabs;
    if (Array.isArray(rawTabs)) {
      for (const item of rawTabs) {
        if (item && typeof item === 'object') {
          const obj = item as Record<string, unknown>;
          const tid = typeof obj.tab_id === 'string' ? obj.tab_id : '';
          if (tid) {
            registerId(tid, {
              provider:
                (typeof obj.display_name === 'string' && obj.display_name) ||
                (typeof obj.provider_id === 'string' && obj.provider_id) ||
                'Agent Tab',
              profile:
                (typeof obj.profile_label === 'string' && obj.profile_label) ||
                (typeof obj.profile_id === 'string' && obj.profile_id) ||
                'default',
              status:
                typeof obj.status === 'string' ? obj.status : 'running',
            });
          }
        }
      }
    }

    const rawTabIds = execMeta.tab_ids;
    if (Array.isArray(rawTabIds)) {
      for (const tid of rawTabIds) {
        if (typeof tid === 'string') {
          registerId(tid);
        }
      }
    }

    // 2. Enrich from pipeline events mentioning tab_id
    for (const ev of detail.events) {
      const p = safeParseJson(ev.payload_json);
      const tid = typeof p.tab_id === 'string' ? p.tab_id : null;
      if (tid) {
        registerId(tid, {
          provider:
            typeof p.provider_id === 'string' ? p.provider_id : undefined,
          profile: typeof p.profile_id === 'string' ? p.profile_id : undefined,
          status: typeof p.status === 'string' ? p.status : undefined,
        });
      }
    }

    // 3. Enrich from live in-memory tabs in App state
    for (const live of tabs) {
      if (
        live.pipeline_run_id === detail.run.run_id ||
        byTabId.has(live.tab_id)
      ) {
        registerId(live.tab_id, {
          provider: live.display_name || live.provider_id,
          profile: live.profile_label || live.profile_id,
          status: live.status,
        });
      }
    }

    return Array.from(byTabId.values());
  }, [detail, normalizedStages, tabs]);

  // Build ReactFlow nodes & edges (left-to-right DAG)
  const { flowNodes, flowEdges } = useMemo(() => {
    const nodes: Node[] = [];
    const edges: Edge[] = [];

    const xSpacing = 272;
    const baseY = 100;

    normalizedStages.forEach((stage, idx) => {
      const nodeId = `stage:${stage.stage_id}`;
      nodes.push({
        id: nodeId,
        type: 'stageNode',
        position: { x: idx * xSpacing, y: baseY },
        selected: selectedNodeId === nodeId,
        data: { kind: 'stage', stage } satisfies StageNodeData,
      });

      if (idx > 0) {
        const prev = normalizedStages[idx - 1];
        const isActiveEdge =
          stage.status === 'running' || stage.status === 'completed';
        edges.push({
          id: `edge:${prev.stage_id}->${stage.stage_id}`,
          source: `stage:${prev.stage_id}`,
          target: nodeId,
          type: 'smoothstep',
          animated: stage.status === 'running',
          style: {
            stroke:
              stage.status === 'failed'
                ? '#ef4444'
                : stage.status === 'waiting_approval'
                  ? '#f59e0b'
                  : isActiveEdge
                    ? '#3b82f6'
                    : '#2e3440',
            strokeWidth: 2,
          },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color:
              stage.status === 'failed'
                ? '#ef4444'
                : stage.status === 'waiting_approval'
                  ? '#f59e0b'
                  : isActiveEdge
                    ? '#3b82f6'
                    : '#2e3440',
          },
        });
      }
    });

    if (childTabNodes.length > 0) {
      const execX = 6 * xSpacing;
      const childX = execX + xSpacing;
      const totalSpan = (childTabNodes.length - 1) * 96;
      const startY = baseY - totalSpan / 2;

      childTabNodes.forEach((child, idx) => {
        const childNodeId = `tab:${child.tab_id}`;
        nodes.push({
          id: childNodeId,
          type: 'tabNode',
          position: { x: childX, y: startY + idx * 96 },
          selected: selectedNodeId === childNodeId,
          data: { kind: 'tab', tab: child } satisfies TabChildNodeData,
        });
        edges.push({
          id: `edge:execution->${child.tab_id}`,
          source: 'stage:execution',
          target: childNodeId,
          type: 'smoothstep',
          animated: child.status === 'running' || child.status === 'starting',
          style: { stroke: '#10b981', strokeWidth: 2 },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color: '#10b981',
          },
        });
      });
    }

    return { flowNodes: nodes, flowEdges: edges };
  }, [normalizedStages, childTabNodes, selectedNodeId]);

  const handleNodeClick: NodeMouseHandler = useCallback((_evt, node) => {
    setSelectedNodeId(node.id);
  }, []);

  const inspectorTarget = useMemo<InspectorTarget | null>(() => {
    if (!selectedNodeId) return null;
    if (selectedNodeId.startsWith('stage:')) {
      const sid = selectedNodeId.slice('stage:'.length) as StageId;
      const stage = normalizedStages.find((s) => s.stage_id === sid);
      return stage ? { kind: 'stage', stage } : null;
    }
    if (selectedNodeId.startsWith('tab:')) {
      const tid = selectedNodeId.slice('tab:'.length);
      const tab = childTabNodes.find((t) => t.tab_id === tid);
      const execStage = normalizedStages.find((s) => s.stage_id === 'execution');
      return tab
        ? {
            kind: 'tab',
            tab,
            stageMeta: safeParseJson(execStage?.metadata_json),
          }
        : null;
    }
    return null;
  }, [selectedNodeId, normalizedStages, childTabNodes]);

  const filteredEvents = useMemo(() => {
    const events = detail?.events ?? [];
    return events.filter((ev) => matchesTimelineCategory(ev, timelineCategory));
  }, [detail?.events, timelineCategory]);

  const rowVirtualizer = useVirtualizer({
    count: filteredEvents.length,
    getScrollElement: () => timelineParentRef.current,
    estimateSize: () => 44,
    overscan: 8,
  });

  return (
    <div className="flex-1 min-w-0 h-full flex flex-col bg-[#0d0f12] text-[#e5e7eb] overflow-hidden">
      {/* Top Header */}
      <header className="h-12 px-4 bg-[#13161b] border-b border-[#232730] flex items-center justify-between gap-3 shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          <Workflow className="w-4 h-4 text-[#10b981] shrink-0" />
          <h1 className="text-sm font-semibold text-white truncate">
            Live Pipeline Execution &amp; Telemetry
          </h1>
          {detail && (
            <span className="hidden md:inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#0d0f12] border border-[#232730] text-[10px] font-mono text-[#9ca3af]">
              {detail.run.run_id.slice(0, 12)}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={() => void loadRuns()}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs text-[#d1d5db] hover:text-white transition-colors cursor-pointer"
          >
            <RefreshCw
              className={`w-3.5 h-3.5 ${loadingRuns ? 'animate-spin' : ''}`}
            />
            Refresh
          </button>
          <button
            type="button"
            onClick={onBackToWorkspace}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded bg-[#3b82f6]/15 hover:bg-[#3b82f6]/25 border border-[#3b82f6]/40 text-xs font-medium text-[#93c5fd] hover:text-white transition-colors cursor-pointer"
          >
            <ArrowLeft className="w-3.5 h-3.5" />
            Workspace
          </button>
        </div>
      </header>

      {error && (
        <div className="px-4 py-2 bg-[#ef4444]/10 border-b border-[#ef4444]/35 flex items-center justify-between text-xs text-[#fca5a5] shrink-0">
          <div className="flex items-center gap-2">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{error}</span>
          </div>
          <button
            type="button"
            onClick={() => setError(null)}
            className="p-0.5 hover:text-white cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {/* Main 2-column split: Left Runs List + Right DAG/Inspector/Timeline */}
      <div className="flex-1 min-h-0 flex overflow-hidden">
        {/* Left Column: Pipeline Runs */}
        <aside className="w-72 shrink-0 border-r border-[#232730] bg-[#111419] flex flex-col min-h-0">
          <div className="px-3 py-2 border-b border-[#232730] flex items-center justify-between shrink-0">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
              Recent Runs ({runs.length})
            </span>
          </div>

          <div className="flex-1 overflow-y-auto p-2 space-y-1.5">
            {runs.length === 0 ? (
              <div className="p-3 rounded-lg bg-[#13161b] border border-[#232730] text-xs text-[#6b7280] leading-relaxed">
                {loadingRuns
                  ? 'Loading pipeline runs…'
                  : 'No pipeline runs recorded yet. Dispatch a prompt, voice command, or GitHub URL to trace its live 7-stage execution.'}
              </div>
            ) : (
              runs.map((run) => {
                const isSelected = run.run_id === selectedRunId;
                const badge = runStatusBadge(run.status);
                return (
                  <button
                    key={run.run_id}
                    type="button"
                    onClick={() => {
                      onSelectRunId(run.run_id);
                      setSelectedNodeId(null);
                    }}
                    className={`w-full text-left p-2.5 rounded-lg border transition-colors cursor-pointer ${
                      isSelected
                        ? 'bg-[#1a1e26] border-[#3b82f6]/60'
                        : 'bg-[#13161b] border-[#232730] hover:border-[#323846]'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1.5 mb-1">
                      <div className="flex items-center gap-1.5 min-w-0">
                        {triggerIcon(run.trigger_kind)}
                        <span className="text-[10px] font-mono uppercase tracking-wider text-[#9ca3af] truncate">
                          {run.trigger_kind}
                        </span>
                      </div>
                      <span
                        className={`px-1.5 py-0.2 rounded-full border text-[9px] font-medium shrink-0 ${badge.cls}`}
                      >
                        {badge.label}
                      </span>
                    </div>

                    <div className="text-xs text-[#e5e7eb] line-clamp-2 break-words">
                      {run.raw_input_preview || '(empty input)'}
                    </div>

                    <div className="mt-2 flex items-center justify-between gap-1.5 text-[10px]">
                      {run.dropped_bytes === 0 ? (
                        <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded bg-[#10b981]/10 border border-[#10b981]/30 font-mono text-[#34d399]">
                          0 Bytes Dropped
                        </span>
                      ) : (
                        <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 font-mono text-[#fbbf24]">
                          {run.dropped_bytes} B Dropped
                        </span>
                      )}
                      <span
                        className="font-mono text-[#6b7280] shrink-0"
                        title={run.started_at}
                      >
                        {formatRelativeTime(run.started_at)}
                      </span>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </aside>

        {/* Right Main Area: Top DAG + Inspector Drawer, Bottom Virtualized Timeline */}
        <div className="flex-1 min-w-0 flex flex-col min-h-0 overflow-hidden">
          {/* Top Canvas + Optional Right Inspector Drawer */}
          <div className="flex-1 min-h-[260px] flex min-w-0 overflow-hidden border-b border-[#232730]">
            {/* Bounded ReactFlow Container */}
            <div className="flex-1 min-w-0 h-full relative bg-[#0d0f12]">
              {!detail ? (
                <div className="h-full w-full flex items-center justify-center text-xs text-[#6b7280]">
                  {loadingDetail ? (
                    <span className="inline-flex items-center gap-2">
                      <Loader2 className="w-4 h-4 animate-spin text-[#3b82f6]" />
                      Loading pipeline DAG…
                    </span>
                  ) : (
                    'Select a pipeline run from the left column to inspect its 7-stage DAG.'
                  )}
                </div>
              ) : (
                <ReactFlow
                  nodes={flowNodes}
                  edges={flowEdges}
                  nodeTypes={NODE_TYPES}
                  onNodeClick={handleNodeClick}
                  onPaneClick={() => setSelectedNodeId(null)}
                  fitView
                  fitViewOptions={{ padding: 0.22 }}
                  minZoom={0.35}
                  maxZoom={1.6}
                  proOptions={{ hideAttribution: true }}
                  className="bg-[#0d0f12]"
                >
                  <Background color="#232730" gap={20} size={1} />
                  <Controls
                    showInteractive={false}
                    className="!bg-[#13161b] !border-[#232730] [&>button]:!bg-[#1a1e26] [&>button]:!border-[#232730] [&>button]:!fill-[#d1d5db] hover:[&>button]:!bg-[#232730]"
                  />
                </ReactFlow>
              )}

              {/* Run Summary Overlay Pill */}
              {detail && (
                <div className="pointer-events-none absolute top-3 left-3 flex flex-wrap items-center gap-2">
                  <span className="pointer-events-auto inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#13161b]/90 border border-[#232730] text-[11px] font-mono text-[#d1d5db] backdrop-blur">
                    <FolderGit2 className="w-3.5 h-3.5 text-[#3b82f6]" />
                    <span className="truncate max-w-[260px]" title={detail.run.workdir}>
                      {detail.run.workdir}
                    </span>
                  </span>
                  <span className="pointer-events-auto inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#13161b]/90 border border-[#232730] text-[11px] font-mono text-[#9ca3af] backdrop-blur">
                    {detail.run.input_byte_len} B input
                  </span>
                </div>
              )}
            </div>

            {/* Right-hand Node Inspector Drawer */}
            {inspectorTarget && (
              <NodeInspectorDrawer
                target={inspectorTarget}
                childTabNodes={childTabNodes}
                onJumpToTab={onJumpToTab}
                onClose={() => setSelectedNodeId(null)}
              />
            )}
          </div>

          {/* Bottom Pane: Virtualized Event Timeline */}
          <section className="h-56 shrink-0 bg-[#111419] flex flex-col min-h-0">
            <div className="px-3 py-1.5 border-b border-[#232730] flex flex-wrap items-center justify-between gap-2 shrink-0">
              <div className="flex items-center gap-2">
                <Clock className="w-3.5 h-3.5 text-[#38bdf8]" />
                <span className="text-[11px] font-semibold text-white">
                  Event Timeline
                </span>
                <span className="text-[10px] font-mono text-[#6b7280]">
                  ({filteredEvents.length} events)
                </span>
              </div>

              <div className="flex items-center gap-1 flex-wrap">
                {TIMELINE_CATEGORIES.map((cat) => (
                  <button
                    key={cat.id}
                    type="button"
                    onClick={() => setTimelineCategory(cat.id)}
                    className={`px-2 py-0.5 rounded text-[10px] font-medium border transition-colors cursor-pointer ${
                      timelineCategory === cat.id
                        ? 'bg-[#3b82f6]/15 border-[#3b82f6]/45 text-[#60a5fa]'
                        : 'bg-[#1a1e26] border-[#232730] text-[#9ca3af] hover:text-white'
                    }`}
                  >
                    {cat.label}
                  </button>
                ))}
              </div>
            </div>

            <div
              ref={timelineParentRef}
              className="flex-1 overflow-y-auto px-3 py-1.5"
            >
              {filteredEvents.length === 0 ? (
                <div className="h-full flex items-center justify-center text-xs text-[#6b7280]">
                  No timeline events match this filter.
                </div>
              ) : (
                <div
                  style={{
                    height: `${rowVirtualizer.getTotalSize()}px`,
                    width: '100%',
                    position: 'relative',
                  }}
                >
                  {rowVirtualizer.getVirtualItems().map((virtualRow) => {
                    const ev = filteredEvents[virtualRow.index];
                    const sev = ev.severity.toLowerCase();
                    const sevClass =
                      sev === 'error'
                        ? 'bg-[#ef4444]/15 border-[#ef4444]/40 text-[#fca5a5]'
                        : sev === 'warning'
                          ? 'bg-[#f59e0b]/15 border-[#f59e0b]/40 text-[#fbbf24]'
                          : 'bg-[#3b82f6]/12 border-[#3b82f6]/35 text-[#93c5fd]';

                    return (
                      <div
                        key={ev.id}
                        data-index={virtualRow.index}
                        ref={rowVirtualizer.measureElement}
                        style={{
                          position: 'absolute',
                          top: 0,
                          left: 0,
                          width: '100%',
                          transform: `translateY(${virtualRow.start}px)`,
                        }}
                        className="py-1"
                      >
                        <div className="px-2.5 py-1.5 rounded bg-[#13161b] border border-[#232730] flex items-center justify-between gap-2 text-[11px]">
                          <div className="flex items-center gap-2 min-w-0">
                            <span className="font-mono text-[10px] text-[#6b7280] shrink-0">
                              {formatTimeOfDay(ev.created_at)}
                            </span>
                            <span
                              className={`px-1.5 py-0.2 rounded border text-[9px] font-mono uppercase shrink-0 ${sevClass}`}
                            >
                              {ev.severity}
                            </span>
                            <span className="px-1.5 py-0.2 rounded bg-[#1a1e26] border border-[#232730] text-[9px] font-mono text-[#9ca3af] shrink-0">
                              {ev.category}
                            </span>
                            {ev.stage_id && (
                              <span className="px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[9px] font-mono text-[#38bdf8] shrink-0">
                                {ev.stage_id}
                              </span>
                            )}
                            <span className="text-[#e5e7eb] truncate" title={ev.message}>
                              {ev.message}
                            </span>
                          </div>
                          {ev.payload_json && ev.payload_json !== '{}' && (
                            <span
                              className="hidden lg:inline font-mono text-[10px] text-[#6b7280] truncate max-w-[260px] shrink-0"
                              title={ev.payload_json}
                            >
                              {ev.payload_json}
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
};

interface NodeInspectorDrawerProps {
  target: InspectorTarget;
  childTabNodes: ChildTabNodeInfo[];
  onJumpToTab: (tabId: string) => void;
  onClose: () => void;
}

const NodeInspectorDrawer: React.FC<NodeInspectorDrawerProps> = ({
  target,
  childTabNodes,
  onJumpToTab,
  onClose,
}) => {
  if (target.kind === 'tab') {
    const { tab } = target;
    return (
      <aside className="w-80 shrink-0 border-l border-[#232730] bg-[#13161b] flex flex-col min-h-0">
        <div className="px-3.5 py-2.5 border-b border-[#232730] flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <Terminal className="w-4 h-4 text-[#38bdf8] shrink-0" />
            <span className="text-xs font-semibold text-white truncate">
              Tab Inspector
            </span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="p-1 rounded text-[#9ca3af] hover:text-white cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-3.5 space-y-3 text-xs">
          <div className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5">
            <InspectorRow label="Tab ID" value={tab.tab_id} mono />
            <InspectorRow label="Provider" value={tab.provider} />
            <InspectorRow label="Profile" value={tab.profile} mono />
            <InspectorRow label="Status" value={tab.status} mono />
          </div>

          <button
            type="button"
            onClick={() => onJumpToTab(tab.tab_id)}
            className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            <ExternalLink className="w-3.5 h-3.5" />
            Jump to Live Terminal
          </button>
        </div>
      </aside>
    );
  }

  const { stage } = target;
  const meta = safeParseJson(stage.metadata_json);
  const vis = stageVisual(stage.status);

  const renderStructuredFields = () => {
    const blocks: React.ReactNode[] = [];

    // Lossless Span Routing fields
    if (
      'dropped_bytes' in meta ||
      'lossless_verified' in meta ||
      'task_count' in meta ||
      'chunk_range' in meta ||
      'spans' in meta
    ) {
      blocks.push(
        <div
          key="routing"
          className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5"
        >
          <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-[#34d399]">
            <GitBranch className="w-3 h-3" />
            Lossless Span Integrity
          </div>
          {'dropped_bytes' in meta && (
            <InspectorRow
              label="Dropped Bytes"
              value={`${String(meta.dropped_bytes)} B`}
              mono
            />
          )}
          {'lossless_verified' in meta && (
            <InspectorRow
              label="Lossless Verified"
              value={meta.lossless_verified ? 'true (100% verbatim)' : 'false'}
              mono
            />
          )}
          {'task_count' in meta && (
            <InspectorRow
              label="Routed Tasks"
              value={String(meta.task_count)}
              mono
            />
          )}
          {'use_router' in meta && (
            <InspectorRow
              label="Ollama Router"
              value={String(meta.use_router)}
              mono
            />
          )}
          {'used_fallback' in meta && (
            <InspectorRow
              label="Fallback Used"
              value={String(meta.used_fallback)}
              mono
            />
          )}
          {Array.isArray(meta.chunk_range) && (
            <InspectorRow
              label="Byte Slice"
              value={`[${String(meta.chunk_range[0])}..${String(meta.chunk_range[1])}]`}
              mono
            />
          )}
          {Array.isArray(meta.spans) && (
            <div className="pt-1 space-y-1">
              <div className="text-[10px] text-[#9ca3af]">Byte Spans:</div>
              {meta.spans.map((sp, idx) => (
                <div
                  key={idx}
                  className="px-2 py-1 rounded bg-[#13161b] border border-[#232730] font-mono text-[10px] text-[#d1d5db] break-all"
                >
                  {JSON.stringify(sp)}
                </div>
              ))}
            </div>
          )}
        </div>
      );
    }

    // Security Quarantine fields
    if (
      'verdict' in meta ||
      'finding_count' in meta ||
      'findings' in meta ||
      'ollama_notes' in meta
    ) {
      blocks.push(
        <div
          key="quarantine"
          className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5"
        >
          <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-[#fbbf24]">
            {stage.status === 'waiting_approval' ? (
              <ShieldAlert className="w-3 h-3" />
            ) : (
              <ShieldCheck className="w-3 h-3" />
            )}
            Quarantine Scanner
          </div>
          {'verdict' in meta && (
            <InspectorRow label="Verdict" value={String(meta.verdict)} mono />
          )}
          {'finding_count' in meta && (
            <InspectorRow
              label="Findings"
              value={String(meta.finding_count)}
              mono
            />
          )}
          {'force_approve' in meta && (
            <InspectorRow
              label="Force Approved"
              value={String(meta.force_approve)}
              mono
            />
          )}
          {'ollama_notes' in meta && (
            <InspectorRow
              label="Ollama Notes"
              value={String(meta.ollama_notes)}
              mono
            />
          )}
        </div>
      );
    }

    // Skill & Vault Integration fields (skills, symlinks, integrated items)
    if (
      'skills' in meta ||
      'integrated_skills' in meta ||
      'integrated_designs' in meta ||
      'integrated_instructions' in meta ||
      'project_links' in meta ||
      'global_links' in meta
    ) {
      const renderList = (title: string, val: unknown) => {
        if (!Array.isArray(val) || val.length === 0) return null;
        return (
          <div className="space-y-1">
            <div className="text-[10px] text-[#9ca3af]">{title}:</div>
            <div className="space-y-1">
              {val.map((entry, idx) => (
                <div
                  key={idx}
                  className="px-2 py-1 rounded bg-[#13161b] border border-[#232730] font-mono text-[10px] text-[#d1d5db] break-all"
                >
                  {typeof entry === 'string'
                    ? entry
                    : entry && typeof entry === 'object' && 'name' in entry
                      ? String((entry as { name: unknown }).name)
                      : JSON.stringify(entry)}
                </div>
              ))}
            </div>
          </div>
        );
      };

      blocks.push(
        <div
          key="skills"
          className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5"
        >
          <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-[#c084fc]">
            <Sparkles className="w-3 h-3" />
            Skills &amp; Symlinks
          </div>
          {renderList('Skills', meta.skills)}
          {renderList('Integrated Skills', meta.integrated_skills)}
          {renderList('Integrated Designs', meta.integrated_designs)}
          {renderList('Instructions', meta.integrated_instructions)}
          {renderList('Project Symlinks', meta.project_links)}
          {renderList('Global Symlinks', meta.global_links)}
        </div>
      );
    }

    // Workspace Isolation / Targets
    if ('targets' in meta || 'worktree_path' in meta) {
      blocks.push(
        <div
          key="workspace"
          className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5"
        >
          <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-[#60a5fa]">
            <Layers className="w-3 h-3" />
            Workspace &amp; Targets
          </div>
          {Array.isArray(meta.targets) &&
            meta.targets.map((t, idx) => (
              <div
                key={idx}
                className="px-2 py-1 rounded bg-[#13161b] border border-[#232730] font-mono text-[10px] text-[#d1d5db] break-all"
              >
                {String(t)}
              </div>
            ))}
          {'worktree_path' in meta && (
            <InspectorRow
              label="Worktree"
              value={String(meta.worktree_path)}
              mono
            />
          )}
        </div>
      );
    }

    return blocks;
  };

  return (
    <aside className="w-80 shrink-0 border-l border-[#232730] bg-[#13161b] flex flex-col min-h-0">
      <div className="px-3.5 py-2.5 border-b border-[#232730] flex items-center justify-between gap-2 shrink-0">
        <div className="flex items-center gap-2 min-w-0">
          <span className={`w-2 h-2 rounded-full shrink-0 ${vis.dot}`} />
          <span className="text-xs font-semibold text-white truncate">
            {stage.title}
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="p-1 rounded text-[#9ca3af] hover:text-white cursor-pointer"
        >
          <X className="w-3.5 h-3.5" />
        </button>
      </div>

      <div className="flex-1 overflow-y-auto p-3.5 space-y-3 text-xs">
        <div className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-1.5">
          <InspectorRow label="Stage ID" value={stage.stage_id} mono />
          <InspectorRow label="Status" value={stage.status} mono />
          <InspectorRow
            label="Elapsed"
            value={stage.elapsed_ms !== null ? `${stage.elapsed_ms} ms` : '—'}
            mono
          />
          {stage.summary_pill && (
            <InspectorRow label="Summary" value={stage.summary_pill} />
          )}
        </div>

        {renderStructuredFields()}

        {/* Stage 7 Jump-to-Tab Actions */}
        {stage.stage_id === 'execution' && childTabNodes.length > 0 && (
          <div className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] space-y-2">
            <div className="text-[10px] font-semibold uppercase tracking-wider text-[#38bdf8]">
              Spawned Agent Tabs
            </div>
            {childTabNodes.map((child) => (
              <div
                key={child.tab_id}
                className="flex items-center justify-between gap-2 p-2 rounded bg-[#13161b] border border-[#232730]"
              >
                <div className="min-w-0">
                  <div className="text-[11px] font-medium text-white truncate">
                    {child.provider}
                  </div>
                  <div className="text-[10px] font-mono text-[#9ca3af] truncate">
                    {child.profile} • {child.status}
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => onJumpToTab(child.tab_id)}
                  className="inline-flex items-center gap-1 px-2 py-1 rounded bg-[#3b82f6] hover:bg-[#2563eb] text-[10px] font-semibold text-white shrink-0 cursor-pointer"
                >
                  <ExternalLink className="w-3 h-3" />
                  Jump to Live Terminal
                </button>
              </div>
            ))}
          </div>
        )}

        {/* Raw JSON Metadata */}
        <div className="space-y-1">
          <div className="text-[10px] font-semibold uppercase tracking-wider text-[#9ca3af]">
            Stage Metadata JSON
          </div>
          <pre className="p-2.5 rounded-lg bg-[#0d0f12] border border-[#232730] font-mono text-[10px] text-[#9ca3af] overflow-x-auto whitespace-pre-wrap break-all">
            {JSON.stringify(meta, null, 2)}
          </pre>
        </div>
      </div>
    </aside>
  );
};

const InspectorRow: React.FC<{
  label: string;
  value: string;
  mono?: boolean;
}> = ({ label, value, mono = false }) => (
  <div className="flex items-start justify-between gap-2 text-[11px]">
    <span className="text-[#9ca3af] shrink-0">{label}</span>
    <span
      className={`text-right text-[#e5e7eb] break-all ${
        mono ? 'font-mono text-[10px]' : ''
      }`}
    >
      {value}
    </span>
  </div>
);
