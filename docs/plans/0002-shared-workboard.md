# Staff workboard

**Private synthetic preview.** The goal is a bookmark that answers “What is changing, can I use it, and when should I check again?” Keep owner decisions, worker access and customer information private.

## Try the preview

From the repository root with Node 24.11 or newer, run `node scripts/staff.mjs`. Open the printed loopback URL in a private window and use the printed username and temporary password. Switch between Board, List and Gantt, filter to Plots and open Details on Swap requests. Close the window and press Ctrl+C in the terminal to stop the preview. Run `node --test verification/staff*.test.mjs` for the [rejection cases](../../verification/staff.test.mjs).

The [server](../../scripts/staff.mjs) starts independently and accepts only authenticated reads for the synthetic garden project. It checks membership on each read. The temporary login is for local demonstration only. Keep the listener private and never forward the port.

The [projection](../../scripts/staff-projection.mjs) owns publication. Filtering an owner response in the browser would still send private fields over the network. Instead, the [page](../../scripts/staff-page.mjs) receives only approved values. The [fixture](../../fixtures/staff.mjs) defines the allowed titles per work ID and the available public updates. A matching deployment in the staff environment establishes availability unless the evidence is disputed. A merge alone leaves the item awaiting rollout.

The preview loads two synthetic snapshots at startup. A successful refresh replaces the complete in-memory selection at once. Omitted work disappears without a completion claim. A source outage preserves the previous selection with a warning. Reads flag data at least 30 minutes old as stale. Invalid publication data suspends reads until a valid refresh. History resets on restart.

## Optional project publication

The [publisher](../../scripts/staff-publication.mjs) is separate from the demo. Leave `COORD_STAFF_POLICY` unset by default. After owner approval, one monitor writer per project can call `publishStaff(path, published?.tasks ?? [], { source: workboard, failed: !published || published.unavailable || staleTracker(published.modified) })`. Use the monitor's resolved workboard path. No owner snapshot or credentials belong in this call.

The absolute policy path points to owner-only JSON (0600) in an owner-only directory (0700). Required fields are a lowercase project slug `project`, public `name`, absolute workboard path `source` and an `items` array. Every entry must have a unique private task `id`, `staff: true`, approved `title`, `area` and `type`. An optional `update` must be safe across all stages. Review every label for privacy before approval. An optional `staffDeployment` attests a numeric `pr`, full lowercase hexadecimal `build` and UTC `date` (YYYY-MM-DD). Only a matching single deployed main PR qualifies. Multiple PRs remain unconfirmed.

A successful refresh atomically replaces a private snapshot beside the policy. It retains the previous successful UTC day's final sample and today's transitions. Gantt shows the retained observation window. Policy edits invalidate history and require fresh publication. A failed source retains the last selection and flags failure. Check the return value for `disabled`, `published`, `failed` or `unavailable`. Storage errors may leave the prior snapshot visible until it ages into a stale warning.

The independent server entry is `serveStaff({ policy, project, member })` from `scripts/staff.mjs`. Supply the policy path, expected project and a trusted function that authenticates the request and checks current project membership. Only literal true from `await member(request, project)` grants access. No sign-in adapter ships with this module. Close the returned server to stop it. See [restart and isolation tests](../../verification/staff-publication.test.mjs). Staff rollout still requires sign-in integration, successor handling and verified tracker links. There is no export route.

## The first screen

Show the project, time of the last successful sync and changes since the previous successful daily snapshot. Lead with newly available features and delays. Group by feature or business area. One feature can contain several engineering tasks.

| In progress | In review | Awaiting rollout | Available |
| --- | --- | --- | --- |
| Short business title, work type, next outcome | What staff can expect after testing | Merged, deployment unconfirmed | Verified in the staff environment, with date when known |

An example card reads “Group bookings · Fix · In review” with “Next step” and a public explanation. A visible delay marker stays on the affected card. A **Details** button opens the event timeline and the verified It’s a Plan issue for people with tracker access. Link using the verified internal issue ID. Never make issues public or create share tokens. Offer **Board**, **List** and **Gantt** with the same filters. Show a planned date only with evidence. Keep undated work visible. Mark observed spans separately.

## Reuse the source of truth

1. Pilot a saved It’s a Plan project view if existing staff permissions cover every field it exposes. Check whether it can distinguish deployment from merge and include approved work without a tracker issue. Never widen permissions to fill a coverage gap.
2. For missing coverage, run a projection during the existing project monitor pass. Key each record by project and stable work ID. Publish only items explicitly marked for staff with an approved public title. Allow a type, area, public status, optional public update, recorded dates, sanitized milestone labels and verified issue reference. Use a separate immutable snapshot per project, written atomically. Reuse Coord’s read-only views on that small contract.
3. Serve a separate read-only page behind the existing staff sign-in. Enforce project membership on each request server-side, including issue links and exports. No owner key, owner HTML, owner API proxy, raw notes, branches, file paths, source messages, model content, host details, private assignees or customer references enter this response. Reject unknown fields and private data by default. Keep owner and staff sessions on different origins.
4. Generate changes mechanically. Preserve the last successful snapshot after a source failure, mark it stale after 30 minutes, and show the failed sync. A missing task never implies completion. A task recorded as dropped with a successor points to the approved replacement. Uncertain cases stay in the private review queue. A merged PR requires matching deployment evidence for the staff environment before “Available” can appear.

## Rollout checks

- Start with a private owner preview of a synthetic project. Inspect the HTML, network responses and browser storage for seeded private strings. No login, revoked membership, cross-project IDs and write attempts must all fail.
- Prove that every approved item appears once, an edited title retains history, a conflict stays visible, and merged work stays out of Available until the deployment matches. Test stale data, a missing baseline, a missing tracker issue, a link to an archived issue and failed refresh.
- Check the narrow phone layout, keyboard navigation and the three views with a full workload. Ask a staff member to find what is in progress, what is available and the next step for one delayed feature without owner assistance.
- Enable access for one project after the owner confirms the staff audience and approved fields. Disable the staff route independently if access or publication fails. The coordinator and owner board continue running.
