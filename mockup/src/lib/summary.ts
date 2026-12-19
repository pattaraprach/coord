import type { Briefings } from "@/components/Briefing";
import { BRIEFING_SLOTS, BRIEFING_TZ_OFFSET_SECS } from "../generated/domain-constants.ts";
import type { BriefingReadResponse } from "../generated/api/coord-api.ts";
import { isActionableQuestion, isManualChoiceKey, questionOptions } from "./domain-constants.ts";
import { compareSemver, liveProductionInfo, parseVersion } from "./release-cockpit.ts";

export { BRIEFING_SLOTS, type BriefingReadResponse };
export type BriefingSlot = (typeof BRIEFING_SLOTS)[number];
export type EditionKind = "morning" | "midday" | "evening";
export type SlotStatus = "published" | "missed" | "pending" | "none";

export interface BriefingSlotState {
  status: SlotStatus;
  edition_id?: string;
  read?: boolean;
  shipped?: boolean;
  reason?: string;
}

export interface BriefingKpi {
  value: string | number;
  note: string;
  target?: string;
}

export interface BriefingDecisionResolution {
  status: string;
  label: string;
}

export interface BriefingDecision {
  id: string;
  task_id: string;
  pr: number;
  question: string;
  recommendation: string;
  rationale: string;
  impact_if_deferred: string;
  urgency?: string;
  questions_url?: string;
  resolution?: BriefingDecisionResolution | null;
  resolved?: boolean | string | BriefingDecisionResolution | null;
}

export interface LiveQuestionLike {
  ref: string;
  title: string;
  kind: string;
  choices: readonly (readonly [string, string])[];
  refs?: readonly string[];
  prs?: string;
}

export interface LiveHistoryLike {
  ref: string;
  stage: string;
  choice: string;
  note?: string;
  flag?: string | null;
  receiptOnly?: boolean;
  reviewOutcome?: { reference: string; head: string; pr: string; at: number };
  question?: LiveQuestionLike;
}

export interface LiveQuestionsState {
  checked: boolean;
  open: readonly LiveQuestionLike[];
  history: readonly LiveHistoryLike[];
  queuedRefs: readonly string[];
}

export type LiveDecisionStatus = "open" | "queued" | "answered" | "closed";

export interface ReconciledBriefingDecision {
  decision: BriefingDecision;
  liveStatus: LiveDecisionStatus;
  targetRef: string;
  actionable: boolean;
  waitingOnCoordinator: boolean;
  answerLabel?: string;
  stageLabel?: string;
  resolutionStatus?: string;
}

export interface ReconcileBriefingOptions {
  includeExtraOpen?: boolean;
}

export interface ReconciledBriefingDecisions {
  items: ReconciledBriefingDecision[];
  liveOpenCount: number;
  queuedCount: number;
  answeredCount: number;
  closedCount: number;
  extraOpenDecisions: LiveQuestionLike[];
  extraOpenCount: number;
}

export interface BriefingShipped {
  version: string;
  commit: string;
  time_display: string;
  summary: string;
  prs: number[];
}

export interface BriefingMerged {
  pr: number;
  task_id: string;
  category: string;
  title: string;
  time_display: string;
}

export interface BriefingProgress {
  id: string;
  pr: number;
  badge: string;
  tone: string;
  headline: string;
  detail: string;
}

export interface BriefingRisk {
  id: string;
  status: string;
  status_label: string;
  title: string;
  ref: string;
  impact: string;
  mitigation: string;
}

export interface BriefingShiftItem {
  order: number;
  mode: string;
  gate_ref?: string;
  title: string;
  detail: string;
}

