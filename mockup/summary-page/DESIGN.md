# Scheduled Owner Summary Page — Design & Publishing Spec

## 1. Design Rationale

The Scheduled Owner Summary Page gives the project owner a **30-second, single-viewport executive check-in** published by Main Coordinator three times daily in `Asia/Bangkok (+07:00)`:

| Edition | Slot (BKK) | Window Covered | Owner Question Answered |
|---|---|---|---|
| **Morning Briefing** | `06:00` | Yesterday `21:00` → `06:00` | What shipped or auto-repaired while I slept, and what needs my nod over coffee? |
| **Midday Pulse** | `12:00` | Today `06:00` → `12:00` | What moved this morning, is today's release candidate ready, and is anything stuck? |
| **Evening Wrap-Up** | `21:00` | Today `12:00` → `21:00` | What landed in production today, what blocks overnight workers, and what runs while I sleep? |

### Layout & Experience Principles
- **Zero long scroll on desktop (`<= 1,100 px` height at `1440×960`):** Rather than stacking 5 tall cards vertically beside a narrow sidebar rail, the page uses Coord's full `1360px` container width with a **compact 2-row executive grid**:
  - **Top Sticky Bar (`~48px`):** Brand breadcrumb + **Multi-Day Date Navigator** (`←` | `Fri, 17 Apr 2026 ▾` | `→` + `Today`) + **3-Slot Switcher** (`06:00 | 12:00 | 21:00`) for the selected day + `Copy MD`, `Print`, `Theme`.
  - **Row 1 — Full-Width Executive Headline Card:** 1-line edition metadata + `Mark read`, crisp 1–2 sentence plain-English takeaway, and a slim horizontal **4-KPI bar** (`Live in prod`, `Merged since last`, `Needs your OK`, `At risk / Held`).
  - **Row 2 — Balanced 2-Column Executive Grid (`>= 1024px`):**
    - **Left column (`0.94fr`):** `Needs your decision` (0–3 tight cards; collapses to a 1-line green bar when empty; past-day decisions render as read-only resolved records) + `Risks, drops & holds` right below.
    - **Right column (`1.06fr`):** `What moved since last summary` (inline release trajectory, `Shipped to production`, single-line `Merged & ready` rows, native `<details>` `Notable progress`) + `Next shift plan` right below.
- **First-class multi-day archive browsing:** Any past day's summaries are 1 click away via the header `← / →` date stepper or the **History & Calendar Drawer** (`Fri, 17 Apr 2026 ▾`):
  - **Mini Month Calendar** showing 3 tiny status pips (`06 / 12 / 21`) per day (`published`, `shipped`, `missed`).
  - **Instant Search** across all past summaries by keyword, release version (e.g. `0.26.2`), or PR number (e.g. `#3015`).
  - **Chronological past-editions list** with date, slot, 2-line takeaway preview, and KPI chips.
  - **Explicit archive guardrails:** Browsing any past date displays a clear `Viewing archive · <date>` banner + `Back to today` button, and locks historical decisions to read-only resolution badges (`Approved on 16 Apr · 21:14 BKK`) so old items can never be mistaken for live pending actions.
- **Strict delta-only reporting (zero repetition):** Each edition covers only what changed since the previous published slot. If a slot is missed (e.g. host reboot), the next published edition widens `window.from` to the last published slot so nothing is dropped.
- **Phone-first responsiveness (`390×844`):** Collapses cleanly to a tight single column, `2×2` KPI chips, full-width mobile Date Navigator + Slot Switcher, and zero horizontal overflow.

---

## 2. Visual Language & Token Map (Native to Coord Owner Board)

All tokens mirror [`mockup/src/index.css`](../src/index.css) and [`mockup/src/appearance/skins.css`](../src/appearance/skins.css) with zero external CDN dependencies.

