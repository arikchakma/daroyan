# Deploying Daroyan

Daroyan ships as a **single API binary that embeds the dashboard**. There is no
separate frontend to host: you run `daroyan-api`, and the dashboard is served at
`/`, the JSON API under `/v1`, and public status pages under `/v1/status/...`.
This is the same whether you use Docker or not — the only difference is how the
binary is packaged and supervised.

The server stores everything in two files on local disk (SQLite for app data,
DuckDB for metrics/logs/traces), so a single host with a volume is enough to
start. Put TLS in front of it with a reverse proxy.

---

## 1. Prerequisites

- A domain pointing at the host, e.g. `https://monitor.example.com`.
- A reverse proxy terminating TLS (Caddy, nginx, or Cloudflare). The app speaks
  plain HTTP and expects TLS to be terminated in front of it.
- A **Google OAuth client** — Google sign-in is the only login method.
  - Create one at <https://console.cloud.google.com/apis/credentials>.
  - Authorized redirect URI: `https://YOUR_DOMAIN/v1/auth/google/callback`
  - Note the Client ID and Client Secret.

---

## 2. Environment variables

| Variable | Required | Default | Purpose |
|---|---|---|---|
| `APP_URL` | **Yes** | – | Public base URL. Used for OAuth redirects and status-page links. Must match the Google redirect URI host. |
| `GOOGLE_CLIENT_ID` | **Yes** | – | Google OAuth client ID (needed to log in). |
| `GOOGLE_CLIENT_SECRET` | **Yes** | – | Google OAuth client secret. |
| `ALLOWED_EMAILS` | **Yes (first run)** | empty | Comma-separated emails, or `@domain` for a whole domain, that are **admins** automatically. Set this to your own email to bootstrap the first admin, then invite others from the UI. |
| `HOST` | No | `127.0.0.1` | Bind address. Set to `0.0.0.0` (or `::`) when a proxy on another host/container must reach it. The Docker image defaults to `::`. |
| `PORT` | No | `8900` | Listen port. |
| `DATABASE_URL` | No | `sqlite://data/daroyan.db?mode=rwc` | SQLite app database. Point it at your persistent volume. |
| `DUCKDB_PATH` | No | `data/daroyan.duckdb` | DuckDB metrics/logs/traces store. Put it on the same volume. |
| `DUCKDB_MAX_SIZE_GB` | No | – | The most data DuckDB keeps, in GB. When the data passes it, the API deletes the oldest logs and traces, even if they are newer than the retention days, but it keeps the newest hour. Leave it empty or `0` for no limit. |
| `DUCKDB_MAX_MEMORY_MB` | No | `512` | The most memory DuckDB uses for queries, in MB. Raise it if the log archive export or long searches fail with `Out of Memory`. The archive merge uses up to 256 MB more, and the rest of the API about 300 MB, so leave room for both. |
| `RETENTION_DAYS` | No | `30` | Days of server metrics and traces kept. |
| `LOG_RETENTION_DAYS` | No | `7` | Days of logs kept. |
| `ARCHIVE_URL` | No | – | A bucket for old logs, like `s3://daroyan-logs/prod`. When set, the API copies new logs to Parquet files in the bucket every hour. See [Log archive](#log-archive). |
| `ARCHIVE_ENDPOINT` | No | AWS | The S3 API URL of the bucket. For Cloudflare R2 it is `https://<account-id>.r2.cloudflarestorage.com`. |
| `ARCHIVE_REGION` | No | `auto` | The bucket region. R2 uses `auto`. |
| `ARCHIVE_ACCESS_KEY_ID` / `ARCHIVE_SECRET_ACCESS_KEY` | No | – | A key that can read, write, list and delete objects in the bucket. |
| `ARCHIVE_RETENTION_DAYS` | No | `90` | Days that log files stay in the bucket. |
| `ARCHIVE_CACHE_DIR` | No | `data/archive-cache` | A local folder for files before they are uploaded, while they are merged, and after a search downloads them. |
| `ARCHIVE_CACHE_GB` | No | `2` | The most space, in GB, that downloaded log files use in `ARCHIVE_CACHE_DIR`. |
| `ARCHIVE_RANGE_READS` | No | `false` | Set to `true` to read only the needed parts of each file from the bucket, not the whole file. The API then downloads the DuckDB `httpfs` extension once, into a `duckdb_extensions` folder next to `DUCKDB_PATH`. If it cannot, it downloads whole files. |
| `OTLP_LOG_BUDGET_KB` | No | `1024` | The most OpenTelemetry log data each ingest token can send per minute, in KB. Batches over it get `429` with `Retry-After`, so SDKs retry them. Settings → Telemetry counts them. |
| `METRIC_RETENTION_DAYS` | No | `7` | Days of OpenTelemetry metric points kept as sent. |
| `METRIC_ROLLUP_RETENTION_DAYS` | No | `30` | Days of hourly OpenTelemetry metric totals kept. Charts longer than a day read these. |
| `METRIC_SERIES_LIMIT` | No | `10000` | The most metric series each ingest token can send in an hour. A series is one metric with one set of attribute values. New series over it are dropped, and Settings → Telemetry counts them. |
| `METRIC_SERIES_PER_METRIC` | No | `2000` | The most series one metric can have per ingest token. It stops one attribute with many values, like a user ID, from filling the disk. |
| `METRIC_POINT_BUDGET` | No | `100000` | The most OpenTelemetry metric points each ingest token can send per minute. Batches over it get `429` with `Retry-After`, so SDKs retry them. Settings → Telemetry counts them as rejected points. |
| `TRUSTED_PROXIES` | No | `127.0.0.1,::1` | CIDRs allowed to set the real-client-IP header. See the warning below. |
| `CLIENT_IP_HEADER` | No | `cf-connecting-ip` | Header your proxy sets with the real client IP. Use `x-forwarded-for` for most proxies. |
| `ALLOW_PRIVATE_TARGETS` | No | `false` | Allow uptime checks against private/localhost addresses. **Keep `false` in production** (it is the SSRF guard). Only enable if you monitor LAN hosts. |
| `SECRET_KEY` | No | – | A random string of at least 32 characters, like the output of `openssl rand -base64 32`. The API uses it to encrypt the headers and auth of uptime checks, and the tokens and webhook URLs of integrations. Without it, you can not add headers or auth to a check. The install script makes one for you. Keep a copy: if you lose or change it, the API can not read the saved secrets, and you must enter them again. |
| `SLACK_CLIENT_ID` / `SLACK_CLIENT_SECRET` | No | – | Slack integration. |
| `DISCORD_CLIENT_ID` / `DISCORD_CLIENT_SECRET` | No | – | Discord integration. |
| `TELEGRAM_BOT_TOKEN` | No | – | Telegram integration. |

> **Security — `TRUSTED_PROXIES`:** the client IP drives rate limiting and audit
> logs. Only list the exact address your reverse proxy connects *from*. Never add
> a broad or shared network (e.g. a shared Docker bridge like `172.16.0.0/12`),
> or a co-located container could spoof `CLIENT_IP_HEADER` and bypass rate limits.
> If the proxy is on the same host over loopback, the default is fine.

---

## 3. Option A — Docker

The image is published to `ghcr.io/arikchakma/daroyan/api` and is **linux/amd64
only**. On ARM hosts, use the no-Docker path below (or build your own image).

`compose.yml`:

```yaml
services:
  daroyan:
    image: ghcr.io/arikchakma/daroyan/api:0.0.1
    restart: unless-stopped
    environment:
      APP_URL: https://monitor.example.com
      GOOGLE_CLIENT_ID: your-client-id
      GOOGLE_CLIENT_SECRET: your-client-secret
      ALLOWED_EMAILS: you@example.com
      DATABASE_URL: sqlite:///app/data/daroyan.db?mode=rwc
      DUCKDB_PATH: /app/data/daroyan.duckdb
      CLIENT_IP_HEADER: x-forwarded-for
      TRUSTED_PROXIES: 127.0.0.1,::1
      SECRET_KEY: output-of-openssl-rand-base64-32
    volumes:
      - ./data:/app/data
    ports:
      - "127.0.0.1:8900:8900"   # only the reverse proxy needs to reach it
```

```sh
docker compose up -d
docker compose logs -f daroyan   # confirm "listening on ..."
```

`install.sh` served from your domain downloads the agent from the GitHub
release matching your server version.

Ping checks need an ICMP socket. Docker allows it for every user by default. If
a ping check says it can not open an ICMP socket, add `cap_add: [NET_RAW]` to
the service.

---

## 4. Option B — Without Docker (systemd, one command)

The dashboard is inside the binary, so this is just the API binary plus a
service unit. `install-server.sh` does all of it — downloads the binary, creates the `daroyan` user and data dir, writes the env file and
a systemd unit, and starts the service:

```sh
curl -fsSL https://raw.githubusercontent.com/arikchakma/daroyan/main/crates/daroyan-api/install-server.sh | \
  sudo DAROYAN_APP_URL=https://monitor.example.com \
       GOOGLE_CLIENT_ID=your-client-id \
       GOOGLE_CLIENT_SECRET=your-client-secret \
       ALLOWED_EMAILS=you@example.com sh
```

**Prefer a file for secrets.** Inline vars land in your shell history and in
`ps` output. Write a prepared env file (see the table in section 2 for the keys)
and pass it instead — the installer copies it to `/etc/daroyan.env` with `600`
perms:

```sh
cat > /root/daroyan.env <<'EOF'
APP_URL=https://monitor.example.com
GOOGLE_CLIENT_ID=your-client-id
GOOGLE_CLIENT_SECRET=your-client-secret
ALLOWED_EMAILS=you@example.com
CLIENT_IP_HEADER=x-forwarded-for
DATABASE_URL=sqlite:///var/lib/daroyan-api/daroyan.db?mode=rwc
DUCKDB_PATH=/var/lib/daroyan-api/daroyan.duckdb
EOF

curl -fsSL https://raw.githubusercontent.com/arikchakma/daroyan/main/crates/daroyan-api/install-server.sh | \
  sudo DAROYAN_ENV_FILE=/root/daroyan.env sh
```

When you pass a file it is used **verbatim** (not merged), so include the data
paths above — otherwise the DB lands in a default subpath. Any key you leave out falls back to its
built-in default from section 2. It installs to
`/usr/local/bin/daroyan-api`, runs it as the `daroyan-api` user, keeps data in
`/var/lib/daroyan-api`, and config in `/etc/daroyan.env`. An older install kept
its data in `/var/lib/daroyan`, which the agent also uses. A rerun moves the
API's database files to `/var/lib/daroyan-api` and updates the paths
in `/etc/daroyan.env`. The agent's files stay where they are. Pin a release with `DAROYAN_VERSION=v0.0.1` (default:
`latest`). Re-running upgrades the binary and **keeps** your existing
`/etc/daroyan.env` (unless you pass `DAROYAN_ENV_FILE` again).

