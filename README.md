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
- `http` – status code (one or several, e.g. `200, 401`), optional text in the body, optional self-signed certificates
- `tcp` – port reachable
- `cert` – TLS certificate valid for the host and not expiring within *n* days (any port, e.g. 8883)
- `mqtt` – one persistent connection per broker; watch a topic (wildcards allowed), read a JSON field and compare
  it with `=`, `<`, `>`, `<=`, `>=`, optionally require a maximum message age
- `systemd` – a local unit is active
- `ssh` – run a command on a remote host (key login only): exit code 0 = OK, first line of output = message
- `script` – any shell command, same rules

**Behaviour**
- Dependencies: if a router is down, the checks behind it are skipped instead of alerting one by one
- Grace period: only fail after *n* failed checks in a row
- Tags for filtering, a tag bar coloured by the worst state, bookmarkable filters (`/#tag=vpn`)
- Checks can be disabled without deleting them

**Web UI**
- Public, compact status page: failures first, search, 24 h availability, history per check with a timeline
  and a response-time chart, browser notifications on failure and recovery
- Admin area protected by a token: create and edit checks in forms, tags as chips, name suggestions for
  dependencies, mass import from CSV (`;` or `,`, Excel-friendly)
- HTTP and HTTPS; without your own certificate yasmon creates a self-signed one and reuses it

**History and alerts**
- Every result is stored in SQLite. Older data is thinned out automatically (raw for 2 days, then 10-minute,
  hourly and daily buckets), but kept at full resolution around state changes and never mixes failures with OK
- Notifications via webhook: Microsoft Teams (Workflows, Adaptive Card) or plain JSON (ntfy, Node-RED, …),
  with a "send test" button

## Quick start

Requires Linux with `ping`, plus `systemctl` and `ssh` if you use those checks.

```sh
cargo build --release
cp yasmon.toml /etc/yasmon.toml        # set admin_token!
./target/release/yasmon /etc/yasmon.toml
```

Then open `http://localhost:8080/` for the status page and `http://localhost:8080/admin` to add checks.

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

## CSV import

First row: field names, one check per row, empty cells are ignored, checks with the same name are replaced.

```csv
name;type;host;url;port;topic;field;condition;depends;tags
Router;ping;192.0.2.1;;;;;;;network
Website;http;;https://example.com;;;;;Router;web
Room temperature;mqtt;192.0.2.10;;1883;home/+/temp;temp;> 18;;mqtt
```

## Security

- The admin token protects everything that can run commands (`script`, `ssh`); keep it secret and prefer HTTPS.
- Checks run as the user running yasmon. `ssh` checks use that user's keys, `~/.ssh/config` and `known_hosts`
  (new hosts are accepted on first contact).
- The database contains webhook URLs and MQTT passwords – do not commit it.

## License

[MIT](LICENSE)