| Role | CSS Token | Studio (Light) | Midnight (Dark) | Usage |
|---|---|---|---|---|
| Canvas wall | `--canvas` | `#eff1f5` | `#0e1018` | Page background behind `.coord-panel` cards |
| Card surface | `--background` | `#ffffff` | `#1b1e2c` | Panels, top bar, active switcher tab |
| Primary ink | `--foreground` | `#191e2b` | `#f0f2fe` | Headlines, titles, metric values |
| Secondary ink | `--muted-foreground` | `#586276` | `#b0b6cb` | Timestamps, rationales, captions |
| Brand accent | `--brand` / `--on-brand` | `#384dba` / `#ffffff` | `#b2a0ff` / `#1f1541` | Primary `Approve` CTA, selected calendar day, focus ring |
| Hairline border | `--border` | `color-mix(fg 13%, bg)` | `color-mix(fg 14%, bg)` | Panel edges, dividers, chip outlines |
| Progress / Live | `--progress` / `--progress-ink` | `oklch(0.56 0.11 165)` / `oklch(0.37 0.09 165)` | `#4ddbb3` / `#78edc5` | Shipped releases, auto-repairs, clear state |
| Attention / Hold | `--attention` / `--attention-ink` | `oklch(0.6 0.15 62)` / `oklch(0.42 0.12 52)` | `#ffbc60` / `#ffce86` | Owner decisions, holds, missed slots |
| Blocked / Info | `--blocked` / `--blocked-ink` | `oklch(0.52 0.13 285)` / `oklch(0.40 0.13 285)` | `#c5a9ff` / `#dac6ff` | Evening badge, rebasing/staging context |
| Exception / Risk | `--exception` / `--exception-ink` | `oklch(0.57 0.19 32)` / `oklch(0.44 0.17 30)` | `#ff787f` / `#ffaba5` | Host pressure, CI failures, deferred gates |
| Panel geometry | `--corner` / `--radius` | `14px` / `8px` | `12px` / `8px` | Concentric radii on panels and controls |

Typography uses Coord's system sans stack (`-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif`) with `font-feature-settings: "ss01", "cv11"`, `tabular-nums` on all versions, PR numbers, counts, and Bangkok timestamps, and `prefers-reduced-motion` support.

---

## 3. Main Coordinator Publishing Schema (`coord.owner_summary.v1`)

Main Coordinator publishes one self-contained JSON document per scheduled slot via a single write call:

```bash
# Single atomic publish at 06:00, 12:00, or 21:00 Asia/Bangkok
coord briefing publish --slot 06:00 --file /tmp/briefing-0600.json
# or via coord_write ledger path:
coord_write briefings/2026-04-17/0600.json < /tmp/briefing-0600.json
```

### Single-Edition Payload Contract

```jsonc
{
  "schema_version": "coord.owner_summary.v1",
  "edition_id": "2026-04-17-0600",       // YYYY-MM-DD-HHMM (unique idempotent key, Asia/Bangkok)
  "project": "rsh-erp",
  "date": "2026-04-17",                  // ISO calendar date in Asia/Bangkok
  "date_display": "Fri, 17 Apr 2026",
  "date_short": "Fri 17 Apr",
  "slot": "06:00",                       // Enum: "06:00" | "12:00" | "21:00"
  "slot_display": "06:00 AM",
  "edition_kind": "morning",             // Enum: "morning" | "midday" | "evening"
  "title": "Morning Briefing",
  "subtitle": "Overnight report · while you slept",
  "window": {
    "from": "2026-04-16T21:00:00+07:00", // Exclusive lower bound (last published slot)
    "to": "2026-04-17T06:00:00+07:00",   // Inclusive upper bound
    "label": "Since yesterday 21:00 BKK"
  },
  "published_at": "2026-04-17T06:01:14+07:00",
  "published_display": "06:01 BKK",
  "published_by": "Main Coordinator",
  "next_slot": { "slot": "12:00", "label": "Midday Pulse", "countdown_label": "12:00 BKK" },
  "headline": {
    "takeaway": "1–2 plain-English sentences (max ~240 chars).",
    "kpis": {
      "live_prod":         { "value": "0.26.3", "note": "8e4c2a1 · healthy", "target": "sec-moved" },
      "merged_since_last": { "value": "+3",     "note": "Queued for 0.26.4", "target": "sec-moved" },
      "needs_ok":          { "value": 2,        "note": "1 gates 0.26.4 cut","target": "sec-decisions" },
      "at_risk":           { "value": 2,        "note": "1 held · 1 CI retry","target": "sec-risks" }
    }
  },
  "release_pulse": {
    "live_version": "0.26.3",
    "live_commit": "8e4c2a1",
    "next_version": "0.26.4",
    "candidate_status": "approvals_needed", // "ready" | "approvals_needed" | "building" | "failed"
    "candidate_label": "Approvals needed",
    "ready_pr_count": 3,
    "summary": "1 concise sentence describing candidate readiness."
  },
  "decisions": [
    // 0 to 3 items max. Empty array renders collapsed "Nothing waiting on you" bar.
    {
      "id": "DEC-3010",
      "task_id": "RSH-418",
      "pr": 3010,
      "question": "Plain-English decision prompt (<= 110 chars).",
      "recommendation": "Approve",
      "rationale": "1 sentence explaining why Main recommends this.",
      "impact_if_deferred": "Concrete consequence if left open.",
      "urgency": "high",                 // "high" | "normal"
      "questions_url": "#/questions/DEC-3010",
      // Optional — populated automatically by Coord once resolved or on archived editions:
      "resolution": { "status": "approved", "label": "Approved on 16 Apr · 21:14 BKK" }
    }
  ],
  "moved": {
    "shipped_to_prod": [
      { "version": "0.26.3", "commit": "8e4c2a1", "time_display": "22:18 BKK", "summary": "...", "prs": [3004, 3006] }
    ],
    "merged_ready": [
      { "pr": 3008, "task_id": "RSH-412", "category": "Feature", "title": "...", "time_display": "01:42" }
    ],
    "notable_progress": [
      { "id": "NP-0600-1", "pr": 3009, "badge": "Auto-repaired", "tone": "progress", "headline": "...", "detail": "..." }
    ]
  },
  "risks": [
    { "id": "RSK-0600-1", "status": "held", "status_label": "Owner hold", "title": "...", "ref": "#3011 · RSH-415", "impact": "...", "mitigation": "..." }
  ],
  "next_shift": {
    "window_label": "06:00 → 12:00 BKK",
    "title": "Morning shift plan",
    "items": [
      { "order": 1, "mode": "gated", "gate_ref": "DEC-3010", "title": "...", "detail": "..." }
    ]
  }
}
```