export interface BriefingEdition {
  schema_version: string;
  edition_id: string;
  project: string;
  date: string;
  date_display?: string;
  date_short?: string;
  slot: BriefingSlot;
  slot_display?: string;
  edition_kind: EditionKind;
  title: string;
  subtitle: string;
  window: {
    from: string;
    to: string;
    label: string;
  };
  published_at: string;
  published_display?: string;
  published_by?: string;
  next_slot?: {
    slot: string;
    label: string;
    countdown_label: string;
  } | null;
  headline: {
    takeaway: string;
    kpis: {
      live_prod: BriefingKpi;
      merged_since_last: BriefingKpi;
      needs_ok: BriefingKpi;
      at_risk: BriefingKpi;
    };
  };
  release_pulse: {
    live_version: string;
    live_commit: string;
    next_version: string;
    candidate_status: string;
    candidate_label: string;
    ready_pr_count: number;
    summary: string;
  };
  decisions: BriefingDecision[];
  moved: {
    shipped_to_prod: BriefingShipped[];
    merged_ready: BriefingMerged[];
    notable_progress: BriefingProgress[];
  };
  risks: BriefingRisk[];
  next_shift: {
    window_label: string;
    title: string;
    items: BriefingShiftItem[];
  };
  read?: boolean;
  read_at?: number | null;
}

export interface BriefingsDayResponse {
  schema_version: string;
  project: string;
  today_date: string;
  date: string;
  latest_date: string | null;
  prev_date: string | null;
  next_date: string | null;
  unread_today: number;
  slots: Partial<Record<BriefingSlot, BriefingSlotState>>;
  editions: BriefingEdition[];
}

export interface BriefingsCalendarResponse {
  project: string;
  month: string;
  days: Record<string, Partial<Record<BriefingSlot, BriefingSlotState>>>;
}

export interface BriefingSearchMatch {
  edition_id: string;
  date: string;
  date_short?: string;
  slot: BriefingSlot;
  edition_kind: EditionKind;
  title: string;
  takeaway: string;
  live_prod: string;
  merged_count: string;
  shipped_version?: string | null;
  decisions_count: number;
  risks_count: number;
  read?: boolean;
}

export interface BriefingsSearchResponse {
  query: string;
  total: number;
  matches: BriefingSearchMatch[];
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;
const MONTHS_SHORT = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"] as const;
const MONTHS_LONG = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
] as const;

export function slotLabel(slot: BriefingSlot): string {
  if (slot === "06:00") return "Morning";
  if (slot === "12:00") return "Midday";
  return "Evening";
}

export function slotTitle(slot: BriefingSlot): string {
  if (slot === "06:00") return "Morning Briefing";
  if (slot === "12:00") return "Midday Pulse";
  return "Evening Wrap-Up";
}

export function slotDisplay(slot: BriefingSlot): string {
  if (slot === "06:00") return "06:00 AM";
  if (slot === "12:00") return "12:00 PM";
  return "21:00 PM";
}

export function slotKind(slot: BriefingSlot): EditionKind {
  if (slot === "06:00") return "morning";
  if (slot === "12:00") return "midday";
  return "evening";
}

function parseIsoDate(iso: string): { year: number; month: number; day: number } | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  return { year, month, day };
}

export function formatDateDisplay(iso: string): string {
  const parts = parseIsoDate(iso);
  if (!parts) return iso;
  const utc = new Date(Date.UTC(parts.year, parts.month - 1, parts.day));
  const weekday = WEEKDAYS[utc.getUTCDay()];
  const month = MONTHS_SHORT[parts.month - 1];
  return `${weekday}, ${parts.day} ${month} ${parts.year}`;
}

export function formatDateShort(iso: string): string {
  const parts = parseIsoDate(iso);
  if (!parts) return iso;
  const utc = new Date(Date.UTC(parts.year, parts.month - 1, parts.day));
  const weekday = WEEKDAYS[utc.getUTCDay()];
  const month = MONTHS_SHORT[parts.month - 1];
  return `${weekday} ${parts.day} ${month}`;
}

export function monthKeyFromDate(iso: string): string {
  const parts = parseIsoDate(iso);
  if (!parts) return iso.slice(0, 7);
  return `${parts.year}-${String(parts.month).padStart(2, "0")}`;
}

export function formatMonthLabel(monthKey: string): string {
  const match = /^(\d{4})-(\d{2})$/.exec(monthKey);
  if (!match) return monthKey;
  const year = Number(match[1]);
  const month = Number(match[2]);
  if (month < 1 || month > 12) return monthKey;
  return `${MONTHS_LONG[month - 1]} ${year}`;
}

