import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  BookOpen,
  Plus,
  RefreshCw,
  Search,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { api } from "@/components/Owner";
import { RichText } from "@/questions/ExplainerPrimitives";
import type { Catalog } from "@/questions/state";
import {
  STUDY_DOMAINS,
  STUDY_DOMAIN_META,
  STUDY_KIND_META,
  STUDY_STATUSES,
  STUDY_STATUS_META,
  STUDY_VISUAL_SCHEMA,
  computeFindingsRollup,
  createStudy,
  formatCoordinatorLabel,
  formatFindingRollup,
  formatRelativeTime,
  getStudy,
  isStudyId,
  listStudies,
  type StudiesCounts,
  type StudyDetail,
  type StudyDomain,
  type StudyKind,
  type StudyStatus,
  type StudySummary,
} from "@/lib/studies";
import { StudyStandalonePage } from "./StudyStandalonePage";
import type { StudyNavigate } from "./StudyVisual";
import "./studies.css";

type KpiFilter = "ready" | "active" | "findings" | "inflight" | null;

const EMPTY_COUNTS: StudiesCounts = {
  total: 0,
  ready_for_review: 0,
  in_progress: 0,
  open_critical_high: 0,
  accepted_in_flight: 0,
  by_kind: { audit: 0, plan: 0, research: 0 },
  by_domain: {},
};

const COMMISSION_PRESETS: Array<{
  id: string;
  label: string;
  kind: StudyKind;
  domain: StudyDomain;
  title: string;
  ask: string;
}> = [
  {
    id: "ci",
    label: "CI Budget & Cache Audit",
    kind: "audit",
    domain: "ci",
    title: "CI Runner Cost & Test Flake Audit",
    ask: "Measure runner minutes per workflow over 14 days, identify cache misses, and propose fixes without dropping required tests.",
  },
  {
    id: "arch",
    label: "Architecture Boundary Audit",
    kind: "audit",
    domain: "architecture",
    title: "Module Ownership & Split-Truth Audit",
    ask: "Check where domain policies or SQL writes bypass single-owner boundaries across backend services.",
  },
  {
    id: "tooling",
    label: "Tooling & Lint Speed Audit",
    kind: "audit",
    domain: "tooling",
    title: "Developer Tooling, Lint & Build Speed Audit",
    ask: "Profile local typecheck, lint, and test loops on worker hosts and recommend concrete speedups.",
  },
  {
    id: "db",
    label: "DB Slow Query & Index Audit",
    kind: "audit",
    domain: "database",
    title: "Slow Queries, Missing Indexes & Migration Safety Audit",
    ask: "Inspect top slow queries and recent migrations for lock risk, missing indexes, or N+1 regressions.",
  },
];

export type StudiesPageProps = {
  token: string;
  initialFilter?: string;
  nav?: number;
  catalog?: Catalog;
  go: StudyNavigate;
  readerMode: boolean;
  onReaderModeChange: (enabled: boolean) => void;
  onReadyCountChange?: (count: number) => void;
};

