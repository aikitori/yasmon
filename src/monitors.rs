use crate::Outcome;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// New check type = new variant + branch in kind()/check().
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Monitor {
    Ping {
        host: String,
    },
    Http {
        url: String,
        /// expected status: 200 or [200, 401]
        #[serde(default = "default_status")]
        status: Codes,
        contains: Option<String>,
        /// FAIL if the body contains this text (e.g. "error")
        not_contains: Option<String>,
        /// accept invalid/self-signed certificates
        #[serde(default)]
        insecure: bool,
        /// GET (default), HEAD, POST, PUT, PATCH, DELETE or OPTIONS
        method: Option<String>,
        /// one "Name: Value" per line, e.g. Authorization
        headers: Option<String>,
        /// request body, e.g. JSON for POST
        body: Option<String>,
        /// FAIL if the response takes longer (ms)
        max_ms: Option<u64>,
    },
    /// DNS record: resolvable, optionally with an expected value, optionally at a given server
    Dns {
        /// name to resolve, e.g. example.com
        host: String,
        /// A (default), AAAA, CNAME, MX, NS, TXT, PTR, SOA, SRV, CAA
        record: Option<String>,
        /// "192.0.2.53" or "192.0.2.53:5353"; empty = the system's resolver
        server: Option<String>,
        /// OK only if one of the answers is this value
        expect: Option<String>,
    },
    /// TCP port reachable
    Tcp {
        host: String,
        port: u16,
    },
    /// TLS certificate: valid (system trust store, host name) and more than warn_days left
    Cert {
        host: String,
        #[serde(default = "default_tls_port")]
        port: u16,
        #[serde(default = "default_warn_days")]
        warn_days: i64,
    },
    /// Persistent connection, one per broker. Without topic: only "connected?".
    /// With topic: the last message is checked – condition ("> 20", "= ON"), optional JSON field and max_age.
    Mqtt {
        host: String,
        #[serde(default = "default_mqtt_port")]
        port: u16,
        #[serde(default)]
        tls: bool,
        username: Option<String>,
        password: Option<String>,
        topic: Option<String>,
        field: Option<String>,
        condition: Option<String>,
        #[serde(default, with = "humantime_serde")]
        max_age: Option<Duration>,
    },
    /// a local systemd unit must be active (e.g. "nginx.service", "backup.timer")
    Systemd {
        unit: String,
    },
    /// command on a remote host via ssh (key login only): exit 0 = OK, otherwise FAIL
    Ssh {
        /// "user@host" or a host alias from ~/.ssh/config
        target: String,
        port: Option<u16>,
        /// e.g. "bash" or "python3": runs on the target and gets the command on stdin; empty = login shell
        interpreter: Option<String>,
        command: String,
    },
    /// own script: exit 0 = OK, otherwise FAIL; first line of output = message
    Script {
        /// e.g. "bash" or "python3 -u": gets the command on stdin; empty = sh -c
        interpreter: Option<String>,
        command: String,
    },
    /// Passive: a device or job calls /push/<token>; FAIL if the last call is older than max_age
    /// or reported a failure itself. Evaluated by `push()`, not by `check()`.
    Push {
        token: String,
        #[serde(with = "humantime_serde")]
        max_age: Duration,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Codes {
    One(u16),
    Many(Vec<u16>),
}
impl Codes {
    fn contains(&self, c: u16) -> bool {
        match self {
            Codes::One(x) => *x == c,
            Codes::Many(v) => v.contains(&c),
        }
    }
    fn show(&self) -> String {
        match self {
            Codes::One(x) => x.to_string(),
            Codes::Many(v) => v.iter().map(u16::to_string).collect::<Vec<_>>().join("/"),
        }
    }
}
fn default_status() -> Codes {
    Codes::One(200)
}
fn default_tls_port() -> u16 {
    443
}
fn default_warn_days() -> i64 {
    14
}
fn default_mqtt_port() -> u16 {
    1883
}

impl Monitor {
    pub fn kind(&self) -> &'static str {
        match self {
            Monitor::Ping { .. } => "ping",
            Monitor::Http { .. } => "http",
            Monitor::Dns { .. } => "dns",
            Monitor::Tcp { .. } => "tcp",
            Monitor::Cert { .. } => "cert",
            Monitor::Mqtt { .. } => "mqtt",
            Monitor::Systemd { .. } => "systemd",
            Monitor::Ssh { .. } => "ssh",
            Monitor::Script { .. } => "script",
            Monitor::Push { .. } => "push",
        }
    }

    pub fn push_token(&self) -> Option<&str> {
        match self {
            Monitor::Push { token, .. } => Some(token),
            _ => None,
        }
    }

    /// Field validation beyond serde, called when saving.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Monitor::Mqtt { topic, field, condition, .. } => {
                match topic {
                    Some(t) if !rumqttc::valid_filter(t) => return Err(format!("topic '{t}' is invalid")),
                    None if field.is_some() || condition.is_some() => {
                        return Err("field/condition need a topic".into());
                    }
                    _ => {}
                }
                condition.as_deref().map_or(Ok(()), |c| parse_condition(c).map(|_| ()))
            }
            Monitor::Http { method, headers, .. } => {
                http_method(method.as_deref())?;
                crate::sinks::header_map(headers.as_deref()).map(|_| ())
            }
            Monitor::Dns { host, record, server, .. } => {
                if host.trim().is_empty() {
                    return Err("host missing".into());
                }
                record_type(record.as_deref())?;
                server.as_deref().map_or(Ok(()), |s| dns_server(s).map(|_| ()))
            }
            Monitor::Systemd { unit } if unit.trim().is_empty() || unit.starts_with('-') => {
                Err(format!("unit '{unit}' is invalid"))
            }
            // a leading "-" would be read by ssh as an option
            Monitor::Ssh { target, .. } if target.trim().is_empty() || target.starts_with('-') => {
                Err(format!("target '{target}' is invalid"))
            }
            Monitor::Ssh { command, .. } if command.trim().is_empty() => Err("command is empty".into()),
            Monitor::Script { command, .. } if command.trim().is_empty() => Err("command is empty".into()),
            // the token is the only protection of the push URL
            Monitor::Push { token, .. }
                if token.len() < 16 || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
            {
                Err("token needs at least 16 characters (letters, digits, - and _)".into())
            }
            Monitor::Push { max_age, .. } if max_age.is_zero() => Err("max_age must be greater than 0".into()),
            _ => Ok(()),
        }
    }

    /// Ok((message, measured time in ms if more precise than the total duration, value shown instead of
    /// the response time)) or Err(error message)
    pub async fn check(&self, timeout: Duration) -> Result<(String, Option<f64>, Option<Detail>), String> {
        let plain = |r: Result<String, String>| r.map(|m| (m, None, None));
        let timed = |r: Result<(String, Option<f64>), String>| r.map(|(m, ms)| (m, ms, None));
        match self {
            Monitor::Ping { host } => timed(ping(host, timeout).await),
            Monitor::Http { url, status, contains, not_contains, insecure, method, headers, body, max_ms } => {
                let req = HttpReq {
                    url,
                    method: method.as_deref(),
                    headers: headers.as_deref(),
                    body: body.as_deref(),
                    insecure: *insecure,
                };
                let want = HttpWant {
                    status,
                    contains: contains.as_deref(),
                    not_contains: not_contains.as_deref(),
                    max_ms: *max_ms,
                };
                timed(http(&req, &want, timeout).await)
            }
            Monitor::Dns { host, record, server, expect } => {
                plain(dns(host, record.as_deref(), server.as_deref(), expect.as_deref(), timeout).await)
            }
            Monitor::Tcp { host, port } => plain(tcp(host, *port).await),
            Monitor::Cert { host, port, warn_days } => {
                cert(host, *port, *warn_days).await.map(|(m, days)| (m, None, Some(Detail::Days { days })))
            }
            Monitor::Mqtt { host, port, tls, username, password, topic, field, condition, max_age } => {
                let key = BrokerKey {
                    host: host.clone(),
                    port: *port,
                    tls: *tls,
                    username: username.clone(),
                    password: password.clone(),
                };
                mqtt(&key, topic.as_deref(), field.as_deref(), condition.as_deref(), *max_age, timeout)
                    .await
                    .map(|(m, value)| (m, None, value.map(|value| Detail::Value { value })))
            }
            Monitor::Systemd { unit } => plain(systemd(unit).await),
            Monitor::Ssh { target, port, interpreter, command } => {
                plain(ssh(target, *port, interp(interpreter), command, timeout).await)
            }
            Monitor::Script { interpreter, command } => plain(script(interp(interpreter), command).await),
            Monitor::Push { .. } => Err("push checks are passive".into()), // never called, see run()
        }
    }
}

