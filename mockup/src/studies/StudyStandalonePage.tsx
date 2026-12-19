import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Archive,
  CheckCircle2,
  ChevronLeft,
  Clock3,
  Download,
  ExternalLink,
  FileCode2,
  GitBranch,
  PanelLeftClose,
  PanelLeftOpen,
  Printer,
  RefreshCw,
  RotateCcw,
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
import { RichText } from "@/questions/ExplainerPrimitives";
import type { Catalog } from "@/questions/state";
import {
  STUDY_DOMAIN_META,
  STUDY_KIND_META,
  STUDY_RECOMMENDATION_MAX_CHARS,
  STUDY_STATUS_META,
  STUDY_SUMMARY_MAX_CHARS,
  STUDY_VISUAL_SCHEMA,
  actOnFinding,
  decideStudy,
  extractStudyToc,
  fetchStudyDocument,
  formatCoordinatorLabel,
  formatRelativeTime,
  formatStudyDeliveryPill,
  parseStudyVisual,
  resolveDocumentTheme,
  type FindingAction,
  type StudyDecision,
  type StudyDecisionDelivery,
  type StudyDetail,
} from "@/lib/studies";
import {
  FindingCardsView,
  StudyVisual,
  StudyVisualRuntimeContext,
  type StudyNavigate,
} from "./StudyVisual";

export type StudyStandalonePageProps = {
  study: StudyDetail;
  token: string;
  catalog?: Catalog;
  readerMode: boolean;
  onReaderModeChange: (enabled: boolean) => void;
  onBack: () => void;
  onOpenStudy: (id: string) => void;
  onStudyUpdated: (study: StudyDetail) => void;
  onRefresh: () => void;
  refreshing?: boolean;
  go: StudyNavigate;
};

function truncateDigest(digest: string): string {
  if (!digest) return "pending";
  if (digest.length <= 22) return digest;
  return `${digest.slice(0, 14)}…${digest.slice(-6)}`;
}