```sh
sudo journalctl -u daroyan-api -f   # confirm "listening on ..."
```

Change any setting by editing `/etc/daroyan.env`, then
`sudo systemctl restart daroyan-api`. (See the env table in section 2.)

> The manual equivalent is just: download `daroyan-api` from the release, create
> a service user + data dir, write `/etc/daroyan.env`, and drop a systemd unit
> with `EnvironmentFile=/etc/daroyan.env` and `ExecStart=/usr/local/bin/daroyan-api`.
> The script is only automating those five steps.

---

## 5. Reverse proxy (TLS)

The proxy terminates TLS and forwards the real client IP. Example with Caddy —
note it sets `X-Forwarded-For`, which matches `CLIENT_IP_HEADER=x-forwarded-for`:

```
monitor.example.com {
    encode gzip
    reverse_proxy 127.0.0.1:8900 {
        header_up X-Forwarded-For {remote_host}
    }
    header Strict-Transport-Security "max-age=31536000; includeSubDomains"
}
```

The app sends its own CSP, `X-Frame-Options`, `X-Content-Type-Options`, and
`Referrer-Policy`. Add HSTS at the proxy as shown (the app does not set it,
since it does not terminate TLS).

---

## 6. First login

1. Open `https://monitor.example.com`.
2. Sign in with Google using an address listed in `ALLOWED_EMAILS` — you become
   an admin.