/// Shown on the status page instead of the response time, where that says nothing.
#[derive(serde::Serialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Detail {
    /// cert: days until the certificate expires
    Days { days: i64 },
    /// push: time of the last call and the allowed age (s); the page counts the age up itself
    Pushed { at: u64, max: u64 },
    /// mqtt: the value read from the topic
    Value { value: String },
}

// ---------- Push: the last call of /push/<token>, kept in the DB so that it survives a restart ----------

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum PushState {
    #[serde(skip)]
    /// no call yet; `ts` is when the check started waiting
    Waiting,
    Ok,
    Fail,
}

pub struct Push {
    pub ts: u64,
    pub state: PushState,
    pub msg: String,
}

pub fn push(last: &Push, max_age: Duration, now: u64) -> Outcome {
    let age = Duration::from_secs(now.saturating_sub(last.ts));
    let show = humantime_serde::re::humantime::format_duration;
    let with_msg = |s: String| if last.msg.is_empty() { s } else { format!("{} ({s})", last.msg) };
    match last.state {
        PushState::Waiting if age > max_age => Outcome::Fail(format!("no push received for {}", show(age))),
        PushState::Waiting => Outcome::Skipped("waiting for the first push".into()),
        _ if age > max_age => Outcome::Fail(format!("last push {} ago (max {})", show(age), show(max_age))),
        PushState::Ok => Outcome::Ok(with_msg(format!("push {} ago", show(age)))),
        PushState::Fail => Outcome::Fail(with_msg(format!("failure reported {} ago", show(age)))),
    }
}