export function StudyStandalonePage({
  study,
  token,
  catalog,
  readerMode,
  onReaderModeChange,
  onBack,
  onOpenStudy,
  onStudyUpdated,
  onRefresh,
  refreshing = false,
  go,
}: StudyStandalonePageProps) {
  const [activeAnchor, setActiveAnchor] = useState("brief");
  const [busyFindingCode, setBusyFindingCode] = useState<string | null>(null);
  const [decisionBusy, setDecisionBusy] = useState<StudyDecision | null>(null);
  const [pendingDecisionMode, setPendingDecisionMode] = useState<"request_revision" | "supersede" | null>(null);
  const [decisionNote, setDecisionNote] = useState("");
  const [supersededBy, setSupersededBy] = useState("");
  const [actionError, setActionError] = useState("");
  const [lastDelivery, setLastDelivery] = useState<StudyDecisionDelivery | null>(null);
  const [toast, setToast] = useState("");
  const toastTimerRef = useRef<number | null>(null);

  // Standalone HTML modal state
  const [docModalOpen, setDocModalOpen] = useState(false);
  const [docLoading, setDocLoading] = useState(false);
  const [docError, setDocError] = useState("");
  const [docHtml, setDocHtml] = useState("");
  const [docBlobUrl, setDocBlobUrl] = useState<string | null>(null);
  const [docTheme, setDocTheme] = useState<"studio" | "midnight">("studio");
  const docAbortRef = useRef<AbortController | null>(null);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => setToast(""), 3600);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
      docAbortRef.current?.abort();
    };
  }, []);

  // Revoke previous Blob URL whenever docBlobUrl changes or unmounts
  useEffect(() => {
    return () => {
      if (docBlobUrl) URL.revokeObjectURL(docBlobUrl);
    };
  }, [docBlobUrl]);

  // Reset per-study transient UI state when switching studies
  useEffect(() => {
    setActiveAnchor("brief");
    setPendingDecisionMode(null);
    setDecisionNote("");
    setSupersededBy("");
    setActionError("");
    setLastDelivery(null);
  }, [study.id]);

  const parsedVisual = useMemo(() => {
    if (!study.visual) return null;
    return parseStudyVisual(study.visual);
  }, [study.visual]);

  const tocItems = useMemo(() => extractStudyToc(study, parsedVisual), [study, parsedVisual]);

  // Scroll-spy for sticky TOC
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined") return;
    const ids = tocItems.map((item) => item.id);
    const elements = ids
      .map((id) => document.getElementById(id))
      .filter((el): el is HTMLElement => el !== null);
    if (elements.length === 0) return;

    const observer = new IntersectionObserver(
      (entries) => {
        const visible = entries
          .filter((e) => e.isIntersecting)
          .sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top);
        if (visible[0]?.target.id) {
          setActiveAnchor(visible[0].target.id.replace(/^sec-/, ""));
        }
      },
      { rootMargin: "-76px 0px -65% 0px", threshold: 0 },
    );

    for (const el of elements) observer.observe(el);
    return () => observer.disconnect();
  }, [tocItems]);

  const jumpToSection = (anchor: string) => {
    setActiveAnchor(anchor);
    const target = document.getElementById(`sec-${anchor}`);
    target?.scrollIntoView({ behavior: "smooth", block: "start" });
  };

  // Fetch authenticated standalone HTML document
  const openStandaloneDocument = async () => {
    docAbortRef.current?.abort();
    const controller = new AbortController();
    docAbortRef.current = controller;

    const resolvedTheme = resolveDocumentTheme(document.documentElement.dataset.theme);
    setDocTheme(resolvedTheme);
    setDocModalOpen(true);
    setDocLoading(true);
    setDocError("");
    setDocHtml("");
    setDocBlobUrl(null);

    try {
      const { html } = await fetchStudyDocument(token, study.id, resolvedTheme, controller.signal);
      if (controller.signal.aborted) return;
      setDocHtml(html);
      const blob = new Blob([html], { type: "text/html;charset=utf-8" });
      setDocBlobUrl(URL.createObjectURL(blob));
    } catch (e) {
      if (controller.signal.aborted) return;
      setDocError(e instanceof Error ? e.message : "Failed to load standalone HTML document.");
    } finally {
      if (!controller.signal.aborted) setDocLoading(false);
    }
  };

  const downloadStandaloneHtml = () => {
    if (!docHtml) return;
    const blob = new Blob([docHtml], { type: "text/html;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${study.id.toLowerCase()}-standalone.html`;
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    showToast(`Downloaded ${study.id.toLowerCase()}-standalone.html`);
  };

  const openDocumentInNewTab = () => {
    if (!docBlobUrl) return;
    window.open(docBlobUrl, "_blank", "noopener,noreferrer");
  };

  const handleFindingAction = useCallback(
    async (code: string, action: FindingAction, note?: string) => {
      if (!token) return;
      setBusyFindingCode(code);
      setActionError("");
      try {
        const res = await actOnFinding(token, study.id, code, { action, note });
        onStudyUpdated(res.study);
        if (action === "accept_create_task") {
          showToast(
            res.created_task_id
              ? `Created ${res.created_task_id} and linked to ${study.id}/${code}`
              : `Accepted ${study.id}/${code} and queued task`,
          );
        } else if (action === "ask_question") {
          showToast(
            res.created_question_ref
              ? `Opened Question ${res.created_question_ref} for ${study.id}/${code}`
              : `Opened owner question for ${study.id}/${code}`,
          );
        } else if (action === "fixed") {
          showToast(`Marked ${study.id}/${code} fixed`);
        } else if (action === "wontfix") {
          showToast(`Marked ${study.id}/${code} won't fix`);
        } else {
          showToast(`Reopened ${study.id}/${code}`);
        }
      } catch (e) {
        setActionError(e instanceof Error ? e.message : `Failed to update finding ${code}.`);
      } finally {
        setBusyFindingCode(null);
      }
    },
    [token, study.id, onStudyUpdated, showToast],
  );

  const executeDecision = async (decision: StudyDecision, note?: string, superseded?: string) => {
    if (!token) return;
    setDecisionBusy(decision);
    setActionError("");
    try {
      const payload = {
        decision,
        ...(note?.trim() ? { note: note.trim() } : {}),
        ...(superseded?.trim() ? { superseded_by: superseded.trim().toUpperCase() } : {}),
      };
      const res = await decideStudy(token, study.id, payload);
      onStudyUpdated(res.study);
      setPendingDecisionMode(null);
      setDecisionNote("");
      setSupersededBy("");
      setLastDelivery(res.delivery ?? null);

      const coordLabel = formatCoordinatorLabel(res.delivery?.coordinator ?? res.study.owner_coordinator);
      const deliverySuffix = res.delivery
        ? ` · ${formatStudyDeliveryPill(res.delivery)}`
        : ` — ${coordLabel} notified`;
      const labelMap: Record<StudyDecision, string> = {
        accept: `${study.id} accepted${deliverySuffix}`,
        request_revision: `Revision requested on ${study.id}${deliverySuffix}`,
        archive: `${study.id} archived${deliverySuffix}`,
        supersede: `${study.id} marked superseded${deliverySuffix}`,
        complete: `${study.id} marked completed${deliverySuffix}`,
      };
      showToast(labelMap[decision]);
    } catch (e) {
      setActionError(e instanceof Error ? e.message : "Unable to record decision.");
    } finally {
      setDecisionBusy(null);
    }
  };

  const kindMeta = STUDY_KIND_META[study.kind] ?? { label: study.kind, shortLabel: study.kind, prefix: "STD" };
  const domainMeta = STUDY_DOMAIN_META[study.domain] ?? { label: study.domain };
  const statusMeta = STUDY_STATUS_META[study.status] ?? STUDY_STATUS_META.queued;
  const acceptLabel = study.kind === "plan" ? "Accept Plan" : "Accept Study";
  const canMutate = Boolean(token);
  const summaryLen = [...(study.executive_summary || "")].length;
  const recLen = [...(study.recommendation || "")].length;
  const visualBlocksCount = parsedVisual?.ok ? parsedVisual.validCount : study.visual_block_count || 0;
  const hasExecutionLinks =
    study.linked_tasks.length > 0 ||
    study.linked_prs.length > 0 ||
    study.linked_issues.length > 0 ||
    study.linked_adrs.length > 0 ||
    study.linked_questions.length > 0 ||
    Boolean(study.superseded_by);

  const visualHasFindingCards =
    parsedVisual?.ok === true &&
    parsedVisual.blocks.some((b) => b.ok && b.block.type === "FindingCards");

  return (
    <div className="min-w-0">
      {/* Top Document Bar */}
      <div className="st-doc-topbar" role="region" aria-label="Study document navigation">
        <div className="st-doc-topbar-left">
          <Button type="button" size="sm" variant="outline" onClick={onBack} className="h-7 shrink-0 gap-1 px-2 text-xs">
            <ChevronLeft className="size-3.5" aria-hidden />
            All Studies
          </Button>
          <span className="text-muted-foreground" aria-hidden>
            /
          </span>
          <span className="st-study-id">{study.id}</span>
          <span className="st-doc-crumb-title" title={study.title}>
            {study.title}
          </span>
        </div>

        <div className="st-doc-topbar-actions">
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={onRefresh}
            disabled={refreshing}
            aria-label="Refresh study"
            className="h-7 px-2 text-xs"
          >
            <RefreshCw className={`size-3.5 ${refreshing ? "animate-spin" : ""}`} aria-hidden />
          </Button>
          <Button
            type="button"
            size="sm"
            variant={readerMode ? "default" : "outline"}
            onClick={() => onReaderModeChange(!readerMode)}
            title="Hide workspace sidebar for distraction-free reading"
            className="st-hide-sm h-7 gap-1.5 px-2.5 text-xs"
          >
            {readerMode ? <PanelLeftOpen className="size-3.5" aria-hidden /> : <PanelLeftClose className="size-3.5" aria-hidden />}
            <span>{readerMode ? "Exit Reader" : "Reader View"}</span>
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => void openStandaloneDocument()}
            disabled={!token}
            title={`GET /api/studies/${study.id}/document`}
            className="h-7 gap-1.5 px-2.5 text-xs"
          >
            <FileCode2 className="size-3.5" aria-hidden />
            <span className="st-hide-sm">Standalone HTML</span>
          </Button>
        </div>
      </div>

      {/* Main Two-Column Executive Document Grid */}
      <div className="st-standalone-shell">
        {/* Sticky Left Rail: ON THIS PAGE + STUDY PASSPORT */}
        <aside className="st-toc-rail" aria-label="Document contents and passport">
          <nav className="st-toc-card" aria-label="On this page">
            <div className="st-toc-heading">On this page</div>
            {tocItems.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                className={`st-toc-link ${activeAnchor === item.anchor ? "is-active" : ""}`}
                onClick={() => jumpToSection(item.anchor)}
              >
                <span className="st-toc-label">{item.label}</span>
                <span className="st-toc-num">{String(idx + 1).padStart(2, "0")}</span>
              </button>
            ))}
          </nav>

          <div className="st-toc-card">
            <div className="st-toc-heading">Study Passport</div>
            <dl className="st-passport-dl">
              <div>
                <dt>Schema &amp; Digestibility</dt>
                <dd>
                  {parsedVisual?.ok ? (
                    <span className="st-badge st-b-progress">
                      ✓ GenUI v1 · {visualBlocksCount} blocks
                    </span>
                  ) : (
                    <span className="st-badge st-b-neutral">Pending GenUI brief</span>
                  )}
                </dd>
              </div>
              <div>
                <dt>Coordinator</dt>
                <dd>
                  <span className="st-badge st-b-neutral">
                    {formatCoordinatorLabel(study.owner_coordinator)}
                  </span>
                </dd>
              </div>
              <div>
                <dt>Assigned / Reviewer</dt>
                <dd>
                  {study.assigned_worker || "Queued"}
                  {study.reviewer ? ` · ${study.reviewer}` : ""}
                </dd>
              </div>
              <div>
                <dt>HTML Digest</dt>
                <dd className="font-mono text-[10.5px]" title={study.html_digest || "pending"}>
                  {truncateDigest(study.html_digest)}
                </dd>
              </div>
              <div>
                <dt>Execution Graph</dt>
                <dd className="st-passport-links">
                  {hasExecutionLinks ? (
                    <>
                      {study.linked_tasks.map((taskId) => (
                        <button
                          key={taskId}
                          type="button"
                          className="st-ref-pill"
                          onClick={() => go("work", taskId)}
                          title={`Open ${taskId} in Work`}
                        >
                          {taskId}
                        </button>
                      ))}
                      {study.linked_prs.map((pr) => (
                        <button
                          key={pr}
                          type="button"
                          className="st-ref-pill"
                          onClick={() => go("releases", String(pr))}
                          title={`Open PR #${pr} in Releases`}
                        >
                          #{pr}
                        </button>
                      ))}
                      {study.linked_questions.map((qRef) => (
                        <button
                          key={qRef}
                          type="button"
                          className="st-badge st-b-attention cursor-pointer"
                          onClick={() => go("questions", qRef)}
                          title={`Open Question ${qRef}`}
                        >
                          {qRef}
                        </button>
                      ))}
                      {study.linked_issues.map((iss) => (
                        <span key={iss} className="st-ref-pill">
                          {iss}
                        </span>
                      ))}
                      {study.linked_adrs.map((adr) => (
                        <span key={adr} className="st-ref-pill">
                          {adr}
                        </span>
                      ))}
                      {study.superseded_by ? (
                        <button
                          type="button"
                          className="st-badge st-b-blocked cursor-pointer"
                          onClick={() => onOpenStudy(study.superseded_by!)}
                          title={`Open superseding study ${study.superseded_by}`}
                        >
                          Superseded by {study.superseded_by}
                        </button>
                      ) : null}
                    </>
                  ) : (
                    <span className="text-muted-foreground">None linked yet</span>
                  )}
                </dd>
              </div>
            </dl>
          </div>
        </aside>

        {/* Main Full-Width Reading Canvas */}
        <article className="st-doc-canvas">
          {/* Mobile Horizontal TOC Jumper */}
          <div className="st-mobile-toc" aria-label="Jump to section">
            {tocItems.map((item) => (
              <button
                key={item.id}
                type="button"
                className={activeAnchor === item.anchor ? "is-active" : ""}
                onClick={() => jumpToSection(item.anchor)}
              >
                {item.label}
              </button>
            ))}
          </div>

          {actionError ? (
            <div
              role="alert"
              className="flex items-center gap-2 rounded-lg border border-exception/40 bg-exception-soft px-3.5 py-2.5 text-xs text-exception-ink"
            >
              <AlertTriangle className="size-4 shrink-0" aria-hidden />
              <span>{actionError}</span>
            </div>
          ) : null}

          {/* Executive Brief Hero */}
          <header className="st-doc-hero" id="sec-brief">
            <div className="st-doc-hero-top">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="st-study-id">{study.id}</span>
                <span className="st-badge st-b-neutral">{kindMeta.label}</span>
                <span className="st-badge st-b-brand">{domainMeta.label}</span>
                <span className={`st-badge st-b-${statusMeta.badgeTone}`}>{statusMeta.label}</span>
                <span className="st-badge st-b-neutral" title={`Owner coordinator: ${study.owner_coordinator || "main"}`}>
                  {formatCoordinatorLabel(study.owner_coordinator)}
                </span>
                <span className="st-badge st-b-progress">{STUDY_VISUAL_SCHEMA}</span>
              </div>
              <span className="text-xs text-muted-foreground tabular">
                Updated {formatRelativeTime(study.updated_at)}
              </span>
            </div>

            <h1>{study.title}</h1>

            {study.owner_request ? (
              <p className="st-doc-ask">
                <strong>Owner Ask: </strong>
                {study.owner_request}
              </p>
            ) : null}

            <div className="st-tldr-grid">
              <div className="st-tldr-box">
                <div className="st-tldr-head">
                  <span>Executive Summary</span>
                  <span className={`st-cap-pill ${summaryLen > STUDY_SUMMARY_MAX_CHARS ? "is-over" : ""}`}>
                    {summaryLen}/{STUDY_SUMMARY_MAX_CHARS} chars
                  </span>
                </div>
                <p>
                  {study.executive_summary ? (
                    <RichText text={study.executive_summary} />
                  ) : (
                    <span className="text-muted-foreground">Pending worker synthesis.</span>
                  )}
                </p>
              </div>
              <div className="st-tldr-box is-rec">
                <div className="st-tldr-head">
                  <span>Recommendation</span>
                  <span className={`st-cap-pill ${recLen > STUDY_RECOMMENDATION_MAX_CHARS ? "is-over" : ""}`}>
                    {recLen}/{STUDY_RECOMMENDATION_MAX_CHARS} chars
                  </span>
                </div>
                <p>
                  {study.recommendation ? (
                    <RichText text={study.recommendation} />
                  ) : (
                    <span className="text-muted-foreground">Pending worker recommendation.</span>
                  )}
                </p>
              </div>
            </div>
          </header>

          {/* GenUI Visual Body OR Pending Fallback */}
          {study.visual ? (
            <StudyVisual
              studyId={study.id}
              visual={study.visual}
              parsed={parsedVisual}
              findings={study.findings}
              busyFindingCode={busyFindingCode}
              canMutate={canMutate}
              onFindingAction={handleFindingAction}
              catalog={catalog}
              token={token}
              go={go}
            />
          ) : (
            <section className="st-genui-section" role="status">
              <div className="flex items-start gap-3">
                <Clock3 className="mt-0.5 size-5 shrink-0 text-blocked-ink" aria-hidden />
                <div className="space-y-1">
                  <h2 className="st-genui-title">
                    {study.status === "queued"
                      ? "Study queued for Main Coordinator"
                      : "Investigation in progress — GenUI brief pending"}
                  </h2>
                  <p className="m-0 text-xs leading-relaxed text-muted-foreground">
                    Assigned to <strong>{study.assigned_worker || "Main Coordinator"}</strong>. When the worker submits{" "}
                    <code className="ex-inline-code">{STUDY_VISUAL_SCHEMA}</code> (2–12 structured blocks), diagrams,
                    benchmarks, roadmaps, and interactive findings will render here automatically.
                  </p>
                </div>
              </div>
            </section>
          )}

          {/* Render live Findings fallback if study already has findings but visual omitted FindingCards */}
          {!visualHasFindingCards && study.findings.length > 0 ? (
            <section className="st-genui-section" id="sec-findings-fallback">
              <div className="st-genui-head">
                <h2 className="st-genui-title">Actionable Findings</h2>
                <span className="st-genui-tag">FindingCards · live SQLite sync</span>
              </div>
              <StudyVisualRuntimeContext.Provider
                value={{
                  studyId: study.id,
                  findings: study.findings,
                  busyFindingCode,
                  canMutate,
                  onFindingAction: handleFindingAction,
                  go,
                }}
              >
                <FindingCardsView props={{ title: "Actionable Findings" }} />
              </StudyVisualRuntimeContext.Provider>
            </section>
          ) : null}
        </article>
      </div>

      {/* Pinned Bottom Owner Decision Bar */}
      <div className="st-pinned-decision" role="region" aria-label="Owner decisions">
        <div className="st-decision-row">
          <div className="st-decision-meta">
            <span className="st-study-id">{study.id}</span>
            <span className={`st-badge st-b-${statusMeta.badgeTone}`}>{statusMeta.label}</span>
            <span className="st-badge st-b-neutral">
              {formatCoordinatorLabel(study.owner_coordinator)}
            </span>
            {lastDelivery ? (
              <span
                className={`st-badge ${lastDelivery.delivered ? "st-b-progress" : "st-b-attention"}`}
                title={lastDelivery.error ?? `Delivered via ${lastDelivery.method}`}
                role="status"
              >
                {formatStudyDeliveryPill(lastDelivery)}
              </span>
            ) : (
              <span className="st-badge st-b-progress">
                {parsedVisual?.ok ? `${visualBlocksCount} GenUI blocks · standalone HTML ready` : "Awaiting GenUI brief"}
              </span>
            )}
          </div>

          <div className="st-decision-btns">
            {study.status !== "accepted" && study.status !== "in_execution" && study.status !== "completed" ? (
              <Button
                type="button"
                size="sm"
                disabled={!canMutate || decisionBusy !== null}
                onClick={() => void executeDecision("accept")}
                className="gap-1.5"
              >
                <CheckCircle2 className="size-3.5" aria-hidden />
                {decisionBusy === "accept" ? "Accepting…" : acceptLabel}
              </Button>
            ) : null}

            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!canMutate || decisionBusy !== null}
              onClick={() =>
                setPendingDecisionMode((prev) => (prev === "request_revision" ? null : "request_revision"))
              }
              className="gap-1.5 border-attention/40 bg-attention-soft text-attention-ink hover:bg-attention-soft/80"
            >
              <RotateCcw className="size-3.5" aria-hidden />
              Request Revision
            </Button>

            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!canMutate || decisionBusy !== null}
              onClick={() => setPendingDecisionMode((prev) => (prev === "supersede" ? null : "supersede"))}
              className="gap-1.5"
            >
              <GitBranch className="size-3.5" aria-hidden />
              Supersede
            </Button>

            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!canMutate || decisionBusy !== null || study.status === "archived"}
              onClick={() => void executeDecision("archive")}
              className="gap-1.5"
            >
              <Archive className="size-3.5" aria-hidden />
              {decisionBusy === "archive" ? "Archiving…" : "Archive"}
            </Button>
          </div>
        </div>

        {/* Inline note / supersede form */}
        {pendingDecisionMode ? (
          <form
            className="st-decision-note-bar"
            onSubmit={(e) => {
              e.preventDefault();
              if (pendingDecisionMode === "request_revision") {
                void executeDecision("request_revision", decisionNote);
              } else {
                void executeDecision("supersede", decisionNote, supersededBy);
              }
            }}
          >
            {pendingDecisionMode === "supersede" ? (
              <Input
                value={supersededBy}
                onChange={(e) => setSupersededBy(e.target.value)}
                placeholder="Superseded by ID (e.g. PLN-019)"
                required
                className="h-8 max-w-[210px] font-mono text-xs"
                aria-label="Superseding study ID"
              />
            ) : null}
            <Input
              value={decisionNote}
              onChange={(e) => setDecisionNote(e.target.value)}
              placeholder={
                pendingDecisionMode === "request_revision"
                  ? "Optional revision note for Main Coordinator (e.g. include rollback gate and DB timings)…"
                  : "Optional note explaining why this study is superseded…"
              }
              className="h-8 text-xs"
              aria-label="Decision note"
            />
            <Button type="submit" size="sm" disabled={decisionBusy !== null} className="h-8">
              {decisionBusy
                ? "Saving…"
                : pendingDecisionMode === "request_revision"
                  ? "Send Revision Request"
                  : "Confirm Supersede"}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={decisionBusy !== null}
              onClick={() => setPendingDecisionMode(null)}
              className="h-8"
            >
              Cancel
            </Button>
          </form>
        ) : null}
      </div>

      {/* Standalone HTML Document Preview Modal */}
      <Dialog
        open={docModalOpen}
        onOpenChange={(open) => {
          setDocModalOpen(open);
          if (!open) docAbortRef.current?.abort();
        }}
      >
        <DialogContent className="flex max-h-[92dvh] flex-col sm:max-w-[920px]">
          <DialogHeader>
            <div className="flex flex-wrap items-center justify-between gap-2 pr-6">
              <div className="flex flex-wrap items-center gap-2">
                <DialogTitle>{study.id} · Standalone HTML Document</DialogTitle>
                <span className="st-badge st-b-progress font-mono">
                  GET /api/studies/{study.id}/document?theme={docTheme}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={!docBlobUrl}
                  onClick={openDocumentInNewTab}
                  className="h-7 gap-1 text-xs"
                >
                  <ExternalLink className="size-3.5" aria-hidden />
                  Open Tab
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={!docHtml}
                  onClick={downloadStandaloneHtml}
                  className="h-7 gap-1 text-xs"
                >
                  <Download className="size-3.5" aria-hidden />
                  Download .html
                </Button>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    setDocModalOpen(false);
                    window.print();
                  }}
                  className="h-7 gap-1 text-xs"
                >
                  <Printer className="size-3.5" aria-hidden />
                  Print / PDF
                </Button>
              </div>
            </div>
            <DialogDescription className="text-xs">
              Self-contained, CSP-safe HTML rendered deterministically from{" "}
              <code className="ex-inline-code">{STUDY_VISUAL_SCHEMA}</code>.
            </DialogDescription>
          </DialogHeader>

          <div className="min-h-0 flex-1">
            {docLoading ? (
              <div className="flex h-[520px] items-center justify-center rounded-lg border bg-muted text-sm text-muted-foreground">
                <RefreshCw className="mr-2 size-4 animate-spin" aria-hidden />
                Loading standalone HTML document…
              </div>
            ) : docError ? (
              <div
                role="alert"
                className="flex h-44 flex-col items-center justify-center gap-2 rounded-lg border border-exception/40 bg-exception-soft p-6 text-center text-sm text-exception-ink"
              >
                <AlertTriangle className="size-5" aria-hidden />
                <span>{docError}</span>
              </div>
            ) : docBlobUrl ? (
              <iframe
                title={`${study.id} standalone HTML document`}
                src={docBlobUrl}
                sandbox=""
                referrerPolicy="no-referrer"
                className="h-[540px] w-full rounded-lg border bg-white"
              />
            ) : null}
          </div>
        </DialogContent>
      </Dialog>

      {toast ? (
        <div className="st-toast" role="status" aria-live="polite">
          {toast}
        </div>
      ) : null}
    </div>
  );
}
