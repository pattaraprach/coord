/*
 * Synthetic fixtures only. Every name, host, ID and message below is invented
 * to exercise the cases in docs/architecture/current/lifecycle.md.
 * "Now" is Tuesday 07:42; the owner last acknowledged report 4 at 22:40 Monday.
 */

export type Signal = "attention" | "blocked" | "exception" | "progress" | "settled";

export type DeliverableStatus =
  | "verified"
  | "waived"
  | "in-progress"
  | "missing"
  | "failed"
  | "not-started";

export interface Deliverable {
  id: string;
  name: string;
  criterion: string;
  status: DeliverableStatus;
  proof?: string;
}

export interface Evidence {
  id: string;
  label: string;
  subject: string;
  version: string;
  result: "pass" | "fail" | "missing" | "pending";
  at: string;
  note?: string;
}

export interface DecisionOption {
  id: string;
  label: string;
  consequence: string;
  /** Safe means: no scope change, reversible, grants no new authority. */
  safe: boolean;
  scopeChange: boolean;
  /** Item state after this answer is recorded. */
  outcome: { signal: Signal; headline: string; nextActor: string; nextAction: string; nextCheck: string };
}

export interface Decision {
  question: string;
  subject: string;
  context: string;
  options: DecisionOption[];
}

export interface HistoryEntry {
  at: string;
  actor: string;
  text: string;
  kind: "capture" | "change" | "check" | "decision" | "report" | "exception";
  overnight?: boolean;
}

export type ItemKind = "request" | "receipt" | "source";

export interface Item {
  id: string;
  kind: ItemKind;
  title: string;
  signal: Signal;
  headline: string;
  /** Plain-English answer to "why is this not moving?" */
  stuck?: { condition: string; detail: string; since: string };
  nextActor: string;
  nextAction: string;
  nextCheck: string;
  checkDue: boolean;
  changedOvernight: boolean;
  changeNote?: string;
  queuedAt: string;
  revision?: number;
  original?: string;
  amendments?: string[];
  deliverables: Deliverable[];
  evidence: Evidence[];
  decision?: Decision;
  host?: string;
  history: HistoryEntry[];
}

export interface Reservation {
  item: string;
  label: string;
  state: "running" | "silent" | "held";
  resumeOn?: string;
}

export interface Host {
  id: string;
  name: string;
  role: string;
  slots: number;
  reserved: Reservation[];
  heartbeat: string;
  health: "healthy" | "degraded" | "offline";
  note: string;
}

export interface Report {
  id: number;
  at: string;
  delivery: "delivered" | "failed" | "retrying";
  acknowledged: boolean;
  summary: string;
}

export const NOW_LABEL = "Tue 15 Dec · 07:42";

