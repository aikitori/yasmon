use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Neuer Monitor-Typ = neue Variante + Zweig in kind()/check().
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Monitor {
    Ping {
        host: String,
    },
    Http {
        url: String,
        /// erwarteter Status: 200 oder [200, 401]
        #[serde(default = "default_status")]
        status: Codes,
        contains: Option<String>,
        /// ungültige/selbstsignierte Zertifikate akzeptieren
        #[serde(default)]
        insecure: bool,
    },
    /// TCP-Port erreichbar
    Tcp {
        host: String,
        port: u16,
    },
    /// TLS-Zertifikat: gültig (System-Trust-Store, Hostname) und noch > warn_days
    Cert {
        host: String,
        #[serde(default = "default_tls_port")]
        port: u16,
        #[serde(default = "default_warn_days")]
        warn_days: i64,
    },
    /// Dauerhafte Verbindung, eine je Broker. Ohne topic: nur "verbunden?".
    /// Mit topic: letzte Nachricht wird geprüft – condition ("> 20", "= ON"), optional JSON-field und max_age.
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
    /// Lokale systemd-Unit muss aktiv sein (z. B. "nginx.service", "backup.timer")
    Systemd {
        unit: String,
    },
    /// Befehl auf einem entfernten Rechner per ssh (nur Schlüssel-Login): Exit 0 = OK, sonst FAIL
    Ssh {
        /// "user@host" oder ein Host-Alias aus ~/.ssh/config
        target: String,
        port: Option<u16>,
        command: String,
    },
    /// Eigenes Skript (via sh -c): Exit 0 = OK, sonst FAIL; erste Zeile der Ausgabe = Meldung
    Script {
        command: String,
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
            Monitor::Tcp { .. } => "tcp",
            Monitor::Cert { .. } => "cert",
            Monitor::Mqtt { .. } => "mqtt",
            Monitor::Systemd { .. } => "systemd",
            Monitor::Ssh { .. } => "ssh",
            Monitor::Script { .. } => "script",
        }
    }

    /// Feldprüfung über serde hinaus, beim Speichern aufgerufen.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Monitor::Mqtt { topic, field, condition, .. } => {
                match topic {
                    Some(t) if !rumqttc::valid_filter(t) => return Err(format!("topic '{t}' ungültig")),
                    None if field.is_some() || condition.is_some() => {
                        return Err("field/condition brauchen ein topic".into());
                    }
                    _ => {}
                }
                condition.as_deref().map_or(Ok(()), |c| parse_condition(c).map(|_| ()))
            }
            Monitor::Systemd { unit } if unit.trim().is_empty() || unit.starts_with('-') => {
                Err(format!("unit '{unit}' ungültig"))
            }
            // "-" am Anfang würde ssh als Option lesen
            Monitor::Ssh { target, .. } if target.trim().is_empty() || target.starts_with('-') => {
                Err(format!("target '{target}' ungültig"))
            }
            Monitor::Ssh { command, .. } if command.trim().is_empty() => Err("command ist leer".into()),
            Monitor::Script { command } if command.trim().is_empty() => Err("command ist leer".into()),
            _ => Ok(()),
        }
    }

    /// Ok((meldung, gemessene Zeit in ms falls genauer als die Gesamtdauer)) oder Err(fehlermeldung)
    pub async fn check(&self, timeout: Duration) -> Result<(String, Option<f64>), String> {
        let plain = |r: Result<String, String>| r.map(|m| (m, None));
        match self {
            Monitor::Ping { host } => ping(host, timeout).await,
            Monitor::Http { url, status, contains, insecure } => {
                plain(http(url, status, contains.as_deref(), *insecure, timeout).await)
            }
            Monitor::Tcp { host, port } => plain(tcp(host, *port).await),
            Monitor::Cert { host, port, warn_days } => plain(cert(host, *port, *warn_days).await),
            Monitor::Mqtt { host, port, tls, username, password, topic, field, condition, max_age } => {
                let key = BrokerKey {
                    host: host.clone(),
                    port: *port,
                    tls: *tls,
                    username: username.clone(),
                    password: password.clone(),
                };
                plain(mqtt(&key, topic.as_deref(), field.as_deref(), condition.as_deref(), *max_age, timeout).await)
            }
            Monitor::Systemd { unit } => plain(systemd(unit).await),
            Monitor::Ssh { target, port, command } => plain(ssh(target, *port, command, timeout).await),
            Monitor::Script { command } => plain(script(command).await),
        }
    }
}

