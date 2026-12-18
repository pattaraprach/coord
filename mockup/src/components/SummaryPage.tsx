import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Archive,
  ArrowRight,
  Calendar,
  CalendarClock,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Clock3,
  Copy,
  GitMerge,
  MessageSquare,
  Moon,
  Newspaper,
  Printer,
  RefreshCw,
  Search,
  Sun,
  Sunrise,
  X,
} from "lucide-react";
import type { Briefings, Navigate } from "@/components/Briefing";
import { api } from "@/components/Owner";
import { Button } from "@/components/ui/button";
import type { Snapshot } from "@/lib/snapshot";
import { Answers } from "@/questions/state";
import {
  BRIEFING_SLOTS,
  buildMonthGrid,
  editionToMarkdown,
  findCatchUpEdition,
  formatDateDisplay,
  formatDateShort,
  formatMonthLabel,
  formatReadTimestamp,
  isArchiveDate,
  monthKeyFromDate,
  nextScheduledBangkokSlot,
  reconcileBriefingDecisions,
  reconcileBriefingProduction,
  selectSlotForDay,
  shiftMonth,
  slotDisplay,
  slotKind,
  slotLabel,
  slotTitle,
  type BriefingEdition,
  type BriefingReadResponse,
  type BriefingSlot,
  type BriefingsCalendarResponse,
  type BriefingsDayResponse,
  type BriefingsSearchResponse,
  type EditionKind,
  type LiveQuestionsState,
  type ReconciledBriefingDecision,
  type ReconciledBriefingDecisions,
  type ReconciledBriefingProduction,
} from "@/lib/summary";

export interface SummaryPageProps {
  token: string;
  projectName?: string;
  questionsEnabled?: boolean;
  briefing?: Briefings | null;
  go: Navigate;
  onUnreadChange?: (count: number) => void;
}

function readCachedLiveBriefing(): Briefings | null {
  try {
    const raw = sessionStorage.getItem("coord:board:v1:" + location.pathname);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Snapshot | null;
    return parsed?.briefing ?? null;
  } catch {
    return null;
  }
}

const badgeBase =
  "inline-flex items-center gap-1 rounded-sm border px-1.5 py-0.5 text-[11px] font-semibold leading-snug whitespace-nowrap";

const badgeWrapBase =
  "inline-flex max-w-full items-center gap-1 rounded-sm border px-1.5 py-0.5 text-[11px] font-semibold leading-snug whitespace-normal break-words [overflow-wrap:anywhere]";

const badgeTone = {
  neutral: `${badgeBase} border-border/70 bg-muted text-muted-foreground`,
  outline: `${badgeBase} border-border bg-transparent text-foreground`,
  progress: `${badgeBase} border-progress/30 bg-progress-soft text-progress-ink`,
  attention: `${badgeBase} border-attention/35 bg-attention-soft text-attention-ink`,
  blocked: `${badgeBase} border-blocked/35 bg-blocked-soft text-blocked-ink`,
  exception: `${badgeBase} border-exception/35 bg-exception-soft text-exception-ink`,
} as const;

const badgeToneWrap = {
  neutral: `${badgeWrapBase} border-border/70 bg-muted text-muted-foreground`,
  progress: `${badgeWrapBase} border-progress/30 bg-progress-soft text-progress-ink`,
  attention: `${badgeWrapBase} border-attention/35 bg-attention-soft text-attention-ink`,
  blocked: `${badgeWrapBase} border-blocked/35 bg-blocked-soft text-blocked-ink`,
} as const;

type BadgeTone = keyof typeof badgeTone;

function releaseBadgeTone(status: string): BadgeTone {
  if (status === "ready") return "progress";
  if (status === "approvals_needed") return "attention";
  if (status === "failed") return "exception";
  return "blocked";
}

function riskBadgeTone(status: string): BadgeTone {
  if (status === "held" || status === "missed") return "attention";
  if (status === "host" || status === "failed") return "exception";
  if (status === "blocked") return "blocked";
  return "progress";
}

function progressBadgeTone(tone: string): BadgeTone {
  if (tone === "progress") return "progress";
  if (tone === "attention") return "attention";
  return "blocked";
}

function slotDotClass(kind: EditionKind): string {
  if (kind === "morning") return "bg-attention";
  if (kind === "midday") return "bg-primary";
  return "bg-blocked";
}

function editionBadgeClass(kind: EditionKind): string {
  if (kind === "morning") return "border-attention/35 bg-attention-soft text-attention-ink";
  if (kind === "midday") return "border-primary/25 bg-accent text-foreground";
  return "border-blocked/35 bg-blocked-soft text-blocked-ink";
}

function hasPr(pr: number | string | null | undefined): boolean {
  if (pr === null || pr === undefined) return false;
  if (typeof pr === "number") return Number.isFinite(pr) && pr > 0;
  const trimmed = pr.trim();
  return trimmed.length > 0 && trimmed !== "0";
}

function EditionIcon({ kind, className = "size-3.5" }: { kind: EditionKind; className?: string }) {
  if (kind === "morning") return <Sunrise className={className} aria-hidden />;
  if (kind === "midday") return <Sun className={className} aria-hidden />;
  return <Moon className={className} aria-hidden />;
}