// ponytail: system ping instead of a raw socket; ceiling: one process per check
/// Returns the real RTT; the process duration (1–3 ms startup) would distort LAN pings.
async fn ping(host: &str, timeout: Duration) -> Result<(String, Option<f64>), String> {
    let out = Command::new("ping")
        .args(["-c1", "-n", "-W", &timeout.as_secs().max(1).to_string(), "--", host])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("cannot run ping: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if out.status.success() {
        let rtt = stdout.split("time=").nth(1).and_then(|s| s.split_whitespace().next());
        return Ok((rtt.map_or("reachable".into(), |t| format!("rtt {t} ms")), rtt.and_then(|t| t.parse().ok())));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last = stderr.lines().chain(stdout.lines()).rfind(|l| !l.trim().is_empty());
    Err(last.unwrap_or("no reply").trim().to_string())
}

struct HttpReq<'a> {
    url: &'a str,
    method: Option<&'a str>,
    headers: Option<&'a str>,
    body: Option<&'a str>,
    insecure: bool,
}

struct HttpWant<'a> {
    status: &'a Codes,
    contains: Option<&'a str>,
    not_contains: Option<&'a str>,
    max_ms: Option<u64>,
}

fn http_method(m: Option<&str>) -> Result<reqwest::Method, String> {
    let m = m.map(str::trim).filter(|m| !m.is_empty()).unwrap_or("GET").to_uppercase();
    match m.as_str() {
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" => Ok(m.parse().unwrap()),
        _ => Err(format!("method '{m}' is invalid")),
    }
}

