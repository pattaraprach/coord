# Run several projects

Use one workspace for projects that share worker machines and one trusted owner. Each project gets a separate request history, approval record, coordinator, adapters and board. Two projects can both have request 1 and task W1. The worker host has one budget across them.

## Start a private workspace

Use Node.js 24 or later. Run the following from an installed bundle or a checkout prepared for the single-project app. Choose a new directory outside the checkout on a local filesystem that supports SQLite WAL and file locks. Keep it private.

```sh
umask 077
root="$HOME/.coord-workspace"
mkdir -m 700 "$root" && cat > "$root/workspace.json" <<'JSON'
{
  "projects": [
    {
      "id": "coord", "name": "Coord",
      "repositories": [{"repo": "pattaraprach/coord"}],
      "taskPrefix": "C", "issuePrefix": "COORD-"
    },
    {
      "id": "erp", "name": "ERP",
      "repositories": [{"repo": "example/erp"}, {"repo": "example/docs"}],
      "taskPrefix": "W", "issuePrefix": "ERP-"
    }
  ]
}
JSON
node scripts/workspace "$root/workspace.json" --once
node scripts/workspace "$root/workspace.json" --listen 7841
```

The first pass registers the projects and runs their monitors. The second command keeps the monitors running. Open [Coord](http://127.0.0.1:7841/p/coord/) and enter the contents of `workspace.owner-key`. Use **Project** to switch. Each change opens the other overview. Stop with Control-C. The example starts with empty projects and no conversation sources.

The owner key grants access to every project. Keep the listener on loopback and tunnel it as needed. Browser paths select a registered project. Worker and coordinator MCP servers use the fixed database path in their profiles. This is a single-owner workspace. Use separate infrastructure for mutually untrusted owners.

## Configure a project

- Use 1 to 32 projects. IDs start with a lowercase letter and contain up to 48 lowercase letters, digits and hyphens. The ID remains fixed when a display name changes. Repository names use lowercase `owner/repo`. Use uppercase prefixes such as `OPS-` or `C` for numbered work. Defaults are `W` and `ERP-`.
- Add `"workboard": "/private/work.db"` to the matching repository entry for a read-only tracker mirror. Each repository supplies only its own PR observations. The first configured mirror supplies the board, briefing and release summary. With no mirror, capture and direct assignment still work.
- Select Paseo sources with `agents` (an array of `srv_id/agent-id` strings) or set `coordinatorServer` and `coordinatorFile` together to follow a coordinator and prepare handoffs. The optional `port` selects the Paseo endpoint. Set only the sources this project owns. Use separate absolute paths for `reports`, `handoff`, `briefs`, `ciBudget`, `ciJournal` and `trainDir`. Set `trainHost` when required. Project integrations come from the manifest. Ambient single-project settings are filtered out.
- Follow [worker setup](operations.md) with `$root/coord/project.coord.sqlite` in place of the example database. Set `"project": "coord"` in that worker's private configuration. Give each project separate restricted SSH aliases, fixed database paths and proof directories. Keep the same host ID and slot limit for the same machine across projects. Reuse the same worker ID only for a worker that must run one job at a time.
- The launcher starts one monitor and owner process per project. Test memory and process limits before adding projects. If a child exits, the workspace exits so the service manager can restart the group. The workspace does not launch paid sessions.

For project-scoped issue lookup, configure the [verified It’s a Plan catalog](issue-links.md). For a future staff view, see the [sharing plan](plans/0002-shared-workboard.md).

## Upgrade and recover

1. Pause new grants, stop the old monitors and worker polling, and account for active remote jobs. Keep the original data. Use `node scripts/backup /private/old.sqlite "$root/erp"` with a new destination **before** the first workspace start. Backup freezes the copy. Rename `coord.sqlite` to `project.coord.sqlite` inside that directory. Rename its optional `.briefings.sqlite` and `.interpret.sqlite` copies with the same new prefix. Keep this workspace separate from the old installation.
2. Include every repository already recorded in the copy. Run `--once`, verify history and confirm dispatch is paused. Regenerate coordinator and worker profiles for the new path. Reconcile uncertain jobs before resuming each restored project. Never run the original and the copy against the same hosts.
3. To add projects or repositories, stop the group, extend the manifest, then rerun it. Membership only grows. A missing registered database, a partial membership update or a stale host reading prevents new grants on the affected fleet or host. Restore missing data before restarting. Keep `workspace.registry.json` and the manifest with the private backups.
4. Stop all writers before a coordinated backup or restore. Keep the workspace together on one machine. Reconcile actual worker activity against all restored reservations before resuming. A backup can predate a live worker. Do not delete a member or clear its holds to make room.

## Follow-up policy

Set `statusThresholds` on a project, for example `{"review":[20,45],"owner":[180,1440]}`. A standalone process accepts the same JSON via `COORD_STATUS_THRESHOLDS`. Each pair represents warning and red thresholds in whole minutes. The second value must be later. Omitted entries use [the defaults](../scripts/check-policy.mjs).

| Key | Observation | Warning | Red |
|---|---|---:|---:|
| triage | Untriaged | 15 | 30 |
| pickup | Tracker state `waiting-worker` | 15 | 30 |
| review | In review | 30 | 60 |
| draft | Open draft in review, ready or waiting | 90 | 180 |
| approved | Draft with approval recorded for the current revision | 5 | 15 |
| queued | CI explicitly queued | 15 | 30 |
| failure | CI failure | 10 | 20 |
| resolved | Exact prerequisite marked merged, done or live, or an explicitly awaited PR merged to main or deployed | 5 | 15 |
| owner | Waiting for the owner | 180 | 1440 |

A waiting draft without a recorded hold, a waiting task whose hold starts with `owner:`, a draft directly tied to such a task and a repeated check need immediate attention. A repeat may be required. Confirm the reason. Missing or skipped checks do not establish queue time. Worker dispatch and execution deadlines remain independent.

### Optional PR evidence

The read-only workboard adapter accepts `head_sha` and a JSON `coord_evidence` field on `prs`. Both the full lowercase revision and the evidence’s `head` must agree. Set `approvedHead` only from actual approval evidence. Source notes carry no authority. Coord never runs a command named in this data.

```json
{
  "head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "approvedHead":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "files":["auth/permissions.ts"],
  "modules":["accounts"],
  "highRisk":true,
  "selected":["required","permissions"],
  "runs":[{"id":"run-12","name":"permissions","inputs":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]
}
```

Supply complete changed paths, affected modules and names of checks selected by the repository. Size estimates describe the largest open PR, from XS for small documentation or style changes to XL above 40 files or three modules. Sensitive paths and explicit risk independently raise attention. Missing evidence leaves scope unknown. Two distinct run IDs with the same check name and input digest flag a repeat. Include code, configuration, environment and test inputs in that digest. Keep existing CI selection and mandatory gates in the repository.
