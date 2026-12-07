import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertOctagon,
  AlertTriangle,
  Bot,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Code2,
  Eye,
  FileCode2,
  FileText,
  FolderGit2,
  FolderPlus,
  Info,
  Layers,
  Loader2,
  Palette,
  PlugZap,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Trash2,
  X,
} from 'lucide-react';
import { formatError, tauriApi } from '../lib/tauri';
import type {
  CacheStatus,
  DiscoveredSkillCandidate,
  IngestTarget,
  IntegrationOutcome,
  PrimaryArtifactKind,
  ScanFinding,
  ScanSeverity,
  ScanVerdict,
  StagedIngestReport,
} from '../types/harness';

interface GitHubIngestModalProps {
  isOpen: boolean;
  initialUrl?: string | null;
  activeWorkdir: string;
  onClose: () => void;
  onIntegrated: (outcome: IntegrationOutcome) => Promise<void> | void;
  onOpenWorkspace: (workdirPath: string) => void;
}

const TARGET_KIND_LABELS: Record<IngestTarget['kind'], string> = {
  git_hub_repo: 'GitHubRepo',
  git_hub_tree_subpath: 'GitHubTreeSubpath',
  git_hub_blob_file: 'GitHubBlobFile',
  git_hub_release_archive: 'GitHubReleaseArchive',
  git_hub_gist: 'GitHubGist',
  git_hub_raw_file: 'GitHubRawFile',
  web_markdown_doc: 'WebMarkdownDoc',
};

const CACHE_STATUS_META: Record<
  CacheStatus,
  { label: string; badgeClass: string }
> = {
  cached304: {
    label: '304 Cached',
    badgeClass: 'bg-[#10b981]/15 border-[#10b981]/40 text-[#34d399]',
  },
  fresh: {
    label: '200 Fresh',
    badgeClass: 'bg-[#3b82f6]/15 border-[#3b82f6]/40 text-[#60a5fa]',
  },
  git_cloned: {
    label: 'Git Cloned',
    badgeClass: 'bg-[#a855f7]/15 border-[#a855f7]/40 text-[#c084fc]',
  },
};

const PRIMARY_KIND_LABELS: Record<PrimaryArtifactKind, string> = {
  single_skill: 'SingleSkill',
  multi_skill_collection: 'MultiSkillCollection',
  agent_plugin: 'AgentPlugin',
  design_doc: 'DesignDoc',
  design_collection: 'DesignCollection',
  project_instructions: 'ProjectInstructions',
  code_repository: 'CodeRepository',
};

const SEVERITY_BADGE_STYLES: Record<ScanSeverity, string> = {
  critical: 'bg-[#ef4444]/20 border-[#ef4444]/55 text-[#fca5a5]',
  high: 'bg-[#f97316]/20 border-[#f97316]/55 text-[#fdba74]',
  medium: 'bg-[#f59e0b]/18 border-[#f59e0b]/50 text-[#fbbf24]',
  low: 'bg-[#38bdf8]/15 border-[#38bdf8]/40 text-[#7dd3fc]',
  info: 'bg-[#6b7280]/20 border-[#6b7280]/45 text-[#d1d5db]',
};

const VERDICT_BANNER_META: Record<
  ScanVerdict,
  {
    title: string;
    subtitle: string;
    containerClass: string;
    iconClass: string;
  }
> = {
  pass: {
    title: 'Quarantine Passed — No Malicious Patterns Detected',
    subtitle:
      'Static security scan completed cleanly. Review the discovered artifacts below before integrating.',
    containerClass: 'bg-[#10b981]/12 border-[#10b981]/40 text-[#d1fae5]',
    iconClass: 'text-[#34d399]',
  },
  warning: {
    title: 'Quarantine Warning — Medium/Low Signals Found',
    subtitle:
      'Review the flagged snippets below or run a deep local Ollama audit before approving.',
    containerClass: 'bg-[#f59e0b]/12 border-[#f59e0b]/45 text-[#fef3c7]',
    iconClass: 'text-[#fbbf24]',
  },
  review_required: {
    title: 'Review Required — High-Severity Findings Detected',
    subtitle:
      'Inspect every finding below carefully before integrating into your workspace or global skills.',
    containerClass: 'bg-[#f97316]/15 border-[#f97316]/50 text-[#ffedd5]',
    iconClass: 'text-[#fb923c]',
  },
  blocked: {
    title: 'Quarantine Blocked — Critical Security Findings Detected',
    subtitle:
      'Integration is locked until you inspect all critical findings and explicitly accept the risk.',
    containerClass: 'bg-[#ef4444]/15 border-[#ef4444]/55 text-[#fee2e2]',
    iconClass: 'text-[#f87171]',
  },
};

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function getRecommendedSkillSlugs(skills: DiscoveredSkillCandidate[]): string[] {
  return skills.slice(0, 3).map((s) => s.slug);
}