export function StudiesPage({
  token,
  initialFilter = "",
  nav = 0,
  catalog,
  go,
  readerMode,
  onReaderModeChange,
  onReadyCountChange,
}: StudiesPageProps) {
  const [items, setItems] = useState<StudySummary[]>([]);
  const [counts, setCounts] = useState<StudiesCounts>(EMPTY_COUNTS);
  const [loading, setLoading] = useState(Boolean(token));
  const [error, setError] = useState("");

  // Index filters
  const [kindFilter, setKindFilter] = useState<StudyKind | "all">("all");
  const [domainFilter, setDomainFilter] = useState<StudyDomain | "all">("all");
  const [statusFilter, setStatusFilter] = useState<StudyStatus | "all">("all");
  const [kpiFilter, setKpiFilter] = useState<KpiFilter>(null);
  const [searchInput, setSearchInput] = useState(() =>
    initialFilter && !isStudyId(initialFilter) ? initialFilter : "",
  );
  const [debouncedQuery, setDebouncedQuery] = useState(() =>
    initialFilter && !isStudyId(initialFilter) ? initialFilter : "",
  );

  // Active standalone study view
  const [activeStudyId, setActiveStudyId] = useState<string | null>(() =>
    initialFilter && isStudyId(initialFilter) ? initialFilter.trim().toUpperCase() : null,
  );
  const [activeStudy, setActiveStudy] = useState<StudyDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState("");

  // Commission modal
  const [commissionOpen, setCommissionOpen] = useState(false);
  const [formKind, setFormKind] = useState<StudyKind>("audit");
  const [formDomain, setFormDomain] = useState<StudyDomain>("ci");
  const [formTitle, setFormTitle] = useState("");
  const [formAsk, setFormAsk] = useState("");
  const [commissionBusy, setCommissionBusy] = useState(false);
  const [commissionError, setCommissionError] = useState("");

  const listReqRef = useRef(0);
  const detailReqRef = useRef(0);
  const lastNavRef = useRef(nav);

  // Handle deep links & sidebar clicks (`go("studies", "AUD-042")` or `go("studies")`)
  useEffect(() => {
    if (nav === lastNavRef.current) return;
    lastNavRef.current = nav;
    const trimmed = initialFilter.trim();
    if (trimmed && isStudyId(trimmed)) {
      setActiveStudyId(trimmed.toUpperCase());
    } else {
      setActiveStudyId(null);
      if (readerMode) onReaderModeChange(false);
      if (trimmed) {
        setSearchInput(trimmed);
        setDebouncedQuery(trimmed);
      }
    }
  }, [initialFilter, nav, readerMode, onReaderModeChange]);

  // Debounce search query
  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedQuery(searchInput.trim()), 180);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  // Fetch index list
  const loadList = useCallback(async () => {
    if (!token) {
      setLoading(false);
      return;
    }
    const reqId = ++listReqRef.current;
    setLoading(true);
    try {
      const res = await listStudies(
        token,
        {
          kind: kindFilter === "all" ? "" : kindFilter,
          domain: domainFilter === "all" ? "" : domainFilter,
          status: statusFilter === "all" ? "" : statusFilter,
          q: debouncedQuery,
        },
        api,
      );
      if (reqId !== listReqRef.current) return;
      setItems(Array.isArray(res.items) ? res.items : []);
      const nextCounts = res.counts ?? EMPTY_COUNTS;
      setCounts(nextCounts);
      onReadyCountChange?.(nextCounts.ready_for_review ?? 0);
      setError("");
    } catch (e) {
      if (reqId !== listReqRef.current) return;
      setError(e instanceof Error ? e.message : "Unable to load studies.");
    } finally {
      if (reqId === listReqRef.current) setLoading(false);
    }
  }, [token, kindFilter, domainFilter, statusFilter, debouncedQuery, onReadyCountChange]);

  useEffect(() => {
    void loadList();
  }, [loadList]);

  // Fetch full standalone study detail whenever activeStudyId changes
  const loadStudyDetail = useCallback(
    async (id: string) => {
      if (!token) return;
      const reqId = ++detailReqRef.current;
      setDetailLoading(true);
      setDetailError("");
      try {
        const detail = await getStudy(token, id, api);
        if (reqId !== detailReqRef.current) return;
        setActiveStudy(detail);
      } catch (e) {
        if (reqId !== detailReqRef.current) return;
        setDetailError(e instanceof Error ? e.message : `Unable to load study ${id}.`);
      } finally {
        if (reqId === detailReqRef.current) setDetailLoading(false);
      }
    },
    [token],
  );

  useEffect(() => {
    if (!activeStudyId) {
      setActiveStudy(null);
      setDetailError("");
      return;
    }
    if (activeStudy?.id === activeStudyId) return;
    void loadStudyDetail(activeStudyId);
  }, [activeStudyId, activeStudy?.id, loadStudyDetail]);

  const openStudy = useCallback((id: string) => {
    setActiveStudyId(id);
    window.scrollTo({ top: 0, behavior: "instant" as ScrollBehavior });
  }, []);

  const returnToIndex = useCallback(() => {
    setActiveStudyId(null);
    if (readerMode) onReaderModeChange(false);
    window.scrollTo({ top: 0, behavior: "instant" as ScrollBehavior });
    void loadList();
  }, [readerMode, onReaderModeChange, loadList]);

  const handleStudyUpdated = useCallback(
    (updated: StudyDetail) => {
      setActiveStudy(updated);
      setItems((prev) => prev.map((s) => (s.id === updated.id ? { ...s, ...updated } : s)));
      void loadList();
    },
    [loadList],
  );

  const visibleItems = useMemo(() => {
    if (!kpiFilter) return items;
    return items.filter((s) => {
      if (kpiFilter === "ready") return s.status === "ready_for_review";
      if (kpiFilter === "active") return s.status === "queued" || s.status === "in_progress";
      if (kpiFilter === "inflight") return s.status === "accepted" || s.status === "in_execution";
      if (kpiFilter === "findings") {
        const r = computeFindingsRollup(null, s.findings_summary);
        return r.openCriticalHigh > 0;
      }
      return true;
    });
  }, [items, kpiFilter]);

  const hasActiveFilters =
    kindFilter !== "all" ||
    domainFilter !== "all" ||
    statusFilter !== "all" ||
    kpiFilter !== null ||
    searchInput.trim().length > 0;

  const clearFilters = () => {
    setKindFilter("all");
    setDomainFilter("all");
    setStatusFilter("all");
    setKpiFilter(null);
    setSearchInput("");
    setDebouncedQuery("");
  };

  const applyPreset = (preset: (typeof COMMISSION_PRESETS)[number]) => {
    setFormKind(preset.kind);
    setFormDomain(preset.domain);
    setFormTitle(preset.title);
    setFormAsk(preset.ask);
    setCommissionError("");
  };

  const handleCommissionSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const title = formTitle.trim();
    const owner_request = formAsk.trim();
    if (!title || !owner_request || !token) return;

    setCommissionBusy(true);
    setCommissionError("");
    try {
      const res = await createStudy(
        token,
        { kind: formKind, domain: formDomain, title, owner_request },
        api,
      );
      setCommissionOpen(false);
      setFormTitle("");
      setFormAsk("");
      setActiveStudy(res.study);
      setActiveStudyId(res.study.id);
      void loadList();
    } catch (err) {
      setCommissionError(err instanceof Error ? err.message : "Failed to commission study.");
    } finally {
      setCommissionBusy(false);
    }
  };

  const cliPreview = `coord study create ${formKind} --domain ${formDomain} --title ${JSON.stringify(formTitle.trim() || "<title>")} --ask ${JSON.stringify(formAsk.trim() || "<owner ask>")}\n# Worker delivers ${STUDY_VISUAL_SCHEMA} (2..=12 GenUI blocks) + findings.json`;

  // ============================================================================
  // Standalone Study Page View
  // ============================================================================
  if (activeStudyId) {
    if (activeStudy && activeStudy.id === activeStudyId) {
      return (
        <div className="studies-page-root">
          <StudyStandalonePage
            study={activeStudy}
            token={token}
            catalog={catalog}
            readerMode={readerMode}
            onReaderModeChange={onReaderModeChange}
            onBack={returnToIndex}
            onOpenStudy={openStudy}
            onStudyUpdated={handleStudyUpdated}
            onRefresh={() => void loadStudyDetail(activeStudyId)}
            refreshing={detailLoading}
            go={go}
          />
        </div>
      );
    }

    return (
      <div className="studies-page-root">
        <div className="st-index-shell">
          <div className="flex items-center gap-2">
            <Button type="button" size="sm" variant="outline" onClick={returnToIndex}>
              ← All Studies
            </Button>
            <span className="st-study-id">{activeStudyId}</span>
          </div>
          {detailError ? (
            <div
              role="alert"
              className="flex flex-col items-start gap-3 rounded-xl border border-exception/40 bg-exception-soft p-5 text-sm text-exception-ink"
            >
              <div className="flex items-center gap-2 font-semibold">
                <AlertTriangle className="size-4" aria-hidden />
                {detailError}
              </div>
              <Button type="button" size="sm" variant="outline" onClick={() => void loadStudyDetail(activeStudyId)}>
                Retry
              </Button>
            </div>
          ) : (
            <div className="flex h-52 items-center justify-center rounded-xl border bg-background text-sm text-muted-foreground">
              <RefreshCw className="mr-2 size-4 animate-spin" aria-hidden />
              Loading study {activeStudyId}…
            </div>
          )}
        </div>
      </div>
    );
  }

  // ============================================================================
  // Studies Index View
  // ============================================================================
  return (
    <div className="studies-page-root">
      <div className="st-index-shell">
        <div className="st-index-header">
          <div>
            <h1>Research, Audits &amp; Architecture Plans</h1>
            <p>
              Open any study for its full-width Standalone GenUI Page (
              <code className="ex-inline-code">{STUDY_VISUAL_SCHEMA}</code>) — curated in SQLite with zero scratch-file
              noise.
            </p>
          </div>
          <div className="st-index-actions">
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={loading || !token}
              onClick={() => void loadList()}
              aria-label="Refresh studies"
            >
              <RefreshCw className={`size-3.5 ${loading ? "animate-spin" : ""}`} aria-hidden />
              <span className="st-hide-sm">Refresh</span>
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={!token}
              onClick={() => {
                setCommissionError("");
                setCommissionOpen(true);
              }}
            >
              <Plus className="size-3.5" aria-hidden />
              Commission study
            </Button>
          </div>
        </div>

        {!token ? (
          <div className="rounded-xl border bg-background p-6 text-sm text-muted-foreground">
            Sign in with your Owner key to browse live SQLite studies and commission new audits or architecture plans.
          </div>
        ) : null}

        {error ? (
          <div
            role="alert"
            className="flex items-center justify-between gap-3 rounded-xl border border-exception/40 bg-exception-soft px-4 py-3 text-xs text-exception-ink"
          >
            <span className="flex items-center gap-2">
              <AlertTriangle className="size-4 shrink-0" aria-hidden />
              {error}
            </span>
            <Button type="button" size="sm" variant="outline" onClick={() => void loadList()}>
              Retry
            </Button>
          </div>
        ) : null}

        {/* KPI Filter Strip */}
        <section className="st-kpi-grid" aria-label="Study summary metrics">
          <button
            type="button"
            className="st-kpi-card"
            aria-pressed={kpiFilter === "ready"}
            onClick={() => setKpiFilter((prev) => (prev === "ready" ? null : "ready"))}
          >
            <div className="st-kpi-top">
              <span>Ready for your review</span>
              <span className="st-kpi-dot" style={{ background: "var(--attention)" }} aria-hidden />
            </div>
            <div className="st-kpi-val">{counts.ready_for_review}</div>
            <div className="st-kpi-sub">Awaiting accept or revision</div>
          </button>

          <button
            type="button"
            className="st-kpi-card"
            aria-pressed={kpiFilter === "active"}
            onClick={() => setKpiFilter((prev) => (prev === "active" ? null : "active"))}
          >
            <div className="st-kpi-top">
              <span>In progress</span>
              <span className="st-kpi-dot" style={{ background: "var(--blocked)" }} aria-hidden />
            </div>
            <div className="st-kpi-val">{counts.in_progress}</div>
            <div className="st-kpi-sub">Queued or worker investigating</div>
          </button>

          <button
            type="button"
            className="st-kpi-card"
            aria-pressed={kpiFilter === "findings"}
            onClick={() => setKpiFilter((prev) => (prev === "findings" ? null : "findings"))}
          >
            <div className="st-kpi-top">
              <span>Open critical / high</span>
              <span className="st-kpi-dot" style={{ background: "var(--exception)" }} aria-hidden />
            </div>
            <div className="st-kpi-val">{counts.open_critical_high}</div>
            <div className="st-kpi-sub">Unresolved P0/P1 findings</div>
          </button>

          <button
            type="button"
            className="st-kpi-card"
            aria-pressed={kpiFilter === "inflight"}
            onClick={() => setKpiFilter((prev) => (prev === "inflight" ? null : "inflight"))}
          >
            <div className="st-kpi-top">
              <span>Accepted plans in flight</span>
              <span className="st-kpi-dot" style={{ background: "var(--progress)" }} aria-hidden />
            </div>
            <div className="st-kpi-val">{counts.accepted_in_flight}</div>
            <div className="st-kpi-sub">Converting into W#### &amp; PRs</div>
          </button>
        </section>

        {/* Main Curated Studies Panel */}
        <section className="st-panel" aria-label="Curated studies">
          <div className="st-toolbar">
            <div className="st-toolbar-row">
              <div className="st-kind-tabs" role="tablist" aria-label="Study category">
                <button
                  type="button"
                  role="tab"
                  className="st-kind-tab"
                  aria-selected={kindFilter === "all"}
                  onClick={() => setKindFilter("all")}
                >
                  All <span className="st-count">{counts.total}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  className="st-kind-tab"
                  aria-selected={kindFilter === "audit"}
                  onClick={() => setKindFilter("audit")}
                >
                  Audits <span className="st-count">{counts.by_kind?.audit ?? 0}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  className="st-kind-tab"
                  aria-selected={kindFilter === "plan"}
                  onClick={() => setKindFilter("plan")}
                >
                  <span className="st-hide-xs">Architecture </span>Plans{" "}
                  <span className="st-count">{counts.by_kind?.plan ?? 0}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  className="st-kind-tab"
                  aria-selected={kindFilter === "research"}
                  onClick={() => setKindFilter("research")}
                >
                  Research <span className="st-count">{counts.by_kind?.research ?? 0}</span>
                </button>
              </div>

              <div className="st-search-group">
                <div className="st-search-box">
                  <Search aria-hidden />
                  <input
                    className="st-input"
                    type="search"
                    value={searchInput}
                    onChange={(e) => setSearchInput(e.target.value)}
                    placeholder="Search PLN-018, AUD-042, W1642, CI…"
                    aria-label="Search studies"
                  />
                </div>
                <select
                  className="st-select"
                  value={statusFilter}
                  onChange={(e) => setStatusFilter(e.target.value as StudyStatus | "all")}
                  aria-label="Filter by status"
                >
                  <option value="all">All statuses</option>
                  {STUDY_STATUSES.map((st) => (
                    <option key={st} value={st}>
                      {STUDY_STATUS_META[st].label}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            {/* Domain Chips */}
            <div className="st-domain-chips" role="group" aria-label="Filter by domain">
              <button
                type="button"
                className="st-chip"
                aria-pressed={domainFilter === "all"}
                onClick={() => setDomainFilter("all")}
              >
                All domains
              </button>
              {STUDY_DOMAINS.map((dom) => {
                const domCount = counts.by_domain?.[dom] ?? 0;
                return (
                  <button
                    key={dom}
                    type="button"
                    className="st-chip"
                    aria-pressed={domainFilter === dom}
                    onClick={() => setDomainFilter((prev) => (prev === dom ? "all" : dom))}
                  >
                    <span>{STUDY_DOMAIN_META[dom].label}</span>
                    {domCount > 0 ? <span className="tabular opacity-70">{domCount}</span> : null}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="st-study-list">
            {loading && items.length === 0 ? (
              <div className="flex items-center justify-center gap-2 py-12 text-xs text-muted-foreground">
                <RefreshCw className="size-4 animate-spin" aria-hidden />
                Loading studies…
              </div>
            ) : visibleItems.length > 0 ? (
              visibleItems.map((study) => {
                const kindMeta = STUDY_KIND_META[study.kind] ?? { label: study.kind, shortLabel: study.kind, prefix: "STD" };
                const domainMeta = STUDY_DOMAIN_META[study.domain] ?? { label: study.domain };
                const statusMeta = STUDY_STATUS_META[study.status] ?? STUDY_STATUS_META.queued;
                const rollup = computeFindingsRollup(null, study.findings_summary);
                const refs = [
                  ...study.linked_tasks.slice(0, 2),
                  ...study.linked_prs.slice(0, 2).map((p) => `#${p}`),
                  ...study.linked_adrs.slice(0, 1),
                ];

                return (
                  <button
                    key={study.id}
                    type="button"
                    className="st-study-row"
                    data-open-study={study.id}
                    onClick={() => openStudy(study.id)}
                  >
                    <div className="st-row-top">
                      <span className="st-study-id">{study.id}</span>
                      <span className="st-badge st-b-neutral">{kindMeta.label}</span>
                      <span className="st-badge st-b-brand">{domainMeta.label}</span>
                      <span className={`st-badge st-b-${statusMeta.badgeTone}`}>{statusMeta.label}</span>
                      <span className="st-badge st-b-neutral" title={`Owner coordinator: ${study.owner_coordinator || "main"}`}>
                        {formatCoordinatorLabel(study.owner_coordinator)}
                      </span>
                      {study.visual_block_count > 0 ? (
                        <span className="st-badge st-b-neutral">{study.visual_block_count} GenUI blocks</span>
                      ) : null}
                      <span className="st-row-time">{formatRelativeTime(study.updated_at)}</span>
                    </div>

                    <h3 className="st-row-title">{study.title}</h3>

                    {study.executive_summary ? (
                      <p className="st-row-summary">
                        <RichText text={study.executive_summary} />
                      </p>
                    ) : null}

                    <div className="st-row-foot">
                      <div className="st-progress-cluster">
                        <div className="st-meter-track" aria-hidden>
                          <div
                            className={`st-meter-fill ${rollup.openCritical > 0 ? "has-crit" : ""}`}
                            style={{ width: `${rollup.pct}%` }}
                          />
                        </div>
                        <span className="st-meter-text">{formatFindingRollup(rollup)}</span>
                        {rollup.openCritical > 0 ? (
                          <span className="st-badge st-b-exception">{rollup.openCritical} critical open</span>
                        ) : null}
                        {rollup.openHigh > 0 ? (
                          <span className="st-badge st-b-attention">{rollup.openHigh} high open</span>
                        ) : null}
                        {rollup.unstaffedCriticalHigh > 0 && study.status === "in_execution" ? (
                          <span className="st-badge st-b-exception">
                            {rollup.unstaffedCriticalHigh} unstaffed P0/P1
                          </span>
                        ) : null}
                      </div>

                      <div className="st-ref-cluster">
                        {refs.map((ref) => (
                          <span key={ref} className="st-ref-pill">
                            {ref}
                          </span>
                        ))}
                        <span className="st-open-cta inline-flex items-center gap-1">
                          Open standalone page
                          <ArrowRight className="size-3.5" aria-hidden />
                        </span>
                      </div>
                    </div>
                  </button>
                );
              })
            ) : (
              <div className="flex flex-col items-center justify-center gap-3 px-5 py-12 text-center">
                <BookOpen className="size-8 text-muted-foreground/60" aria-hidden />
                <div className="space-y-1">
                  <p className="m-0 text-sm font-medium text-foreground">
                    {hasActiveFilters ? "No studies match these filters." : "No curated studies yet."}
                  </p>
                  <p className="m-0 text-xs text-muted-foreground">
                    {hasActiveFilters
                      ? "Try clearing a filter or broadening your search."
                      : "Commission an audit, architecture plan, or research study for Main Coordinator."}
                  </p>
                </div>
                <div className="flex flex-wrap gap-2">
                  {hasActiveFilters ? (
                    <Button type="button" size="sm" variant="outline" onClick={clearFilters}>
                      Clear filters
                    </Button>
                  ) : null}
                  {token ? (
                    <Button type="button" size="sm" onClick={() => setCommissionOpen(true)}>
                      <Plus className="size-3.5" aria-hidden />
                      Commission study
                    </Button>
                  ) : null}
                </div>
              </div>
            )}
          </div>
        </section>
      </div>

      {/* Commission Study Modal */}
      <Dialog
        open={commissionOpen}
        onOpenChange={(open) => {
          if (!commissionBusy) setCommissionOpen(open);
        }}
      >
        <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-[560px]">
          <DialogHeader>
            <DialogTitle>Commission New Audit, Plan or Research</DialogTitle>
            <DialogDescription>
              Creates a curated SQLite study record and notifies Main Coordinator to deliver a structured{" "}
              <code className="ex-inline-code">{STUDY_VISUAL_SCHEMA}</code> brief.
            </DialogDescription>
          </DialogHeader>

          <form onSubmit={(e) => void handleCommissionSubmit(e)} className="space-y-3.5">
            <div className="space-y-1.5">
              <span className="block text-xs font-semibold">Quick templates</span>
              <div className="flex flex-wrap gap-1.5">
                {COMMISSION_PRESETS.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    className="st-chip"
                    onClick={() => applyPreset(preset)}
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="space-y-1 text-xs font-semibold">
                <span>Kind</span>
                <select
                  className="st-input w-full"
                  value={formKind}
                  onChange={(e) => setFormKind(e.target.value as StudyKind)}
                >
                  <option value="audit">Audit (AUD-###)</option>
                  <option value="plan">Architecture Plan (PLN-###)</option>
                  <option value="research">Research Study (RES-###)</option>
                </select>
              </label>

              <label className="space-y-1 text-xs font-semibold">
                <span>Domain</span>
                <select
                  className="st-input w-full"
                  value={formDomain}
                  onChange={(e) => setFormDomain(e.target.value as StudyDomain)}
                >
                  {STUDY_DOMAINS.map((dom) => (
                    <option key={dom} value={dom}>
                      {STUDY_DOMAIN_META[dom].label}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            <label className="block space-y-1 text-xs font-semibold">
              <span>Study title</span>
              <Input
                value={formTitle}
                onChange={(e) => setFormTitle(e.target.value)}
                required
                maxLength={160}
                placeholder="e.g. GitHub Actions Runner Cost & Test Shard Audit"
              />
            </label>

            <label className="block space-y-1 text-xs font-semibold">
              <span>Owner ask &amp; scope</span>
              <textarea
                value={formAsk}
                onChange={(e) => setFormAsk(e.target.value)}
                required
                rows={3}
                className="w-full rounded-lg border bg-background px-3 py-2 text-xs font-normal text-foreground"
                placeholder="What should Main Coordinator investigate, and what constraints apply?"
              />
            </label>

            <div className="space-y-1">
              <span className="block text-xs font-semibold">Coordinator dispatch + GenUI contract</span>
              <div className="st-cli-preview">{cliPreview}</div>
            </div>

            {commissionError ? (
              <p role="alert" className="text-xs text-exception-ink">
                {commissionError}
              </p>
            ) : null}

            <div className="flex justify-end gap-2 border-t pt-3">
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={commissionBusy}
                onClick={() => setCommissionOpen(false)}
              >
                Cancel
              </Button>
              <Button type="submit" size="sm" disabled={commissionBusy}>
                {commissionBusy ? "Queueing…" : "Queue & Assign to Main"}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