/// The time counts until the body is read (if a text has to be checked), like a browser would wait.
async fn http(req: &HttpReq<'_>, want: &HttpWant<'_>, timeout: Duration) -> Result<(String, Option<f64>), String> {
    let client = if req.insecure { insecure_http() } else { crate::http() };
    let mut rb = client
        .request(http_method(req.method)?, req.url)
        .headers(crate::sinks::header_map(req.headers)?)
        .timeout(timeout);
    if let Some(b) = req.body.filter(|b| !b.is_empty()) {
        rb = rb.body(b.to_string());
    }
    let t0 = Instant::now();
    let r = rb.send().await.map_err(|e| chain(&e))?;
    let code = r.status().as_u16();
    if !want.status.contains(code) {
        return Err(format!("HTTP {code}, expected {}", want.status.show()));
    }
    if want.contains.is_some() || want.not_contains.is_some() {
        let body = r.text().await.map_err(|e| chain(&e))?;
        if let Some(c) = want.contains.filter(|c| !body.contains(c)) {
            return Err(format!("'{c}' not in body"));
        }
        if let Some(c) = want.not_contains.filter(|c| body.contains(c)) {
            return Err(format!("'{c}' in body"));
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if let Some(max) = want.max_ms.filter(|m| ms > *m as f64) {
        return Err(format!("HTTP {code}, slow: {ms:.0} ms (max {max} ms)"));
    }
    Ok((format!("HTTP {code}"), Some(ms)))
}

fn record_type(r: Option<&str>) -> Result<hickory_resolver::proto::rr::RecordType, String> {
    use hickory_resolver::proto::rr::RecordType::*;
    let r = r.map(str::trim).filter(|r| !r.is_empty()).unwrap_or("A").to_uppercase();
    let t = r.parse().map_err(|_| format!("record type '{r}' is invalid"))?;
    match t {
        A | AAAA | CNAME | MX | NS | TXT | PTR | SOA | SRV | CAA => Ok(t),
        _ => Err(format!("record type '{r}' is not supported")),
    }
}

fn dns_server(s: &str) -> Result<std::net::SocketAddr, String> {
    let s = s.trim();
    s.parse()
        .or_else(|_| s.parse::<std::net::IpAddr>().map(|ip| (ip, 53).into()))
        .map_err(|_| format!("server '{s}' is not an IP address (optionally with :port)"))
}

/// Answers in the zone file notation without the trailing dot of names ("10 mail.example.com").
async fn dns(
    host: &str,
    record: Option<&str>,
    server: Option<&str>,
    expect: Option<&str>,
    timeout: Duration,
) -> Result<String, String> {
    use hickory_resolver::config::{NameServerConfig, ResolverConfig};
    use hickory_resolver::net::runtime::TokioRuntimeProvider;
    use hickory_resolver::{Resolver, TokioResolver};
    let rtype = record_type(record)?;
    // a new resolver per check: no cache, so every check really asks
    let mut b = match server.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let addr = dns_server(s)?;
            let mut ns = NameServerConfig::udp_and_tcp(addr.ip());
            ns.connections.iter_mut().for_each(|c| c.port = addr.port());
            TokioResolver::builder_with_config(
                ResolverConfig::from_name_servers(vec![ns]),
                TokioRuntimeProvider::default(),
            )
        }
        None => Resolver::builder_tokio().map_err(|e| format!("resolver: {e}"))?,
    };
    let o = b.options_mut();
    o.cache_size = 0;
    o.timeout = timeout;
    o.attempts = 1;
    let resolver = b.build().map_err(|e| format!("resolver: {e}"))?;
    // FQDN: no search domains from resolv.conf
    let name = format!("{}.", host.trim().trim_end_matches('.'));
    let lookup = resolver.lookup(name.as_str(), rtype).await.map_err(|e| match () {
        _ if e.is_nx_domain() => format!("{} does not exist (NXDOMAIN)", host.trim()),
        _ if e.is_no_records_found() => format!("no {rtype} record"),
        _ => e.to_string(),
    })?;
    let answers: Vec<String> = lookup
        .answers()
        .iter()
        .filter(|r| r.record_type() == rtype)
        .map(|r| r.data.to_string().trim_end_matches('.').to_string())
        .collect();
    if answers.is_empty() {
        return Err(format!("no {rtype} record"));
    }
    let shown = answers.join(", ");
    match expect.map(|e| e.trim().trim_end_matches('.')).filter(|e| !e.is_empty()) {
        Some(e) if !answers.iter().any(|a| a.eq_ignore_ascii_case(e) || a.trim_matches('"') == e) => {
            Err(format!("{shown} – expected {e}"))
        }
        _ => Ok(shown),
    }
}

