# Run Coord on a private host

This release gives one owner a private app and runs a monitor independently of the browser. Coord grants attempts to explicitly configured workers after owner approval and capacity checks. Follow the [worker and recovery guide](../docs/operations.md) before enabling dispatch. Paid session creation and deployment stay with existing tooling. The owner app accepts decisions, including evidence acceptance and waivers. Restrict the owner key to the person who can make those decisions.

## Install

Use a dedicated Linux machine with systemd, a local filesystem, a C build toolchain, current stable Rust, Git and Node.js 24 with npm. Check that `/usr/bin/node` is Node 24. Build for the target OS and CPU from the source checkout or unpacked source archive. The result includes the optimized Rust executable, pinned runtime dependencies and the private UI template.

```sh
node --version
CARGO_BUILD_JOBS=2 scripts/bundle "$HOME/coord-release"
sudo useradd --system --user-group --home-dir /var/lib/coord --shell /usr/sbin/nologin coord
sudo install -d -o coord -g coord -m 0700 /var/lib/coord
sudo cp -R "$HOME/coord-release" /opt/coord
sudo chown -R root:coord /opt/coord
sudo chmod -R g+rX,o-rwx /opt/coord
sudo install -m 0644 /opt/coord/deploy/coord.service /etc/systemd/system/coord.service
sudo systemctl daemon-reload
```

Use a fresh destination. For an upgrade, stop the service and keep the old release and a verified database backup before switching directories. Existing accounts and state survive upgrades.

## Connect sources

Paseo must be reachable through the server's own loopback endpoint. Register worker hosts there independently of the Mac. Use the server and agent IDs shown by that daemon. If the runtime has a different timeline identity, add it as a new source. Check for a gap before trusting continuity. A disconnected source stays visible. The monitor reads pages and never sends a prompt.

To follow handoffs use `--coordinator-server srv_example --coordinator-file /var/lib/coord/coord-id` instead of a fixed coordinator agent. The handoff process must maintain this file on the server. Store a single agent UUID and restrict writes to trusted operators. The monitor reads it every cycle.

For workboard reconciliation, supply a current local SQLite copy from the existing tracker. Keep its producer independent of the Mac. Use SQLite online backup on the producing host and atomically replace the exported copy. Copying only the main file of a live WAL database can lose recent updates. Give coord read access. Use a separate directory from the checkout.

Set `/etc/coord.env` to the arguments required on that host. Repeat `--agent` as needed. Omit unconfigured integrations. Without sources the app still accepts owner messages and local MCP reports.

```ini
COORD_SOURCES="--agent srv_example/agent-id --port 6767 --workboard /var/lib/coord/work.db"
```

## Move state

Before switching, stop the old monitor and pause owner changes. Run `scripts/backup /private/coord.sqlite /private/transfer` on the original host. Use a new destination directory. It verifies each SQLite file and omits credentials. Transfer the files privately and restore them under `/var/lib/coord` as coord, mode `0600`. Restore only into an empty state directory. The tracker copy and connection credentials are separate. Keep the original host stopped to prevent diverging histories.

```sh
sudo systemctl enable --now coord
sudo systemctl status coord
sudo -u coord /opt/coord/coord /var/lib/coord/coord.sqlite status
```

From the owner machine, use `ssh -N -L 7840:127.0.0.1:7840 user@host`. Open `http://127.0.0.1:7840/` locally. Read the generated key privately from `/var/lib/coord/coord.sqlite.owner-key` on the host. The tab remembers it for that browser session. Stop the service, move the key aside and restart to rotate it. Do not expose the port publicly. The loopback host and browser origin must match exactly.

For reporting over SSH, configure the trusted host to run `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --reporter worker-1` over standard I/O. Use a distinct fixed reporter per worker. A worker with general shell access as coord can bypass MCP restrictions. Use a restricted command and keep access to files and the owner key private.

## Acceptance checks

1. Check the session cursor, any backlog, workboard age and next briefing. Compare the open work with the old monitor.
2. Shut the laptop and observe an independent worker report after reconnecting. Confirm the original text, owner, next step and missing evidence.
3. Restore a backup privately and compare outstanding results before any dispatch change. Keep separate off-host backups with restricted access.
4. Check `journalctl -u coord` if the monitor stops. A missing tracker should show an unavailable warning. Resolve source gaps before changing any cursor.

## Coordinator connection

Use a trusted launcher on the database host to nominate a replacement. Bind the replacement’s session and generation to its own fixed stdio command, `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --coordinator SESSION GENERATION`. Install `skills/coord/SKILL.md` from the bundle in the coordinator profile. Keep private SQLite files and the admin command inaccessible to untrusted agents. Backup copies retain role history, retire previous bindings, hold uncertain work and start paused. Stop old connections before restoring a backup and nominate a fresh identity before reconnecting.

## Multiple projects

Prepare [the private workspace](../docs/projects.md) under `/var/lib/coord`. Use the same unit and replace its start command with this systemd drop-in. Use one service per workspace. Confirm the group fits the unit limits before enabling workers.

```ini
[Service]
ExecStart=
ExecStart=/usr/bin/node /opt/coord/scripts/workspace /var/lib/coord/workspace.json
```

Keep the same port at both ends of the SSH tunnel. Open `/p/coord/` if `coord` is the registered project ID. Use the workspace key. Monitor all children as one group.