---

## 4. Archive Query API Contract (Multi-Day Browsing & Search)

To power the Date Navigator, Mini Month Calendar, and instant History Search in Coord's Owner Board without downloading every historical edition up front, the backend exposes three read endpoints scoped to the active project:

### 1. Fetch All Editions for a Single Day
`GET /api/briefings?date=YYYY-MM-DD` (defaults to today in `Asia/Bangkok` when `date` is omitted)

```jsonc
{
  "schema_version": "coord.owner_summary.v1",
  "project": "rsh-erp",
  "today_date": "2026-04-17",
  "date": "2026-04-14",
  "prev_date": "2026-04-10",     // Nearest earlier date with >= 1 published edition (or null)
  "next_date": "2026-04-15",     // Nearest later date with >= 1 published edition (or null)
  "slots": {
    "06:00": { "status": "missed", "reason": "Mac mini host reboot overlapped 06:00 window; caught up in 12:00 Midday Pulse." },
    "12:00": { "status": "published", "edition_id": "2026-04-14-1200" },
    "21:00": { "status": "published", "edition_id": "2026-04-14-2100" }
  },
  "editions": [ /* Full BriefingEdition objects for 2026-04-14 */ ]
}
```

### 2. Fetch Month Calendar Dot Matrix
`GET /api/briefings/calendar?month=YYYY-MM` (e.g. `month=2026-04`)

```jsonc
{
  "project": "rsh-erp",
  "month": "2026-04",
  "days": {
    "2026-04-14": {
      "06:00": { "status": "missed", "reason": "Mac mini host reboot overlapped 06:00 window." },
      "12:00": { "status": "published", "edition_id": "2026-04-14-1200", "shipped": false },
      "21:00": { "status": "published", "edition_id": "2026-04-14-2100", "shipped": false }
    },
    "2026-04-17": {
      "06:00": { "status": "published", "edition_id": "2026-04-17-0600", "shipped": true },
      "12:00": { "status": "published", "edition_id": "2026-04-17-1200", "shipped": false },
      "21:00": { "status": "published", "edition_id": "2026-04-17-2100", "shipped": true }
    }
  }
}
```

### 3. Search Across Past Summaries
`GET /api/briefings/search?q=<query>&limit=20` (matches version tags like `0.26.2`, PR numbers like `#3015`, task IDs like `RSH-418`, takeaways, decisions, merges, and risks)

```jsonc
{
  "query": "0.26.2",
  "total": 2,
  "matches": [
    {
      "edition_id": "2026-04-16-1200",
      "date": "2026-04-16",
      "date_short": "Thu 16 Apr",
      "slot": "12:00",
      "edition_kind": "midday",
      "title": "Midday Pulse",
      "takeaway": "0.26.2 shipped cleanly at 11:45 BKK fixing the hotel allotment date-range edge case...",
      "live_prod": "0.26.2",
      "merged_count": "+2",
      "shipped_version": "0.26.2",
      "decisions_count": 1,
      "risks_count": 0
    }
  ]
}
```

### Publishing Guardrails for Main Coordinator
1. **Idempotent slot key:** Publishing again for the same `edition_id` (`YYYY-MM-DD-HHMM`) replaces that slot cleanly.
2. **Decision cap:** At most `3` items in `decisions[]`; lower-priority items stay in the Questions queue.
3. **Deduplication:** A PR number listed in `shipped_to_prod[].prs` should not duplicate the same change when it has already been promoted in an earlier slot.
4. **Timezone truth:** All `date`, `slot`, and `window` bounds are computed strictly in `Asia/Bangkok (+07:00)`.
5. **Graceful missed slots:** Missed slots record `status: "missed"` with a short `reason`, and the next published edition widens `window.from` to the last published slot.
