# Run Coord on a Linux VPS

This deployment runs the native Rust `coord` binary directly under `systemd` with zero Node.js runtime dependency on the VPS:

- **`coord.service`** — private Owner Board on loopback only (`127.0.0.1:7840`, serving `/opt/coord/board.html`) plus the single unified native Rust watch loop (`coord run`, enabled when `COORD_REPO` is configured in `/etc/coord.env`). Publishes sanitized staff snapshots to `/var/lib/coord/staff/staff-status.json`.
- **`coord-staff.service`** — isolated, read-only Staff Status server (`127.0.0.1:7841`) running under a dedicated unprivileged `coord-staff` user with kernel-enforced `ReadOnlyPaths=/var/lib/coord/staff`. Serves only `/var/lib/coord/staff/staff-status.json` and never opens `coord.sqlite`, `-wal`, `-shm`, `coord.sqlite.owner-key`, or `monitor.json`.
- **Caddy (`Caddyfile.example`)** — automatic HTTPS reverse proxy for `status.<domain>` -> `127.0.0.1:7841` only, with mandatory authentication (`basic_auth` fail-closed by default, or Cloudflare Access Zero Trust JWT enforcement), request/body limits, and security headers.

> **Never expose the Owner Board (`127.0.0.1:7840`) to the public internet.** Keep it strictly on loopback and reach it via Tailscale or an SSH tunnel.

## 1. Build and install

Build the native Rust binary (Linux host with current stable `cargo`, Git, and `gh` authenticated for the watched repo) and the single-file Owner Board HTML bundle (`mockup/dist-board/board.html` — can be built on any machine with Node/npm and copied to the VPS; Node.js is not required at runtime):

```sh
cargo build --release --locked
(cd mockup && npm ci && npm run build)

sudo useradd --system --user-group --home-dir /var/lib/coord --shell /usr/sbin/nologin coord
sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin coord-staff
sudo usermod -aG coord coord-staff

sudo install -d -o coord -g coord -m 0750 /var/lib/coord
sudo install -d -o coord -g coord -m 0750 /var/lib/coord/staff
sudo install -d -o root -g coord -m 0750 /opt/coord
sudo install -o root -g coord -m 0750 target/release/coord /opt/coord/coord
sudo install -o root -g coord -m 0640 mockup/dist-board/board.html /opt/coord/board.html

sudo install -m 0644 deploy/coord.service /etc/systemd/system/coord.service
sudo install -m 0644 deploy/coord-staff.service /etc/systemd/system/coord-staff.service
sudo systemctl daemon-reload
```

Edit `/etc/systemd/system/coord-staff.service` and replace `status.example.com` with your real public Staff Status hostname.

## 2. Configure `/etc/coord.env`

`coord.service` runs `coord run`, which hosts both the Owner HTTP server and the single monitor watch loop in one process. Do **not** run a separate `coord watch` service alongside `coord.service`.

Create `/etc/coord.env` (`chmod 0640`, owned `root:coord`) with the environment required by the owner server and unified watch loop (keep any worker SSH keys under `/var/lib/coord/.ssh` with `0700`/`0600` owned `coord:coord`):

```ini
# Watched GitHub repository (enables the unified watch loop inside coord.service)
COORD_REPO=owner/repo

# Optional fleet observation and SSH routing
# COORD_OBSERVE_HOSTS=dev1-ts,dev2-ts
# COORD_OBSERVER_JUMPS={"dev2-ts":"dev1-ts"}
# COORD_CI_HOSTS={"dev1-ts":null}
# COORD_DISK_MIN_GIB={"dev1-ts":40}
# COORD_PLACEMENT_ROUTES={"dev1-ts":"dev1"}

# Optional remote PATH override for `coord feedback send` over SSH
# (default: /home/pat/.local/bin:/home/limitrack/.local/bin:/usr/local/bin:/usr/bin:$PATH)
# COORD_REMOTE_PATH=/home/coord/.local/bin:/usr/local/bin:/usr/bin:$PATH

# Optional explicit paths for waiting ledger / PR owners / placement helper
# COORD_WAITING_TSV=/var/lib/coord/waiting.tsv
# COORD_PR_OWNERS_TSV=/var/lib/coord/pr-owners.tsv
# COORD_PLACEMENT=/opt/coord/launch-worker
```