// ponytail: System-ping statt Raw-Socket, braucht kein CAP_NET_RAW; Ceiling: ein Prozess pro Check
/// Liefert die echte RTT; die Prozessdauer (1–3 ms Start) würde LAN-Pings verfälschen.
async fn ping(host: &str, timeout: Duration) -> Result<(String, Option<f64>), String> {
    let out = Command::new("ping")
        .args(["-c1", "-n", "-W", &timeout.as_secs().max(1).to_string(), "--", host])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("ping nicht ausführbar: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if out.status.success() {
        let rtt = stdout.split("time=").nth(1).and_then(|s| s.split_whitespace().next());
        return Ok((rtt.map_or("erreichbar".into(), |t| format!("rtt {t} ms")), rtt.and_then(|t| t.parse().ok())));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last = stderr.lines().chain(stdout.lines()).rfind(|l| !l.trim().is_empty());
    Err(last.unwrap_or("keine Antwort").trim().to_string())
}

async fn http(
    url: &str,
    want: &Codes,
    contains: Option<&str>,
    insecure: bool,
    timeout: Duration,
) -> Result<String, String> {
    let client = if insecure { insecure_http() } else { crate::http() };
    let r = client.get(url).timeout(timeout).send().await.map_err(|e| chain(&e))?;
    let code = r.status().as_u16();
    if !want.contains(code) {
        return Err(format!("HTTP {code}, erwartet {}", want.show()));
    }
    if let Some(c) = contains {
        let body = r.text().await.map_err(|e| chain(&e))?;
        if !body.contains(c) {
            return Err(format!("'{c}' nicht im Body"));
        }
    }
    Ok(format!("HTTP {code}"))
}

fn insecure_http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap())
}

async fn tcp(host: &str, port: u16) -> Result<String, String> {
    tokio::net::TcpStream::connect((host, port)).await.map_err(|e| chain(&e))?;
    Ok(format!("Port {port} offen"))
}

async fn cert(host: &str, port: u16, warn_days: i64) -> Result<String, String> {
    use rustls_platform_verifier::ConfigVerifierExt;
    use tokio_rustls::rustls::{ClientConfig, pki_types::ServerName};
    static CFG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let cfg =
        CFG.get_or_init(|| ClientConfig::with_platform_verifier().map(Arc::new).map_err(|e| e.to_string())).clone()?;
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("{host}: {e}"))?;
    let stream = tokio::net::TcpStream::connect((host, port)).await.map_err(|e| chain(&e))?;
    // Ungültige/abgelaufene/falsche Zertifikate scheitern schon hier mit sprechender Meldung
    let tls = tokio_rustls::TlsConnector::from(cfg).connect(name, stream).await.map_err(|e| chain(&e))?;
    let der = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).ok_or("kein Zertifikat")?;
    let (_, x) = x509_parser::parse_x509_certificate(der).map_err(|e| e.to_string())?;
    let not_after = x.validity().not_after;
    let days = (not_after.timestamp() - crate::now() as i64) / 86400;
    let msg = format!("gültig noch {days} Tage (bis {not_after})");
    if days < warn_days { Err(msg) } else { Ok(msg) }
}

// ---------- MQTT: eine dauerhafte Verbindung je Broker, Monitore melden nur ihr Topic an ----------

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
    /// abonnierte Filter -> letzte passende Nachricht (empfangen, topic, payload)
    filters: HashMap<String, Option<(Instant, String, String)>>,
}