fn insecure_http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap())
}

async fn tcp(host: &str, port: u16) -> Result<String, String> {
    tokio::net::TcpStream::connect((host, port)).await.map_err(|e| chain(&e))?;
    Ok(format!("port {port} open"))
}

async fn cert(host: &str, port: u16, warn_days: i64) -> Result<(String, i64), String> {
    use rustls_platform_verifier::ConfigVerifierExt;
    use tokio_rustls::rustls::{ClientConfig, pki_types::ServerName};
    static CFG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let cfg =
        CFG.get_or_init(|| ClientConfig::with_platform_verifier().map(Arc::new).map_err(|e| e.to_string())).clone()?;
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("{host}: {e}"))?;
    let stream = tokio::net::TcpStream::connect((host, port)).await.map_err(|e| chain(&e))?;
    // invalid/expired/wrong certificates already fail here with a meaningful message
    let tls = tokio_rustls::TlsConnector::from(cfg).connect(name, stream).await.map_err(|e| chain(&e))?;
    let der = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).ok_or("no certificate")?;
    let (_, x) = x509_parser::parse_x509_certificate(der).map_err(|e| e.to_string())?;
    let not_after = x.validity().not_after;
    let days = (not_after.timestamp() - crate::now() as i64) / 86400;
    let msg = format!("valid for {days} more days (until {not_after})");
    if days < warn_days { Err(msg) } else { Ok((msg, days)) }
}

// ---------- MQTT: one persistent connection per broker, checks only register their topic ----------

#[derive(Hash, PartialEq, Eq, Clone)]
struct BrokerKey {
    host: String,
    port: u16,
    tls: bool,
    username: Option<String>,
    password: Option<String>,
}

struct Broker {
    client: rumqttc::AsyncClient,
    st: Mutex<BrokerState>,
}

#[derive(Default)]
struct BrokerState {
    connected: bool,
    err: String,
    /// subscribed filter -> last matching message (received, topic, payload)
    filters: HashMap<String, Option<(Instant, String, String)>>,
}

// ponytail: connections live until the process exits, removed topics stay subscribed (harmless)
fn broker(key: &BrokerKey) -> Arc<Broker> {
    use rumqttc::{AsyncClient, MqttOptions, Transport};
    static BROKERS: OnceLock<Mutex<HashMap<BrokerKey, Arc<Broker>>>> = OnceLock::new();
    let mut map = BROKERS.get_or_init(Default::default).lock().unwrap();
    let id = map.len(); // unique per broker as long as the map only grows
    map.entry(key.clone())
        .or_insert_with(|| {
            let mut o = MqttOptions::new(format!("yasmon-{}-{id}", std::process::id()), &key.host, key.port);
            o.set_clean_session(true);
            if let Some(u) = &key.username {
                o.set_credentials(u, key.password.clone().unwrap_or_default());
            }
            if key.tls {
                o.set_transport(Transport::tls_with_default_config());
            }
            let (client, ev) = AsyncClient::new(o, 100);
            let b = Arc::new(Broker { client, st: Mutex::default() });
            tokio::spawn(listen(b.clone(), ev));
            b
        })
        .clone()
}

