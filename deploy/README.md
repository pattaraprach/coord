# Run Coord on a Linux VPS

This deployment runs the native Rust `coord` binary directly under `systemd` with zero Node.js runtime dependency:

- **`coord.service`** — private Owner Board on loopback only (`127.0.0.1:7840`).
- **`coord-watch.service`** — native Rust monitor loop (`coord ... watch`) syncing GitHub, observing fleet hosts, and writing `coord.sqlite.monitor.json`.
- **`coord-staff.service`** — isolated, read-only Staff Status server (`127.0.0.1:7841`) running under a dedicated unprivileged `coord-staff` user with kernel-enforced `ReadOnlyPaths=/var/lib/coord`.
- **Caddy (`Caddyfile.example`)** — automatic HTTPS reverse proxy for `status.<domain>` -> `127.0.0.1:7841` only.

> **Never expose the Owner Board (`127.0.0.1:7840`) to the public internet.** Keep it strictly on loopback and reach it via Tailscale or an SSH tunnel.

## 1. Build and install

On a Linux host with current stable Rust (`cargo`), Git, and `gh` (authenticated for the watched repo):

```sh
cargo build --release --locked
sudo useradd --system --user-group --home-dir /var/lib/coord --shell /usr/sbin/nologin coord
sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin coord-staff
sudo usermod -aG coord coord-staff

sudo install -d -o coord -g coord -m 0750 /var/lib/coord
sudo install -d -o root -g coord -m 0750 /opt/coord
sudo install -o root -g coord -m 0750 target/release/coord /opt/coord/coord

sudo install -m 0644 deploy/coord.service /etc/systemd/system/coord.service
sudo install -m 0644 deploy/coord-staff.service /etc/systemd/system/coord-staff.service
sudo systemctl daemon-reload
```

Edit `/etc/systemd/system/coord-staff.service` and replace `status.example.com` with your real public Staff Status hostname.

## 2. Configure `/etc/coord.env` and the monitor loop

Create `/etc/coord.env` (`chmod 0640`, owned `root:coord`) with the environment required by the owner server and monitor loop:

```ini
# Watched GitHub repository (used by coord-watch.service)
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

Install the companion monitor unit `/etc/systemd/system/coord-watch.service` (same user and sandboxing as `coord.service`, with `ProtectHome=read-only` if SSH keys live in `/var/lib/coord/.ssh` — keep keys under `/var/lib/coord/.ssh` with `0700`/`0600` owned by `coord:coord`):

```ini
[Unit]
Description=Coord native monitor loop
After=network-online.target coord.service
Wants=network-online.target

[Service]
Type=simple
User=coord
Group=coord
StateDirectory=coord
StateDirectoryMode=0750
WorkingDirectory=/opt/coord
EnvironmentFile=/etc/coord.env
ExecStart=/opt/coord/coord /var/lib/coord/coord.sqlite watch --repo ${COORD_REPO} --interval 60 --monitor-json /var/lib/coord/coord.sqlite.monitor.json
Restart=on-failure
RestartSec=10
UMask=0027
NoNewPrivileges=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectSystem=strict
ProtectHome=yes
MemoryMax=512M
CPUQuota=50%
TasksMax=64

[Install]
WantedBy=multi-user.target
```

## 3. Cut over state cleanly

1. Pause owner mutations and stop the old host's `coord` / monitor processes so histories cannot diverge.
2. Create a verified online SQLite backup (`VACUUM INTO`, `PRAGMA integrity_check == ok`, mode `0600`) on the source host. Never copy only the main `.sqlite` file of a live WAL database without a SQLite online backup.
3. Transfer the verified backup privately to the VPS and place it at `/var/lib/coord/coord.sqlite` owned `coord:coord`, mode `0640` (keep `coord.sqlite.owner-key` strictly `0600 coord:coord` so `coord-staff` can never read it).
4. Start the services:

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now coord coord-watch coord-staff
sudo systemctl status coord coord-watch coord-staff
sudo -u coord /opt/coord/coord /var/lib/coord/coord.sqlite status
```

## 4. Expose Staff Status via Caddy (HTTPS)

Copy `deploy/Caddyfile.example` to `/etc/caddy/Caddyfile`, replace `status.example.com` with your hostname (matching `--allow-host` in `coord-staff.service`), and reload Caddy:

```sh
sudo install -m 0644 deploy/Caddyfile.example /etc/caddy/Caddyfile
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl reload caddy
```

For private company-only Staff Status access, place Cloudflare Access (Zero Trust) in front of `status.<domain>` or restrict ingress at Caddy.

## 5. Private Owner Board access

Connect over Tailscale or an SSH port forward:

```sh
ssh -N -L 7840:127.0.0.1:7840 user@your-vps
```

Open `http://127.0.0.1:7840/` locally. Read the generated owner bearer key privately from `/var/lib/coord/coord.sqlite.owner-key` (`0600 coord:coord`). To rotate the owner key, stop `coord.service`, remove or archive `coord.sqlite.owner-key`, and restart `coord.service`.

## 6. MCP connections and acceptance checks

- **Worker reporting over SSH:** restrict the SSH command to `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --reporter <worker-id>` with a distinct reporter per worker.
- **Coordinator binding:** launch with `/opt/coord/coord /var/lib/coord/coord.sqlite mcp --coordinator <SESSION> <GENERATION>`.
- **Post-cutover checks:**
  1. `curl -sf http://127.0.0.1:7841/api/health` returns `{"ok":true,"service":"coord-staff"}`.
  2. `curl -sf https://status.<domain>/api/staff-status` returns sanitized items with zero hostnames, UUIDs, or owner secrets.
  3. Confirm `sudo -u coord-staff cat /var/lib/coord/coord.sqlite.owner-key` fails with `Permission denied`.
  4. Check `journalctl -u coord -u coord-watch -u coord-staff -n 50` for clean startup and fresh monitor cycles.
  5. Schedule periodic verified backups to a separate backup directory / off-host storage and test restoring a copy privately.