// ponytail: Verbindungen leben bis Prozessende, entfernte Topics bleiben abonniert (harmlos)
fn broker(key: &BrokerKey) -> Arc<Broker> {
    use rumqttc::{AsyncClient, MqttOptions, Transport};
    static BROKERS: OnceLock<Mutex<HashMap<BrokerKey, Arc<Broker>>>> = OnceLock::new();
    let mut map = BROKERS.get_or_init(Default::default).lock().unwrap();
    let id = map.len(); // eindeutig je Broker, solange die Map nur wächst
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
                // clean session -> nach jedem (Re-)Connect alles neu abonnieren, als ein Request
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
                tokio::time::sleep(Duration::from_secs(5)).await; // nächster poll() verbindet neu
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
) -> Result<String, String> {
    let b = broker(key);
    let mut fresh = false; // erster Check nach Anmeldung des Topics bzw. vor dem ersten Connect
    {
        let mut st = b.st.lock().unwrap();
        if let Some(t) = topic
            && !st.filters.contains_key(t)
        {
            st.filters.insert(t.to_string(), None);
            // nicht verbunden: ConnAck abonniert alle Filter; schlägt es fehl, nächster Check versucht es neu
            if st.connected && b.client.try_subscribe(t, rumqttc::QoS::AtMostOnce).is_err() {
                st.filters.remove(t);
            }
            fresh = true;
        }
        fresh |= !st.connected && st.err.is_empty();
    }
    // Nur beim ersten Mal kurz auf Verbindung und erste (retained) Nachricht warten,
    // sonst sofort bewerten – ein stilles Topic soll nicht jeden Check verlangsamen.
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
) -> Result<String, String> {
    if !st.connected {
        return Err(if st.err.is_empty() { "verbinde…".into() } else { format!("nicht verbunden: {}", st.err) });
    }
    let Some(t) = topic else { return Ok("verbunden".into()) };
    let Some((at, real_topic, payload)) = st.filters.get(t).cloned().flatten() else {
        return Err(format!("noch keine Nachricht auf {t}"));
    };
    let age = at.elapsed();
    if let Some(max) = max_age.filter(|m| age > *m) {
        return Err(format!("{real_topic}: letzte Nachricht vor {}s (max {}s)", age.as_secs(), max.as_secs()));
    }
    let value = extract(&payload, field).map_err(|e| format!("{real_topic}: {e}"))?;
    match condition {
        Some(c) if !compare(&value, c)? => Err(format!("{real_topic}: {value} – erwartet {c}")),
        _ => Ok(format!("{real_topic}: {value}")),
    }
}

/// Wert aus dem Payload: ganz, oder per field ("a.b") aus JSON.
fn extract(payload: &str, field: Option<&str>) -> Result<String, String> {
    let Some(f) = field else { return Ok(first_line(payload)) };
    let v: Value = serde_json::from_str(payload).map_err(|_| format!("kein JSON: {}", first_line(payload)))?;
    match v.pointer(&format!("/{}", f.replace('.', "/"))) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(x) => Ok(x.to_string()),
        None => Err(format!("Feld '{f}' fehlt")),
    }
}

fn parse_condition(c: &str) -> Result<(&'static str, &str), String> {
    let c = c.trim();
    ["==", ">=", "<=", "=", "<", ">"]
        .into_iter()
        .find_map(|op| c.strip_prefix(op).map(|rhs| (op, rhs.trim())))
        .ok_or_else(|| format!("condition '{c}': Operator fehlt (=, <, >, >=, <=)"))
}

/// Zahlen werden numerisch verglichen, alles andere als Text.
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

/// Wertet die Ausgabe von `systemctl show -p LoadState,ActiveState,SubState` aus.
fn systemd_state(out: &str) -> Result<String, String> {
    let get = |k: &str| out.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("?");
    if get("LoadState") == "not-found" {
        return Err("Unit nicht gefunden".into());
    }
    let msg = format!("{} ({})", get("ActiveState"), get("SubState"));
    if get("ActiveState") == "active" { Ok(msg) } else { Err(msg) }
}

async fn script(command: &str) -> Result<String, String> {
    run(Command::new("sh").args(["-c", command])).await
}

// ponytail: System-ssh statt SSH-Bibliothek – nutzt ~/.ssh/config, Schlüssel und known_hosts des yasmon-Benutzers
async fn ssh(target: &str, port: Option<u16>, command: &str, timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new("ssh");
    cmd.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new"]) // nie nach Passwort fragen
        .args(["-o", &format!("ConnectTimeout={}", timeout.as_secs().max(1))]);
    if let Some(p) = port {
        cmd.args(["-p", &p.to_string()]);
    }
    run(cmd.args(["--", target, command])).await
}

/// Führt einen Befehl aus: Exit 0 = OK, sonst FAIL; Meldung = erste Ausgabezeile (stdout, sonst stderr).
async fn run(cmd: &mut Command) -> Result<String, String> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let out = cmd.kill_on_drop(true).output().await.map_err(|e| format!("{program}: {e}"))?;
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

/// Erste nicht-leere Zeile, gekürzt – für Meldungen aus fremder Ausgabe.
fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect()
}

/// reqwest-Fehler sagen erst mit ihrer source()-Kette, was los ist.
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
    fn conditions() {
        assert!(compare("21.5", "> 20").unwrap());
        assert!(!compare("21.5", "< 20").unwrap());
        assert!(compare("20", ">= 20.0").unwrap());
        assert!(compare("20", "<=20").unwrap());
        assert!(compare("9", "< 10").unwrap()); // numerisch, nicht "9" > "10"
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
            Err("Unit nicht gefunden".into())
        );
        // Timer/oneshot: "active (waiting)" zählt als OK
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
}
