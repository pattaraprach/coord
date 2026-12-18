# Scheduled Owner Summary Page — Design & Publishing Spec

## 1. Design Rationale

The Scheduled Owner Summary Page gives the project owner a **30-second executive check-in** published by Main Coordinator three times daily in `Asia/Bangkok (+07:00)`:

| Edition | Slot (BKK) | Window Covered | Owner Question Answered |
|---|---|---|---|
| **Morning Briefing** | `06:00` | Yesterday `21:00` → `06:00` | What shipped or auto-repaired while I slept, and what needs my nod over coffee? |
| **Midday Pulse** | `12:00` | Today `06:00` → `12:00` | What moved this morning, is today's release candidate ready, and is anything stuck? |
| **Evening Wrap-Up** | `21:00` | Today `12:00` → `21:00` | What landed in production today, what blocks overnight workers, and what runs while I sleep? |

### Core Experience Principles
- **Strict delta-only reporting (zero repetition):** Each edition covers only what changed since the previous published slot. An item shipped in yesterday's `21:00` edition never reappears in today's `12:00` edition, and no PR is duplicated across `Shipped`, `Merged`, and `Notable progress`.
- **Single-column editorial scan:** Rather than a multi-column wall of competing cards, the briefing reads linearly in priority order:
  1. **Executive Headline Card** — edition identity, 1–2 sentence plain-English takeaway, read receipt, and 4 clickable delta KPI chips (`Live in prod`, `Merged since last`, `Needs your OK`, `At risk / Held`).
  2. **Needs Your Decision** — 0–3 owner gates with Main's recommendation, 1-line rationale, deferral impact, and quick actions (`Approve`, `Hold`, `Open in Questions ->`). Collapses to a single-line `"Nothing waiting on you"` bar when empty.
  3. **What Moved Since Last Summary** — release trajectory strip (`0.26.3 -> 0.26.4`), `Shipped to production`, `Merged & ready for next cut`, and expandable `<details>` rows for `Notable progress & auto-repairs`.
  4. **Risks, Drops & Holds** — honest exceptions only (owner holds, CI retries, rebasing conflicts, host disk pressure) paired with what Main is already doing.
  5. **Next Shift Plan** — 3–5 ordered steps Main will execute until the next scheduled slot, dynamically reflecting whether gated items have been unlocked.
- **Phone-first + desktop-balanced:** Most `06:00` and `21:00` checks happen on a phone (`390×844`). The top segmented switcher stacks cleanly to full width on mobile, KPI chips reflow to `2×2`, and the 7-day edition matrix moves into a slide-over drawer. On desktop (`>= 1080px`), the 7-day edition matrix sits as a calm `272px` right rail beside the reading column.

---

## 2. Visual Language & Token Map (Native to Coord Owner Board)

All tokens mirror [`mockup/src/index.css`](../src/index.css) and [`mockup/src/appearance/skins.css`](../src/appearance/skins.css) with zero external CDN dependencies.