export const items: Item[] = [
  {
    id: "REQ-0412",
    kind: "request",
    title: "Checkout redesign",
    signal: "attention",
    headline: "The new preview needs your approval.",
    stuck: {
      condition: "Implementation is held on an unapproved version",
      detail:
        "You approved preview B v2. A worker switched to v3 at 03:18, so implementation is on hold.",
      since: "03:18",
    },
    nextActor: "You",
    nextAction: "Choose which version to build",
    nextCheck: "When you answer",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Substitution blocked at 03:18",
    queuedAt: "Thu 10 Dec 09:05",
    revision: 2,
    original:
      "Give me three mockups, compare them, measure the current flow, build the design I approve and measure it again.",
    amendments: ["Rev 2 · Also check keyboard access in the comparison."],
    deliverables: [
      { id: "D1", name: "Three previews", criterion: "3 distinct previews of checkout", status: "verified", proof: "EV-301" },
      { id: "D2", name: "Comparison", criterion: "Side-by-side incl. keyboard access (rev 2)", status: "verified", proof: "EV-305" },
      { id: "D3", name: "Baseline measurement", criterion: "Checkout p75 on staging, current flow", status: "verified", proof: "EV-309" },
      { id: "D4", name: "Implementation of approved design", criterion: "Matches approved preview B v2", status: "in-progress" },
      { id: "D5", name: "Second measurement", criterion: "Same benchmark after implementation", status: "not-started" },
    ],
    evidence: [
      { id: "EV-301", label: "Previews A, B, C", subject: "previews", version: "B v2", result: "pass", at: "Fri 14:20" },
      { id: "EV-305", label: "Comparison incl. keyboard pass", subject: "comparison", version: "rev 2", result: "pass", at: "Sat 11:02" },
      { id: "EV-309", label: "Baseline p75 = 2.84 s", subject: "staging checkout", version: "main@7c1e", result: "pass", at: "Sun 18:40" },
      { id: "EV-318", label: "Preview B v3 published", subject: "preview B", version: "v3", result: "pending", at: "03:18", note: "No approval covers this version" },
    ],
    decision: {
      question: "Which version should we build?",
      subject: "Preview B · approval recorded Sat 11:40 for v2 under revision 2",
      context:
        "Version 3 moves the promo field and changes the order summary. Only v2 passed the keyboard check.",
      options: [
        {
          id: "keep-v2",
          label: "Keep the approved version (v2)",
          consequence:
            "Implementation continues against v2 with no scope change. v3 stays on file, unapproved. Nothing already proven needs to run again.",
          safe: true,
          scopeChange: false,
          outcome: {
            signal: "progress",
            headline: "Implementing approved preview B v2",
            nextActor: "Worker · w-ui-2",
            nextAction: "Resume implementation against B v2",
            nextCheck: "09:30 today",
          },
        },
        {
          id: "review-v3",
          label: "Review v3 before continuing",
          consequence:
            "Implementation pauses until you approve v3. The comparison and keyboard check must run again on v3 before approval can count.",
          safe: false,
          scopeChange: false,
          outcome: {
            signal: "blocked",
            headline: "Waiting for comparison of B v3",
            nextActor: "Worker · w-ui-2",
            nextAction: "Re-run comparison and keyboard check on B v3",
            nextCheck: "12:00 today",
          },
        },
      ],
    },
    host: "studio-1",
    history: [
      { at: "Thu 09:05", actor: "Coord", text: "Receipt RCP-2190 captured; request opened with 5 deliverables", kind: "capture" },
      { at: "Fri 16:12", actor: "You", text: "Amended: also check keyboard access → revision 2", kind: "change" },
      { at: "Sat 11:40", actor: "You", text: "Approved preview B v2 against revision 2", kind: "decision" },
      { at: "03:18", actor: "w-ui-2", text: "Published preview B v3 and retargeted implementation", kind: "change", overnight: true },
      { at: "03:18", actor: "Coord", text: "Blocked substitution: approval covers v2 only", kind: "exception", overnight: true },
    ],
  },
  {
    id: "REQ-0407",
    kind: "request",
    title: "Billing export migration",
    signal: "attention",
    headline: "The change merged. Staging is still unverified.",
    stuck: {
      condition: "Waiting on “schema migration applied on staging”",
      detail:
        "At 02:14 a worker said the migration landed. The bridge forwarded that message and removed the original. Coord kept the event and linked it to this dependency, but the event proves a merge, not that staging applied the migration.",
      since: "02:14",
    },
    nextActor: "You",
    nextAction: "Choose how to reconcile the wait",
    nextCheck: "06:00 due check fired · overdue",
    checkDue: true,
    changedOvernight: true,
    changeNote: "Linked event EVT-88412 to dependency",
    queuedAt: "Mon 7 Dec 10:30",
    revision: 1,
    original: "Move billing export onto the new invoice schema once the migration is in.",
    deliverables: [
      { id: "D1", name: "Export on new schema", criterion: "Export reads invoices_v2 on staging", status: "not-started" },
      { id: "D2", name: "Parity check", criterion: "Row-for-row parity on 3 fixture months", status: "not-started" },
    ],
    evidence: [
      { id: "EV-290", label: "Migration merged to main", subject: "schema PR", version: "main@b41d", result: "pass", at: "02:14" },
      { id: "EV-291", label: "Migration applied on staging", subject: "staging db", version: "—", result: "missing", at: "—", note: "No staging check has run yet" },
    ],
    decision: {
      question: "How should we verify the migration?",
      subject: "Dependency DEP-3 · “schema migration applied on staging”",
      context:
        "Linked event EVT-88412 (02:14) shows a merge to main. The dependency asks for the migration applied on staging. Software can check staging in about 4 minutes.",
      options: [
        {
          id: "check-staging",
          label: "Run the staging check, then release if it passes",
          consequence:
            "Coord checks staging and releases the work item only if the migration is applied. No requirement changes; the item keeps its 7 Dec queue place.",
          safe: true,
          scopeChange: false,
          outcome: {
            signal: "progress",
            headline: "Staging check running; release follows a pass",
            nextActor: "Coord",
            nextAction: "Verify migration on staging, then release",
            nextCheck: "07:50 today",
          },
        },
        {
          id: "accept-merge",
          label: "Accept the merge as enough",
          consequence:
            "Waives “applied on staging” for revision 1 and releases work now. This is a waiver under your authority and is recorded as one.",
          safe: false,
          scopeChange: true,
          outcome: {
            signal: "progress",
            headline: "Released on your waiver of the staging condition",
            nextActor: "Worker · w-data-1",
            nextAction: "Start export migration",
            nextCheck: "10:00 today",
          },
        },
        {
          id: "keep-waiting",
          label: "Keep waiting and check again at 09:30",
          consequence: "Nothing is released. The next due check runs at 09:30 and escalates if the condition is still unproven.",
          safe: true,
          scopeChange: false,
          outcome: {
            signal: "blocked",
            headline: "Waiting on migration applied on staging",
            nextActor: "Coord",
            nextAction: "Re-check staging",
            nextCheck: "09:30 today",
          },
        },
      ],
    },
    history: [
      { at: "Mon 10:30", actor: "Coord", text: "Request opened; work item WI-77 waits on DEP-3", kind: "capture" },
      { at: "02:14", actor: "bridge·chat", text: "Forwarded “migration landed” and removed the original", kind: "capture", overnight: true },
      { at: "02:14", actor: "Coord", text: "Retained event EVT-88412 and linked it to DEP-3", kind: "change", overnight: true },
      { at: "06:00", actor: "Coord", text: "Due check: merge proven, staging unproven, escalated to you", kind: "check", overnight: true },
    ],
  },
  {
    id: "RCP-2231",
    kind: "receipt",
    title: "Mobile mockups",
    signal: "attention",
    headline: "What does “that other thing” refer to?",
    stuck: {
      condition: "One part of this message has no disposition",
      detail:
        "The mobile requirement was saved as revision 3 of REQ-0412. “Check that other thing” could mean the export delay (REQ-0415) or the keyboard check. It stays visible here until you clarify.",
      since: "23:52",
    },
    nextActor: "You",
    nextAction: "Say what “that other thing” refers to",
    nextCheck: "In triage until answered",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Captured at 23:52, partly interpreted",
    queuedAt: "Mon 14 Dec 23:52",
    original: "Make a mobile version too and check that other thing.",
    deliverables: [
      { id: "P1", name: "Mobile version", criterion: "Added to REQ-0412 as revision 3 (proposed)", status: "in-progress" },
      { id: "P2", name: "“Check that other thing”", criterion: "Unresolved", status: "missing" },
    ],
    evidence: [],
    decision: {
      question: "What does “check that other thing” refer to?",
      subject: "Receipt RCP-2231 · part 2 of 2",
      context: "The interpreter proposed two readings. Neither can be applied without your answer.",
      options: [
        {
          id: "export",
          label: "The export delay investigation (REQ-0415)",
          consequence: "Adds a check request to REQ-0415. Its current work keeps running.",
          safe: true,
          scopeChange: true,
          outcome: {
            signal: "settled",
            headline: "Both parts have a disposition",
            nextActor: "—",
            nextAction: "No action; linked to REQ-0415",
            nextCheck: "—",
          },
        },
        {
          id: "keyboard",
          label: "Keyboard access on the mobile version",
          consequence: "Adds a keyboard criterion to the proposed revision 3 of REQ-0412.",
          safe: true,
          scopeChange: true,
          outcome: {
            signal: "settled",
            headline: "Both parts have a disposition",
            nextActor: "—",
            nextAction: "No action; linked to REQ-0412 rev 3",
            nextCheck: "—",
          },
        },
        {
          id: "no-work",
          label: "Nothing, it needs no work",
          consequence: "Records a no-work disposition with you as the actor. Nothing new is queued.",
          safe: true,
          scopeChange: false,
          outcome: {
            signal: "settled",
            headline: "Part 2 closed as no work by you",
            nextActor: "—",
            nextAction: "No action",
            nextCheck: "—",
          },
        },
      ],
    },
    history: [
      { at: "23:52", actor: "Coord", text: "Receipt RCP-2231 captured from chat", kind: "capture", overnight: true },
      { at: "23:53", actor: "Interpreter", text: "Proposed: part 1 amends REQ-0412; part 2 ambiguous", kind: "change", overnight: true },
    ],
  },
  {
    id: "REQ-0402",
    kind: "request",
    title: "Search performance",
    signal: "blocked",
    headline: "The follow-up benchmark is missing.",
    stuck: {
      condition: "Benchmark attempt silent for 5 h on gpu-1",
      detail:
        "Implementation merged and passed review. The second benchmark started at 02:31 on gpu-1. The host heartbeat is healthy but the attempt has reported no progress since 02:40. A merged change cannot supply a benchmark.",
      since: "02:40",
    },
    nextActor: "Coord",
    nextAction: "Reconcile the silent attempt; relaunch if confirmed dead",
    nextCheck: "07:45 today",
    checkDue: true,
    changedOvernight: true,
    changeNote: "Implementation merged 01:58",
    queuedAt: "Wed 9 Dec 14:00",
    revision: 1,
    original: "Add a result cache to search and show me before and after p95.",
    deliverables: [
      { id: "D1", name: "Baseline benchmark", criterion: "p95 on fixture corpus, before", status: "verified", proof: "EV-270" },
      { id: "D2", name: "Cache implementation", criterion: "Merged with passing CI", status: "verified", proof: "EV-282" },
      { id: "D3", name: "Second benchmark", criterion: "Same corpus and host class, after", status: "missing" },
    ],
    evidence: [
      { id: "EV-270", label: "Baseline p95 = 412 ms", subject: "search", version: "main@19aa", result: "pass", at: "Thu 15:10" },
      { id: "EV-282", label: "Cache merged, CI green", subject: "search", version: "main@e02f", result: "pass", at: "01:58" },
      { id: "EV-283", label: "Second benchmark", subject: "search", version: "main@e02f", result: "missing", at: "—", note: "Attempt A-2 silent since 02:40" },
    ],
    host: "gpu-1",
    history: [
      { at: "Wed 14:00", actor: "Coord", text: "Request opened with 3 deliverables", kind: "capture" },
      { at: "01:58", actor: "w-core-3", text: "Cache merged to main", kind: "change", overnight: true },
      { at: "02:31", actor: "Coord", text: "Benchmark attempt A-2 leased on gpu-1", kind: "check", overnight: true },
      { at: "02:40", actor: "w-bench", text: "Last progress: warming corpus (31%)", kind: "check", overnight: true },
      { at: "06:45", actor: "Coord", text: "Host heartbeat OK, attempt silent; reconciliation scheduled", kind: "exception", overnight: true },
    ],
  },
  {
    id: "REQ-0411",
    kind: "request",
    title: "Onboarding copy",
    signal: "blocked",
    headline: "Eligible now, waiting for a slot on mini-1",
    stuck: {
      condition: "No free capacity on a matching host",
      detail:
        "The prerequisite (copy review) passed at 04:05 and the work item became eligible. Both slots on mini-1 are reserved. It keeps its 8 Dec queue place and is next in line.",
      since: "04:05",
    },
    nextActor: "Coord",
    nextAction: "Launch when a mini-1 slot frees",
    nextCheck: "08:15 today",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Became eligible at 04:05",
    queuedAt: "Tue 8 Dec 11:20",
    revision: 1,
    original: "Use the warmer onboarding copy we picked and ship it to staging.",
    deliverables: [
      { id: "D1", name: "Copy applied", criterion: "Strings match approved variant 2", status: "not-started" },
      { id: "D2", name: "Staging deploy", criterion: "Deployed to staging with smoke pass", status: "not-started" },
    ],
    evidence: [{ id: "EV-260", label: "Copy review passed", subject: "copy v2", version: "v2", result: "pass", at: "04:05" }],
    host: "mini-1",
    history: [
      { at: "Tue 11:20", actor: "Coord", text: "Request opened", kind: "capture" },
      { at: "04:05", actor: "Coord", text: "Prerequisite passed; WI-81 eligible, no capacity", kind: "check", overnight: true },
    ],
  },
  {
    id: "SRC-chat",
    kind: "source",
    title: "Chat sync interrupted",
    signal: "exception",
    headline: "Messages after 03:12 may be missing.",
    stuck: {
      condition: "Coord cannot confirm capture after 03:12",
      detail:
        "The chat bridge last confirmed position 48,211 at 03:12. Coverage is incomplete until it catches up, even if every recorded request is fulfilled. Independent work keeps running.",
      since: "03:12",
    },
    nextActor: "Coord",
    nextAction: "Retry the bridge every 15 min; escalate to you at 09:12",
    nextCheck: "07:45 today",
    checkDue: true,
    changedOvernight: true,
    changeNote: "Stale since 03:12",
    queuedAt: "—",
    deliverables: [],
    evidence: [
      { id: "EV-SRC1", label: "Last confirmed position 48,211", subject: "chat bridge", version: "—", result: "pass", at: "03:12" },
      { id: "EV-SRC2", label: "Positions after 48,211", subject: "chat bridge", version: "—", result: "missing", at: "—" },
    ],
    history: [
      { at: "03:12", actor: "bridge·chat", text: "Last confirmed delivery", kind: "capture", overnight: true },
      { at: "03:42", actor: "Coord", text: "Marked source stale; overview flags incomplete coverage", kind: "exception", overnight: true },
    ],
  },
  {
    id: "REQ-0396",
    kind: "request",
    title: "Settings accessibility audit",
    host: "studio-1",
    signal: "exception",
    headline: "The screen reader audit is required again.",
    stuck: {
      condition: "Screen-reader audit has no evidence and no waiver",
      detail:
        "You revoked the waiver at 23:05. Report 4 said this request was fulfilled, so a correction is queued for the next report. The earlier finding is kept in history.",
      since: "23:05",
    },
    nextActor: "Worker · w-ui-1",
    nextAction: "Run the screen-reader audit",
    nextCheck: "11:00 today",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Correction queued for report 5",
    queuedAt: "Fri 4 Dec 08:45",
    revision: 1,
    original: "Audit the settings page for accessibility and fix what you find.",
    deliverables: [
      { id: "D1", name: "Keyboard audit", criterion: "All controls reachable", status: "verified", proof: "EV-240" },
      { id: "D2", name: "Screen-reader audit", criterion: "VoiceOver pass on 6 flows", status: "missing" },
    ],
    evidence: [
      { id: "EV-240", label: "Keyboard audit pass", subject: "settings", version: "main@4a0c", result: "pass", at: "Sat 10:15" },
      { id: "EV-241", label: "Screen-reader audit", subject: "settings", version: "—", result: "missing", at: "—", note: "Waiver W-12 revoked 23:05" },
    ],
    history: [
      { at: "Sun 19:00", actor: "You", text: "Waived screen-reader audit for revision 1 (W-12)", kind: "decision" },
      { at: "Sun 19:01", actor: "Coord", text: "Fulfilled; included in report 4", kind: "report" },
      { at: "23:05", actor: "You", text: "Revoked waiver W-12", kind: "decision", overnight: true },
      { at: "23:05", actor: "Coord", text: "Reopened; correction queued for report 5", kind: "exception", overnight: true },
    ],
  },
  {
    id: "REQ-0415",
    kind: "request",
    title: "Investigate export delay",
    signal: "progress",
    headline: "Profiling run 2 of 3 complete",
    nextActor: "Worker · w-data-2",
    nextAction: "Finish profiling run 3",
    nextCheck: "09:10 today",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Run 2 finished 05:20",
    queuedAt: "Fri 11 Dec 16:40",
    revision: 1,
    original: "Separately, investigate the export delay.",
    deliverables: [
      { id: "D1", name: "Root cause write-up", criterion: "Cause named with reproduction", status: "in-progress" },
    ],
    evidence: [
      { id: "EV-330", label: "Profile run 1", subject: "export job", version: "main@b41d", result: "pass", at: "Sat 21:00" },
      { id: "EV-331", label: "Profile run 2", subject: "export job", version: "main@b41d", result: "pass", at: "05:20" },
    ],
    host: "studio-2",
    history: [
      { at: "Fri 16:40", actor: "Coord", text: "Split from RCP-2190 as its own request", kind: "capture" },
      { at: "05:20", actor: "w-data-2", text: "Profile run 2 complete", kind: "check", overnight: true },
    ],
  },
  {
    id: "REQ-0398",
    kind: "request",
    title: "Release notes for 4.2",
    signal: "progress",
    headline: "Complete. Retrying report delivery.",
    nextActor: "Coord",
    nextAction: "Retry report delivery (no re-run of checks)",
    nextCheck: "08:20 today",
    checkDue: false,
    changedOvernight: true,
    changeNote: "Fulfilled 01:12",
    queuedAt: "Thu 3 Dec 13:00",
    revision: 1,
    original: "Draft release notes for 4.2 and run the link check.",
    deliverables: [
      { id: "D1", name: "Release notes draft", criterion: "Covers all 4.2 changes", status: "verified", proof: "EV-210" },
      { id: "D2", name: "Link check", criterion: "No broken links", status: "verified", proof: "EV-211" },
    ],
    evidence: [
      { id: "EV-210", label: "Draft covers 14 changes", subject: "notes", version: "v3", result: "pass", at: "00:50" },
      { id: "EV-211", label: "Link check, 0 broken", subject: "notes", version: "v3", result: "pass", at: "01:12" },
    ],
    history: [
      { at: "01:12", actor: "Coord", text: "Fulfilled: both deliverables verified", kind: "check", overnight: true },
      { at: "07:00", actor: "Coord", text: "Report 5 delivery failed (mail relay timeout)", kind: "report", overnight: true },
    ],
  },
  {
    id: "REQ-0390",
    kind: "request",
    title: "Invoice PDF redesign",
    signal: "settled",
    headline: "Cancelled. Drafts saved.",
    nextActor: "—",
    nextAction: "None",
    nextCheck: "—",
    checkDue: false,
    changedOvernight: false,
    queuedAt: "Mon 30 Nov 10:00",
    revision: 1,
    original: "Redesign the invoice PDF to match the new brand.",
    deliverables: [
      { id: "D1", name: "PDF template", criterion: "Matches brand sheet", status: "in-progress" },
    ],
    evidence: [{ id: "EV-190", label: "Draft template v1", subject: "invoice pdf", version: "v1", result: "pending", at: "Fri 12:00" }],
    history: [{ at: "Sat 09:30", actor: "You", text: "Cancelled: brand sheet is changing again", kind: "decision" }],
  },
];