3. Invite teammates from **Settings → Members** (they sign in with Google; you
   choose admin or member).

`ALLOWED_EMAILS` admins are always admins and cannot be removed from the UI;
everyone else is managed through the members list.

---

## 7. Connecting agents

On each host you want to monitor, create an install token in the dashboard
(**admin only**), then:

```sh
curl -fsSL https://monitor.example.com/install.sh | \
  sudo DAROYAN_TOKEN=dy_agent_... DAROYAN_API_URL=https://monitor.example.com sh
```

- Install tokens are **single-use and last 24 hours by default**. For Ansible,
  cloud-init or other automation, create a key in **Settings → Agents** that
  never expires and works for any number of servers. Revoking a key stops new
  enrollments; servers that already enrolled keep their own token.
- The agent downloads itself from the GitHub release that matches your server
  version, so the host needs outbound HTTPS to `github.com`.
- The agent runs as the `daroyan` user with no capabilities, and cannot start,
  stop or restart other services. Add `DAROYAN_COMMANDS=1` to the install command to allow
  process restarts, and `DAROYAN_PROCESS_IO=1` for per-process disk I/O through
  a separate, sandboxed `daroyan-io` helper. A rerun keeps what a server
  already has.
- To let admins start/stop/restart processes from the dashboard, install with
  `DAROYAN_COMMANDS=1` and set `agent: commands: true` in
  `/etc/daroyan/agent.yml` on the host.
