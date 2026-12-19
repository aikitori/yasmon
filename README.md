# yasmon – yet another status monitor

[![build](https://github.com/aikitori/yasmon/actions/workflows/build.yml/badge.svg)](https://github.com/aikitori/yasmon/actions/workflows/build.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-stable-orange.svg)
![platform](https://img.shields.io/badge/platform-Linux-lightgrey.svg)

A small, self-hosted status monitor in a single binary: it checks hosts, websites, certificates, MQTT topics,
systemd units and anything you can script, keeps a history in SQLite and alerts you when something breaks.
In the spirit of [simplemonitor](https://github.com/jamesoff/simplemonitor), with a web UI for both the status
page and the configuration. The UI is in German.

> **Note:** this is a side project, vibecoded for fun. It works for me and is tested, but expect rough edges.

## Features

**Checks**
- `ping` – real round-trip time, no root needed (uses the system `ping`)
- `http` – status code (one or several, e.g. `200, 401`), text that must or must not be in the body, maximum response
  time, method, headers and body (e.g. a POST with a token), optional self-signed certificates
- `dns` – a record (A, AAAA, CNAME, MX, TXT, …) resolves, optionally to an expected value and at a given DNS server
- `tcp` – port reachable
- `cert` – TLS certificate valid for the host and not expiring within *n* days (any port, e.g. 8883)
- `mqtt` – one persistent connection per broker; watch a topic (wildcards allowed), read a JSON field and compare
  it with `=`, `<`, `>`, `<=`, `>=`, optionally require a maximum message age
- `systemd` – a local unit is active
- `ssh` – run a command on a remote host (key login only): exit code 0 = OK, first line of output = message
- `script` – any shell command, same rules
- `push` – the other way round: a device, cron job or backup calls a URL; FAIL if no call arrives within a maximum age
- `ssh` and `script` take an optional interpreter such as `bash` or `python3`; it gets the (multi-line) command on stdin

**Behaviour**
- Dependencies: if a router is down, the checks behind it are skipped instead of alerting one by one; the
  notification names them ("also affected: …")
- Grace period: only fail after *n* failed checks in a row
- Reminders: while a check stays FAIL, alert again after a time you set per check (e.g. `6h`)
- Tags for filtering, a tag bar coloured by the worst state, bookmarkable filters (`/#tag=vpn`)
- Checks can be disabled without deleting them

**Web UI**
- Public, compact status page: failures first, sortable columns, search, 24 h availability, history per check with a timeline
  and a response-time chart, browser notifications on failure and recovery
- Value column per type: response time, days left for certificates, age of the last push against its maximum,
  the value read from MQTT
- Phone layout, installable as an app (PWA); needs HTTPS with a certificate the phone trusts, not the self-signed one
- Web UI in English or German (toggle in the header)
- Admin area protected by a token: create and edit checks in forms, tags as chips, name suggestions for
  dependencies, sortable list, "Check now" with the result right away, bulk edit (dependencies, tags, interval, … for many checks at once),
  mass import from CSV (`;` or `,`, Excel-friendly)
- Backup and restore of the whole database (checks, notifications, history) from the admin area
- HTTP and HTTPS; without your own certificate yasmon creates a self-signed one and reuses it

**History and alerts**
- Log page with the failures and recoveries of all checks in chronological order
- Every result is stored in SQLite. Older data is thinned out automatically (raw for 2 days, then 10-minute,
  hourly and daily buckets), but kept at full resolution around state changes and never mixes failures with OK
- Notifications by email (SMTP with STARTTLS/TLS) or webhook: the status as JSON or your own
  payload with placeholders like `{name}`, `{state}`, `{msg}`, with ready-made templates for ntfy, Gotify, Telegram,
  Discord and Slack/Mattermost; custom HTTP headers and a "send test" button
- Default channels for all checks, or a channel selection per check

## Installation

Requires Linux (x86_64 or arm64) with `ping`, plus `systemctl` and `ssh` if you use those checks.

### Debian / Ubuntu package

Download the `.deb` from the [latest release](https://github.com/aikitori/yasmon/releases/latest) and install it:

```sh
sudo apt install ./yasmon_*.deb
sudo grep admin_token /etc/yasmon/yasmon.toml    # generated on install
```

The package creates the system user `yasmon`, installs the config as `/etc/yasmon/yasmon.toml` (kept on
upgrades), and enables and starts the systemd service. Open `http://<host>:8080/` for the status page and
`http://<host>:8080/admin` to add checks. Data lives in `/var/lib/yasmon`. After editing the config:
`sudo systemctl restart yasmon`.

### Binary archive

The release also has `.tar.gz` archives with the binary, the example config and the systemd unit. To try it in
the foreground, set `admin_token` in `yasmon.toml` and run `./yasmon yasmon.toml`.

To run it as a service, install the files the way the package does:

```sh
sudo useradd --system --home-dir /var/lib/yasmon --shell /usr/sbin/nologin yasmon
sudo install -m 755 yasmon /usr/bin/
sudo install -d /etc/yasmon
sudo install -m 640 -g yasmon yasmon.toml /etc/yasmon/
sudoedit /etc/yasmon/yasmon.toml      # set admin_token (openssl rand -hex 24)
sudo install -m 644 packaging/yasmon.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now yasmon
```

### From source

```sh
cargo build --release      # target/release/yasmon
cargo deb                  # Debian package, needs `cargo install cargo-deb`
```

### SSH checks under the service

[`packaging/yasmon.service`](packaging/yasmon.service) runs yasmon with a hardened sandbox; `/var/lib/yasmon` is
also the home directory of the service user. For `ssh` checks it needs a key: the check form in the admin area
shows the public key with a copy button (and can create one), or create it on the command line and connect once
to check the host key:

```sh
sudo -u yasmon ssh-keygen -t ed25519 -N "" -f /var/lib/yasmon/.ssh/id_ed25519
sudo -u yasmon ssh admin@server1 true
```

The service gets `CAP_NET_RAW` for `ping` and nothing else. Your own `script` checks run inside the same sandbox:
`/home` is hidden, so put scripts under `/opt` or `/usr/local`, and add `ReadWritePaths=` if they need to write
elsewhere.

## Configuration

`yasmon.toml` only holds the basics, checks and notifications live in the database and are edited in the web UI:

```toml
db = "yasmon.db"

[web]
listen = "0.0.0.0:8080"
admin_token = "..."              # openssl rand -hex 24; without it the admin area is locked
https_listen = "0.0.0.0:8443"    # optional
# tls_cert = "fullchain.pem"     # optional, otherwise self-signed
# tls_key  = "privkey.pem"

[defaults]
interval = "60s"
timeout = "10s"
fail_after = 2
```

## Push checks

Create a check of type `push` with a maximum age. The form shows its URL, the token in it is random and secret:

```sh
curl -fsS -m 10 "https://yasmon.example.com/push/<token>"                        # I am alive
curl -fsS -m 10 "https://yasmon.example.com/push/<token>?state=fail&msg=disk+full"  # report a failure
backup.sh && curl -fsS -m 10 "https://yasmon.example.com/push/<token>"           # FAIL if the backup fails or never runs
```

Every call is evaluated right away. A reported failure turns the check FAIL at once, without the grace period; a
missing call is noticed at the check's interval. Until the first call it is shown as skipped, for the maximum age at most.

The Healthchecks suffixes work too, so tools with a Healthchecks hook (e.g. borgmatic) can use the push URL as their
ping URL: `/push/<token>/fail` reports a failure, `/push/<token>/<exit code>` reports OK for 0 and a failure otherwise,
`/push/<token>/start` and `/push/<token>/log` are accepted and change nothing.

## CSV import

First row: field names, one check per row, empty cells are ignored, checks with the same name are replaced.

```csv
name;type;host;url;port;topic;field;condition;depends;tags
Router;ping;192.0.2.1;;;;;;;network
Website;http;;https://example.com;;;;;Router;web
Room temperature;mqtt;192.0.2.10;;1883;home/+/temp;temp;> 18;;mqtt
```

## Security

- Whoever knows a push URL can report a state and a message for that one check, nothing else.
- The admin token protects everything that can run commands (`script`, `ssh`); keep it secret and prefer HTTPS.
- Checks run as the user running yasmon. `ssh` checks use that user's keys, `~/.ssh/config` and `known_hosts`
  (new hosts are accepted on first contact).
- The database contains webhook URLs, webhook headers, SMTP and MQTT passwords – do not commit it. The same goes for
  backups downloaded from the admin area.

## License

[MIT](LICENSE)