export const hosts: Host[] = [
  {
    id: "studio-1",
    name: "studio-1",
    role: "UI and build",
    slots: 4,
    reserved: [
      { item: "REQ-0412", label: "Implementation", state: "held", resumeOn: "keep-v2" },
      { item: "REQ-0396", label: "A11y audit", state: "running" },
    ],
    heartbeat: "12 s ago",
    health: "healthy",
    note: "2 slots free",
  },
  {
    id: "studio-2",
    name: "studio-2",
    role: "Data and profiling",
    slots: 3,
    reserved: [{ item: "REQ-0415", label: "Profiling run 3", state: "running" }],
    heartbeat: "8 s ago",
    health: "healthy",
    note: "2 slots free",
  },
  {
    id: "mini-1",
    name: "mini-1",
    role: "Staging deploys",
    slots: 2,
    reserved: [
      { item: "—", label: "Nightly smoke", state: "running" },
      { item: "—", label: "Docs preview", state: "running" },
    ],
    heartbeat: "21 s ago",
    health: "healthy",
    note: "Full · REQ-0411 next in line",
  },
  {
    id: "gpu-1",
    name: "gpu-1",
    role: "Benchmarks",
    slots: 1,
    reserved: [{ item: "REQ-0402", label: "Benchmark A-2 · silent 5 h", state: "silent" }],
    heartbeat: "5 s ago",
    health: "degraded",
    note: "Host healthy · task not progressing",
  },
  {
    id: "air-1",
    name: "air-1",
    role: "Spare",
    slots: 2,
    reserved: [],
    heartbeat: "4 h ago",
    health: "offline",
    note: "Lid closed at 03:30 · no leases",
  },
];

export const reports: Report[] = [
  { id: 4, at: "Mon 22:40", delivery: "delivered", acknowledged: true, summary: "6 open requests, 1 fulfilled" },
  { id: 5, at: "Tue 07:00", delivery: "retrying", acknowledged: false, summary: "9 overnight changes, 3 need you" },
];

export const modelStatus = {
  available: 2,
  total: 3,
  note: "Interpreter model B unavailable since 05:10. Deterministic work continues; only new ambiguous intake waits.",
};