export const GitHubIngestModal: React.FC<GitHubIngestModalProps> = ({
  isOpen,
  initialUrl,
  activeWorkdir,
  onClose,
  onIntegrated,
  onOpenWorkspace,
}) => {
  const [urlInput, setUrlInput] = useState('');
  const [scanning, setScanning] = useState(false);
  const [auditingOllama, setAuditingOllama] = useState(false);
  const [integrating, setIntegrating] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [openingWorkspace, setOpeningWorkspace] = useState(false);

  const [report, setReport] = useState<StagedIngestReport | null>(null);
  const [outcome, setOutcome] = useState<IntegrationOutcome | null>(null);
  const [openedWorkspacePath, setOpenedWorkspacePath] = useState<string | null>(
    null
  );
  const [error, setError] = useState<string | null>(null);

  // Quarantine gate & artifact selection state
  const [forceApprove, setForceApprove] = useState(false);
  const [expandedDecodedByFinding, setExpandedDecodedByFinding] = useState<
    Record<string, boolean>
  >({});
  const [artifactSearch, setArtifactSearch] = useState('');
  const [selectedSkillSlugs, setSelectedSkillSlugs] = useState<string[]>([]);
  const [selectedDesignSlugs, setSelectedDesignSlugs] = useState<string[]>([]);
  const [selectedInstructionPaths, setSelectedInstructionPaths] = useState<
    string[]
  >([]);

  // Integration scope checkboxes
  const [integrateProject, setIntegrateProject] = useState(
    Boolean(activeWorkdir?.trim())
  );
  const [integrateGlobal, setIntegrateGlobal] = useState(true);
  const [injectHarnessContext, setInjectHarnessContext] = useState(true);

  const scanSeqRef = useRef(0);
  const activeRunIdRef = useRef<string | null>(null);
  const integratedRef = useRef(false);

  const discardRunSilently = useCallback((runId: string | null) => {
    if (!runId) return;
    void tauriApi.discardStagedRun(runId).catch(() => {});
  }, []);

  const applyInitialSelections = useCallback((next: StagedIngestReport) => {
    setSelectedSkillSlugs(
      getRecommendedSkillSlugs(next.classification.discovered_skills)
    );
    setSelectedDesignSlugs(
      next.classification.discovered_designs.slice(0, 3).map((d) => d.slug)
    );
    setSelectedInstructionPaths(
      next.classification.instruction_files.map((i) => i.rel_path)
    );
    setForceApprove(false);
    setArtifactSearch('');
    const initialExpanded: Record<string, boolean> = {};
    next.scan_report.findings.forEach((f, idx) => {
      if (f.decoded_hidden_text) {
        initialExpanded[`${f.id}-${idx}`] =
          f.severity === 'critical' || f.severity === 'high';
      }
    });
    setExpandedDecodedByFinding(initialExpanded);
  }, []);

  const runFetchAndScan = useCallback(
    async (rawUrl: string) => {
      const trimmed = rawUrl.trim();
      if (!trimmed) {
        setError('Enter a GitHub repository, tree, blob, release, gist, or Markdown URL.');
        return;
      }

      if (activeRunIdRef.current && !integratedRef.current) {
        discardRunSilently(activeRunIdRef.current);
        activeRunIdRef.current = null;
      }

      const seq = ++scanSeqRef.current;
      setScanning(true);
      setError(null);
      setOutcome(null);
      setOpenedWorkspacePath(null);
      integratedRef.current = false;

      try {
        const res = await tauriApi.stageAndScanUrl(trimmed);
        if (seq !== scanSeqRef.current) {
          discardRunSilently(res.staged_run_id);
          return;
        }
        activeRunIdRef.current = res.staged_run_id;
        setReport(res);
        applyInitialSelections(res);
      } catch (err) {
        if (seq !== scanSeqRef.current) return;
        setReport(null);
        setError(formatError(err));
      } finally {
        if (seq === scanSeqRef.current) {
          setScanning(false);
        }
      }
    },
    [applyInitialSelections, discardRunSilently]
  );

  // Initialize state when modal opens / closes
  useEffect(() => {
    if (!isOpen) {
      scanSeqRef.current += 1;
      if (activeRunIdRef.current && !integratedRef.current) {
        discardRunSilently(activeRunIdRef.current);
      }
      activeRunIdRef.current = null;
      integratedRef.current = false;
      setReport(null);
      setOutcome(null);
      setOpenedWorkspacePath(null);
      setError(null);
      setScanning(false);
      setAuditingOllama(false);
      setIntegrating(false);
      setDiscarding(false);
      setOpeningWorkspace(false);
      return;
    }

    const startUrl = initialUrl?.trim() ?? '';
    setUrlInput(startUrl);
    setIntegrateProject(Boolean(activeWorkdir?.trim()));
    setIntegrateGlobal(true);
    setInjectHarnessContext(true);
    setOutcome(null);
    setOpenedWorkspacePath(null);
    setError(null);
    setReport(null);

    if (startUrl) {
      void runFetchAndScan(startUrl);
    }
  }, [isOpen, initialUrl, activeWorkdir, discardRunSilently, runFetchAndScan]);

  const handleCloseModal = useCallback(() => {
    if (integrating || discarding || openingWorkspace) return;
    if (activeRunIdRef.current && !integratedRef.current) {
      discardRunSilently(activeRunIdRef.current);
      activeRunIdRef.current = null;
    }
    onClose();
  }, [discardRunSilently, discarding, integrating, onClose, openingWorkspace]);

  useEffect(() => {
    if (!isOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        handleCloseModal();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [handleCloseModal, isOpen]);

  const handleSubmitUrl = (e: React.FormEvent) => {
    e.preventDefault();
    if (scanning) return;
    void runFetchAndScan(urlInput);
  };

  const handleOllamaAudit = async () => {
    if (!report || auditingOllama || scanning) return;
    setAuditingOllama(true);
    setError(null);
    try {
      const updated = await tauriApi.auditStagedRunWithOllama(
        report.staged_run_id
      );
      setReport(updated);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setAuditingOllama(false);
    }
  };

  const handleDiscard = async () => {
    if (!report || discarding || integrating) {
      handleCloseModal();
      return;
    }
    setDiscarding(true);
    setError(null);
    try {
      await tauriApi.discardStagedRun(report.staged_run_id);
      activeRunIdRef.current = null;
      integratedRef.current = false;
      onClose();
    } catch (err) {
      setError(formatError(err));
    } finally {
      setDiscarding(false);
    }
  };

  const handleIntegrate = async () => {
    if (!report || integrating || scanning) return;
    if (report.scan_report.verdict === 'blocked' && !forceApprove) {
      setError(
        'Check the critical risk acknowledgement box before integrating a blocked run.'
      );
      return;
    }
    if (
      selectedSkillSlugs.length === 0 &&
      selectedDesignSlugs.length === 0 &&
      selectedInstructionPaths.length === 0
    ) {
      setError('Select at least one skill, design, or instruction file to integrate.');
      return;
    }

    setIntegrating(true);
    setError(null);
    try {
      const result = await tauriApi.integrateStagedRun(report.staged_run_id, {
        selected_skill_slugs: selectedSkillSlugs,
        selected_design_slugs: selectedDesignSlugs,
        selected_instruction_paths: selectedInstructionPaths,
        project_repo_dir:
          integrateProject && activeWorkdir.trim()
            ? activeWorkdir.trim()
            : null,
        integrate_global: integrateGlobal,
        inject_harness_context: injectHarnessContext,
        force_approve: forceApprove,
      });
      integratedRef.current = true;
      activeRunIdRef.current = null;
      setOutcome(result);
      await onIntegrated(result);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setIntegrating(false);
    }
  };

  const handleOpenAsWorkspace = async () => {
    if (!report || openingWorkspace || scanning) return;
    setOpeningWorkspace(true);
    setError(null);
    try {
      const createdPath = await tauriApi.openIngestedWorkspace(
        report.staged_run_id,
        null
      );
      setOpenedWorkspacePath(createdPath);
      onOpenWorkspace(createdPath);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setOpeningWorkspace(false);
    }
  };

  const toggleSkill = (slug: string) => {
    setSelectedSkillSlugs((prev) =>
      prev.includes(slug) ? prev.filter((s) => s !== slug) : [...prev, slug]
    );
  };

  const toggleDesign = (slug: string) => {
    setSelectedDesignSlugs((prev) =>
      prev.includes(slug) ? prev.filter((s) => s !== slug) : [...prev, slug]
    );
  };

  const toggleInstruction = (relPath: string) => {
    setSelectedInstructionPaths((prev) =>
      prev.includes(relPath)
        ? prev.filter((p) => p !== relPath)
        : [...prev, relPath]
    );
  };

  const handleSelectRecommended = () => {
    if (!report) return;
    setSelectedSkillSlugs(
      getRecommendedSkillSlugs(report.classification.discovered_skills)
    );
    setSelectedDesignSlugs(
      report.classification.discovered_designs.slice(0, 3).map((d) => d.slug)
    );
    setSelectedInstructionPaths(
      report.classification.instruction_files.map((i) => i.rel_path)
    );
  };

  const handleSelectAll = () => {
    if (!report) return;
    setSelectedSkillSlugs(
      report.classification.discovered_skills.map((s) => s.slug)
    );
    setSelectedDesignSlugs(
      report.classification.discovered_designs.map((d) => d.slug)
    );
    setSelectedInstructionPaths(
      report.classification.instruction_files.map((i) => i.rel_path)
    );
  };

  const handleClearSelection = () => {
    setSelectedSkillSlugs([]);
    setSelectedDesignSlugs([]);
    setSelectedInstructionPaths([]);
  };

  const filteredArtifacts = useMemo(() => {
    if (!report) {
      return {
        skills: [],
        designs: [],
        instructions: [],
      };
    }
    const q = artifactSearch.trim().toLowerCase();
    if (!q) {
      return {
        skills: report.classification.discovered_skills,
        designs: report.classification.discovered_designs,
        instructions: report.classification.instruction_files,
      };
    }
    return {
      skills: report.classification.discovered_skills.filter(
        (s) =>
          s.slug.toLowerCase().includes(q) ||
          (s.name ?? '').toLowerCase().includes(q) ||
          (s.description ?? '').toLowerCase().includes(q) ||
          s.tags.some((t) => t.toLowerCase().includes(q))
      ),
      designs: report.classification.discovered_designs.filter(
        (d) =>
          d.slug.toLowerCase().includes(q) ||
          d.title.toLowerCase().includes(q) ||
          d.description.toLowerCase().includes(q)
      ),
      instructions: report.classification.instruction_files.filter(
        (i) =>
          i.rel_path.toLowerCase().includes(q) ||
          i.kind.toLowerCase().includes(q)
      ),
    };
  }, [artifactSearch, report]);

  if (!isOpen) return null;

  const totalSelectedCount =
    selectedSkillSlugs.length +
    selectedDesignSlugs.length +
    selectedInstructionPaths.length;
  const isBlocked = report?.scan_report.verdict === 'blocked';
  const canIntegrate =
    Boolean(report) &&
    !outcome &&
    !scanning &&
    !integrating &&
    totalSelectedCount > 0 &&
    (!isBlocked || forceApprove) &&
    (integrateProject || integrateGlobal);

  const verdictMeta = report
    ? VERDICT_BANNER_META[report.scan_report.verdict]
    : null;
  const cacheMeta = report
    ? CACHE_STATUS_META[report.staged.cache_status]
    : null;

  const renderVerdictIcon = (verdict: ScanVerdict, className: string) => {
    if (verdict === 'pass') return <ShieldCheck className={className} />;
    if (verdict === 'blocked') return <AlertOctagon className={className} />;
    return <ShieldAlert className={className} />;
  };

  const renderFindingCard = (finding: ScanFinding, idx: number) => {
    const key = `${finding.id}-${idx}`;
    const hasHidden = Boolean(finding.decoded_hidden_text);
    const expanded = Boolean(expandedDecodedByFinding[key]);

    return (
      <div
        key={key}
        className="rounded-lg bg-[#0d0f12] border border-[#232730] p-3 space-y-2"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 min-w-0">
            <span
              className={`px-1.5 py-0.5 rounded border text-[10px] font-mono uppercase font-semibold ${
                SEVERITY_BADGE_STYLES[finding.severity]
              }`}
            >
              {finding.severity}
            </span>
            <span className="text-[11px] font-mono text-[#e5e7eb] font-semibold">
              {finding.id}
            </span>
            <span className="text-xs text-white font-medium truncate">
              {finding.title}
            </span>
          </div>
          <span className="text-[11px] font-mono text-[#9ca3af]">
            {finding.file_path}
            {finding.line !== null ? `:${finding.line}` : ''}
          </span>
        </div>

        <p className="text-xs text-[#d1d5db] leading-relaxed">
          {finding.description}
        </p>

        {finding.snippet && (
          <pre className="px-2.5 py-2 rounded bg-[#13161b] border border-[#232730] text-[11px] font-mono text-[#fca5a5] whitespace-pre-wrap break-all overflow-x-auto">
            {finding.snippet}
          </pre>
        )}

        {hasHidden && (
          <div className="rounded-md bg-[#ef4444]/10 border border-[#ef4444]/40 overflow-hidden">
            <button
              type="button"
              onClick={() =>
                setExpandedDecodedByFinding((prev) => ({
                  ...prev,
                  [key]: !prev[key],
                }))
              }
              className="w-full px-2.5 py-1.5 flex items-center justify-between text-left text-[11px] font-medium text-[#fca5a5] hover:bg-[#ef4444]/15 cursor-pointer"
            >
              <span className="inline-flex items-center gap-1.5">
                <Eye className="w-3.5 h-3.5" />
                Decoded Hidden Payload / Concealed Text
              </span>
              {expanded ? (
                <ChevronDown className="w-3.5 h-3.5" />
              ) : (
                <ChevronRight className="w-3.5 h-3.5" />
              )}
            </button>
            {expanded && (
              <pre className="px-2.5 py-2 border-t border-[#ef4444]/30 text-[11px] font-mono text-[#fecaca] whitespace-pre-wrap break-words bg-[#0d0f12]/80">
                {finding.decoded_hidden_text}
              </pre>
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-[1px] p-4">
      <div className="w-full max-w-4xl max-h-[90vh] rounded-xl bg-[#13161b] border border-[#232730] shadow-2xl flex flex-col overflow-hidden">
        {/* Modal Header */}
        <div className="h-12 px-4 border-b border-[#232730] flex items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <ShieldCheck className="w-4 h-4 text-[#3b82f6] shrink-0" />
            <h2 className="text-sm font-semibold text-white truncate">
              Universal Link Ingest &amp; Security Quarantine Review
            </h2>
          </div>
          <button
            type="button"
            onClick={handleCloseModal}
            disabled={integrating || discarding || openingWorkspace}
            className="p-1.5 rounded text-[#9ca3af] hover:text-white hover:bg-[#1a1e26] cursor-pointer disabled:opacity-50"
            title="Close Quarantine Review"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* URL Input Bar */}
        <form
          onSubmit={handleSubmitUrl}
          className="px-4 py-3 border-b border-[#232730] bg-[#0d0f12]/60 flex flex-wrap sm:flex-nowrap items-center gap-2 shrink-0"
        >
          <div className="relative flex-1 min-w-0">
            <FolderGit2 className="w-4 h-4 text-[#6b7280] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              type="text"
              value={urlInput}
              onChange={(e) => setUrlInput(e.target.value)}
              placeholder="https://github.com/owner/repo, tree/blob/release/gist, getdesign.md, or raw .md URL"
              disabled={scanning || integrating}
              className="w-full pl-9 pr-3 py-2 rounded-lg bg-[#1a1e26] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs font-mono text-white placeholder-[#6b7280] disabled:opacity-60"
            />
          </div>
          <button
            type="submit"
            disabled={scanning || integrating || !urlInput.trim()}
            className="inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-lg bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-50 text-xs font-semibold text-white transition-colors cursor-pointer shrink-0"
          >
            {scanning ? (
              <>
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
                Fetching &amp; Scanning…
              </>
            ) : (
              <>
                <Search className="w-3.5 h-3.5" />
                Fetch &amp; Scan
              </>
            )}
          </button>
        </form>

        {/* Scrollable Body */}
        <div className="flex-1 min-h-0 overflow-y-auto p-4 space-y-4">
          {error && (
            <div className="flex items-start gap-2 px-3 py-2.5 rounded-lg bg-[#ef4444]/12 border border-[#ef4444]/45 text-xs text-[#fca5a5]">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-[#f87171]" />
              <span className="break-words">{error}</span>
            </div>
          )}

          {scanning && !report && (
            <div className="py-14 flex flex-col items-center justify-center gap-3 text-xs text-[#9ca3af]">
              <Loader2 className="w-6 h-6 animate-spin text-[#3b82f6]" />
              <div className="text-center space-y-1">
                <p className="text-white font-medium">
                  Staging into isolated quarantine &amp; running static scanner…
                </p>
                <p className="text-[11px] text-[#6b7280] font-mono">
                  Zero-execution sandbox · Unicode &amp; obfuscation inspection · Conditional HTTP caching
                </p>
              </div>
            </div>
          )}

          {!scanning && !report && !error && (
            <div className="py-12 rounded-xl bg-[#0d0f12] border border-[#232730] text-center space-y-2 px-6">
              <ShieldCheck className="w-7 h-7 text-[#3b82f6] mx-auto" />
              <p className="text-xs font-medium text-white">
                Paste any GitHub repo, subpath, file, release archive, Gist, getdesign.md, or Markdown skill URL above.
              </p>
              <p className="text-[11px] text-[#9ca3af]">
                AI Harness stages downloads into an isolated quarantine directory, scans for prompt injection, hidden Unicode tags, and credential exfiltration, and lets you select only the artifacts you want.
              </p>
            </div>
          )}

          {report && (
            <>
              {/* 1. Fetch & Classification Header */}
              <section className="rounded-xl bg-[#0d0f12] border border-[#232730] p-3.5 space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="px-2 py-0.5 rounded bg-[#3b82f6]/15 border border-[#3b82f6]/40 text-[11px] font-mono font-semibold text-[#60a5fa]">
                      {TARGET_KIND_LABELS[report.staged.target.kind]}
                    </span>
                    {cacheMeta && (
                      <span
                        className={`px-2 py-0.5 rounded border text-[11px] font-mono ${cacheMeta.badgeClass}`}
                      >
                        {cacheMeta.label}
                      </span>
                    )}
                    <span className="px-2 py-0.5 rounded bg-[#1a1e26] border border-[#232730] text-[11px] font-mono text-[#e5e7eb]">
                      {PRIMARY_KIND_LABELS[report.classification.primary_kind]}
                    </span>
                  </div>

                  <div className="flex flex-wrap items-center gap-2 text-[11px] font-mono text-[#9ca3af]">
                    <span>
                      {report.staged.files_staged} file
                      {report.staged.files_staged === 1 ? '' : 's'}
                    </span>
                    <span>·</span>
                    <span>{formatBytes(report.staged.total_bytes)}</span>
                    <span>·</span>
                    <span title={report.staged.content_sha256}>
                      sha256:{report.staged.content_sha256.slice(0, 10)}
                    </span>
                  </div>
                </div>

                <div className="text-[11px] font-mono text-[#9ca3af] truncate">
                  {report.staged.raw_url}
                </div>
              </section>

              {/* Integration / Workspace Success Summary */}
              {outcome && (
                <section className="rounded-xl bg-[#10b981]/10 border border-[#10b981]/40 p-4 space-y-3">
                  <div className="flex items-center gap-2 text-xs font-semibold text-[#34d399]">
                    <CheckCircle2 className="w-4 h-4 shrink-0" />
                    <span>
                      Approved artifacts integrated cleanly into Vault &amp; agent paths
                    </span>
                  </div>

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 text-[11px]">
                    <div className="rounded-lg bg-[#0d0f12]/80 border border-[#232730] p-2.5 space-y-1">
                      <div className="font-semibold text-white">
                        Vault &amp; Context Summary
                      </div>
                      <div className="text-[#d1d5db]">
                        Skills integrated:{' '}
                        <span className="font-mono text-[#34d399]">
                          {outcome.integrated_skills.length}
                        </span>
                        {' · '}Designs:{' '}
                        <span className="font-mono text-[#34d399]">
                          {outcome.integrated_designs.length}
                        </span>
                        {' · '}Instructions:{' '}
                        <span className="font-mono text-[#34d399]">
                          {outcome.integrated_instructions.length}
                        </span>
                      </div>
                      {injectHarnessContext && integrateProject && activeWorkdir && (
                        <div className="font-mono text-[#9ca3af] break-all">
                          .harness-context/ populated in {activeWorkdir}
                        </div>
                      )}
                      {outcome.git_exclude_updated && (
                        <div className="text-[#9ca3af]">
                          Updated <code className="font-mono text-[#d1d5db]">.git/info/exclude</code>
                        </div>
                      )}
                      {outcome.gemini_skills_config_updated && (
                        <div className="text-[#9ca3af]">
                          Updated{' '}
                          <code className="font-mono text-[#d1d5db]">
                            ~/.gemini/config/skills.json
                          </code>
                        </div>
                      )}
                    </div>

                    <div className="rounded-lg bg-[#0d0f12]/80 border border-[#232730] p-2.5 space-y-1 max-h-36 overflow-y-auto">
                      <div className="font-semibold text-white">
                        Created Paths &amp; Links
                      </div>
                      {[
                        ...outcome.project_links,
                        ...outcome.global_links,
                        ...outcome.integrated_instructions,
                      ].length === 0 ? (
                        <div className="text-[#6b7280]">
                          Stored in ~/.harness/vault/
                        </div>
                      ) : (
                        <ul className="space-y-0.5 font-mono text-[10px] text-[#9ca3af]">
                          {[
                            ...outcome.project_links,
                            ...outcome.global_links,
                            ...outcome.integrated_instructions,
                          ].map((p) => (
                            <li key={p} className="break-all">
                              {p}
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  </div>
                </section>
              )}

              {openedWorkspacePath && (
                <section className="rounded-xl bg-[#3b82f6]/12 border border-[#3b82f6]/40 p-3 flex flex-wrap items-center justify-between gap-2 text-xs text-[#dbeafe]">
                  <div className="flex items-center gap-2 min-w-0">
                    <FolderPlus className="w-4 h-4 text-[#60a5fa] shrink-0" />
                    <span className="truncate">
                      Workspace created &amp; selected:{' '}
                      <code className="font-mono text-white">
                        {openedWorkspacePath}
                      </code>
                    </span>
                  </div>
                </section>
              )}

              {/* 2. Security Quarantine Gate */}
              {verdictMeta && (
                <section className="rounded-xl bg-[#1a1e26]/55 border border-[#232730] p-4 space-y-3">
                  <div
                    className={`rounded-lg border p-3 flex flex-wrap items-start justify-between gap-3 ${verdictMeta.containerClass}`}
                  >
                    <div className="flex items-start gap-2.5 min-w-0 flex-1">
                      {renderVerdictIcon(
                        report.scan_report.verdict,
                        `w-5 h-5 shrink-0 mt-0.5 ${verdictMeta.iconClass}`
                      )}
                      <div className="space-y-1 min-w-0">
                        <div className="text-xs font-semibold">
                          {verdictMeta.title}
                        </div>
                        <div className="text-[11px] opacity-90">
                          {verdictMeta.subtitle}
                        </div>
                        <div className="flex flex-wrap items-center gap-2 pt-0.5 text-[10px] font-mono">
                          <span>
                            Scanned: {report.scan_report.scanned_files}
                          </span>
                          <span>·</span>
                          <span>
                            Skipped binary: {report.scan_report.skipped_binary_files}
                          </span>
                          <span>·</span>
                          <span>
                            Crit:{report.scan_report.critical_count} High:
                            {report.scan_report.high_count} Med:
                            {report.scan_report.medium_count} Low:
                            {report.scan_report.low_count}
                          </span>
                        </div>
                      </div>
                    </div>

                    <button
                      type="button"
                      onClick={() => void handleOllamaAudit()}
                      disabled={auditingOllama || scanning || Boolean(outcome)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#0d0f12] hover:bg-[#13161b] border border-[#3b82f6]/45 text-xs font-medium text-[#93c5fd] hover:text-white transition-colors cursor-pointer disabled:opacity-50 shrink-0"
                    >
                      {auditingOllama ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <Bot className="w-3.5 h-3.5 text-[#38bdf8]" />
                      )}
                      <span>
                        {auditingOllama
                          ? 'Auditing with Ollama…'
                          : 'Deep Audit with Local Ollama'}
                      </span>
                    </button>
                  </div>

                  {/* Static Findings List */}
                  {report.scan_report.findings.length > 0 && (
                    <div className="space-y-2 max-h-60 overflow-y-auto pr-0.5">
                      {report.scan_report.findings.map((finding, idx) =>
                        renderFindingCard(finding, idx)
                      )}
                    </div>
                  )}

                  {/* Append-Only Local Ollama Advisory Notes */}
                  {report.scan_report.ollama_notes.length > 0 && (
                    <div className="rounded-lg bg-[#0d0f12] border border-[#38bdf8]/35 p-3 space-y-2">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-[#7dd3fc]">
                          <Bot className="w-3.5 h-3.5" />
                          Local Ollama Deep Audit Notes
                        </span>
                        <span className="px-2 py-0.5 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-[10px] font-mono text-[#fbbf24]">
                          Advisory Only — Cannot Dismiss Static Findings
                        </span>
                      </div>

                      <div className="space-y-2">
                        {report.scan_report.ollama_notes.map((note, idx) => (
                          <div
                            key={`${note.created_at}-${idx}`}
                            className="p-2.5 rounded bg-[#13161b] border border-[#232730] space-y-1.5 text-xs"
                          >
                            <div className="flex items-center justify-between gap-2 text-[10px] font-mono text-[#9ca3af]">
                              <span>
                                Model: {note.model}
                                {note.file_path ? ` · ${note.file_path}` : ''}
                              </span>
                              <span>{note.created_at}</span>
                            </div>
                            <p className="text-[#e5e7eb] leading-relaxed">
                              {note.summary}
                            </p>
                            {note.risk_notes.length > 0 && (
                              <ul className="list-disc list-inside space-y-0.5 text-[11px] text-[#fbbf24]">
                                {note.risk_notes.map((rn, rIdx) => (
                                  <li key={rIdx}>{rn}</li>
                                ))}
                              </ul>
                            )}
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* Blocked Critical Risk Override */}
                  {isBlocked && !outcome && (
                    <label className="flex items-center gap-2.5 p-2.5 rounded-lg bg-[#ef4444]/10 border border-[#ef4444]/45 text-xs text-[#fecaca] cursor-pointer">
                      <input
                        type="checkbox"
                        checked={forceApprove}
                        onChange={(e) => setForceApprove(e.target.checked)}
                        className="rounded border-[#ef4444] bg-[#0d0f12] text-[#ef4444]"
                      />
                      <span className="font-medium">
                        I have reviewed the critical findings and accept the risk
                      </span>
                    </label>
                  )}
                </section>
              )}

              {/* 3. Artifact Multi-Select Picker */}
              {!outcome && (
                <section className="rounded-xl bg-[#1a1e26]/55 border border-[#232730] p-4 space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Layers className="w-4 h-4 text-[#3b82f6]" />
                      <h3 className="text-xs font-semibold uppercase tracking-wider text-white">
                        Discovered Artifacts ({totalSelectedCount} selected)
                      </h3>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        onClick={handleSelectRecommended}
                        className="px-2.5 py-1 rounded bg-[#3b82f6]/15 hover:bg-[#3b82f6]/25 border border-[#3b82f6]/40 text-[11px] font-medium text-[#93c5fd] cursor-pointer"
                      >
                        Select Recommended (Top 3)
                      </button>
                      <button
                        type="button"
                        onClick={handleSelectAll}
                        className="px-2.5 py-1 rounded bg-[#0d0f12] hover:bg-[#13161b] border border-[#232730] text-[11px] font-medium text-[#d1d5db] cursor-pointer"
                      >
                        Select All
                      </button>
                      <button
                        type="button"
                        onClick={handleClearSelection}
                        className="px-2.5 py-1 rounded bg-[#0d0f12] hover:bg-[#13161b] border border-[#232730] text-[11px] font-medium text-[#9ca3af] hover:text-white cursor-pointer"
                      >
                        Clear
                      </button>
                    </div>
                  </div>

                  {report.classification.discovered_skills.length > 3 && (
                    <div className="flex items-center gap-2 px-3 py-2 rounded-lg bg-[#38bdf8]/10 border border-[#38bdf8]/35 text-xs text-[#bae6fd]">
                      <Info className="w-4 h-4 text-[#38bdf8] shrink-0" />
                      <span>
                        Tip: 2–3 focused skills outperform bulk installs
                      </span>
                    </div>
                  )}

                  {/* Search filter */}
                  <div className="relative">
                    <Search className="w-3.5 h-3.5 text-[#6b7280] absolute left-3 top-1/2 -translate-y-1/2" />
                    <input
                      type="text"
                      value={artifactSearch}
                      onChange={(e) => setArtifactSearch(e.target.value)}
                      placeholder="Filter skills, designs, or instruction files…"
                      className="w-full pl-8 pr-3 py-1.5 rounded-md bg-[#0d0f12] border border-[#232730] focus:border-[#3b82f6] outline-none text-xs text-white placeholder-[#6b7280]"
                    />
                  </div>

                  {/* Discovered Skills */}
                  {filteredArtifacts.skills.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af] flex items-center gap-1.5">
                        <Sparkles className="w-3.5 h-3.5 text-[#38bdf8]" />
                        Skills ({filteredArtifacts.skills.length})
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 max-h-60 overflow-y-auto pr-0.5">
                        {filteredArtifacts.skills.map((skill) => {
                          const checked = selectedSkillSlugs.includes(skill.slug);
                          return (
                            <button
                              key={skill.slug}
                              type="button"
                              onClick={() => toggleSkill(skill.slug)}
                              className={`text-left p-2.5 rounded-lg border transition-colors cursor-pointer space-y-1.5 ${
                                checked
                                  ? 'bg-[#3b82f6]/12 border-[#3b82f6]/55'
                                  : 'bg-[#0d0f12] border-[#232730] hover:border-[#323846]'
                              }`}
                            >
                              <div className="flex items-start justify-between gap-2">
                                <div className="min-w-0">
                                  <div className="flex items-center gap-1.5">
                                    <span className="text-xs font-mono font-semibold text-white truncate">
                                      {skill.slug}
                                    </span>
                                    <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#13161b] border border-[#232730] text-[#9ca3af]">
                                      ~{skill.estimated_tokens} tok
                                    </span>
                                  </div>
                                  {skill.description && (
                                    <p className="mt-1 text-[11px] text-[#9ca3af] line-clamp-2">
                                      {skill.description}
                                    </p>
                                  )}
                                </div>
                                <span
                                  className={`shrink-0 w-4 h-4 rounded border flex items-center justify-center mt-0.5 ${
                                    checked
                                      ? 'bg-[#3b82f6] border-[#3b82f6] text-white'
                                      : 'border-[#374151] bg-[#13161b]'
                                  }`}
                                >
                                  {checked && <Check className="w-3 h-3" />}
                                </span>
                              </div>

                              <div className="flex flex-wrap items-center gap-1">
                                {skill.has_scripts && (
                                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/35 text-[#fbbf24]">
                                    scripts
                                  </span>
                                )}
                                {skill.has_references && (
                                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#38bdf8]/15 border border-[#38bdf8]/35 text-[#7dd3fc]">
                                    references
                                  </span>
                                )}
                                {skill.has_assets && (
                                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#a855f7]/15 border border-[#a855f7]/35 text-[#d8b4fe]">
                                    assets
                                  </span>
                                )}
                                {skill.validation_errors.length > 0 && (
                                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#ef4444]/15 border border-[#ef4444]/40 text-[#fca5a5]">
                                    {skill.validation_errors.length} error
                                    {skill.validation_errors.length === 1 ? '' : 's'}
                                  </span>
                                )}
                                {skill.validation_warnings.length > 0 && (
                                  <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#f59e0b]/15 border border-[#f59e0b]/40 text-[#fbbf24]">
                                    {skill.validation_warnings.length} warning
                                    {skill.validation_warnings.length === 1 ? '' : 's'}
                                  </span>
                                )}
                              </div>

                              {(skill.validation_errors.length > 0 ||
                                skill.validation_warnings.length > 0) && (
                                <div className="text-[10px] text-[#fbbf24] space-y-0.5">
                                  {skill.validation_errors.map((e, i) => (
                                    <div key={`err-${i}`} className="text-[#fca5a5]">
                                      • {e}
                                    </div>
                                  ))}
                                  {skill.validation_warnings.map((w, i) => (
                                    <div key={`warn-${i}`}>• {w}</div>
                                  ))}
                                </div>
                              )}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  {/* Discovered Designs */}
                  {filteredArtifacts.designs.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af] flex items-center gap-1.5">
                        <Palette className="w-3.5 h-3.5 text-[#c084fc]" />
                        Design Systems ({filteredArtifacts.designs.length})
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 max-h-52 overflow-y-auto pr-0.5">
                        {filteredArtifacts.designs.map((design) => {
                          const checked = selectedDesignSlugs.includes(design.slug);
                          return (
                            <button
                              key={design.slug}
                              type="button"
                              onClick={() => toggleDesign(design.slug)}
                              className={`text-left p-2.5 rounded-lg border transition-colors cursor-pointer space-y-1 ${
                                checked
                                  ? 'bg-[#3b82f6]/12 border-[#3b82f6]/55'
                                  : 'bg-[#0d0f12] border-[#232730] hover:border-[#323846]'
                              }`}
                            >
                              <div className="flex items-start justify-between gap-2">
                                <div className="min-w-0">
                                  <div className="flex items-center gap-1.5 flex-wrap">
                                    <span className="text-xs font-mono font-semibold text-white">
                                      {design.slug}
                                    </span>
                                    <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#13161b] border border-[#232730] text-[#9ca3af]">
                                      {design.line_count} lines
                                    </span>
                                  </div>
                                  <div className="text-[11px] text-[#e5e7eb] truncate mt-0.5">
                                    {design.title}
                                  </div>
                                  {design.description && (
                                    <p className="text-[10px] text-[#9ca3af] line-clamp-2 mt-0.5">
                                      {design.description}
                                    </p>
                                  )}
                                </div>
                                <span
                                  className={`shrink-0 w-4 h-4 rounded border flex items-center justify-center mt-0.5 ${
                                    checked
                                      ? 'bg-[#3b82f6] border-[#3b82f6] text-white'
                                      : 'border-[#374151] bg-[#13161b]'
                                  }`}
                                >
                                  {checked && <Check className="w-3 h-3" />}
                                </span>
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  {/* Discovered Instruction Files */}
                  {filteredArtifacts.instructions.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-[#9ca3af] flex items-center gap-1.5">
                        <FileText className="w-3.5 h-3.5 text-[#34d399]" />
                        Project Instructions ({filteredArtifacts.instructions.length})
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                        {filteredArtifacts.instructions.map((inst) => {
                          const checked = selectedInstructionPaths.includes(
                            inst.rel_path
                          );
                          return (
                            <button
                              key={inst.rel_path}
                              type="button"
                              onClick={() => toggleInstruction(inst.rel_path)}
                              className={`text-left p-2.5 rounded-lg border transition-colors cursor-pointer space-y-1 ${
                                checked
                                  ? 'bg-[#3b82f6]/12 border-[#3b82f6]/55'
                                  : 'bg-[#0d0f12] border-[#232730] hover:border-[#323846]'
                              }`}
                            >
                              <div className="flex items-start justify-between gap-2">
                                <div className="min-w-0">
                                  <div className="flex items-center gap-1.5 flex-wrap">
                                    <span className="text-xs font-mono font-semibold text-white truncate">
                                      {inst.rel_path}
                                    </span>
                                    <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#13161b] border border-[#232730] text-[#9ca3af]">
                                      {inst.kind}
                                    </span>
                                  </div>
                                  <div className="text-[10px] font-mono text-[#9ca3af] mt-0.5">
                                    {inst.line_count} lines · {formatBytes(inst.byte_len)}
                                  </div>
                                  {inst.validation_warnings.length > 0 && (
                                    <div className="text-[10px] text-[#fbbf24] mt-1">
                                      {inst.validation_warnings[0]}
                                    </div>
                                  )}
                                </div>
                                <span
                                  className={`shrink-0 w-4 h-4 rounded border flex items-center justify-center mt-0.5 ${
                                    checked
                                      ? 'bg-[#3b82f6] border-[#3b82f6] text-white'
                                      : 'border-[#374151] bg-[#13161b]'
                                  }`}
                                >
                                  {checked && <Check className="w-3 h-3" />}
                                </span>
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  {/* Read-only Warning Cards for Bundled Plugins & MCP Servers */}
                  {report.classification.discovered_plugins.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-[#fbbf24] flex items-center gap-1.5">
                        <PlugZap className="w-3.5 h-3.5" />
                        Bundled Plugins &amp; MCP Configs (Read-Only · Disabled by Default)
                      </div>
                      <div className="space-y-2">
                        {report.classification.discovered_plugins.map((plg) => (
                          <div
                            key={plg.manifest_path}
                            className="p-2.5 rounded-lg bg-[#f59e0b]/8 border border-[#f59e0b]/35 space-y-1.5"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <div className="flex items-center gap-2">
                                <span className="text-xs font-semibold text-white">
                                  {plg.name || plg.manifest_path}
                                </span>
                                <span className="text-[10px] font-mono px-1.5 py-0.2 rounded bg-[#0d0f12] border border-[#232730] text-[#fbbf24]">
                                  {plg.plugin_format}
                                </span>
                                {plg.version && (
                                  <span className="text-[10px] font-mono text-[#9ca3af]">
                                    v{plg.version}
                                  </span>
                                )}
                              </div>
                              <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[#ef4444]/15 border border-[#ef4444]/35 text-[#fca5a5]">
                                MCP servers remain disabled by default
                              </span>
                            </div>
                            {plg.description && (
                              <p className="text-[11px] text-[#d1d5db]">
                                {plg.description}
                              </p>
                            )}
                            <div className="text-[10px] font-mono text-[#9ca3af]">
                              Manifest: {plg.manifest_path}
                              {plg.mcp_servers.length > 0 &&
                                ` · MCP servers: ${plg.mcp_servers.join(', ')}`}
                            </div>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  {filteredArtifacts.skills.length === 0 &&
                    filteredArtifacts.designs.length === 0 &&
                    filteredArtifacts.instructions.length === 0 &&
                    report.classification.discovered_plugins.length === 0 && (
                      <div className="p-4 rounded-lg bg-[#0d0f12] border border-[#232730] text-xs text-[#9ca3af] text-center">
                        {report.classification.codebase_info
                          ? 'No standalone SKILL.md, DESIGN.md, or instruction files matched. You can still open this repository as a new local workspace below.'
                          : 'No matching artifacts found for the current filter.'}
                      </div>
                    )}
                </section>
              )}

              {/* Codebase Info Card (when repository manifests detected) */}
              {report.classification.codebase_info && (
                <section className="rounded-xl bg-[#0d0f12] border border-[#232730] p-3.5 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-start gap-2.5 min-w-0">
                    <Code2 className="w-4 h-4 text-[#38bdf8] shrink-0 mt-0.5" />
                    <div className="space-y-0.5 min-w-0">
                      <div className="text-xs font-semibold text-white">
                        Code Repository Detected:{' '}
                        <span className="font-mono text-[#38bdf8]">
                          {report.classification.codebase_info.suggested_workspace_name}
                        </span>{' '}
                        ({report.classification.codebase_info.primary_language})
                      </div>
                      <div className="text-[11px] font-mono text-[#9ca3af] truncate">
                        Manifests:{' '}
                        {report.classification.codebase_info.manifest_files.join(', ')}
                      </div>
                    </div>
                  </div>

                  <button
                    type="button"
                    onClick={() => void handleOpenAsWorkspace()}
                    disabled={openingWorkspace || scanning}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[#1a1e26] hover:bg-[#222732] border border-[#38bdf8]/45 text-xs font-semibold text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
                  >
                    {openingWorkspace ? (
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                    ) : (
                      <FolderPlus className="w-3.5 h-3.5" />
                    )}
                    <span>
                      {openingWorkspace
                        ? 'Creating Workspace…'
                        : 'Open as New Workspace'}
                    </span>
                  </button>
                </section>
              )}

              {/* 4. Target Integration Scope */}
              {!outcome && (
                <section className="rounded-xl bg-[#0d0f12] border border-[#232730] p-3.5 space-y-2.5">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-white">
                    <FileCode2 className="w-3.5 h-3.5 text-[#3b82f6]" />
                    <span>Target Integration Scope</span>
                  </div>

                  <div className="space-y-2 text-xs">
                    <label className="flex items-start gap-2.5 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={integrateProject}
                        disabled={!activeWorkdir?.trim()}
                        onChange={(e) => setIntegrateProject(e.target.checked)}
                        className="mt-0.5 rounded border-[#374151] bg-[#1a1e26] text-[#3b82f6]"
                      />
                      <span className="text-[#d1d5db]">
                        <strong className="text-white">Project Workspace</strong>{' '}
                        <span className="font-mono text-[11px] text-[#9ca3af]">
                          ({activeWorkdir || 'no active workspace'}:{' '}
                          <code>.agents/skills/&lt;name&gt;</code> +{' '}
                          <code>.claude/skills/&lt;name&gt;</code> +{' '}
                          <code>.git/info/exclude</code>)
                        </span>
                      </span>
                    </label>

                    <label className="flex items-start gap-2.5 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={integrateGlobal}
                        onChange={(e) => setIntegrateGlobal(e.target.checked)}
                        className="mt-0.5 rounded border-[#374151] bg-[#1a1e26] text-[#3b82f6]"
                      />
                      <span className="text-[#d1d5db]">
                        <strong className="text-white">Global User</strong>{' '}
                        <span className="font-mono text-[11px] text-[#9ca3af]">
                          (<code>~/.agents/skills/&lt;name&gt;</code> +{' '}
                          <code>~/.claude/skills/&lt;name&gt;</code> +{' '}
                          <code>~/.gemini/config/skills.json</code>)
                        </span>
                      </span>
                    </label>

                    <label className="flex items-start gap-2.5 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={injectHarnessContext}
                        onChange={(e) =>
                          setInjectHarnessContext(e.target.checked)
                        }
                        className="mt-0.5 rounded border-[#374151] bg-[#1a1e26] text-[#3b82f6]"
                      />
                      <span className="text-[#d1d5db]">
                        <strong className="text-white">
                          Also inject <code>.harness-context/</code> fallback
                        </strong>
                      </span>
                    </label>
                  </div>
                </section>
              )}
            </>
          )}
        </div>

        {/* Footer Actions */}
        <div className="px-4 py-3 border-t border-[#232730] bg-[#0d0f12] flex flex-wrap items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2">
            {report && !outcome && (
              <button
                type="button"
                onClick={() => void handleDiscard()}
                disabled={discarding || integrating}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#ef4444]/15 border border-[#232730] hover:border-[#ef4444]/40 text-xs font-medium text-[#f87171] cursor-pointer disabled:opacity-50"
              >
                {discarding ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Trash2 className="w-3.5 h-3.5" />
                )}
                <span>Discard</span>
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {report?.classification.codebase_info && (
              <button
                type="button"
                onClick={() => void handleOpenAsWorkspace()}
                disabled={openingWorkspace || scanning}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#222732] border border-[#38bdf8]/45 text-xs font-medium text-[#7dd3fc] hover:text-white cursor-pointer disabled:opacity-50"
              >
                <FolderPlus className="w-3.5 h-3.5" />
                <span>Open as New Workspace</span>
              </button>
            )}

            {outcome ? (
              <button
                type="button"
                onClick={handleCloseModal}
                className="px-4 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] text-xs font-semibold text-white cursor-pointer"
              >
                Done
              </button>
            ) : (
              <>
                <button
                  type="button"
                  onClick={handleCloseModal}
                  disabled={integrating || discarding || openingWorkspace}
                  className="px-3 py-1.5 rounded-md bg-[#1a1e26] hover:bg-[#232730] border border-[#232730] text-xs text-[#d1d5db] hover:text-white cursor-pointer disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  onClick={() => void handleIntegrate()}
                  disabled={!canIntegrate}
                  className="inline-flex items-center gap-1.5 px-4 py-1.5 rounded-md bg-[#3b82f6] hover:bg-[#2563eb] disabled:opacity-45 text-xs font-semibold text-white cursor-pointer"
                >
                  {integrating ? (
                    <>
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      Integrating…
                    </>
                  ) : (
                    <>
                      <ShieldCheck className="w-3.5 h-3.5" />
                      Approve &amp; Integrate Selected
                    </>
                  )}
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