## 3. Cut over state cleanly

1. Pause owner mutations and stop the old host's `coord` / monitor processes so histories cannot diverge.
2. Create a verified online SQLite backup (`VACUUM INTO`, `PRAGMA integrity_check == ok`, mode `0600`) on the source host. Never copy only the main `.sqlite` file of a live WAL database without a SQLite online backup.
3. Transfer the verified backup privately to the VPS and place it at `/var/lib/coord/coord.sqlite` owned `coord:coord`, mode `0600` (keep `coord.sqlite.owner-key` and `coord.sqlite.monitor.json` strictly `0600 coord:coord`; `coord-staff` only reads `/var/lib/coord/staff/staff-status.json` published into `/var/lib/coord/staff`).
4. Start the services:

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now coord coord-staff
sudo systemctl status coord coord-staff
sudo -u coord /opt/coord/coord /var/lib/coord/coord.sqlite status
```

## 4. Expose Staff Status via Caddy (HTTPS)

Copy `deploy/Caddyfile.example` to `/etc/caddy/Caddyfile`, replace `status.example.com` with your hostname (matching `--allow-host` in `coord-staff.service`), and configure mandatory authentication:

- **HTTP Basic Auth (default):** generate a bcrypt hash with `caddy hash-password` and replace the fail-closed placeholder hash in `basic_auth`.
- **Cloudflare Access (Zero Trust):** replace `basic_auth` with strict `Cf-Access-Jwt-Assertion` verification and restrict origin firewall ingress (or use a Cloudflare Tunnel) so direct-to-VPS requests cannot bypass Access.

Then validate and reload Caddy:

```sh
sudo install -m 0644 deploy/Caddyfile.example /etc/caddy/Caddyfile
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl reload caddy
```

## 5. Private Owner Board access

Keep `coord.service` bound to `127.0.0.1:7840` and connect via either:

- **SSH local port forward:**

```sh
ssh -N -L 7840:127.0.0.1:7840 user@your-vps
```

  Then open `http://127.0.0.1:7840/` locally.

- **Tailscale Serve:** append `--allow-host <tailscale-fqdn>` to `ExecStart` in `/etc/systemd/system/coord.service` (then `sudo systemctl daemon-reload && sudo systemctl restart coord`) and proxy with `tailscale serve --bg http://127.0.0.1:7840` so requests carrying your Tailscale FQDN pass Host-header allowlisting while `coord` remains loopback-only.

Read the generated owner bearer key privately from `/var/lib/coord/coord.sqlite.owner-key` (`0600 coord:coord`). To rotate the owner key, stop `coord.service`, remove or archive `coord.sqlite.owner-key`, and restart `coord.service`.

## 6. MCP connections and acceptance checks

- **Worker reporting over SSH:** restrict the SSH command to `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --reporter <worker-id>` with a distinct reporter per worker.
- **Coordinator binding:** launch with `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --coordinator <SESSION> <GENERATION>`.
- **Post-cutover checks:**
  1. `curl -sf http://127.0.0.1:7841/api/health` returns `{"ok":true,"service":"coord-staff"}`.
  2. Confirm unauthenticated `https://status.<domain>/api/staff-status` returns `401`, and an authenticated request returns sanitized items with zero hostnames, UUIDs, or owner secrets.
  3. Confirm `sudo -u coord-staff cat /var/lib/coord/coord.sqlite.owner-key` and `sudo -u coord-staff cat /var/lib/coord/coord.sqlite` fail with `Permission denied`, while `sudo -u coord-staff head -c 120 /var/lib/coord/staff/staff-status.json` succeeds.
  4. Check `journalctl -u coord -u coord-staff -n 50` for clean startup, fresh monitor cycles, and staff snapshot publication.
  5. Schedule periodic verified backups to a separate backup directory / off-host storage and test restoring a copy privately.
