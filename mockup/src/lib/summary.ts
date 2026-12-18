export const BRIEFING_SLOTS = ["06:00", "12:00", "21:00"] as const;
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

export interface BriefingReadResponse {
  edition_id: string;
  read: boolean;
  read_at: number | null;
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
  return edition.decisions.filter((d) => !d.resolution).length;
}

export function nextScheduledBangkokSlot(nowMs = Date.now()): { slot: BriefingSlot; label: string } {
  const bkk = new Date(nowMs + 7 * 3600 * 1000);
  const hour = bkk.getUTCHours();
  if (hour < 6) return { slot: "06:00", label: "Today 06:00 BKK (Morning Briefing)" };
  if (hour < 12) return { slot: "12:00", label: "Today 12:00 BKK (Midday Pulse)" };
  if (hour < 21) return { slot: "21:00", label: "Today 21:00 BKK (Evening Wrap-Up)" };
  return { slot: "06:00", label: "Tomorrow 06:00 BKK (Morning Briefing)" };
}

export function editionToMarkdown(edition: BriefingEdition, projectLabel?: string): string {
  const dateDisplay = edition.date_display || formatDateDisplay(edition.date);
  const headingProject = projectLabel || edition.project;
  const openCount = edition.decisions.filter((d) => !d.resolution).length;
  const lines = [
    `# ${headingProject} — ${edition.title} (${edition.slot} BKK · ${dateDisplay})`,
    `_${edition.subtitle} · ${edition.window.label}_`,
    "",
    `> ${edition.headline.takeaway}`,
    "",
    `- **Live in prod:** ${edition.headline.kpis.live_prod.value} (${edition.headline.kpis.live_prod.note})`,
    `- **Merged since last:** ${edition.headline.kpis.merged_since_last.value} (${edition.headline.kpis.merged_since_last.note})`,
    `- **Needs OK:** ${openCount}`,
    `- **At risk / Held:** ${edition.headline.kpis.at_risk.value}`,
    "",
    "## Decisions",
    ...(edition.decisions.length > 0
      ? edition.decisions.map(
          (d) =>
            `- **${d.question}** (#${d.pr}) — ${d.resolution ? d.resolution.label : "Main recommends " + d.recommendation}`,
        )
      : ["- Nothing waiting on you."]),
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