async fn listen(b: Arc<Broker>, mut ev: rumqttc::EventLoop) {
    use rumqttc::{Event, Packet, QoS, SubscribeFilter};
    loop {
        match ev.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                let mut st = b.st.lock().unwrap();
                st.connected = true;
                st.err.clear();
                // clean session -> resubscribe everything after every (re)connect, as one request
                let subs: Vec<_> =
                    st.filters.keys().map(|f| SubscribeFilter::new(f.clone(), QoS::AtMostOnce)).collect();
                if !subs.is_empty() {
                    let _ = b.client.try_subscribe_many(subs);
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                let payload = String::from_utf8_lossy(&p.payload).into_owned();
                let now = Instant::now();
                for (f, last) in b.st.lock().unwrap().filters.iter_mut() {
                    if rumqttc::matches(&p.topic, f) {
                        *last = Some((now, p.topic.clone(), payload.clone()));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                {
                    let mut st = b.st.lock().unwrap();
                    st.connected = false;
                    st.err = chain(&e);
                }
                tokio::time::sleep(Duration::from_secs(5)).await; // the next poll() reconnects
            }
        }
    }
}

async fn mqtt(
    key: &BrokerKey,
    topic: Option<&str>,
    field: Option<&str>,
    condition: Option<&str>,
    max_age: Option<Duration>,
    timeout: Duration,
) -> Result<(String, Option<String>), String> {
    let b = broker(key);
    let mut fresh = false; // first check after registering the topic or before the first connect
    {
        let mut st = b.st.lock().unwrap();
        if let Some(t) = topic
            && !st.filters.contains_key(t)
        {
            st.filters.insert(t.to_string(), None);
            // not connected: ConnAck subscribes all filters; if that fails, the next check tries again
            if st.connected && b.client.try_subscribe(t, rumqttc::QoS::AtMostOnce).is_err() {
                st.filters.remove(t);
            }
            fresh = true;
        }
        fresh |= !st.connected && st.err.is_empty();
    }
    // Only the first time wait briefly for the connection and the first (retained) message,
    // otherwise evaluate right away – a quiet topic should not slow down every check.
    let deadline = Instant::now() + if fresh { timeout.mul_f32(0.8) } else { Duration::ZERO };
    loop {
        {
            let st = b.st.lock().unwrap();
            let ready = st.connected && topic.is_none_or(|t| st.filters.get(t).is_some_and(Option::is_some));
            if ready || Instant::now() >= deadline {
                return evaluate(&st, topic, field, condition, max_age);
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn evaluate(
    st: &BrokerState,
    topic: Option<&str>,
    field: Option<&str>,
    condition: Option<&str>,
    max_age: Option<Duration>,
) -> Result<(String, Option<String>), String> {
    if !st.connected {
        return Err(if st.err.is_empty() { "connecting…".into() } else { format!("not connected: {}", st.err) });
    }
    let Some(t) = topic else { return Ok(("connected".into(), None)) };
    let Some((at, real_topic, payload)) = st.filters.get(t).cloned().flatten() else {
        return Err(format!("no message on {t} yet"));
    };
    let age = at.elapsed();
    if let Some(max) = max_age.filter(|m| age > *m) {
        return Err(format!("{real_topic}: last message {}s ago (max {}s)", age.as_secs(), max.as_secs()));
    }
    let value = extract(&payload, field).map_err(|e| format!("{real_topic}: {e}"))?;
    match condition {
        Some(c) if !compare(&value, c)? => Err(format!("{real_topic}: {value} – expected {c}")),
        _ => Ok((format!("{real_topic}: {value}"), Some(value))),
    }
}

/// Value from the payload: as a whole, or by field ("a.b") from JSON.
fn extract(payload: &str, field: Option<&str>) -> Result<String, String> {
    let Some(f) = field else { return Ok(first_line(payload)) };
    let v: Value = serde_json::from_str(payload).map_err(|_| format!("not JSON: {}", first_line(payload)))?;
    match v.pointer(&format!("/{}", f.replace('.', "/"))) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(x) => Ok(x.to_string()),
        None => Err(format!("field '{f}' missing")),
    }
}

fn parse_condition(c: &str) -> Result<(&'static str, &str), String> {
    let c = c.trim();
    ["==", ">=", "<=", "=", "<", ">"]
        .into_iter()
        .find_map(|op| c.strip_prefix(op).map(|rhs| (op, rhs.trim())))
        .ok_or_else(|| format!("condition '{c}': operator missing (=, <, >, >=, <=)"))
}

/// Numbers are compared numerically, everything else as text.
fn compare(value: &str, cond: &str) -> Result<bool, String> {
    let (op, rhs) = parse_condition(cond)?;
    let v = value.trim();
    let ord = match (v.parse::<f64>(), rhs.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b).ok_or("NaN")?,
        _ => v.cmp(rhs),
    };
    Ok(match op {
        "<" => ord.is_lt(),
        ">" => ord.is_gt(),
        ">=" => ord.is_ge(),
        "<=" => ord.is_le(),
        _ => ord.is_eq(),
    })
}

async fn systemd(unit: &str) -> Result<String, String> {
    let out = Command::new("systemctl")
        .args(["show", "-p", "LoadState,ActiveState,SubState", "--", unit])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("systemctl: {e}"))?;
    if !out.status.success() {
        return Err(first_line(&String::from_utf8_lossy(&out.stderr)));
    }
    systemd_state(&String::from_utf8_lossy(&out.stdout))
}

/// Evaluates the output of `systemctl show -p LoadState,ActiveState,SubState`.
fn systemd_state(out: &str) -> Result<String, String> {
    let get = |k: &str| out.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("?");
    if get("LoadState") == "not-found" {
        return Err("unit not found".into());
    }
    let msg = format!("{} ({})", get("ActiveState"), get("SubState"));
    if get("ActiveState") == "active" { Ok(msg) } else { Err(msg) }
}

/// Interpreter given and not blank.
fn interp(i: &Option<String>) -> Option<&str> {
    i.as_deref().map(str::trim).filter(|i| !i.is_empty())
}

async fn script(interpreter: Option<&str>, command: &str) -> Result<String, String> {
    match interpreter {
        // "python3 -u" -> program + arguments, the command goes to stdin
        Some(i) => {
            let mut parts = i.split_whitespace();
            let mut cmd = Command::new(parts.next().unwrap_or_default());
            run(cmd.args(parts), Some(command)).await
        }
        None => run(Command::new("sh").args(["-c", command]), None).await,
    }
}

// ponytail: system ssh instead of an SSH library – uses ~/.ssh/config, keys and known_hosts of the yasmon user
async fn ssh(
    target: &str,
    port: Option<u16>,
    interpreter: Option<&str>,
    command: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut cmd = Command::new("ssh");
    cmd.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new"]) // never ask for a password
        .args(["-o", &format!("ConnectTimeout={}", timeout.as_secs().max(1))]);
    if let Some(p) = port {
        cmd.args(["-p", &p.to_string()]);
    }
    match interpreter {
        // the remote shell starts the interpreter, which reads the command from stdin
        Some(i) => run(cmd.args(["--", target, i]), Some(command)).await,
        None => run(cmd.args(["--", target, command]), None).await,
    }
}

/// Runs a command: exit 0 = OK, otherwise FAIL; message = first output line (stdout, else stderr).
async fn run(cmd: &mut Command, input: Option<&str>) -> Result<String, String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    cmd.kill_on_drop(true).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
        // write in the background so a chatty child cannot block on a full stdout; drop = EOF
        let text = text.to_string();
        tokio::spawn(async move {
            let _ = pipe.write_all(text.as_bytes()).await;
        });
    }
    let out = child.wait_with_output().await.map_err(|e| format!("{program}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let msg = Some(first_line(&stdout)).filter(|s| !s.is_empty()).unwrap_or_else(|| first_line(&stderr));
    match (out.status.success(), msg.is_empty()) {
        (true, true) => Ok("OK".into()),
        (true, false) => Ok(msg),
        (false, true) => Err(format!("{}", out.status)),
        (false, false) => Err(msg),
    }
}

/// First non-empty line, shortened – for messages from external output.
fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect()
}

/// reqwest errors only tell what is wrong together with their source() chain.
pub fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s += &format!(": {x}");
        src = x.source();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_and_dns_fields() {
        assert_eq!(http_method(None).unwrap(), reqwest::Method::GET);
        assert_eq!(http_method(Some(" post ")).unwrap(), reqwest::Method::POST);
        assert!(http_method(Some("BREW")).is_err());
        assert_eq!(record_type(None).unwrap().to_string(), "A");
        assert_eq!(record_type(Some("mx")).unwrap().to_string(), "MX");
        assert!(record_type(Some("AXFR")).is_err());
        assert!(record_type(Some("nope")).is_err());
        assert_eq!(dns_server("9.9.9.9").unwrap().to_string(), "9.9.9.9:53");
        assert_eq!(dns_server("192.168.1.1:5353").unwrap().port(), 5353);
        assert_eq!(dns_server("[2620:fe::fe]:53").unwrap().port(), 53);
        assert!(dns_server("dns.example.com").is_err());
    }

    #[test]
    fn mqtt_value_for_the_status_page() {
        let mut st = BrokerState { connected: true, ..Default::default() };
        st.filters
            .insert("home/+/temp".into(), Some((Instant::now(), "home/kitchen/temp".into(), r#"{"t": 21.5}"#.into())));
        let (msg, value) = evaluate(&st, Some("home/+/temp"), Some("t"), Some("> 18"), None).unwrap();
        assert_eq!((msg.as_str(), value.as_deref()), ("home/kitchen/temp: 21.5", Some("21.5")));
        assert_eq!(evaluate(&st, None, None, None, None).unwrap().1, None); // only "connected"
        assert!(evaluate(&st, Some("home/+/temp"), Some("t"), Some("> 30"), None).is_err());
    }

    #[test]
    fn push_states() {
        let max = Duration::from_secs(60);
        let p = |state, msg: &str, now| push(&Push { ts: 100, state, msg: msg.into() }, max, now);
        assert!(matches!(p(PushState::Waiting, "", 160), Outcome::Skipped(_)));
        assert!(matches!(p(PushState::Waiting, "", 161), Outcome::Fail(_)));
        assert!(matches!(p(PushState::Ok, "done", 160), Outcome::Ok(m) if m == "done (push 1m ago)"));
        assert!(matches!(p(PushState::Ok, "done", 161), Outcome::Fail(m) if m == "last push 1m 1s ago (max 1m)"));
        assert!(matches!(p(PushState::Fail, "", 101), Outcome::Fail(_)));
        assert!(matches!(p(PushState::Ok, "", 50), Outcome::Ok(_))); // clock set back
    }

    #[test]
    fn conditions() {
        assert!(compare("21.5", "> 20").unwrap());
        assert!(!compare("21.5", "< 20").unwrap());
        assert!(compare("20", ">= 20.0").unwrap());
        assert!(compare("20", "<=20").unwrap());
        assert!(compare("9", "< 10").unwrap()); // numeric, not "9" > "10"
        assert!(compare("ON", "= ON").unwrap());
        assert!(compare("ON", "== ON").unwrap());
        assert!(!compare("OFF", "= ON").unwrap());
        assert!(compare("x", "20").is_err());
    }

    #[test]
    fn systemd_states() {
        assert_eq!(
            systemd_state("LoadState=loaded\nActiveState=active\nSubState=running\n"),
            Ok("active (running)".into())
        );
        assert_eq!(
            systemd_state("LoadState=loaded\nActiveState=failed\nSubState=failed\n"),
            Err("failed (failed)".into())
        );
        assert_eq!(
            systemd_state("LoadState=not-found\nActiveState=inactive\nSubState=dead\n"),
            Err("unit not found".into())
        );
        // timer/oneshot: "active (waiting)" counts as OK
        assert!(systemd_state("LoadState=loaded\nActiveState=active\nSubState=waiting\n").is_ok());
    }

    #[test]
    fn extraction() {
        assert_eq!(extract(" 42 \n", None).unwrap(), "42");
        assert_eq!(extract(r#"{"a":{"b":21.5}}"#, Some("a.b")).unwrap(), "21.5");
        assert_eq!(extract(r#"{"state":"ON"}"#, Some("state")).unwrap(), "ON");
        assert_eq!(extract(r#"{"l":[1,7]}"#, Some("l.1")).unwrap(), "7");
        assert!(extract(r#"{"a":1}"#, Some("b")).is_err());
        assert!(extract("nope", Some("a")).is_err());
    }

    #[tokio::test]
    async fn interpreter() {
        // without interpreter: sh -c, several lines, the last exit code counts
        assert_eq!(script(None, "echo one\necho two").await, Ok("one".into()));
        assert_eq!(script(None, "echo one\nfalse").await, Err("one".into()));
        // with interpreter: the command arrives on stdin (cat echoes it)
        assert_eq!(script(Some("cat"), "hello\n").await, Ok("hello".into()));
        assert_eq!(script(Some("sh -s"), "echo $0 >/dev/null; exit 3").await, Err("exit status: 3".into()));
        assert!(script(Some("no-such-interpreter"), "x").await.unwrap_err().contains("no-such-interpreter"));
        assert_eq!(interp(&Some("  ".into())), None);
    }
}