- If the API is behind Cloudflare Access, create a service token in Cloudflare
  and add `DAROYAN_HEADERS` to the install command. Also send the two headers
  when you download `install.sh`:

  ```sh
  curl -fsSL -H "CF-Access-Client-Id: <id>" -H "CF-Access-Client-Secret: <secret>" \
    https://monitor.example.com/install.sh | \
    sudo DAROYAN_TOKEN=dy_agent_... DAROYAN_API_URL=https://monitor.example.com \
    DAROYAN_HEADERS="CF-Access-Client-Id: <id>, CF-Access-Client-Secret: <secret>" sh
  ```

  The script writes the headers to `api.headers` in a new
  `/etc/daroyan/agent.yml`. If the file already exists, add them by hand:

  ```yaml
  api:
    url: https://monitor.example.com
    headers:
      CF-Access-Client-Id: <id>
      CF-Access-Client-Secret: <secret>
  ```

- Everything else the agent watches (processes, ports, log files, disks) is set
  in `/etc/daroyan/agent.yml` and `/etc/daroyan/conf.d/*.yml`. See the
  [agent config reference](./crates/daroyan-agent/README.md#config) and
  [`agent.example.yml`](./crates/daroyan-agent/agent.example.yml). Restart the
  agent after a change: `sudo systemctl restart daroyan`.

---

## 8. Data and backups

Everything lives under your data volume/dir:

- `daroyan.db` — SQLite: users, servers, checks, incidents, settings.
- `daroyan.duckdb` — DuckDB: metrics, logs, traces.

Back up the whole data directory. For the Docker setup, back up the mounted
`./data` volume.

The DuckDB file is not copied anywhere on its own. Set `ARCHIVE_URL` and the
API keeps a copy of every DuckDB table in the bucket, see
[Table archive](#table-archive). Without it, back up the data directory
yourself.

A `daroyan.duckdb` file made by 0.0.29 or older is not compressed. To get a
compressed file, stop the API, delete `daroyan.duckdb` and `daroyan.duckdb.wal`,
and start the API again. You lose logs, traces, metrics, uptime results and cron
runs. Servers, alerts and settings are kept.

Set `DUCKDB_MAX_SIZE_GB` to limit the data DuckDB keeps. Over the limit, the API
deletes the oldest logs and traces, but keeps the newest hour. The file does not
get smaller, it only stops growing.

### Log archive

Set `ARCHIVE_URL` to keep logs longer than `LOG_RETENTION_DAYS` in a bucket.
Any S3-compatible store works. We recommend Cloudflare R2, because it does not
charge to read data back.

Every hour, the API writes the new logs to one Parquet file for each hour of
log time. It uploads them to
`<prefix>/logs/v1/tenant=default/dt=<date>/hour=<hour>/`. Each attribute
becomes its own column, named `a.<key>`, and each resource attribute is named
`r.<key>`. A file has at most 1,000 of these columns. The other keys go into the
`_rest_attributes` and `_rest_resource` columns.

Once an hour, the API also does upkeep on the bucket:

- It merges the files of each day into one file, 6 hours after the day ends.
  A day with more than 512 MB of files is merged into one file per hour.
  Files that name or type a column differently are not merged, so no value
  changes. Late lines for a merged day are merged again only when they reach
  24 files or a tenth of the day's size. A merge runs in its own small DuckDB
  with 1 thread and 256 MB of memory, so it does not slow down other queries.
- It deletes files that are older than `ARCHIVE_RETENTION_DAYS`. It removes a
  file from its list first and deletes the object 2 hours later, so a search
  that already started can finish.

If an export, a merge or a delete fails, Settings shows the error in the
Archived Logs row. A merge or delete error clears after the next upkeep that
runs without one.

Next to each Parquet file, the API writes a small `<file>.parquet.json` file.
It holds the time range, row count, services and columns of the file, and the
files that it replaces. The API writes it after the Parquet file is uploaded,
so a Parquet file without one is an unfinished upload and is not used.

Before each export and each upkeep, the API compares its list of files with
the bucket. If the DuckDB file was lost, or restored from an older backup, the
API adds the missing files from their JSON files and skips the files that a
newer export or merge replaced. You do not need to do anything. Start the API
with the same `ARCHIVE_URL` and you can search the archive again.

Search reads DuckDB first. When it needs lines that are older than
`LOG_RETENTION_DAYS`, it reads the files in the bucket, one day at a time, newest
first. After each day, it checks whether it has read 2 GB of files or run for
20 seconds. If it has, it returns the lines it found and a `next` value to
search further. One day is always read in full, so a busy day can take longer.

When the archive is on, the API does not delete a log from DuckDB until it is
in the bucket. If `DUCKDB_MAX_SIZE_GB` is reached first, the API deletes the
logs anyway and writes an error with the number of logs it lost.

To set up R2:

1. Create a bucket, for example `daroyan-logs`.
2. Create an R2 API token with "Object Read & Write" access to that bucket.
3. Set `ARCHIVE_URL=s3://daroyan-logs`, `ARCHIVE_ENDPOINT`,
   `ARCHIVE_ACCESS_KEY_ID` and `ARCHIVE_SECRET_ACCESS_KEY`.
4. Optional: add a lifecycle rule on the `logs/` prefix that deletes objects a
   week after `ARCHIVE_RETENTION_DAYS`, for example after 97 days. The API
   deletes old files itself, so the rule only catches what it missed. Add a
   rule that ends unfinished multipart uploads after 7 days too. R2 has this
   rule by default. Do not
   set the rule to fewer days than `ARCHIVE_RETENTION_DAYS`.

At startup, the API writes and deletes a small `.daroyan-check` object. If
that fails, it writes an error and keeps running, and the logs stay in DuckDB.

You can read the files with any Parquet tool, for example DuckDB:

```sql
SELECT logged_at, service, message, "a.http.status"
FROM read_parquet('daroyan-logs/logs/v1/tenant=default/dt=2026-11-18/*/*.parquet')
ORDER BY logged_at DESC;
```

### Table archive

With `ARCHIVE_URL` set, the API also copies the other DuckDB tables to the
bucket: server states, disks, events, traces, exceptions, uptime results, cron
runs, metric points, metric rollups, metric series, log volume, access sources
and deleted servers, checks and crons. So you do not need a separate DuckDB
backup.

Every hour, for each table, the API writes the rows that came in since the last
export to Parquet files, one file for each day, and uploads them to
`<prefix>/tables/v1/<table>/dt=<date>/<from>-<until>.parquet`. `from` and
`until` are the times the rows came in, in milliseconds. The first export after
an upgrade uploads all existing rows, one file for each day. Small tables
(metric series, access sources and deleted items) are copied in full to
`<prefix>/tables/v1/<table>/snapshot.parquet` instead.

Once an hour, during upkeep, the API merges the files of each finished day into
one file. It also deletes files whose rows are all older than the table's
retention: `RETENTION_DAYS` for most tables, 90 days for uptime results and
cron runs, and the metric retention settings for metrics.

If the DuckDB file is lost, start the API with an empty data directory and the
same `ARCHIVE_URL`. Before its first table export, the API downloads the table
files and loads them into DuckDB. It then removes the rows of servers, checks
and crons that were deleted. Logs come back from the log archive as usual. You
lose at most the last hour of data, which was not exported yet. Rows that come
in while the API restores are kept.

The API also restores when its DuckDB file is older than the bucket, for
example after you bring back an old disk snapshot. It then loads only the rows
that the DuckDB file does not have yet. When the DuckDB file is up to date with
the bucket, the API does not restore.

---

## 9. Pre-production checklist

- [ ] **Confirm the server starts** — watch the logs for `listening on ...`
      after first boot. (First start opens DuckDB; on a fresh host it may fetch a
      DuckDB extension, so allow outbound HTTPS the first time.)
- [ ] TLS terminates at the proxy; the app is **not** exposed directly
      (`HOST=127.0.0.1` with the proxy on the same host, or bound only to the
      proxy's network).
- [ ] `CLIENT_IP_HEADER` matches what your proxy sets, and `TRUSTED_PROXIES`
      lists only the proxy — never a shared network.
- [ ] `ALLOW_PRIVATE_TARGETS` is unset/`false` unless you intentionally monitor
      private hosts.
- [ ] Google redirect URI exactly equals `${APP_URL}/v1/auth/google/callback`.
- [ ] The data directory is on persistent storage and included in backups.
