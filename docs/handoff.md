# Replace a coordinator

A fresh coordinator can recover ongoing work even when its predecessor dies before writing a summary. Coord holds the work. The agent supplies only context missing from the records. Workers keep their reporting identities across transfers.

## Choose the connection once

Use the [Coord skill](../skills/coord/SKILL.md) in the coordinator profile. Keep the database, owner CLI and launcher under a trusted local account. The role includes private project details, evidence references and worker reports. Give the coordinator only its own stdio connection. A process running arbitrary commands as the database owner can bypass the tool restrictions. For remote hosts, run the command on the service host through a restricted transport. Keep SQLite on local disk.

**Paseo with a trusted selection file.** Configure this command as a stdio MCP server for the coordinator profile. Use absolute paths and Node 24.11 or newer on macOS or Linux.

```sh
node /opt/coord/scripts/coordinator.mjs /private/coord.sqlite \
  --coordinator-server srv_example --coordinator-file /private/coord-id
```

This opt-in launcher checks the runtime's `PASEO_AGENT_ID` against the selected UUID. The file and its directory must be owner-controlled. Select the new session before starting its MCP connection. If the client starts earlier, reconnect after selection. A fresh matching session gets a candidate generation. An ordinary reconnect reuses its existing generation. A retired session cannot regain access by changing the file back. The trusted runtime must supply the identity. Environment variables alone do not authenticate remote clients.

The [monitor](../README.md#follow-coordinator-handoffs) reads the same file for transcript capture independently. Changing the capture source alone grants no authority. The MCP binding stays fixed for the life of the connection. A newer nomination displaces any previous candidate.

**Other runtimes.** A trusted launcher can use the Rust CLI directly. In this example the database has no previous generation. For a replacement read `coord "$db" rotation` and pass its `latest` number as `expected`. Use a new session ID and pass the returned candidate generation to the MCP command.

```sh
printf '%s\n' '{"kind":"nominate","session":"session-001","expected":0}' | coord "$db" admin
coord "$db" mcp --coordinator session-001 1
```

Use `rotate_after` and `expires_after` in the nomination to change the default 8-hour reminder and 24-hour expiry. Both are seconds. Expiry must be later than the reminder and within 30 days. Nomination starts the candidate clock. Acceptance starts the active clock.

## What runs automatically

- The app shows the active generation, the pending candidate, an age reminder and expiry. **Request handoff** flags the current generation. A trusted host with reliable events can also submit a generation-specific signal, for example `{"kind":"signal","generation":1,"reason":"compaction"}` to `admin`. Other reasons are `milestone`, `review`, `unresponsive` and `owner`. Signals request a replacement. No model runs to check the clock. There is no inferred compaction count or paid session creation.
- The existing watch cycle with `--board --workboard` updates the tracker snapshot. If a read fails or the snapshot is older than three minutes, the last known rows remain marked unavailable. Each overview reports the last successful read in milliseconds. Reconcile missing or stale sources before treating a worker as free.
- The [startup skill](../skills/coord/SKILL.md) tells the candidate how to read and accept. The prior holder retains access up to acceptance or expiry. A failed candidate can be replaced without waiting for the old agent. If an acceptance reply is lost, query `rotation` before retrying. No worker is reassigned.
- After transfer, old connections cannot read private briefings or append notes. A coordinator note supplies context only. The owner still resolves and reviews work. Existing independent tools, shell access and external runtime sessions remain outside this fence.

## Recovery evidence

[Rotation tests](../verification/rotation.test.mjs) exercise real stdio clients against a temporary database. They cover a killed coordinator with 30 requests, amended scope, pending approval, missing evidence, a replayed worker report, stale snapshots, a racing last note, and abrupt termination on either side of commit. This checks the protocol independently of model behavior.
