# Hardened bug-report ingest container (`mandrake-reports`)

`docker/reports/` builds and runs `mandrake-reports` as a standalone, isolated container separate from `myth2-server`.

## Security posture

- **Minimal runtime image**: built in a Rust stage and copied into `gcr.io/distroless/cc-debian13:nonroot` containing only `/usr/local/bin/mandrake-reports`, `/etc/myth2/reports.toml`, and licence files — no shell, `curl`, `python`, or package manager.
- **Least-privilege runtime**: distinct non-root numeric UID/GID (`1001:1001` by default, separate from `myth2-server`'s `1000:1000`), `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, `mem_limit: 128m`, `cpus: 0.5`, `pids_limit: 64`, and `tmpfs` `/tmp:noexec,nosuid,size=16m`.
- **Minimal mounts**: mounts only writable `/reports` (`${M2_REPORTS_DIR:-./data}`) and read-only `/etc/myth2/reports.toml` (`${M2_REPORTS_CONFIG:-./reports.toml}`), with zero access to game tags, films, server config, or the Docker socket.
- **Loopback-only HTTP**: binds `127.0.0.1:8082` on the host for a local TLS reverse proxy or tunnel; never exposes a read/admin API.
- **Zero outbound egress**: `mandrake-reports` makes no outbound network connections. Because Docker's `internal: true` bridge blocks host port publishing, enforce zero egress at the host firewall if desired (for example, dropping outbound traffic from the compose bridge subnet via `nftables`/`iptables`).

## 1. Prepare the data directory

Create a dedicated `0700` directory owned by the container's UID/GID (`M2_REPORTS_UID:M2_REPORTS_GID`, default `1001:1001`). `mandrake-reports` enforces `0700` on `/reports` at startup and writes report files with mode `0600`.

```bash
cd docker/reports
sudo mkdir -m 0700 -p ./data
sudo chown 1001:1001 ./data
```

Optionally put overrides in `docker/reports/.env` (git-ignored):

```bash
M2_REPORTS_UID=1001
M2_REPORTS_GID=1001
M2_REPORTS_PORT=8082
M2_REPORTS_DIR=/var/lib/mandrake-reports
M2_REPORTS_CONFIG=./reports.local.toml
```

To use custom settings (for example, your own `allowed_origins = [...]`), create a git-ignored `docker/reports/reports.local.toml` and point `M2_REPORTS_CONFIG` at it in `docker/reports/.env`. It only needs the keys you want to override — any omitted keys inherit `ReportsConfig::default()` — and setting `M2_REPORTS_CONFIG` in `.env` persists across `docker compose -f docker/reports/compose.yaml up -d --build`. (You can also pass a custom path via `command:` / `MANDRAKE_REPORTS_CONFIG`.)

## 2. Build and start

From the repository root:

```bash
docker/reports/build.sh
docker compose -f docker/reports/compose.yaml up -d
```

With Docker BuildKit enabled, you can also build directly via Compose:

```bash
export M2_REVISION=$(git rev-parse --short HEAD)
docker compose -f docker/reports/compose.yaml up -d --build
```

Verify the container is up and responsive on loopback:

```bash
curl -s http://127.0.0.1:8082/api/v1/reports/healthz && echo
curl -s http://127.0.0.1:8082/api/v1/reports/challenge && echo
docker compose -f docker/reports/compose.yaml logs --tail 20
```

Expected responses:

- `/api/v1/reports/healthz` returns `{"status":"ok"}`.
- `/api/v1/reports/challenge` returns JSON with `nonce`, `issued_at`, `difficulty`, and `mac`.

## 3. Reverse proxy / Cloudflare Tunnel configuration

Terminate TLS in front of `http://127.0.0.1:8082`. If sharing a hostname with `myth2-server`, route `/api/v1/reports` **before** the catch-all site rule so report traffic never reaches the game server.

### Cloudflare Tunnel ingress rule

Place this rule **above** the catch-all `https://<hostname>` rule:

- **Hostname**: `<your-hostname>`
- **Path**: `^/api/v1/reports(/.*)?$`
- **Service**: `http://127.0.0.1:8082`

### Cloudflare WAF custom rule

Match requests where `http.host eq "<your-hostname>" and starts_with(http.request.uri.path, "/api/v1/reports")` and block when:

- the method is not `GET` (for `/api/v1/reports/healthz` and `/api/v1/reports/challenge`) and not `POST` (for `/api/v1/reports`), or
- the method is `POST` and `Content-Length > 4194304` (4 MiB).

### Cloudflare Edge rate-limiting rule

- **Match**: `POST` on `https://<your-hostname>/api/v1/reports`
- **Threshold**: `5` requests per `10 minutes` per IP
- **Action**: Block (`429 Too Many Requests`)

Do not expose any read or admin endpoint over the tunnel; inspect stored reports locally on the host or over SSH.

## 4. Triaging stored reports

Because `mandrake-reports` never exposes a read or admin endpoint, triage reports directly on the host or from a workstation over SSH/rsync with `scripts/reports.sh` (requires `ssh`, `rsync`, and Python 3 on the target host):

```bash
export MYTH_REPORTS_HOST=user@host
export MYTH_REPORTS_DIR=/path/to/reports

# List recent reports (filter by --game, --kind, --sig, --since, --limit)
scripts/reports.sh list --limit 20
scripts/reports.sh list --game myth2 --kind panic --since 2026-12-01

# Pull a report locally (default: scratch/reports/<REPORT_ID>/), print summary & replay command
scripts/reports.sh pull RPT-20261205-0123456789abcdef

# Disk usage, counts by game/kind, and top signatures over the last N days
scripts/reports.sh stats --days 7

# Free quota after triage (delete one report or prune older folders)
scripts/reports.sh delete RPT-20261205-0123456789abcdef
scripts/reports.sh prune --older-than 30d --dry-run
scripts/reports.sh prune --older-than 30d
```

To inspect a reports directory on the host itself (without SSH/rsync), pass `--local-dir /path/to/reports` (or set `MYTH_REPORTS_LOCAL_DIR`). `scripts/reports.sh delete` and `prune` coordinate `index.jsonl` updates with the running container via `.index.lock`, preserve `index.jsonl` ownership and `0600` permissions when run as root or the container UID (`1001`), and `mandrake-reports` automatically rescans the volume before returning `507` so no container restart is required.

## 5. Update or stop

```bash
export M2_REVISION=$(git rev-parse --short HEAD)
docker compose -f docker/reports/compose.yaml up -d --build
docker compose -f docker/reports/compose.yaml down
```
