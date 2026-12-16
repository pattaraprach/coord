# Reading the release outlook

Overview and Releases use the [same outlook](../mockup/src/components/Landing.tsx). The authenticated board refreshes while visible. An offline copy can only show the evidence in its snapshot. Dates use Bangkok time.

Record [release intent](handoff.md#record-release-intent-once) beside the project workboard. Only a top-level `eta` sets a production target. A merge or staging target stays with the item. A newer tracker estimate appears as a task report. It cannot set a production date.

- **Planned** and **outside this release** come from explicit candidate and later entries. Set `id` to a task ID. Set `pr` to narrow that scope to one PR on the task. The [briefing](../scripts/briefings.mjs) keeps named tasks and gates in view after the usual 24-hour cutoff.
- **Release not assigned** includes other open and merged changes, pinned work and active tasks with estimates. Green checks, a branch merge and a merge to main each leave different steps outstanding.
- **Already live** requires recorded deployment evidence for every PR in the row. When all candidates have this evidence, the old target disappears. A new production release needs its own scope.
- **Unverified** includes manual completion marks. A PR gate checks only a merge to main or a recorded deployment. Open the plan to see the reported gates and reason. Open an item to inspect the PRs and dated plan notes. An approval, a staging check or a deployment cannot be inferred from those notes.

The [outlook](../mockup/src/lib/landing.ts) labels past targets and flags plans older than three hours. A fresh tracker still updates PR status under an old plan. A new push, a blocked change or a missing PR link can put the date in doubt sooner. After 30 minutes without a tracker update, the view stops confirming merges and deployments. A missing plan leaves observed changes visible without assigning them to a release.

Run `node --test verification/landing.test.mjs verification/release-history.test.mjs` for the synthetic status changes and tracker retention checks.