export function SummaryPage({
  token,
  projectName,
  questionsEnabled = true,
  briefing,
  go,
  onUnreadChange,
}: SummaryPageProps) {
  const desk = useContext(Answers);
  const [fetchedBriefing, setFetchedBriefing] = useState<Briefings | null>(() =>
    briefing !== undefined ? null : readCachedLiveBriefing(),
  );
  const [day, setDay] = useState<BriefingsDayResponse | null>(null);
  const [activeSlot, setActiveSlot] = useState<BriefingSlot | null>(null);
  const [loading, setLoading] = useState(Boolean(token));
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const [toastText, setToastText] = useState("");
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const [readBusyId, setReadBusyId] = useState<string | null>(null);

  const [drawerOpen, setDrawerOpen] = useState(false);
  const [calendarMonth, setCalendarMonth] = useState("");
  const [calendarCache, setCalendarCache] = useState<Record<string, BriefingsCalendarResponse>>({});
  const [calendarLoading, setCalendarLoading] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchResult, setSearchResult] = useState<BriefingsSearchResponse | null>(null);
  const [searchLoading, setSearchLoading] = useState(false);

  const dayReqRef = useRef(0);
  const searchReqRef = useRef(0);
  const calReqRef = useRef(0);
  const toastTimerRef = useRef<number | null>(null);
  const highlightTimerRef = useRef<number | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  const showToast = useCallback((message: string) => {
    setToastText(message);
    if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => setToastText(""), 2600);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
      if (highlightTimerRef.current !== null) window.clearTimeout(highlightTimerRef.current);
    };
  }, []);

  const loadDay = useCallback(
    async (date?: string | null, preferredSlot?: BriefingSlot | null) => {
      if (!token) return;
      const reqId = ++dayReqRef.current;
      setLoading(true);
      try {
        const path = date ? `briefings?date=${encodeURIComponent(date)}` : "briefings";
        const res = await api<BriefingsDayResponse>(token, path);
        if (reqId !== dayReqRef.current) return;
        setDay(res);
        setActiveSlot(selectSlotForDay(res, preferredSlot));
        setCalendarMonth((prev) => prev || monthKeyFromDate(res.date || res.today_date));
        setError("");
        onUnreadChange?.(res.unread_today);
      } catch (e) {
        if (reqId !== dayReqRef.current) return;
        setError(e instanceof Error ? e.message : "Unable to load scheduled summaries.");
      } finally {
        if (reqId === dayReqRef.current) setLoading(false);
      }
    },
    [token, onUnreadChange],
  );

  useEffect(() => {
    if (token) void loadDay(undefined, undefined);
  }, [token, loadDay]);

  useEffect(() => {
    if (briefing !== undefined || !token) return;
    let active = true;
    void api<Snapshot>(token, "board")
      .then((res) => {
        if (active) setFetchedBriefing(res.briefing ?? null);
      })
      .catch(() => {
        // Keep cached or edition-frozen production info when board snapshot is unavailable.
      });
    return () => {
      active = false;
    };
  }, [briefing, token]);

  const loadCalendarMonth = useCallback(
    async (month: string, force = false) => {
      if (!token || !month) return;
      if (!force && calendarCache[month]) return;
      const reqId = ++calReqRef.current;
      setCalendarLoading(true);
      try {
        const res = await api<BriefingsCalendarResponse>(
          token,
          `briefings/calendar?month=${encodeURIComponent(month)}`,
        );
        if (reqId !== calReqRef.current) return;
        setCalendarCache((prev) => ({ ...prev, [month]: res }));
      } catch {
        if (reqId !== calReqRef.current) return;
      } finally {
        if (reqId === calReqRef.current) setCalendarLoading(false);
      }
    },
    [token, calendarCache],
  );

  const loadSearch = useCallback(
    async (query: string) => {
      if (!token) return;
      const reqId = ++searchReqRef.current;
      setSearchLoading(true);
      try {
        const path = `briefings/search?q=${encodeURIComponent(query.trim())}&limit=25`;
        const res = await api<BriefingsSearchResponse>(token, path);
        if (reqId !== searchReqRef.current) return;
        setSearchResult(res);
      } catch {
        if (reqId !== searchReqRef.current) return;
      } finally {
        if (reqId === searchReqRef.current) setSearchLoading(false);
      }
    },
    [token],
  );

  useEffect(() => {
    if (!drawerOpen || !token) return;
    const month = calendarMonth || (day ? monthKeyFromDate(day.date || day.today_date) : "");
    if (month) {
      if (month !== calendarMonth) setCalendarMonth(month);
      void loadCalendarMonth(month);
    }
  }, [drawerOpen, calendarMonth, day, token, loadCalendarMonth]);

  useEffect(() => {
    if (!drawerOpen || !token) return;
    const timer = window.setTimeout(() => {
      void loadSearch(searchQuery);
    }, searchQuery.trim() ? 180 : 0);
    return () => window.clearTimeout(timer);
  }, [drawerOpen, searchQuery, token, loadSearch]);

  const activeEdition: BriefingEdition | null =
    day && activeSlot ? day.editions.find((e) => e.slot === activeSlot) ?? null : null;

  const activeSlotState = day && activeSlot ? day.slots[activeSlot] ?? null : null;
  const viewingMissedSlot = Boolean(!activeEdition && activeSlot && activeSlotState?.status === "missed");
  const isArchive = day ? isArchiveDate(day.date, day.today_date) : false;

  const liveQuestions = useMemo<LiveQuestionsState>(
    () =>
      desk
        ? {
            checked: Boolean(desk.data.checked),
            open: desk.questions,
            history: desk.history,
            queuedRefs: desk.queue.map((q) => q.ref),
          }
        : { checked: false, open: [], history: [], queuedRefs: [] },
    [desk],
  );

  const latestTodaySlot = useMemo<BriefingSlot | null>(() => {
    if (!day || isArchive || day.editions.length === 0) return null;
    return [...day.editions].sort((a, b) => b.slot.localeCompare(a.slot))[0].slot;
  }, [day, isArchive]);

  const isLatestTodayEdition = Boolean(
    !isArchive && activeEdition && latestTodaySlot && activeEdition.slot === latestTodaySlot,
  );

  const liveBriefing = briefing !== undefined ? briefing : fetchedBriefing;

  const activeReconciled = useMemo<ReconciledBriefingDecisions | null>(() => {
    if (!activeEdition) return null;
    return reconcileBriefingDecisions(activeEdition.decisions, liveQuestions, {
      includeExtraOpen: isLatestTodayEdition,
    });
  }, [activeEdition, liveQuestions, isLatestTodayEdition]);

  const activeProduction = useMemo<ReconciledBriefingProduction | null>(() => {
    if (!activeEdition) return null;
    return reconcileBriefingProduction(activeEdition, liveBriefing, { archive: isArchive });
  }, [activeEdition, liveBriefing, isArchive]);

  const openQuestionTarget = useCallback(
    (targetRef: string) => {
      if (desk && targetRef) {
        desk.open(targetRef);
      } else {
        go("questions");
      }
    },
    [desk, go],
  );

  const openDrawer = useCallback(() => {
    if (day) setCalendarMonth(monthKeyFromDate(day.date || day.today_date));
    setDrawerOpen(true);
  }, [day]);

  const closeDrawer = useCallback(() => {
    setDrawerOpen(false);
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (target?.closest("input, textarea, [contenteditable]")) {
        if (event.key === "Escape" && drawerOpen) closeDrawer();
        return;
      }
      if (event.key === "Escape" && drawerOpen) {
        closeDrawer();
      } else if (event.key === "h") {
        openDrawer();
      } else if (event.key === "[" && day?.prev_date) {
        void loadDay(day.prev_date, activeSlot);
      } else if (event.key === "]" && day?.next_date) {
        void loadDay(day.next_date, activeSlot);
      } else if (event.key === "1" || event.key === "2" || event.key === "3") {
        const slot: BriefingSlot = event.key === "1" ? "06:00" : event.key === "2" ? "12:00" : "21:00";
        const info = day?.slots[slot];
        if (info && (info.status === "published" || info.status === "missed")) {
          setActiveSlot(slot);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [drawerOpen, closeDrawer, openDrawer, day, activeSlot, loadDay]);

  const toggleRead = async (edition: BriefingEdition) => {
    if (!token || !day || readBusyId === edition.edition_id) return;
    const prevRead = Boolean(edition.read);
    const prevReadAt = edition.read_at ?? null;
    const nextRead = !prevRead;
    const optimisticAt = nextRead ? Math.floor(Date.now() / 1000) : null;
    const isToday = day.date === day.today_date;
    const prevUnreadToday = day.unread_today;
    const nextUnreadToday = isToday
      ? Math.max(0, prevUnreadToday + (nextRead ? -1 : 1))
      : prevUnreadToday;

    setReadBusyId(edition.edition_id);
    setDay((current) => {
      if (!current) return current;
      const nextSlots = { ...current.slots };
      const existingSlot = nextSlots[edition.slot];
      if (existingSlot) {
        nextSlots[edition.slot] = { ...existingSlot, read: nextRead };
      }
      return {
        ...current,
        unread_today: nextUnreadToday,
        slots: nextSlots,
        editions: current.editions.map((e) =>
          e.edition_id === edition.edition_id ? { ...e, read: nextRead, read_at: optimisticAt } : e,
        ),
      };
    });
    onUnreadChange?.(nextUnreadToday);

    try {
      const updated = await api<BriefingReadResponse>(token, "briefings/read", {
        edition_id: edition.edition_id,
        read: nextRead,
      });
      setDay((current) => {
        if (!current) return current;
        const nextSlots = { ...current.slots };
        const existingSlot = nextSlots[edition.slot];
        if (existingSlot) {
          nextSlots[edition.slot] = { ...existingSlot, read: updated.read };
        }
        return {
          ...current,
          slots: nextSlots,
          editions: current.editions.map((e) =>
            e.edition_id === edition.edition_id
              ? { ...e, read: updated.read, read_at: updated.read_at }
              : e,
          ),
        };
      });
      setSearchResult((prev) =>
        prev
          ? {
              ...prev,
              matches: prev.matches.map((m) =>
                m.edition_id === edition.edition_id ? { ...m, read: updated.read } : m,
              ),
            }
          : prev,
      );
      showToast(
        updated.read
          ? `Marked ${edition.date_short || formatDateShort(edition.date)} · ${edition.slot} read`
          : "Marked edition unread",
      );
    } catch {
      setDay((current) => {
        if (!current) return current;
        const nextSlots = { ...current.slots };
        const existingSlot = nextSlots[edition.slot];
        if (existingSlot) {
          nextSlots[edition.slot] = { ...existingSlot, read: prevRead };
        }
        return {
          ...current,
          unread_today: prevUnreadToday,
          slots: nextSlots,
          editions: current.editions.map((e) =>
            e.edition_id === edition.edition_id ? { ...e, read: prevRead, read_at: prevReadAt } : e,
          ),
        };
      });
      onUnreadChange?.(prevUnreadToday);
      showToast("Unable to save read status");
    } finally {
      setReadBusyId(null);
    }
  };

  const jumpToSection = (sectionId: string) => {
    const el = document.getElementById(sectionId);
    if (!el) return;
    el.scrollIntoView({ behavior: "smooth", block: "nearest" });
    setHighlightId(sectionId);
    if (highlightTimerRef.current !== null) window.clearTimeout(highlightTimerRef.current);
    highlightTimerRef.current = window.setTimeout(() => setHighlightId(null), 1100);
  };

  const handleCopyMarkdown = async () => {
    if (!activeEdition) return;
    const md = editionToMarkdown(
      activeEdition,
      projectName || activeEdition.project,
      !isArchive ? activeReconciled ?? undefined : undefined,
      !isArchive ? activeProduction ?? undefined : undefined,
    );
    try {
      if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(md);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
      showToast("Copied Markdown digest");
    } catch {
      showToast("Clipboard unavailable");
    }
  };

  if (!token) {
    return (
      <section className="coord-panel p-5">
        <div className="flex items-center gap-2 text-sm font-semibold text-foreground">
          <Newspaper className="size-4 text-muted-foreground" />
          Scheduled summaries require a live Coord session
        </div>
        <p className="mt-1.5 text-[13px] text-muted-foreground">
          Open the live Owner Board to browse 06:00, 12:00, and 21:00 Bangkok editions, search past summaries, and track read receipts.
        </p>
      </section>
    );
  }

  const displayDateLabel =
    activeEdition?.date_display || (day?.date ? formatDateDisplay(day.date) : "Loading…");
  const displayDateShort =
    activeEdition?.date_short || (day?.date ? formatDateShort(day.date) : "");

  const renderDecisionItem = (item: ReconciledBriefingDecision, archive: boolean) => {
    const { decision, liveStatus, targetRef, waitingOnCoordinator, answerLabel, stageLabel, resolutionStatus } = item;

    if (archive) {
      const resStatus = (decision.resolution?.status ?? resolutionStatus) === "held" ? "held" : "approved";
      const resLabel = decision.resolution?.label || answerLabel || "Resolved in archive";
      return (
        <li
          key={decision.id}
          className="flex min-w-0 flex-col gap-1.5 border-t border-border/60 bg-muted/55 px-3.5 py-2.5 first:border-t-0"
        >
          <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-2 gap-y-1">
            <p className="min-w-0 flex-1 text-[13px] font-semibold leading-snug text-foreground break-words [overflow-wrap:anywhere]">
              {decision.question}
            </p>
            <span className="inline-flex shrink-0 flex-wrap items-center gap-1">
              {hasPr(decision.pr) && (
                <span className={`${badgeTone.outline} font-mono tabular`}>#{decision.pr}</span>
              )}
              {decision.task_id && (
                <span className={`${badgeTone.neutral} font-mono tabular`}>{decision.task_id}</span>
              )}
            </span>
          </div>
          <div className="min-w-0 text-[12px] leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
            <span className={`${badgeToneWrap.progress} mr-1.5 align-baseline`}>
              Main: {decision.recommendation}
            </span>
            <span>{decision.rationale}</span>
          </div>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border border-border/60 bg-background px-2.5 py-1.5 text-[11.5px]">
            <span className="inline-flex min-w-0 flex-wrap items-center gap-1.5 font-medium text-foreground">
              <span className={resStatus === "held" ? badgeTone.attention : badgeTone.progress}>
                {resStatus === "held" ? "Held" : "Approved"}
              </span>
              <span className="min-w-0 break-words [overflow-wrap:anywhere]">{resLabel}</span>
            </span>
            <span className="shrink-0 text-muted-foreground">Read-only archive</span>
          </div>
        </li>
      );
    }

    if (liveStatus === "answered") {
      const isHeld = resolutionStatus === "held";
      return (
        <li
          key={decision.id}
          className="flex min-w-0 flex-col gap-1.5 border-t border-border/60 bg-muted/45 px-3.5 py-2 first:border-t-0"
        >
          <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-2 gap-y-1">
            <p className="flex min-w-0 flex-1 items-start gap-1.5 text-[12.5px] font-medium leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
              <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-progress-ink" aria-hidden />
              <span className="min-w-0">{decision.question}</span>
            </p>
            <span className="inline-flex shrink-0 flex-wrap items-center gap-1">
              {hasPr(decision.pr) && (
                <span className={`${badgeTone.outline} font-mono tabular`}>#{decision.pr}</span>
              )}
              {decision.task_id && (
                <span className={`${badgeTone.neutral} font-mono tabular`}>{decision.task_id}</span>
              )}
            </span>
          </div>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 pl-5 text-[11.5px]">
            <span className={isHeld ? badgeToneWrap.attention : badgeToneWrap.progress}>
              {isHeld ? "Held" : "Answered"} · {answerLabel || "Resolved"}
            </span>
            {stageLabel && (
              <span className="shrink-0 text-[11px] text-muted-foreground">{stageLabel}</span>
            )}
          </div>
        </li>
      );
    }

    if (liveStatus === "closed") {
      return (
        <li
          key={decision.id}
          className="flex min-w-0 flex-col gap-1.5 border-t border-border/60 bg-muted/45 px-3.5 py-2 first:border-t-0"
        >
          <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-2 gap-y-1">
            <p className="flex min-w-0 flex-1 items-start gap-1.5 text-[12.5px] font-medium leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
              <Check className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden />
              <span className="min-w-0">{decision.question}</span>
            </p>
            <span className="inline-flex shrink-0 flex-wrap items-center gap-1">
              {hasPr(decision.pr) && (
                <span className={`${badgeTone.outline} font-mono tabular`}>#{decision.pr}</span>
              )}
              {decision.task_id && (
                <span className={`${badgeTone.neutral} font-mono tabular`}>{decision.task_id}</span>
              )}
            </span>
          </div>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 pl-5 text-[11.5px]">
            <span className={badgeTone.neutral}>Resolved</span>
            <span className="shrink-0 text-[11px] text-muted-foreground">No longer open in Questions</span>
          </div>
        </li>
      );
    }

    if (liveStatus === "queued") {
      return (
        <li
          key={decision.id}
          className="flex min-w-0 flex-col gap-1.5 border-t border-border/60 bg-blocked-soft/40 px-3.5 py-2.5 first:border-t-0"
        >
          <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-2 gap-y-1">
            <p className="min-w-0 flex-1 text-[13px] font-semibold leading-snug text-foreground break-words [overflow-wrap:anywhere]">
              {decision.question}
            </p>
            <span className="inline-flex shrink-0 flex-wrap items-center gap-1">
              {hasPr(decision.pr) && (
                <span className={`${badgeTone.outline} font-mono tabular`}>#{decision.pr}</span>
              )}
              {decision.task_id && (
                <span className={`${badgeTone.neutral} font-mono tabular`}>{decision.task_id}</span>
              )}
            </span>
          </div>
          <div className="min-w-0 text-[12px] leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
            <span className={`${badgeToneWrap.progress} mr-1.5 align-baseline`}>
              Main: {decision.recommendation}
            </span>
            <span>{decision.rationale}</span>
          </div>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 pt-0.5 print:hidden">
            <span className={badgeTone.blocked}>Queued to send</span>
            {questionsEnabled ? (
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={() => openQuestionTarget(targetRef)}
              >
                Review in Questions
                <ArrowRight className="size-3" />
              </Button>
            ) : (
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={() => go("work", decision.task_id)}
              >
                Open in Work
                <ArrowRight className="size-3" />
              </Button>
            )}
          </div>
        </li>
      );
    }

    return (
      <li
        key={decision.id}
        className="flex min-w-0 flex-col gap-1.5 border-t border-border/60 px-3.5 py-2.5 first:border-t-0"
      >
        <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-2 gap-y-1">
          <p className="min-w-0 flex-1 text-[13px] font-semibold leading-snug text-foreground break-words [overflow-wrap:anywhere]">
            {decision.question}
          </p>
          <span className="inline-flex shrink-0 flex-wrap items-center gap-1">
            {hasPr(decision.pr) && (
              <span className={`${badgeTone.outline} font-mono tabular`}>#{decision.pr}</span>
            )}
            {decision.task_id && (
              <span className={`${badgeTone.neutral} font-mono tabular`}>{decision.task_id}</span>
            )}
          </span>
        </div>
        <div className="min-w-0 text-[12px] leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
          <span className={`${badgeToneWrap.progress} mr-1.5 align-baseline`}>
            Main: {decision.recommendation}
          </span>
          <span>{decision.rationale}</span>
        </div>
        <div className="min-w-0 text-[11.5px] font-medium text-attention-ink break-words [overflow-wrap:anywhere]">
          If deferred: {decision.impact_if_deferred}
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-1.5 pt-0.5 print:hidden">
          {questionsEnabled ? (
            <Button
              type="button"
              size="xs"
              variant="default"
              onClick={() => openQuestionTarget(targetRef)}
            >
              Open in Questions
              <ArrowRight className="size-3" />
            </Button>
          ) : (
            <Button
              type="button"
              size="xs"
              variant="default"
              onClick={() => go("work", decision.task_id)}
            >
              Open in Work
              <ArrowRight className="size-3" />
            </Button>
          )}
          {waitingOnCoordinator && (
            <span className={badgeTone.neutral}>Awaiting coordinator options</span>
          )}
        </div>
      </li>
    );
  };

  const renderEditionBody = (edition: BriefingEdition) => {
    const reconciled =
      activeReconciled ??
      reconcileBriefingDecisions(edition.decisions, liveQuestions, {
        includeExtraOpen: isLatestTodayEdition,
      });
    const reconciledProd =
      activeProduction ??
      reconcileBriefingProduction(edition, liveBriefing, { archive: isArchive });
    const totalDecs = edition.decisions.length;
    const extraOpenCount = isArchive ? 0 : reconciled.extraOpenCount;
    const liveOpenTotal = isArchive ? 0 : reconciled.liveOpenCount + extraOpenCount;
    const allEditionResolved = !isArchive && totalDecs > 0 && liveOpenTotal === 0;
    const isRead = Boolean(edition.read);
    const readLabel = formatReadTimestamp(edition.read_at);
    const needsVal = isArchive ? (totalDecs > 0 ? `${totalDecs} done` : "0") : String(liveOpenTotal);
    const needsNote = isArchive
      ? totalDecs > 0
        ? `Resolved on ${displayDateShort}`
        : "None open"
      : allEditionResolved
        ? reconciled.answeredCount === totalDecs
          ? `All ${totalDecs} answered`
          : "All resolved"
        : liveOpenTotal === 0
          ? edition.headline.kpis.needs_ok.note || "None open"
          : reconciled.liveOpenCount === 0 && extraOpenCount > 0
            ? `${extraOpenCount} new since ${edition.slot}`
            : reconciled.queuedCount > 0 &&
                reconciled.queuedCount === reconciled.liveOpenCount &&
                extraOpenCount === 0
              ? `${reconciled.queuedCount} queued to send`
              : extraOpenCount > 0
                ? `${reconciled.liveOpenCount} open · +${extraOpenCount} new`
                : reconciled.answeredCount > 0 || reconciled.closedCount > 0
                  ? `${reconciled.liveOpenCount} of ${totalDecs} open`
                  : edition.headline.kpis.needs_ok.note;
    const decisionsHeaderBadgeTone: BadgeTone = isArchive
      ? "neutral"
      : reconciled.liveOpenCount > 0 || (totalDecs === 0 && extraOpenCount > 0)
        ? "attention"
        : "progress";
    const decisionsHeaderBadgeText = isArchive
      ? `Resolved · ${displayDateShort}`
      : totalDecs === 0 && extraOpenCount > 0
        ? `${extraOpenCount} new`
        : reconciled.liveOpenCount === 0
          ? reconciled.answeredCount === totalDecs
            ? `All ${totalDecs} answered`
            : "All resolved"
          : reconciled.liveOpenCount < totalDecs
            ? `${reconciled.liveOpenCount} of ${totalDecs} open`
            : `${reconciled.liveOpenCount} open`;
    const hasHighRisk =
      !isArchive &&
      edition.risks.some((r) => r.status === "host" || r.status === "held" || r.status === "failed");
    const hasMovedContent =
      edition.moved.shipped_to_prod.length > 0 ||
      edition.moved.merged_ready.length > 0 ||
      edition.moved.notable_progress.length > 0;

    return (
      <>
        <section className="coord-panel w-full min-w-0 overflow-hidden" aria-label="Executive headline">
          {isArchive && (
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 bg-accent px-4 py-1.5 text-xs font-medium text-foreground">
              <span className="inline-flex min-w-0 flex-wrap items-center gap-1.5">
                <Archive className="size-3.5 shrink-0" aria-hidden />
                <span className="min-w-0 break-words">
                  Viewing archive · <strong>{displayDateLabel}</strong> ·{" "}
                  {edition.slot_display || slotDisplay(edition.slot)}
                </span>
                <span className="text-muted-foreground">
                  (Historical snapshot — decisions already resolved)
                </span>
              </span>
              <Button
                type="button"
                size="xs"
                variant="outline"
                className="shrink-0"
                onClick={() => void loadDay(day?.today_date, undefined)}
              >
                Back to today
              </Button>
            </div>
          )}

          <div className="flex min-w-0 flex-col gap-2.5 px-4 py-3">
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
              <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                <span
                  className={
                    "inline-flex max-w-full items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11.5px] font-semibold " +
                    editionBadgeClass(edition.edition_kind)
                  }
                >
                  <EditionIcon kind={edition.edition_kind} className="size-3 shrink-0" />
                  <span className="tabular">{edition.slot}</span> · {edition.title}
                </span>
                <span className="min-w-0 text-xs text-muted-foreground break-words">
                  {edition.subtitle}
                </span>
                <span className="min-w-0 text-xs text-muted-foreground/90 tabular break-words">
                  <span className="hidden sm:inline">· </span>
                  {edition.window.label}
                  {edition.published_display ? ` · Published ${edition.published_display}` : ""}
                </span>
              </div>

              <div className="flex min-w-0 flex-wrap items-center gap-2">
                {edition.next_slot?.countdown_label && (
                  <span className="text-xs text-muted-foreground tabular">
                    Next: {edition.next_slot.countdown_label}
                  </span>
                )}
                <button
                  type="button"
                  aria-pressed={isRead}
                  disabled={readBusyId === edition.edition_id}
                  onClick={() => void toggleRead(edition)}
                  className={
                    "inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11.5px] font-medium transition-colors print:hidden " +
                    (isRead
                      ? "border-progress/35 bg-progress-soft text-progress-ink"
                      : "border-border bg-transparent text-muted-foreground hover:bg-muted hover:text-foreground")
                  }
                >
                  <Check className="size-3" aria-hidden />
                  <span>{isRead ? (readLabel ? `Read · ${readLabel}` : "Read") : "Mark read"}</span>
                </button>
              </div>
            </div>

            <h1 className="m-0 min-w-0 max-w-[105ch] text-[clamp(1rem,1.25vw,1.125rem)] font-semibold leading-snug tracking-tight text-foreground break-words [overflow-wrap:anywhere]">
              {edition.headline.takeaway}
            </h1>

            <div
              className="grid min-w-0 grid-cols-2 gap-2 border-t border-border/60 pt-2.5 lg:grid-cols-4"
              role="group"
              aria-label="Delta summary metrics"
            >
              <button
                type="button"
                onClick={() => jumpToSection("sec-moved")}
                className="flex min-w-0 cursor-pointer items-center justify-between gap-2 overflow-hidden rounded-lg border border-progress/30 bg-progress-soft px-2.5 py-2 text-left transition-colors hover:border-progress/50 xl:px-3 max-[440px]:flex-col max-[440px]:items-stretch max-[440px]:gap-0.5"
              >
                <span className="flex min-w-0 max-w-full flex-1 flex-col max-[440px]:w-full">
                  <span className="block max-w-full truncate text-[11px] font-semibold text-progress-ink">
                    Live in prod
                  </span>
                  <span className="block max-w-full truncate text-[11px] text-muted-foreground">
                    {reconciledProd.liveNote}
                  </span>
                </span>
                <span className="max-w-full shrink-0 truncate text-[17px] font-bold leading-none tracking-tight text-foreground tabular max-[440px]:order-first max-[440px]:text-base">
                  {reconciledProd.liveVersion}
                </span>
              </button>

              <button
                type="button"
                onClick={() => jumpToSection("sec-moved")}
                className="flex min-w-0 cursor-pointer items-center justify-between gap-2 overflow-hidden rounded-lg border border-border/70 bg-muted px-2.5 py-2 text-left transition-colors hover:border-border xl:px-3 max-[440px]:flex-col max-[440px]:items-stretch max-[440px]:gap-0.5"
              >
                <span className="flex min-w-0 max-w-full flex-1 flex-col max-[440px]:w-full">
                  <span className="block max-w-full truncate text-[11px] font-semibold text-muted-foreground">
                    Merged since last
                  </span>
                  <span className="block max-w-full truncate text-[11px] text-muted-foreground">
                    {edition.headline.kpis.merged_since_last.note}
                  </span>
                </span>
                <span className="max-w-full shrink-0 truncate text-[17px] font-bold leading-none tracking-tight text-foreground tabular max-[440px]:order-first max-[440px]:text-base">
                  {edition.headline.kpis.merged_since_last.value}
                </span>
              </button>

              <button
                type="button"
                onClick={() => jumpToSection("sec-decisions")}
                className={
                  "flex min-w-0 cursor-pointer items-center justify-between gap-2 overflow-hidden rounded-lg border px-2.5 py-2 text-left transition-colors xl:px-3 max-[440px]:flex-col max-[440px]:items-stretch max-[440px]:gap-0.5 " +
                  (!isArchive && liveOpenTotal > 0
                    ? "border-attention/35 bg-attention-soft hover:border-attention/60"
                    : allEditionResolved
                      ? "border-progress/30 bg-progress-soft hover:border-progress/50"
                      : "border-border/70 bg-muted hover:border-border")
                }
              >
                <span className="flex min-w-0 max-w-full flex-1 flex-col max-[440px]:w-full">
                  <span
                    className={
                      "block max-w-full truncate text-[11px] font-semibold " +
                      (!isArchive && liveOpenTotal > 0
                        ? "text-attention-ink"
                        : allEditionResolved
                          ? "text-progress-ink"
                          : "text-muted-foreground")
                    }
                  >
                    {isArchive ? "Decisions" : "Needs your OK"}
                  </span>
                  <span className="block max-w-full truncate text-[11px] text-muted-foreground">{needsNote}</span>
                </span>
                <span
                  className={
                    "max-w-full shrink-0 truncate text-[17px] font-bold leading-none tracking-tight tabular max-[440px]:order-first max-[440px]:text-base " +
                    (!isArchive && liveOpenTotal > 0
                      ? "text-attention-ink"
                      : allEditionResolved
                        ? "text-progress-ink"
                        : "text-foreground")
                  }
                >
                  {needsVal}
                </span>
              </button>

              <button
                type="button"
                onClick={() => jumpToSection("sec-risks")}
                className={
                  "flex min-w-0 cursor-pointer items-center justify-between gap-2 overflow-hidden rounded-lg border px-2.5 py-2 text-left transition-colors xl:px-3 max-[440px]:flex-col max-[440px]:items-stretch max-[440px]:gap-0.5 " +
                  (hasHighRisk
                    ? "border-exception/35 bg-exception-soft hover:border-exception/60"
                    : "border-border/70 bg-muted hover:border-border")
                }
              >
                <span className="flex min-w-0 max-w-full flex-1 flex-col max-[440px]:w-full">
                  <span
                    className={
                      "block max-w-full truncate text-[11px] font-semibold " +
                      (hasHighRisk ? "text-exception-ink" : "text-muted-foreground")
                    }
                  >
                    At risk / Held
                  </span>
                  <span className="block max-w-full truncate text-[11px] text-muted-foreground">
                    {edition.headline.kpis.at_risk.note}
                  </span>
                </span>
                <span
                  className={
                    "max-w-full shrink-0 truncate text-[17px] font-bold leading-none tracking-tight tabular max-[440px]:order-first max-[440px]:text-base " +
                    (hasHighRisk ? "text-exception-ink" : "text-foreground")
                  }
                >
                  {edition.headline.kpis.at_risk.value}
                </span>
              </button>
            </div>
          </div>
        </section>

        <div className="grid min-w-0 grid-cols-1 items-start gap-3 lg:grid-cols-[minmax(0,0.94fr)_minmax(0,1.06fr)]">
          <div className="flex min-w-0 flex-col gap-3 max-lg:contents">
            <section
              id="sec-decisions"
              aria-labelledby="heading-decisions"
              className={
                "coord-panel min-w-0 overflow-hidden max-lg:order-1 transition-shadow" +
                (highlightId === "sec-decisions" ? " ring-2 ring-primary/60" : "")
              }
            >
              {edition.decisions.length === 0 && extraOpenCount === 0 ? (
                <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 px-3.5 py-2.5">
                  <div className="inline-flex min-w-0 items-center gap-2 text-[13px] font-semibold text-foreground">
                    <CheckCircle2 className="size-4 shrink-0 text-progress-ink" aria-hidden />
                    <span id="heading-decisions">Nothing waiting on you</span>
                  </div>
                  <span className="text-xs text-muted-foreground tabular">
                    {isArchive
                      ? "No owner gates in this edition"
                      : edition.next_slot?.countdown_label
                        ? `All gates clear · next ${edition.next_slot.countdown_label}`
                        : "All gates clear"}
                  </span>
                </div>
              ) : (
                <>
                  <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 px-3.5 py-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <MessageSquare className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                      <h2 id="heading-decisions" className="text-[13px] font-semibold tracking-tight text-foreground">
                        {isArchive ? "Decisions in this edition" : "Needs your decision"}
                      </h2>
                      <span className={`${badgeTone[decisionsHeaderBadgeTone]} tabular`}>
                        {decisionsHeaderBadgeText}
                      </span>
                    </div>
                    <span className="text-[11.5px] text-muted-foreground">
                      {isArchive
                        ? "Historical record"
                        : liveOpenTotal === 0
                          ? "Synced with Questions"
                          : "Top priority"}
                    </span>
                  </div>
                  {reconciled.items.length > 0 && (
                    <ul className="m-0 list-none p-0">
                      {reconciled.items.map((item) => renderDecisionItem(item, isArchive))}
                    </ul>
                  )}
                  {!isArchive && isLatestTodayEdition && reconciled.extraOpenDecisions.length > 0 && (
                    <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-t border-attention/30 bg-attention-soft/75 px-3.5 py-2 text-xs">
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-attention-ink">
                        <span className={`${badgeTone.attention} tabular`}>
                          +{reconciled.extraOpenCount} new
                        </span>
                        <span className="min-w-0 font-medium break-words">
                          {reconciled.extraOpenCount === 1
                            ? `1 new decision opened since ${edition.slot}`
                            : `${reconciled.extraOpenCount} new decisions opened since ${edition.slot}`}
                        </span>
                      </div>
                      {questionsEnabled && (
                        <Button
                          type="button"
                          size="xs"
                          variant="default"
                          className="shrink-0 print:hidden"
                          onClick={() => openQuestionTarget(reconciled.extraOpenDecisions[0].ref)}
                        >
                          Open in Questions
                          <ArrowRight className="size-3" />
                        </Button>
                      )}
                    </div>
                  )}
                </>
              )}
            </section>

            <section
              id="sec-risks"
              aria-labelledby="heading-risks"
              className={
                "coord-panel min-w-0 overflow-hidden max-lg:order-3 transition-shadow" +
                (highlightId === "sec-risks" ? " ring-2 ring-primary/60" : "")
              }
            >
              {edition.risks.length === 0 ? (
                <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 px-3.5 py-2.5">
                  <div className="inline-flex min-w-0 items-center gap-2 text-[13px] font-semibold text-foreground">
                    <CheckCircle2 className="size-4 shrink-0 text-progress-ink" aria-hidden />
                    <span id="heading-risks">No active risks or holds</span>
                  </div>
                  <span className="text-xs text-muted-foreground">CI, hosts, and merge train clear</span>
                </div>
              ) : (
                <>
                  <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 px-3.5 py-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <AlertTriangle className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                      <h2 id="heading-risks" className="text-[13px] font-semibold tracking-tight text-foreground">
                        Risks, drops &amp; holds
                      </h2>
                      <span className={`${badgeTone.neutral} tabular`}>{edition.risks.length}</span>
                    </div>
                    <span className="text-[11.5px] text-muted-foreground">Honest exceptions only</span>
                  </div>
                  <ul className="m-0 list-none p-0">
                    {edition.risks.map((risk) => (
                      <li
                        key={risk.id}
                        className="flex min-w-0 flex-col gap-1 border-t border-border/60 px-3.5 py-2 first:border-t-0"
                      >
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span className={badgeTone[riskBadgeTone(risk.status)]}>{risk.status_label}</span>
                          <span className="min-w-0 flex-1 text-[12.5px] font-semibold text-foreground break-words [overflow-wrap:anywhere]">
                            {risk.title}
                          </span>
                          <span className="font-mono text-[11px] text-muted-foreground tabular break-all">
                            {risk.ref}
                          </span>
                        </div>
                        <p className="m-0 min-w-0 text-[12px] text-muted-foreground break-words [overflow-wrap:anywhere]">
                          {risk.impact}
                        </p>
                        <p className="m-0 mt-0.5 min-w-0 rounded-md bg-muted px-2.5 py-1 text-[11.5px] text-foreground break-words [overflow-wrap:anywhere]">
                          <strong className="mr-1 font-semibold text-muted-foreground">Main:</strong>
                          {risk.mitigation}
                        </p>
                      </li>
                    ))}
                  </ul>
                </>
              )}
            </section>
          </div>

          <div className="flex min-w-0 flex-col gap-3 max-lg:contents">
            <section
              id="sec-moved"
              aria-labelledby="heading-moved"
              className={
                "coord-panel min-w-0 overflow-hidden max-lg:order-2 transition-shadow" +
                (highlightId === "sec-moved" ? " ring-2 ring-primary/60" : "")
              }
            >
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 px-3.5 py-2">
                <div className="flex min-w-0 items-center gap-1.5">
                  <GitMerge className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                  <h2 id="heading-moved" className="text-[13px] font-semibold tracking-tight text-foreground">
                    What moved since last summary
                  </h2>
                </div>
                <span className="text-[11.5px] text-muted-foreground tabular">{edition.window.label}</span>
              </div>

              <div className="flex min-w-0 flex-wrap items-center justify-between gap-1.5 border-b border-border/60 bg-muted px-3.5 py-1.5 text-xs">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5 font-semibold tabular text-foreground">
                  <span>Prod {reconciledProd.liveVersion}</span>
                  <span className="text-muted-foreground">→</span>
                  <span>{reconciledProd.nextVersion}</span>
                  <span className={badgeTone[releaseBadgeTone(edition.release_pulse.candidate_status)]}>
                    {edition.release_pulse.candidate_label}
                  </span>
                </div>
                <span className="min-w-0 text-muted-foreground break-words [overflow-wrap:anywhere]">
                  {edition.release_pulse.summary}
                </span>
              </div>

              {!hasMovedContent ? (
                <p className="px-3.5 py-3 text-xs text-muted-foreground">
                  No production deploys or PR merges landed in this window.
                </p>
              ) : (
                <div className="min-w-0">
                  {edition.moved.shipped_to_prod.length > 0 && (
                    <div className="min-w-0 border-t border-border/60 px-3.5 py-2.5 first:border-t-0">
                      <h3 className="mb-1.5 flex items-center justify-between gap-2 text-[10.5px] font-semibold tracking-wide text-muted-foreground uppercase">
                        <span>Shipped to production</span>
                        <span className="shrink-0 tabular">
                          {edition.moved.shipped_to_prod.length}{" "}
                          {edition.moved.shipped_to_prod.length === 1 ? "deploy" : "deploys"}
                        </span>
                      </h3>
                      <div className="flex min-w-0 flex-col gap-1.5">
                        {edition.moved.shipped_to_prod.map((shipped) => (
                          <div
                            key={`${shipped.version}-${shipped.commit}`}
                            className="flex min-w-0 flex-col gap-1 rounded-lg border border-progress/30 bg-progress-soft px-2.5 py-2"
                          >
                            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                              <span className={badgeTone.progress}>Live</span>
                              <span className="text-[13px] font-bold text-progress-ink tabular">
                                v{shipped.version}
                              </span>
                              <span className={`${badgeTone.outline} font-mono tabular`}>
                                {shipped.commit}
                              </span>
                              {shipped.prs.map((prNumber) => (
                                <span
                                  key={prNumber}
                                  className={`${badgeTone.outline} font-mono tabular`}
                                >
                                  #{prNumber}
                                </span>
                              ))}
                              <span className="ml-auto text-[11.5px] text-muted-foreground tabular max-sm:ml-0 max-sm:w-full">
                                {shipped.time_display}
                              </span>
                            </div>
                            <p className="m-0 min-w-0 text-[12px] leading-snug text-foreground break-words [overflow-wrap:anywhere]">
                              {shipped.summary}
                            </p>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  {edition.moved.merged_ready.length > 0 && (
                    <div className="min-w-0 border-t border-border/60 px-3.5 py-2.5 first:border-t-0">
                      <h3 className="mb-1 flex items-center justify-between gap-2 text-[10.5px] font-semibold tracking-wide text-muted-foreground uppercase">
                        <span className="min-w-0 truncate">
                          Merged &amp; ready for {reconciledProd.nextVersion}
                        </span>
                        <span className="shrink-0 tabular">
                          {edition.moved.merged_ready.length}{" "}
                          {edition.moved.merged_ready.length === 1 ? "PR" : "PRs"}
                        </span>
                      </h3>
                      <ul className="m-0 list-none p-0">
                        {edition.moved.merged_ready.map((merged) => (
                          <li
                            key={`${merged.pr}-${merged.task_id}`}
                            className="grid min-w-0 grid-cols-1 items-center gap-1 border-t border-border/60 py-1.5 first:border-t-0 first:pt-0.5 last:pb-0.5 sm:grid-cols-[minmax(0,1fr)_auto] sm:gap-2.5"
                          >
                            <span
                              className="min-w-0 text-[12.5px] font-medium text-foreground break-words [overflow-wrap:anywhere] sm:truncate"
                              title={merged.title}
                            >
                              {merged.title}
                            </span>
                            <span className="inline-flex min-w-0 max-w-full shrink-0 flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground tabular">
                              <span className={badgeTone.neutral}>{merged.category}</span>
                              {hasPr(merged.pr) && (
                                <span className={`${badgeTone.outline} font-mono`}>#{merged.pr}</span>
                              )}
                              <span className="font-mono">{merged.task_id}</span>
                              <span>{merged.time_display}</span>
                            </span>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {edition.moved.notable_progress.length > 0 && (
                    <div className="min-w-0 border-t border-border/60 px-3.5 py-2.5 first:border-t-0">
                      <h3 className="mb-1.5 flex items-center justify-between gap-2 text-[10.5px] font-semibold tracking-wide text-muted-foreground uppercase">
                        <span>Notable progress &amp; auto-repairs</span>
                        <span className="hidden sm:inline">Expand</span>
                      </h3>
                      <div className="flex min-w-0 flex-col gap-1.5">
                        {edition.moved.notable_progress.map((np) => (
                          <details
                            key={np.id}
                            className="group min-w-0 overflow-hidden rounded-md border border-border/70 bg-background open:border-border open:bg-muted/60"
                          >
                            <summary className="flex min-w-0 cursor-pointer list-none items-start gap-1.5 px-2.5 py-1.5 text-[12px] font-medium select-none sm:items-center [&::-webkit-details-marker]:hidden">
                              <ChevronRight
                                className="mt-0.5 size-3.5 shrink-0 text-muted-foreground transition-transform group-open:rotate-90 sm:mt-0"
                                aria-hidden
                              />
                              <span className="flex min-w-0 flex-1 flex-col items-start gap-1 sm:flex-row sm:items-center sm:gap-2">
                                <span className="flex w-full items-center justify-between sm:contents">
                                  <span className={badgeTone[progressBadgeTone(np.tone)]}>
                                    {np.badge}
                                  </span>
                                  {hasPr(np.pr) && (
                                    <span className="font-mono text-[11px] text-muted-foreground tabular sm:order-3 sm:ml-auto">
                                      #{np.pr}
                                    </span>
                                  )}
                                </span>
                                <span
                                  className="min-w-0 flex-1 text-foreground break-words [overflow-wrap:anywhere] sm:order-2 sm:truncate"
                                  title={np.headline}
                                >
                                  {np.headline}
                                </span>
                              </span>
                            </summary>
                            <div className="min-w-0 px-2.5 pb-2 pl-7 text-[11.5px] leading-relaxed text-muted-foreground break-words [overflow-wrap:anywhere]">
                              {np.detail}
                            </div>
                          </details>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}
            </section>

            <section
              id="sec-next"
              aria-labelledby="heading-next"
              className="coord-panel min-w-0 overflow-hidden max-lg:order-4"
            >
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 px-3.5 py-2">
                <div className="flex min-w-0 items-center gap-1.5">
                  <Clock3 className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                  <h2 id="heading-next" className="text-[13px] font-semibold tracking-tight text-foreground">
                    {edition.next_shift.title}
                  </h2>
                </div>
                <span className={`${badgeTone.neutral} max-w-full truncate tabular`}>
                  {edition.next_shift.window_label}
                </span>
              </div>
              <ol className="m-0 flex min-w-0 list-none flex-col gap-1.5 px-3.5 py-2.5">
                {edition.next_shift.items.map((item) => {
                  const matchedReconciled = item.gate_ref
                    ? reconciled.items.find(
                        (r) =>
                          r.decision.id.trim().toLowerCase() === item.gate_ref!.trim().toLowerCase(),
                      )
                    : null;
                  let modeBadge = <span className={badgeTone.neutral}>Autonomous</span>;
                  if (item.mode === "gated" && item.gate_ref) {
                    if (isArchive && matchedReconciled?.decision.resolution) {
                      const held = matchedReconciled.decision.resolution.status === "held";
                      modeBadge = (
                        <span className={held ? badgeTone.attention : badgeTone.progress}>
                          {held ? "Held" : "Approved"} · {item.gate_ref}
                        </span>
                      );
                    } else if (!isArchive && matchedReconciled?.liveStatus === "answered") {
                      const held = matchedReconciled.resolutionStatus === "held";
                      modeBadge = (
                        <span className={held ? badgeTone.attention : badgeTone.progress}>
                          {held ? "Held" : "Answered"} · {item.gate_ref}
                        </span>
                      );
                    } else if (!isArchive && matchedReconciled?.liveStatus === "closed") {
                      modeBadge = (
                        <span className={badgeTone.neutral}>Resolved · {item.gate_ref}</span>
                      );
                    } else if (!isArchive && matchedReconciled?.liveStatus === "queued") {
                      modeBadge = (
                        <span className={badgeTone.blocked}>Queued · {item.gate_ref}</span>
                      );
                    } else {
                      modeBadge = (
                        <span className={badgeTone.attention}>Waits for {item.gate_ref}</span>
                      );
                    }
                  }
                  return (
                    <li
                      key={`${item.order}-${item.title}`}
                      className="grid min-w-0 grid-cols-[20px_minmax(0,1fr)] items-start gap-2 rounded-lg border border-border/60 bg-muted px-2.5 py-1.5"
                    >
                      <span className="grid size-5 place-items-center rounded-full border border-border bg-background text-[11px] font-semibold text-muted-foreground tabular">
                        {item.order}
                      </span>
                      <div className="flex min-w-0 flex-col gap-0.5">
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span className="min-w-0 text-[12.5px] font-semibold text-foreground break-words [overflow-wrap:anywhere]">
                            {item.title}
                          </span>
                          {modeBadge}
                        </div>
                        <p className="m-0 min-w-0 text-[11.5px] leading-snug text-muted-foreground break-words [overflow-wrap:anywhere]">
                          {item.detail}
                        </p>
                      </div>
                    </li>
                  );
                })}
              </ol>
            </section>
          </div>
        </div>
      </>
    );
  };

  const renderMissedSlotCard = () => {
    if (!day || !activeSlot || !activeSlotState) return null;
    const catchUp = findCatchUpEdition(day.editions, activeSlot);
    return (
      <section className="coord-panel overflow-hidden" aria-label="Missed summary slot">
        <div className="flex flex-col gap-3 p-5">
          <div className="flex flex-wrap items-center gap-2">
            <span className={badgeTone.attention}>Missed slot</span>
            <span className="text-xs text-muted-foreground tabular">
              {formatDateDisplay(day.date)} · {activeSlot} BKK ({slotTitle(activeSlot)})
            </span>
          </div>
          <h1 className="m-0 text-base font-semibold text-foreground">
            {activeSlot} {slotTitle(activeSlot)} did not publish
          </h1>
          <p className="m-0 max-w-2xl text-[13px] text-muted-foreground">
            {activeSlotState.reason ||
              "This scheduled Bangkok slot was skipped. The next published edition widens its delta window so no changes are lost."}
          </p>
          <div className="flex flex-wrap items-center gap-2 pt-1">
            {catchUp && (
              <Button
                type="button"
                size="sm"
                onClick={() => setActiveSlot(catchUp.slot)}
              >
                Jump to {catchUp.slot} {catchUp.title}
                <ArrowRight className="size-3.5" />
              </Button>
            )}
            {!catchUp && day.next_date && (
              <Button
                type="button"
                size="sm"
                onClick={() => void loadDay(day.next_date, undefined)}
              >
                Jump to {formatDateShort(day.next_date)}
                <ArrowRight className="size-3.5" />
              </Button>
            )}
            <Button type="button" size="sm" variant="outline" onClick={openDrawer}>
              Browse past summaries
            </Button>
          </div>
        </div>
      </section>
    );
  };

  const renderEmptyState = () => {
    const nextSlot = nextScheduledBangkokSlot();
    const hasLatest = Boolean(day?.latest_date && day.latest_date !== day.date);
    return (
      <section className="coord-panel overflow-hidden" aria-label="No summaries published">
        <div className="flex flex-col gap-3 p-5">
          <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
            <CalendarClock className="size-4 text-primary" aria-hidden />
            <span className="tabular">Scheduled 06:00 · 12:00 · 21:00 Asia/Bangkok</span>
          </div>
          <h1 className="m-0 text-base font-semibold text-foreground">
            {isArchive && day
              ? `No summaries published on ${formatDateDisplay(day.date)}`
              : "No summaries published yet today"}
          </h1>
          <p className="m-0 max-w-2xl text-[13px] text-muted-foreground">
            Main Coordinator publishes three concise delta check-ins each day at 06:00, 12:00, and 21:00 Bangkok.{" "}
            <strong className="font-medium text-foreground">Next scheduled slot:</strong> {nextSlot.label}.
          </p>
          <div className="flex flex-wrap items-center gap-2 pt-1">
            {hasLatest && day?.latest_date && (
              <Button
                type="button"
                size="sm"
                onClick={() => void loadDay(day.latest_date, undefined)}
              >
                Jump to latest summary ({formatDateDisplay(day.latest_date)})
                <ArrowRight className="size-3.5" />
              </Button>
            )}
            {isArchive && day && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => void loadDay(day.today_date, undefined)}
              >
                Back to today
              </Button>
            )}
            <Button type="button" size="sm" variant="outline" onClick={openDrawer}>
              Browse calendar &amp; history
            </Button>
          </div>
        </div>
      </section>
    );
  };

  const activeCalendar = calendarMonth ? calendarCache[calendarMonth] : undefined;
  const monthCells = calendarMonth ? buildMonthGrid(calendarMonth) : [];
  const monthDayCount = activeCalendar
    ? Object.values(activeCalendar.days).filter((slots) =>
        BRIEFING_SLOTS.some((s) => slots[s]?.status === "published"),
      ).length
    : 0;
  const monthEditionCount = activeCalendar
    ? Object.values(activeCalendar.days).reduce(
        (sum, slots) =>
          sum + BRIEFING_SLOTS.filter((s) => slots[s]?.status === "published").length,
        0,
      )
    : 0;

  return (
    <div className="flex w-full min-w-0 max-w-full flex-col gap-2.5 overflow-x-hidden">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 print:hidden">
        <div
          className="inline-flex max-w-full min-w-0 items-center gap-0.5 rounded-lg border border-border/70 bg-muted p-0.5 max-sm:flex-1 max-sm:justify-between"
          role="group"
          aria-label="Select summary date"
        >
          <button
            type="button"
            disabled={!day?.prev_date || loading}
            onClick={() => day?.prev_date && void loadDay(day.prev_date, activeSlot)}
            aria-label="Previous day with summaries"
            title={day?.prev_date ? `Previous: ${formatDateShort(day.prev_date)}` : "No earlier summaries"}
            className="grid size-7 shrink-0 cursor-pointer place-items-center rounded-md text-muted-foreground transition-colors hover:bg-background hover:text-foreground disabled:cursor-not-allowed disabled:opacity-40"
          >
            <ChevronLeft className="size-4" />
          </button>
          <button
            type="button"
            onClick={openDrawer}
            aria-haspopup="dialog"
            aria-expanded={drawerOpen}
            title="Browse calendar & search past summaries"
            className={
              "inline-flex h-7 min-w-0 cursor-pointer items-center justify-center gap-1.5 rounded-md border px-2 text-xs font-semibold whitespace-nowrap transition-colors max-sm:flex-1 sm:px-2.5 " +
              (isArchive
                ? "border-primary/40 bg-accent text-foreground"
                : "border-border bg-background text-foreground hover:border-primary/60")
            }
          >
            <Calendar className="size-3.5 shrink-0" aria-hidden />
            <span className="truncate tabular">{displayDateLabel}</span>
            <ChevronDown className="size-3 shrink-0 opacity-75" aria-hidden />
          </button>
          <button
            type="button"
            disabled={!day?.next_date || loading}
            onClick={() => day?.next_date && void loadDay(day.next_date, activeSlot)}
            aria-label="Next day with summaries"
            title={day?.next_date ? `Next: ${formatDateShort(day.next_date)}` : "Latest day"}
            className="grid size-7 shrink-0 cursor-pointer place-items-center rounded-md text-muted-foreground transition-colors hover:bg-background hover:text-foreground disabled:cursor-not-allowed disabled:opacity-40"
          >
            <ChevronRight className="size-4" />
          </button>
          {isArchive && day && (
            <button
              type="button"
              onClick={() => void loadDay(day.today_date, undefined)}
              className="ml-0.5 h-7 shrink-0 cursor-pointer rounded-md bg-primary px-2 text-xs font-semibold text-primary-foreground whitespace-nowrap transition-opacity hover:opacity-90 sm:px-2.5"
            >
              Today
            </button>
          )}
        </div>

        <div
          className="inline-grid max-w-full min-w-0 grid-cols-3 gap-0.5 rounded-lg border border-border/70 bg-muted p-0.5 max-sm:order-3 max-sm:grid max-sm:w-full"
          role="tablist"
          aria-label="Scheduled slots for selected day (Asia/Bangkok)"
        >
          {BRIEFING_SLOTS.map((slot) => {
            const info = day?.slots[slot];
            const status = info?.status ?? "none";
            const kind = slotKind(slot);
            const selected = activeSlot === slot && (status === "published" || status === "missed");
            const isMissed = status === "missed";
            const isPending = status === "pending";
            const isDisabled = status === "pending" || status === "none";
            const subtitle = isMissed ? "Missed" : isPending ? "Upcoming" : slotLabel(slot);
            const titleText = isMissed
              ? info?.reason || `${slot} slot missed`
              : isPending
                ? `${slot} ${slotLabel(slot)} upcoming`
                : status === "none"
                  ? `No ${slot} edition published`
                  : `${displayDateShort} · ${slot} ${slotLabel(slot)}`;
            return (
              <button
                key={slot}
                type="button"
                role="tab"
                aria-selected={selected}
                disabled={isDisabled}
                title={titleText}
                onClick={() => setActiveSlot(slot)}
                className={
                  "inline-flex h-7 min-w-0 cursor-pointer items-center justify-center gap-1 overflow-hidden rounded-md border px-2 text-[11.5px] whitespace-nowrap transition-colors max-sm:h-8 max-sm:px-1 sm:gap-1.5 sm:px-2.5 sm:text-xs " +
                  (isMissed
                    ? selected
                      ? "border-dashed border-attention bg-attention-soft font-semibold text-attention-ink shadow-xs"
                      : "border-dashed border-attention/50 bg-attention-soft/75 font-medium text-attention-ink hover:bg-attention-soft"
                    : selected
                      ? "border-border bg-background font-semibold text-foreground shadow-xs"
                      : isPending
                        ? "border-transparent bg-transparent text-muted-foreground/75 opacity-70"
                        : status === "none"
                          ? "border-transparent bg-transparent text-muted-foreground opacity-40"
                          : "border-transparent bg-transparent font-medium text-muted-foreground hover:bg-background/60 hover:text-foreground")
                }
              >
                <span className={"size-1.5 shrink-0 rounded-full " + slotDotClass(kind)} aria-hidden />
                <span className="font-semibold tabular">{slot}</span>
                <span className={"truncate " + (isMissed ? "font-semibold" : "text-muted-foreground")}>
                  {subtitle}
                </span>
              </button>
            );
          })}
        </div>

        <div className="flex shrink-0 items-center gap-1.5 sm:ml-auto">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={!activeEdition}
            onClick={() => void handleCopyMarkdown()}
            title="Copy edition as Markdown"
          >
            <Copy className="size-3.5" />
            <span className="hidden sm:inline">{copied ? "Copied" : "Copy MD"}</span>
          </Button>
          <Button
            type="button"
            variant="outline"
            size="icon-sm"
            disabled={!activeEdition}
            onClick={() => window.print()}
            aria-label="Print summary"
            title="Print summary"
          >
            <Printer className="size-3.5" />
          </Button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="coord-panel flex flex-wrap items-center justify-between gap-2 border-exception/40 bg-exception-soft px-4 py-2.5 text-xs text-exception-ink"
        >
          <span>{error}</span>
          <Button
            type="button"
            size="xs"
            variant="outline"
            onClick={() => void loadDay(day?.date, activeSlot)}
          >
            Retry
          </Button>
        </div>
      )}

      {loading && !day ? (
        <section className="coord-panel flex items-center justify-center gap-2 p-8 text-xs font-medium text-muted-foreground">
          <RefreshCw className="size-4 animate-spin" />
          Loading scheduled summaries…
        </section>
      ) : activeEdition ? (
        renderEditionBody(activeEdition)
      ) : viewingMissedSlot ? (
        renderMissedSlotCard()
      ) : (
        renderEmptyState()
      )}

      {drawerOpen && (
        <>
          <div
            className="fixed inset-0 z-50 bg-black/40 backdrop-blur-[1px] print:hidden"
            aria-hidden="true"
            onClick={closeDrawer}
          />
          <aside
            role="dialog"
            aria-modal="true"
            aria-label="Past summaries calendar and search"
            className="fixed inset-y-0 right-0 z-50 flex w-[min(440px,94vw)] flex-col overflow-hidden border-l border-border bg-background text-foreground shadow-2xl print:hidden"
          >
            <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 px-4 py-3">
              <div className="flex items-center gap-2">
                <h2 className="m-0 text-sm font-semibold text-foreground">Past Summaries</h2>
                <span className={`${badgeTone.neutral} tabular`}>Asia/Bangkok +07</span>
              </div>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                onClick={closeDrawer}
                aria-label="Close history"
              >
                <X className="size-4" />
              </Button>
            </div>

            <div className="shrink-0 border-b border-border/70 bg-muted px-4 py-2.5">
              <div className="relative flex items-center">
                <Search
                  className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground"
                  aria-hidden
                />
                <input
                  ref={searchInputRef}
                  type="search"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder="Search summaries, version (0.26.2), PR (#3015)..."
                  autoComplete="off"
                  className="h-8 w-full rounded-lg border border-border bg-background pr-8 pl-8 text-xs text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
                />
                {searchQuery && (
                  <button
                    type="button"
                    aria-label="Clear search"
                    onClick={() => {
                      setSearchQuery("");
                      searchInputRef.current?.focus();
                    }}
                    className="absolute right-1.5 grid size-5 cursor-pointer place-items-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <X className="size-3.5" />
                  </button>
                )}
              </div>
            </div>

            <div className="flex flex-1 flex-col gap-4 overflow-y-auto px-4 py-3.5">
              <div className="flex flex-col gap-2 rounded-xl border border-border/70 bg-muted p-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      aria-label="Previous month"
                      onClick={() => calendarMonth && setCalendarMonth(shiftMonth(calendarMonth, -1))}
                      className="grid size-6 cursor-pointer place-items-center rounded-md text-muted-foreground hover:bg-background hover:text-foreground"
                    >
                      <ChevronLeft className="size-3.5" />
                    </button>
                    <span className="min-w-[116px] text-center text-xs font-semibold text-foreground">
                      {calendarMonth ? formatMonthLabel(calendarMonth) : "Month"}
                    </span>
                    <button
                      type="button"
                      aria-label="Next month"
                      onClick={() => calendarMonth && setCalendarMonth(shiftMonth(calendarMonth, 1))}
                      className="grid size-6 cursor-pointer place-items-center rounded-md text-muted-foreground hover:bg-background hover:text-foreground"
                    >
                      <ChevronRight className="size-3.5" />
                    </button>
                  </div>
                  <span className="text-[11px] text-muted-foreground tabular">
                    {calendarLoading
                      ? "Loading…"
                      : `${monthDayCount} ${monthDayCount === 1 ? "day" : "days"} · ${monthEditionCount} ${monthEditionCount === 1 ? "edition" : "editions"}`}
                  </span>
                </div>

                <div className="grid grid-cols-7 gap-1 text-center text-[10.5px] font-semibold text-muted-foreground">
                  <span>Mo</span>
                  <span>Tu</span>
                  <span>We</span>
                  <span>Th</span>
                  <span>Fr</span>
                  <span>Sa</span>
                  <span>Su</span>
                </div>

                <div className="grid grid-cols-7 gap-1">
                  {monthCells.map((cell, index) => {
                    if (!cell.iso || cell.dayNumber === null) {
                      return <span key={`empty-${index}`} />;
                    }
                    const info = activeCalendar?.days[cell.iso];
                    const hasData = Boolean(
                      info &&
                        BRIEFING_SLOTS.some(
                          (slot) => info[slot]?.status === "published" || info[slot]?.status === "missed",
                        ),
                    );
                    const isSelected = day?.date === cell.iso;
                    const isToday = day?.today_date === cell.iso;
                    return (
                      <button
                        key={cell.iso}
                        type="button"
                        disabled={!hasData}
                        onClick={() => {
                          void loadDay(cell.iso, undefined);
                          closeDrawer();
                        }}
                        aria-label={`${cell.iso}${hasData ? ", view summaries" : ", no summaries"}`}
                        className={
                          "flex min-h-[38px] cursor-pointer flex-col items-center justify-center gap-1 rounded-md border px-0.5 py-1 text-xs tabular transition-colors disabled:cursor-not-allowed " +
                          (isSelected
                            ? "border-primary bg-accent font-bold text-foreground"
                            : hasData
                              ? "border-border/70 bg-background font-semibold text-foreground hover:border-primary/70"
                              : "border-transparent bg-transparent text-muted-foreground/70") +
                          (isToday ? " ring-1 ring-primary/40 ring-inset" : "")
                        }
                      >
                        <span>{cell.dayNumber}</span>
                        <span className="inline-flex h-1.5 items-center gap-0.5" aria-hidden="true">
                          {info &&
                            BRIEFING_SLOTS.map((slot) => {
                              const st = info[slot]?.status ?? "none";
                              const dotCls =
                                st === "published" && info[slot]?.shipped
                                  ? "bg-progress"
                                  : st === "published"
                                    ? "bg-primary opacity-80"
                                    : st === "missed"
                                      ? "bg-attention"
                                      : "border border-border/70 bg-transparent";
                              return <span key={slot} className={"size-1.5 rounded-full " + dotCls} />;
                            })}
                        </span>
                      </button>
                    );
                  })}
                </div>

                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-border/60 pt-2 text-[11px] text-muted-foreground">
                  <span className="inline-flex items-center gap-1">
                    <span className="size-1.5 rounded-full bg-primary" />
                    Published
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="size-1.5 rounded-full bg-progress" />
                    Shipped prod
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="size-1.5 rounded-full bg-attention" />
                    Missed slot
                  </span>
                </div>
              </div>

              <div className="flex items-center justify-between text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
                <span>
                  {searchQuery.trim()
                    ? `Matches for "${searchQuery.trim()}"`
                    : "Published editions"}
                </span>
                <span className="tabular">
                  {searchLoading
                    ? "Searching…"
                    : `${searchResult?.matches.length ?? 0} ${(searchResult?.matches.length ?? 0) === 1 ? "edition" : "editions"}`}
                </span>
              </div>

              {searchResult && searchResult.matches.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  {searchResult.matches.map((match) => {
                    const isActive = activeEdition?.edition_id === match.edition_id;
                    const isToday = day?.today_date === match.date;
                    const shortDate = match.date_short || formatDateShort(match.date);
                    return (
                      <button
                        key={match.edition_id}
                        type="button"
                        onClick={() => {
                          if (day?.date === match.date) {
                            setActiveSlot(match.slot);
                          } else {
                            void loadDay(match.date, match.slot);
                          }
                          closeDrawer();
                        }}
                        className={
                          "flex w-full cursor-pointer flex-col gap-1 rounded-lg border px-3 py-2 text-left transition-colors " +
                          (isActive
                            ? "border-primary bg-accent"
                            : "border-border/70 bg-background hover:border-border hover:bg-muted/70")
                        }
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="inline-flex min-w-0 items-center gap-1.5 text-xs font-semibold text-foreground tabular">
                            <span
                              className={"size-1.5 shrink-0 rounded-full " + slotDotClass(match.edition_kind)}
                              aria-hidden
                            />
                            <span className="truncate">
                              {isToday ? "Today" : shortDate} · {match.slot}
                            </span>
                            <span className="font-medium text-muted-foreground">{match.title}</span>
                          </span>
                          <span className="inline-flex shrink-0 items-center gap-1">
                            {match.read === false && (
                              <span
                                className="size-1.5 rounded-full bg-primary"
                                title="Unread"
                                aria-label="Unread"
                              />
                            )}
                            {match.shipped_version && (
                              <span className={`${badgeTone.progress} tabular`}>
                                v{match.shipped_version}
                              </span>
                            )}
                          </span>
                        </div>
                        <p className="m-0 line-clamp-2 text-xs leading-snug text-muted-foreground">
                          {match.takeaway}
                        </p>
                        <div className="flex flex-wrap items-center gap-1 tabular">
                          <span className={badgeTone.neutral}>Live {match.live_prod}</span>
                          <span className={badgeTone.neutral}>Merged {match.merged_count}</span>
                          {match.decisions_count > 0 && (
                            <span className={isToday ? badgeTone.attention : badgeTone.neutral}>
                              {match.decisions_count} {isToday ? "OK" : "resolved"}
                            </span>
                          )}
                          {match.risks_count > 0 && (
                            <span className={badgeTone.neutral}>
                              {match.risks_count} {match.risks_count === 1 ? "risk" : "risks"}
                            </span>
                          )}
                        </div>
                      </button>
                    );
                  })}
                </div>
              ) : !searchLoading ? (
                <div className="rounded-lg border border-dashed border-border px-3 py-5 text-center text-xs text-muted-foreground">
                  {searchQuery.trim() ? (
                    <>
                      No summaries matched &ldquo;{searchQuery.trim()}&rdquo;. Try a version like{" "}
                      <strong className="text-foreground">0.26.2</strong> or a PR number.
                    </>
                  ) : (
                    "No published summaries recorded yet."
                  )}
                </div>
              ) : null}
            </div>
          </aside>
        </>
      )}

      {toastText && (
        <div
          role="status"
          aria-live="polite"
          className="fixed right-4 bottom-4 z-50 rounded-lg bg-foreground px-3 py-2 text-xs font-medium text-background shadow-lg max-sm:inset-x-4 max-sm:bottom-16 max-sm:text-center print:hidden"
        >
          {toastText}
        </div>
      )}
    </div>
  );
}
