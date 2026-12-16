# Staff workboard

**Proposed.** Give staff a bookmark for their project that answers “What is changing, can I use it, and when should I check again?” Keep owner decisions, worker access and customer information private. Nobody needs to ask the coordinator to refresh it.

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
