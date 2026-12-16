# Reading the release outlook

Overview and Releases use the [same outlook](../mockup/src/components/Landing.tsx). The authenticated board refreshes while visible. An offline copy can only show the evidence in its snapshot. Dates use Bangkok time.

Record [release intent](handoff.md#record-release-intent-once) beside the project workboard. Only a top-level `eta` sets a production target. A merge or staging target stays with the item. A newer tracker estimate appears as a task report. It cannot set a production date.

- **Planned** and **outside this release** come from explicit candidate and later entries. Set `id` to a task ID. Set `pr` to narrow that scope to one PR on the task. The [briefing](../scripts/briefings.mjs) keeps named tasks and gates in view after the usual 24-hour cutoff.
- **Release not assigned** includes other open and merged changes, pinned work and active tasks with estimates. Green checks, a branch merge and a merge to main each leave different steps outstanding.
- **Already live** requires recorded deployment evidence for every PR in the row. When all candidates have this evidence, the old target disappears. A new production release needs its own scope.
- **Unverified** includes manual completion marks. A PR gate checks only a merge to main or a recorded deployment. Open the plan to see the reported gates and reason. Open an item to inspect the PRs and dated plan notes. An approval, a staging check or a deployment cannot be inferred from those notes.

The [outlook](../mockup/src/lib/landing.ts) labels past targets and flags plans older than three hours. A fresh tracker still updates PR status under an old plan. A new push, a blocked change or a missing PR link can put the date in doubt sooner. After 30 minutes without a tracker update, the view stops confirming merges and deployments. A missing plan leaves observed changes visible without assigning them to a release.

Run `node --test verification/landing.test.mjs verification/release-history.test.mjs` for the synthetic status changes and tracker retention checks.

### Follow Main’s release reports

Point `COORD_RELEASE_LEDGER` at the project’s local TSV ledger. Optionally set `COORD_RELEASE_CHECKOUT` to its local Git checkout. The [reader](../adapters/release-feed.mjs) uses the last MiB of complete rows within 48 hours. A newer Main announcement supersedes older intent. Explicit scope only carries across matching versions. An unavailable configured ledger makes the report unavailable.

- A `main->all` PLAN starting with `Release 1.2.3` selects a version. Add `(decision Q1.2)` to link its recorded progress. The owner view shows updates for that reference in reverse time order.
- A matching PASS such as `Release 1.2.3 waits #11, notes #12, then full backend check.` supplies reported dependencies. A later `Release 1.2.3: deploy at least 2 h after #11 merges.` supplies a conditional estimate. Other wording can leave an estimate unknown. PR status always comes from the tracker.
- Draft highlights come from the matching local `origin/coord/release-1.2.3` revision under `src/content/releases/1.2.3.md`. Only grouped, bold list titles with PR references are shown. Each entry preserves its area and plain-text explanation. Overview prioritizes changes touching pinned work. Releases opens on Scope with search and counts by type and area. No network fetch or model call runs. A stale local ref can lag edits, so the dialog identifies the revision. Open release note PRs can surface a version even without a matching PLAN.
- For a draft with a declared base, Coord reads the version from local `origin/production:package.json` and compares each intervening patch document on that same branch revision. Earlier contains only entries whose complete PR set already appears in those documents. Missing documents, a different version line or a range over 25 patches keep the full list visible with a warning.
- A matching Main RELEASE step can report a prerequisite merged before tracker sync. A matching PASS naming the notes PR as READY identifies its revision. A mismatch warns that the local draft differs.
- A tracker merge time converts the conditional minimum wait into the earliest local minute, rounded up. A fresh final sentence such as `Expected deploy around 03:30 +07 if all is green.` in the latest linked decision update takes precedence on screen. It expires after three hours or on correction. The minimum remains in release evidence.

These reports have no authority to change work, approve a release or attest to deployment. Exercise the boundary with `node --test verification/release-feed.test.mjs verification/landing.test.mjs`.