| Role | CSS Token | Studio (Light) | Midnight (Dark) | Usage |
|---|---|---|---|---|
| Canvas wall | `--canvas` | `#eff1f5` | `#0e1018` | Page background behind `.coord-panel` cards |
| Card surface | `--background` | `#ffffff` | `#1b1e2c` | Panels, top bar, active switcher tab |
| Primary ink | `--foreground` | `#191e2b` | `#f0f2fe` | Headlines, titles, metric values |
| Secondary ink | `--muted-foreground` | `#586276` | `#b0b6cb` | Timestamps, rationales, captions |
| Brand accent | `--brand` / `--on-brand` | `#384dba` / `#ffffff` | `#b2a0ff` / `#1f1541` | Primary `Approve` CTA, active archive slot, focus ring |
| Hairline border | `--border` | `color-mix(fg 13%, bg)` | `color-mix(fg 14%, bg)` | Panel edges, dividers, chip outlines |
| Progress / Live | `--progress` / `--progress-ink` | `oklch(0.56 0.11 165)` / `oklch(0.37 0.09 165)` | `#4ddbb3` / `#78edc5` | Shipped releases, auto-repairs, clear state |
| Attention / Hold | `--attention` / `--attention-ink` | `oklch(0.6 0.15 62)` / `oklch(0.42 0.12 52)` | `#ffbc60` / `#ffce86` | Owner decisions, holds, missed slots |
| Blocked / Info | `--blocked` / `--blocked-ink` | `oklch(0.52 0.13 285)` / `oklch(0.40 0.13 285)` | `#c5a9ff` / `#dac6ff` | Evening badge, rebasing/staging context |
| Exception / Risk | `--exception` / `--exception-ink` | `oklch(0.57 0.19 32)` / `oklch(0.44 0.17 30)` | `#ff787f` / `#ffaba5` | Host pressure, CI failures, deferred gates |
| Panel geometry | `--corner` / `--radius` | `15px` / `8px` | `12px` / `8px` | Concentric radii on panels and controls |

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
  "edition_id": "2026-04-17-0600",       // YYYY-MM-DD-HHMM (unique key, Asia/Bangkok)
  "project": "rsh-erp",
  "date": "2026-04-17",                  // ISO calendar date in Asia/Bangkok
  "date_display": "Fri, 17 Apr 2026",
  "slot": "06:00",                       // Enum: "06:00" | "12:00" | "21:00"
  "slot_display": "06:00 AM",
  "edition_kind": "morning",             // Enum: "morning" | "midday" | "evening"
  "title": "Morning Briefing",
  "subtitle": "Overnight report · while you slept",
  "window": {
    "from": "2026-04-16T21:00:00+07:00", // Exclusive lower bound (previous slot)
    "to": "2026-04-17T06:00:00+07:00",   // Inclusive upper bound
    "label": "Since yesterday 21:00 BKK"
  },
  "published_at": "2026-04-17T06:01:14+07:00",
  "published_display": "06:01 BKK",
  "published_by": "Main Coordinator",
  "next_slot": {
    "slot": "12:00",
    "label": "Midday Pulse",
    "countdown_label": "12:00 Bangkok"
  },
  "headline": {
    "takeaway": "1–2 plain-English sentences (max ~240 chars).",
    "kpis": {
      "live_prod":         { "value": "0.26.3", "note": "8e4c2a1 · healthy", "target": "moved" },
      "merged_since_last": { "value": 3,        "note": "Queued for 0.26.4", "target": "moved" },
      "needs_ok":          { "value": 2,        "note": "1 gates 0.26.4 cut","target": "decisions" },
      "at_risk":           { "value": 2,        "note": "1 held · 1 CI retry","target": "risks" }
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
    // 0 to 3 items max. Empty array renders the collapsed "Nothing waiting on you" bar.
    {
      "id": "DEC-3010",
      "task_id": "RSH-418",
      "pr": 3010,
      "question": "Plain-English decision prompt (<= 110 chars).",
      "recommendation": "Approve",
      "rationale": "1 sentence explaining why Main recommends this.",
      "impact_if_deferred": "Concrete consequence if left open.",
      "urgency": "high",                 // "high" | "normal"
      "questions_url": "#/questions/DEC-3010"
    }
  ],
  "moved": {
    "shipped_to_prod": [
      // Only deploys within `window.from..window.to`. Empty array hides subsection.
      {
        "version": "0.26.3",
        "commit": "8e4c2a1",
        "deployed_at": "2026-04-16T22:18:00+07:00",
        "time_display": "22:18 BKK",
        "summary": "Plain-English outcome summary.",
        "prs": [3004, 3006]
      }
    ],
    "merged_ready": [
      // Deduplicated by `pr`. Only PRs merged within `window.from..window.to`.
      {
        "pr": 3008,
        "task_id": "RSH-412",
        "category": "Feature",           // "Feature" | "Bug fix" | "Performance" | "Internal"
        "title": "Plain-English title (no raw git commit prefixes).",
        "time_display": "01:42 BKK"
      }
    ],
    "notable_progress": [
      // Auto-repairs, staging QA milestones, or key progress; detail opens on click.
      {
        "id": "NP-0600-1",
        "task_id": "RSH-416",
        "pr": 3009,
        "badge": "Auto-repaired",
        "tone": "progress",              // "progress" | "info" | "attention"
        "headline": "Concise 1-line summary.",
        "detail": "Expandable 1–2 sentence context."
      }
    ]
  },
  "risks": [
    // Honest exceptions only. Empty array renders "No active risks or holds".
    {
      "id": "RSK-0600-1",
      "status": "held",                  // "held" | "blocked" | "retry" | "host" | "failed"
      "status_label": "Owner hold",
      "title": "Plain-English issue statement.",
      "ref": "#3011 · RSH-415",
      "impact": "What this affects (and what it does NOT affect).",
      "mitigation": "Exactly what Main Coordinator is already doing."
    }
  ],
  "next_shift": {
    "window_label": "06:00 → 12:00 BKK",
    "title": "Morning shift plan",
    "items": [
      // 3 to 5 ordered steps until the next scheduled slot.
      {
        "order": 1,
        "mode": "gated",                 // "autonomous" | "gated"
        "gate_ref": "DEC-3010",          // Required when mode === "gated"; links to decisions[].id
        "title": "Actionable shift goal.",
        "detail": "1 sentence on verification or timing."
      }
    ]
  }
}
```

### Archive Index Wrapper (Served to the UI)

When the Owner Board fetches `/api/briefings/summary` (or reads the compiled snapshot), it receives the `calendar` 7-day slot matrix (`status: "published" | "pending" | "missed"`) alongside the recent `editions[]` array, as modeled in [`sample-briefings.json`](./sample-briefings.json).

### Publishing Guardrails for Main Coordinator
1. **Idempotent slot key:** Publishing again for the same `edition_id` (`YYYY-MM-DD-HHMM`) replaces that slot cleanly without creating duplicates.
2. **Decision cap:** At most `3` items in `decisions[]`; lower-priority items stay in the Questions queue.
3. **Deduplication:** A PR number listed in `shipped_to_prod[].prs` must not also appear in `merged_ready[]`.
4. **Timezone truth:** All `date`, `slot`, and `window` bounds are computed strictly in `Asia/Bangkok (+07:00)`.
5. **Graceful missed slots:** If Main was offline during a slot window, the backend marks that slot `status: "missed"` with a short `reason`, and the next published slot widens `window.from` to the last published edition so nothing is dropped.