export function shiftMonth(monthKey: string, delta: number): string {
  const match = /^(\d{4})-(\d{2})$/.exec(monthKey);
  if (!match) return monthKey;
  const date = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1 + delta, 1));
  return `${date.getUTCFullYear()}-${String(date.getUTCMonth() + 1).padStart(2, "0")}`;
}

export interface MonthCalendarCell {
  iso: string | null;
  dayNumber: number | null;
}

export function buildMonthGrid(monthKey: string): MonthCalendarCell[] {
  const match = /^(\d{4})-(\d{2})$/.exec(monthKey);
  if (!match) return [];
  const year = Number(match[1]);
  const month = Number(match[2]);
  const firstDay = new Date(Date.UTC(year, month - 1, 1));
  const monStartOffset = (firstDay.getUTCDay() + 6) % 7;
  const daysInMonth = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const cells: MonthCalendarCell[] = [];
  for (let i = 0; i < monStartOffset; i++) {
    cells.push({ iso: null, dayNumber: null });
  }
  for (let d = 1; d <= daysInMonth; d++) {
    const iso = `${year}-${String(month).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
    cells.push({ iso, dayNumber: d });
  }
  return cells;
}

export function formatReadTimestamp(readAt: number | null | undefined): string | null {
  if (!readAt || !Number.isFinite(readAt)) return null;
  const ms = readAt > 1e12 ? readAt : readAt * 1000;
  try {
    const hhmm = new Date(ms).toLocaleTimeString("en-GB", {
      timeZone: "Asia/Bangkok",
      hour: "2-digit",
      minute: "2-digit",
    });
    return `${hhmm} BKK`;
  } catch {
    return null;
  }
}

export function isArchiveDate(date: string, todayDate: string): boolean {
  return Boolean(date && todayDate && date !== todayDate);
}

export function selectSlotForDay(
  day: Pick<BriefingsDayResponse, "editions" | "slots">,
  preferredSlot?: BriefingSlot | null,
): BriefingSlot | null {
  if (preferredSlot) {
    const exact = day.editions.find((e) => e.slot === preferredSlot);
    if (exact) return exact.slot;
    const slotInfo = day.slots[preferredSlot];
    if (slotInfo?.status === "missed") return preferredSlot;
  }
  if (day.editions.length > 0) {
    const sorted = [...day.editions].sort((a, b) => b.slot.localeCompare(a.slot));
    return sorted[0].slot;
  }
  for (const slot of BRIEFING_SLOTS) {
    if (day.slots[slot]?.status === "missed") return slot;
  }
  return null;
}

export function findCatchUpEdition(
  editions: BriefingEdition[],
  missedSlot: BriefingSlot,
): BriefingEdition | null {
  if (editions.length === 0) return null;
  const ascending = [...editions].sort((a, b) => a.slot.localeCompare(b.slot));
  return ascending.find((e) => e.slot > missedSlot) ?? ascending[ascending.length - 1] ?? null;
}

export function openDecisionCount(edition: BriefingEdition, archive: boolean): number {
  if (archive) return 0;
  return edition.decisions.filter((d) => !readStaticResolution(d)).length;
}

function normRef(value: string | null | undefined): string {
  return (value ?? "").trim().toLowerCase();
}

export interface ReconciledBriefingProduction {
  liveVersion: string;
  liveCommit: string;
  liveNote: string;
  nextVersion: string;
  waitingToShip: number;
  reconciled: boolean;
}

export function reconcileBriefingProduction(
  edition: Pick<BriefingEdition, "slot" | "headline" | "release_pulse">,
  live: Pick<Briefings, "production" | "tasks"> | null | undefined,
  options?: { archive?: boolean },
): ReconciledBriefingProduction {
  const frozenRaw = String(edition.headline.kpis.live_prod.value ?? "").trim();
  const frozenVersion = parseVersion(frozenRaw) ? frozenRaw.replace(/^v/i, "") : frozenRaw;
  const frozenNote = edition.headline.kpis.live_prod.note;
  const frozenCommit = edition.release_pulse.live_commit;
  const frozenNext = edition.release_pulse.next_version;
  const frozenReady = edition.release_pulse.ready_pr_count;

  if (options?.archive || !live) {
    return {
      liveVersion: frozenVersion,
      liveCommit: frozenCommit,
      liveNote: frozenNote,
      nextVersion: frozenNext,
      waitingToShip: frozenReady,
      reconciled: false,
    };
  }

  const info = liveProductionInfo(live);
  if (!info.liveVersion) {
    return {
      liveVersion: frozenVersion,
      liveCommit: frozenCommit,
      liveNote: frozenNote,
      nextVersion: info.nextVersion?.version ?? frozenNext,
      waitingToShip: info.waitingToShip,
      reconciled: false,
    };
  }

  const liveSemver = parseVersion(info.liveVersion);
  const frozenSemver = parseVersion(frozenVersion);
  const versionAdvanced =
    Boolean(liveSemver) && (!frozenSemver || compareSemver(liveSemver!, frozenSemver) > 0);
  const versionChanged = info.liveVersion !== frozenVersion;
  const liveCommitShort = info.liveCommit ? info.liveCommit.slice(0, 7) : frozenCommit;
  const reconciled = versionAdvanced || versionChanged;
  const liveNote = reconciled
    ? [liveCommitShort, frozenVersion ? `live now · was ${frozenVersion} at ${edition.slot}` : "live now"]
        .filter(Boolean)
        .join(" · ")
    : frozenNote;

  return {
    liveVersion: info.liveVersion,
    liveCommit: liveCommitShort,
    liveNote,
    nextVersion: info.nextVersion?.version ?? frozenNext,
    waitingToShip: info.waitingToShip,
    reconciled,
  };
}

function formatLiveAnswerLabel(
  question: LiveQuestionLike | undefined,
  choice: string,
  note?: string,
): string {
  if (isManualChoiceKey(choice)) {
    const cleanNote = (note ?? "").trim().replace(/\s+/g, " ");
    if (!cleanNote) return "Manual reply";
    const preview = cleanNote.length > 72 ? `${cleanNote.slice(0, 71).trimEnd()}…` : cleanNote;
    return `Manual reply · ${preview}`;
  }
  const target = normRef(choice);
  const matched = questionOptions(question).find(([key]) => normRef(key) === target);
  if (matched && matched[1].trim()) return matched[1].trim();
  return choice.trim() || "Answered";
}

function formatLiveStageLabel(row: LiveHistoryLike): string {
  const stage = normRef(row.stage);
  if (stage === "verified") return "Verified";
  if (stage === "ack") return "Acknowledged";
  if (stage === "sent") return "Sent";
  if (stage === "sending") return "Sending";
  if (stage === "recorded" || stage === "recording") return "Recorded";
  if (stage === "progress") return "In progress";
  if (stage === "proof") return row.receiptOnly ? "Recorded" : "Evidence ready";
  return "Recorded";
}

function readStaticResolution(decision: BriefingDecision): BriefingDecisionResolution | null {
  if (decision.resolution) {
    return {
      status: decision.resolution.status || "approved",
      label: decision.resolution.label || "Resolved",
    };
  }
  const resolved = decision.resolved;
  if (!resolved) return null;
  if (typeof resolved === "string") {
    return { status: "approved", label: resolved.trim() || "Resolved" };
  }
  if (typeof resolved === "object") {
    return {
      status: resolved.status || "approved",
      label: resolved.label || "Resolved",
    };
  }
  return { status: "approved", label: "Resolved" };
}

export function reconcileBriefingDecisions(
  decisions: readonly BriefingDecision[],
  live: LiveQuestionsState,
  options?: ReconcileBriefingOptions,
): ReconciledBriefingDecisions {
  const queuedSet = new Set(live.queuedRefs.map(normRef).filter(Boolean));
  const nonConflictHistory = live.history.filter((h) => normRef(h.stage) !== "conflict");

  const matchedOpenRefs = new Set<string>();
  const decisionIds = new Set<string>();
  const decisionTaskIds = new Set<string>();

  const items: ReconciledBriefingDecision[] = decisions.map((decision) => {
    const idKey = normRef(decision.id);
    const taskKey = normRef(decision.task_id);
    if (idKey) decisionIds.add(idKey);
    if (taskKey) decisionTaskIds.add(taskKey);

    const exactHistory = idKey
      ? nonConflictHistory.find((h) => normRef(h.ref) === idKey)
      : undefined;
    const exactOpen = idKey ? live.open.find((q) => normRef(q.ref) === idKey) : undefined;
    const taskHistory =
      !exactHistory && taskKey
        ? nonConflictHistory.find((h) => (h.question?.refs ?? []).some((r) => normRef(r) === taskKey))
        : undefined;
    const taskOpen =
      !exactOpen && taskKey
        ? live.open.find((q) => (q.refs ?? []).some((r) => normRef(r) === taskKey))
        : undefined;

    const openMatch = exactOpen ?? taskOpen;
    if (openMatch) {
      const refKey = normRef(openMatch.ref);
      if (refKey) matchedOpenRefs.add(refKey);
    }

    const staticRes = readStaticResolution(decision);

    if (exactHistory || (!exactOpen && taskHistory)) {
      const historyMatch = exactHistory ?? taskHistory!;
      return {
        decision,
        liveStatus: "answered",
        targetRef: historyMatch.ref || decision.id,
        actionable: false,
        waitingOnCoordinator: false,
        answerLabel: formatLiveAnswerLabel(historyMatch.question, historyMatch.choice, historyMatch.note),
        stageLabel: formatLiveStageLabel(historyMatch),
      };
    }

    const openRefKey = openMatch ? normRef(openMatch.ref) : "";
    if ((idKey && queuedSet.has(idKey)) || (openRefKey && queuedSet.has(openRefKey))) {
      const actionable = openMatch ? isActionableQuestion(openMatch) : true;
      return {
        decision,
        liveStatus: "queued",
        targetRef: openMatch?.ref || decision.id,
        actionable,
        waitingOnCoordinator: !actionable,
      };
    }

    if (openMatch) {
      const actionable = isActionableQuestion(openMatch);
      return {
        decision,
        liveStatus: "open",
        targetRef: openMatch.ref || decision.id,
        actionable,
        waitingOnCoordinator: !actionable,
      };
    }

    if (staticRes) {
      return {
        decision,
        liveStatus: "answered",
        targetRef: decision.id,
        actionable: false,
        waitingOnCoordinator: false,
        answerLabel: staticRes.label,
        resolutionStatus: staticRes.status,
      };
    }

    if (live.checked) {
      return {
        decision,
        liveStatus: "closed",
        targetRef: decision.id,
        actionable: false,
        waitingOnCoordinator: false,
      };
    }

    return {
      decision,
      liveStatus: "open",
      targetRef: decision.id,
      actionable: true,
      waitingOnCoordinator: false,
    };
  });

  const includeExtraOpen = options?.includeExtraOpen ?? true;
  const extraOpenDecisions: LiveQuestionLike[] =
    live.checked && includeExtraOpen
      ? live.open.filter((q) => {
          if (!isActionableQuestion(q)) return false;
          const qRef = normRef(q.ref);
          if (qRef && (matchedOpenRefs.has(qRef) || decisionIds.has(qRef) || decisionTaskIds.has(qRef))) {
            return false;
          }
          const qRefs = (q.refs ?? []).map(normRef).filter(Boolean);
          if (qRefs.some((r) => decisionIds.has(r) || decisionTaskIds.has(r))) {
            return false;
          }
          return true;
        })
      : [];

  let liveOpenCount = 0;
  let queuedCount = 0;
  let answeredCount = 0;
  let closedCount = 0;
  for (const item of items) {
    if (item.liveStatus === "open") {
      liveOpenCount++;
    } else if (item.liveStatus === "queued") {
      liveOpenCount++;
      queuedCount++;
    } else if (item.liveStatus === "answered") {
      answeredCount++;
    } else if (item.liveStatus === "closed") {
      closedCount++;
    }
  }

  return {
    items,
    liveOpenCount,
    queuedCount,
    answeredCount,
    closedCount,
    extraOpenDecisions,
    extraOpenCount: extraOpenDecisions.length,
  };
}

export function nextScheduledBangkokSlot(nowMs = Date.now()): { slot: BriefingSlot; label: string } {
  const bkk = new Date(nowMs + BRIEFING_TZ_OFFSET_SECS * 1000);
  const hour = bkk.getUTCHours();
  if (hour < 6) return { slot: "06:00", label: "Today 06:00 BKK (Morning Briefing)" };
  if (hour < 12) return { slot: "12:00", label: "Today 12:00 BKK (Midday Pulse)" };
  if (hour < 21) return { slot: "21:00", label: "Today 21:00 BKK (Evening Wrap-Up)" };
  return { slot: "06:00", label: "Tomorrow 06:00 BKK (Morning Briefing)" };
}

export function editionToMarkdown(
  edition: BriefingEdition,
  projectLabel?: string,
  reconciled?: ReconciledBriefingDecisions,
  reconciledProd?: ReconciledBriefingProduction,
): string {
  const dateDisplay = edition.date_display || formatDateDisplay(edition.date);
  const headingProject = projectLabel || edition.project;
  const openCount = reconciled
    ? reconciled.liveOpenCount + reconciled.extraOpenCount
    : edition.decisions.filter((d) => !readStaticResolution(d)).length;
  const liveProdValue = reconciledProd ? reconciledProd.liveVersion : edition.headline.kpis.live_prod.value;
  const liveProdNote = reconciledProd ? reconciledProd.liveNote : edition.headline.kpis.live_prod.note;
  const prTag = (pr: number | null | undefined) => (pr && Number(pr) > 0 ? ` (#${pr})` : "");
  const decisionLines =
    reconciled && reconciled.items.length > 0
      ? reconciled.items.map((item) => {
          const d = item.decision;
          if (item.liveStatus === "answered") {
            return `- **${d.question}**${prTag(d.pr)} — Answered: ${item.answerLabel ?? "Resolved"}`;
          }
          if (item.liveStatus === "closed") {
            return `- **${d.question}**${prTag(d.pr)} — Resolved`;
          }
          if (item.liveStatus === "queued") {
            return `- **${d.question}**${prTag(d.pr)} — Queued to send`;
          }
          return `- **${d.question}**${prTag(d.pr)} — Main recommends ${d.recommendation}`;
        })
      : edition.decisions.length > 0
        ? edition.decisions.map((d) => {
            const res = readStaticResolution(d);
            return `- **${d.question}**${prTag(d.pr)} — ${res ? res.label : "Main recommends " + d.recommendation}`;
          })
        : ["- Nothing waiting on you."];
  const lines = [
    `# ${headingProject} — ${edition.title} (${edition.slot} BKK · ${dateDisplay})`,
    `_${edition.subtitle} · ${edition.window.label}_`,
    "",
    `> ${edition.headline.takeaway}`,
    "",
    `- **Live in prod:** ${liveProdValue} (${liveProdNote})`,
    `- **Merged since last:** ${edition.headline.kpis.merged_since_last.value} (${edition.headline.kpis.merged_since_last.note})`,
    `- **Needs OK:** ${openCount}`,
    `- **At risk / Held:** ${edition.headline.kpis.at_risk.value}`,
    "",
    "## Decisions",
    ...decisionLines,
    "",
    "## What Moved Since Last Summary",
    ...edition.moved.shipped_to_prod.map(
      (s) => `- **Shipped v${s.version}** (${s.commit}, ${s.time_display}): ${s.summary}`,
    ),
    ...edition.moved.merged_ready.map((m) => `- **Merged #${m.pr}** (${m.task_id}): ${m.title}`),
    ...edition.moved.notable_progress.map((n) => `- **${n.badge}:** ${n.headline}`),
    "",
    "## Risks, Drops & Holds",
    ...(edition.risks.length > 0
      ? edition.risks.map((r) => `- **[${r.status_label}] ${r.title}** (${r.ref}) — ${r.mitigation}`)
      : ["- None."]),
    "",
    `## ${edition.next_shift.title} (${edition.next_shift.window_label})`,
    ...edition.next_shift.items.map((item) => `${item.order}. ${item.title} — ${item.detail}`),
  ];
  return lines.join("\n");
}
