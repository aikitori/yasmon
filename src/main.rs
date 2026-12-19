mod db;
mod monitors;
mod sinks;
mod web;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::task::JoinHandle;

// ---------- Base config (yasmon.toml) ----------

#[derive(Deserialize)]
struct Config {
    #[serde(default = "default_db")]
    db: String,
    #[serde(default)]
    web: WebCfg,
    #[serde(default)]
    defaults: Defaults,
}

fn default_db() -> String {
    "yasmon.db".into()
}

#[derive(Deserialize)]
pub struct WebCfg {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Without a token the admin area is locked.
    pub admin_token: Option<String>,
    /// additional HTTPS, e.g. "0.0.0.0:8443"
    pub https_listen: Option<String>,
    /// own certificate (PEM); without: a self-signed one is created and stored next to the DB
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
}
fn default_listen() -> String {
    "0.0.0.0:8080".into()
}
impl Default for WebCfg {
    fn default() -> Self {
        Self { listen: default_listen(), admin_token: None, https_listen: None, tls_cert: None, tls_key: None }
    }
}

#[derive(Deserialize, Clone)]
#[serde(default)]
struct Defaults {
    #[serde(with = "humantime_serde")]
    interval: Duration,
    #[serde(with = "humantime_serde")]
    timeout: Duration,
    fail_after: u32,
}
impl Default for Defaults {
    fn default() -> Self {
        Self { interval: Duration::from_secs(60), timeout: Duration::from_secs(10), fail_after: 1 }
    }
}

// ---------- Checks (in the DB, maintained via /admin) ----------

#[derive(Deserialize)]
pub struct MonitorCfg {
    name: String,
    #[serde(default, with = "humantime_serde")]
    interval: Option<Duration>,
    #[serde(default, with = "humantime_serde")]
    timeout: Option<Duration>,
    fail_after: Option<u32>,
    /// If one of these checks is FAIL/SKIPPED, this one is skipped instead of checked.
    #[serde(default)]
    depends: Vec<String>,
    /// free-form keywords for filtering
    #[serde(default)]
    tags: Vec<String>,
    /// stays stored but is not checked
    #[serde(default)]
    disabled: bool,
    /// notification channels for this check; missing = the default channels, empty = none
    notify: Option<Vec<String>>,
    /// while FAIL: alert again after this time (empty = only once)
    #[serde(default, with = "humantime_serde")]
    repeat: Option<Duration>,
    #[serde(flatten)]
    check: monitors::Monitor,
}

/// Validates the whole check list: fields, unique names, dependencies without cycles.
pub fn parse_monitors(list: &[Value]) -> Result<Vec<MonitorCfg>, String> {
    let mut out = Vec::new();
    for v in list {
        let label = v.get("name").and_then(Value::as_str).unwrap_or("?").to_string();
        let mut m: MonitorCfg = serde_json::from_value(v.clone()).map_err(|e| format!("'{label}': {e}"))?;
        m.tags = m.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        if m.name.trim().is_empty() {
            return Err("name missing".into());
        }
        m.check.validate().map_err(|e| format!("'{label}': {e}"))?;
        out.push(m);
    }
    let names: HashSet<&str> = out.iter().map(|m| m.name.as_str()).collect();
    if names.len() != out.len() {
        return Err("check names must be unique".into());
    }
    for m in &out {
        if let Some(d) = m.depends.iter().find(|d| !names.contains(d.as_str())) {
            return Err(format!("'{}': dependency '{d}' does not exist", m.name));
        }
    }
    let mut tokens = HashSet::new();
    if let Some(m) = out.iter().find(|m| m.check.push_token().is_some_and(|t| !tokens.insert(t))) {
        return Err(format!("'{}': another check already uses this push token", m.name));
    }
    // ponytail: O(n²) cycle search, fine for hundreds of checks
    let mut done: HashSet<&str> = HashSet::new();
    loop {
        let before = done.len();
        for m in &out {
            if m.depends.iter().all(|d| done.contains(d.as_str())) {
                done.insert(&m.name);
            }
        }
        if done.len() == out.len() {
            return Ok(out);
        }
        if done.len() == before {
            let cyc: Vec<_> = out.iter().filter(|m| !done.contains(m.name.as_str())).map(|m| m.name.as_str()).collect();
            return Err(format!("cyclic dependency: {}", cyc.join(", ")));
        }
    }
}

pub fn parse_sinks(list: &[Value]) -> Result<Vec<sinks::Sink>, String> {
    let mut out: Vec<sinks::Sink> = Vec::new();
    for v in list {
        let label = v.get("name").and_then(Value::as_str).unwrap_or("?");
        let s: sinks::Sink = serde_json::from_value(v.clone()).map_err(|e| format!("'{label}': {e}"))?;
        if s.name.trim().is_empty() {
            return Err("name missing".into());
        }
        if out.iter().any(|o| o.name == s.name) {
            return Err(format!("'{}' exists twice", s.name));
        }
        // "none" is the admin UI's word for "no notifications" on a check
        if s.name == "none" {
            return Err("'none' is reserved, choose another name".into());
        }
        s.validate()?;
        out.push(s);
    }
    Ok(out)
}

// ---------- State ----------

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Unknown,
    Ok,
    Fail,
    Skipped,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Ok => "ok",
            State::Fail => "fail",
            State::Skipped => "skipped",
        }
    }
}

#[derive(Serialize, Clone)]
pub struct Status {
    pub name: String,
    pub kind: &'static str,
    pub state: State,
    pub msg: String,
    pub last_check: u64,
    pub since: u64,
    pub failures: u32,
    pub latency_ms: f64,
    pub tags: Vec<String>,
    /// shown instead of the response time (cert, push, mqtt); none after a failure
    pub detail: Option<monitors::Detail>,
    /// counts the runs, lets "Check now" see that its check has run
    #[serde(skip)]
    pub runs: u64,
}

pub enum Outcome {
    Ok(String),
    Fail(String),
    Skipped(String),
}

/// Applies a check result. true = change worth an alert (-> FAIL or FAIL -> OK).
fn apply(st: &mut Status, outcome: Outcome, fail_after: u32, now: u64) -> bool {
    let old = st.state;
    let new = match outcome {
        Outcome::Ok(m) => {
            st.failures = 0;
            st.msg = m;
            State::Ok
        }
        Outcome::Skipped(m) => {
            st.failures = 0;
            st.msg = m;
            State::Skipped
        }
        Outcome::Fail(m) => {
            st.failures += 1;
            st.msg = m;
            // grace period: until fail_after is reached, the old state stays
            if st.failures >= fail_after { State::Fail } else { old }
        }
    };
    st.last_check = now;
    if new != old {
        st.state = new;
        st.since = now;
    }
    new != old && (new == State::Fail || (old == State::Fail && new == State::Ok))
}

/// Reminder while a check stays FAIL. Counts from the last alert, or from the start of the failure
/// (after a reload of the checks the task is new, the failure is not).
fn remind(st: &Status, repeat: Option<u64>, last_alert: u64, now: u64) -> bool {
    st.state == State::Fail && repeat.is_some_and(|r| now.saturating_sub(last_alert.max(st.since)) >= r)
}

type Shared = Arc<RwLock<Vec<Status>>>;

/// One generation of running checks: their state and their tasks.
#[derive(Default)]
struct Live {
    status: Shared,
    tasks: Vec<JoinHandle<()>>,
    /// tokens accepted by /push (also of disabled checks: the sender should not get errors) -> check name
    push_tokens: HashMap<String, String>,
    /// per running check: wakes it up for an immediate check ("Check now", a push arrived)
    wake: HashMap<String, Arc<tokio::sync::Notify>>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap())
}

// ---------- App + scheduler ----------

pub struct App {
    pub db: db::Db,
    pub token: Option<String>,
    /// notifications; replaced as a whole when saved in the admin area
    sinks: RwLock<Arc<Vec<sinks::Sink>>>,
    defaults: Defaults,
    /// running generation; every reload replaces it as a whole
    live: RwLock<Live>,
    /// serialises read-modify-write of the check list
    pub edit: Mutex<()>,
    /// 24 h availability, ~100 ms for 120 checks -> compute at most once a minute
    pub uptime_cache: Mutex<Option<(Instant, std::collections::HashMap<String, f64>)>>,
}

impl App {
    pub fn status(&self) -> Vec<Status> {
        self.live.read().unwrap().status.read().unwrap().clone()
    }

    /// Stores a call of /push/<token>; false = unknown token. The check itself picks it up on its next run.
    /// state None (/start, /log) only confirms the token and changes nothing.
    pub fn push(&self, token: &str, state: Option<monitors::PushState>, msg: &str) -> Result<bool, String> {
        let Some(name) = self.live.read().unwrap().push_tokens.get(token).cloned() else { return Ok(false) };
        let Some(state) = state else { return Ok(true) };
        self.db.save_push(token, &monitors::Push { ts: now(), state, msg: msg.into() })?;
        self.wake(&name); // evaluate right away instead of at the next interval
        Ok(true)
    }

    /// Runs a check right away; false = no such (enabled) check.
    pub fn wake(&self, name: &str) -> bool {
        self.live.read().unwrap().wake.get(name).map(|n| n.notify_one()).is_some()
    }

    /// "Check now": runs the check and returns its new status (or None after the timeout).
    pub async fn check_now(&self, name: &str) -> Option<Option<Status>> {
        let runs = |app: &Self| app.status().into_iter().find(|s| s.name == name).map(|s| s.runs);
        let before = runs(self)?;
        if !self.wake(name) {
            return None;
        }
        let until = Instant::now() + self.defaults.timeout.max(Duration::from_secs(60)) + Duration::from_secs(5);
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let s = self.status().into_iter().find(|s| s.name == name);
            if s.as_ref().is_some_and(|s| s.runs != before) {
                return Some(s);
            }
        }
        Some(None)
    }

    /// Validates, stores and restarts the checks. On error everything stays as it was.
    pub fn set_monitors(self: &Arc<Self>, list: Vec<Value>) -> Result<(), String> {
        let cfgs = parse_monitors(&list)?;
        self.db.save_list(db::List::Monitors, &list)?;
        self.start(cfgs);
        Ok(())
    }

    /// Validates, stores and activates the notifications.
    pub fn set_sinks(&self, list: Vec<Value>) -> Result<(), String> {
        let sinks = parse_sinks(&list)?;
        self.db.save_list(db::List::Sinks, &list)?;
        *self.sinks.write().unwrap() = Arc::new(sinks);
        Ok(())
    }

    fn start(self: &Arc<Self>, cfgs: Vec<MonitorCfg>) {
        let push_tokens: HashMap<String, String> =
            cfgs.iter().filter_map(|m| Some((m.check.push_token()?.to_string(), m.name.clone()))).collect();
        if let Err(e) = self.db.retain_pushes(&push_tokens.keys().cloned().collect()) {
            eprintln!("db (push): {e}");
        }
        // a dependency on a disabled check counts as "not down"
        let cfgs: Vec<_> = cfgs.into_iter().filter(|m| !m.disabled).collect();
        let old = self.status();
        let t = now();
        // carry over the state of checks with the same name -> no false alarm on reload
        let status: Vec<Status> = cfgs
            .iter()
            .map(|m| match old.iter().find(|o| o.name == m.name) {
                Some(o) => Status { kind: m.check.kind(), tags: m.tags.clone(), ..o.clone() },
                None => Status {
                    name: m.name.clone(),
                    kind: m.check.kind(),
                    state: State::Unknown,
                    msg: String::new(),
                    last_check: 0,
                    since: t,
                    failures: 0,
                    latency_ms: 0.0,
                    tags: m.tags.clone(),
                    runs: 0,
                    detail: None,
                },
            })
            .collect();
        // the new generation gets its own Vec: aborted old tasks cannot overwrite anything
        let shared: Shared = Arc::new(RwLock::new(status));
        // spread the start over up to 10 s instead of all checks in the same second
        let n = cfgs.len().max(1) as u32;
        let wake: HashMap<String, Arc<tokio::sync::Notify>> =
            cfgs.iter().map(|m| (m.name.clone(), Arc::default())).collect();
        let affected: Vec<_> = cfgs.iter().map(|m| dependents(&m.name, &cfgs)).collect();
        let tasks = cfgs
            .into_iter()
            .zip(affected)
            .enumerate()
            .map(|(i, (m, affected))| {
                let delay = Duration::from_secs(10) * i as u32 / n;
                tokio::spawn(run(i, delay, wake[&m.name].clone(), m, affected, shared.clone(), self.clone()))
            })
            .collect();
        let mut live = self.live.write().unwrap();
        for t in live.tasks.drain(..) {
            t.abort();
        }
        *live = Live { status: shared, tasks, push_tokens, wake };
    }
}

/// First dependency that is down right now. Down means: its last check failed – even within
/// the grace period –, otherwise the dependent checks collect failures of their own and alert before it.
/// Unknown names (e.g. disabled checks) do not count as down.
fn down_dependency(depends: &[String], all: &[Status]) -> Option<String> {
    depends
        .iter()
        .find(|dep| {
            all.iter().any(|x| &x.name == *dep && (x.failures > 0 || matches!(x.state, State::Fail | State::Skipped)))
        })
        .cloned()
}

/// All checks that are skipped while `name` is down, also indirectly, in list order.
fn dependents(name: &str, cfgs: &[MonitorCfg]) -> Vec<String> {
    let mut down = HashSet::from([name]);
    loop {
        let before = down.len();
        for m in cfgs {
            if m.depends.iter().any(|d| down.contains(d.as_str())) {
                down.insert(&m.name);
            }
        }
        if down.len() == before {
            break;
        }
    }
    cfgs.iter().map(|m| m.name.clone()).filter(|n| n != name && down.contains(n.as_str())).collect()
}

/// Message of a FAIL notification with the dependent checks: they are skipped and stay silent themselves.
fn with_affected(msg: &str, affected: &[String]) -> String {
    const MAX: usize = 10;
    if affected.is_empty() {
        return msg.to_string();
    }
    let more = affected.len().saturating_sub(MAX);
    let names = affected[..affected.len() - more].join(", ");
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    format!("{msg} – also affected: {names}{more}")
}

async fn run(
    idx: usize,
    delay: Duration,
    wake: Arc<tokio::sync::Notify>,
    m: MonitorCfg,
    affected: Vec<String>,
    state: Shared,
    app: Arc<App>,
) {
    let d = &app.defaults;
    let timeout = m.timeout.unwrap_or(d.timeout);
    let fail_after = m.fail_after.unwrap_or(d.fail_after).max(1);
    let repeat = m.repeat.filter(|r| !r.is_zero()).map(|r| r.as_secs());
    let mut last_alert = 0; // unix time of the last FAIL alert of this task
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + delay, m.interval.unwrap_or(d.interval));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = wake.notified() => {}
        }
        let mut fail_after = fail_after;
        let down_dep = down_dependency(&m.depends, &state.read().unwrap());
        let t0 = Instant::now();
        let (outcome, measured_ms, detail) = match (down_dep, &m.check) {
            (Some(dep), _) => (Outcome::Skipped(format!("skipped: '{dep}' is down")), None, None),
            (None, monitors::Monitor::Push { token, max_age }) => match app.db.last_push(token, now()) {
                Ok(last) => {
                    // a reported failure is meant: no grace period
                    if last.state == monitors::PushState::Fail {
                        fail_after = 1;
                    }
                    // also on FAIL: how long the last call is ago is what one wants to know
                    let pushed = (last.state != monitors::PushState::Waiting)
                        .then_some(monitors::Detail::Pushed { at: last.ts, max: max_age.as_secs() });
                    (monitors::push(&last, *max_age, now()), Some(0.0), pushed)
                }
                Err(e) => (Outcome::Fail(format!("db: {e}")), None, None),
            },
            (None, _) => match tokio::time::timeout(timeout, m.check.check(timeout)).await {
                Ok(Ok((msg, ms, detail))) => (Outcome::Ok(msg), ms, detail),
                Ok(Err(msg)) => (Outcome::Fail(msg), None, None),
                Err(_) => (Outcome::Fail(format!("timeout after {timeout:?}")), None, None),
            },
        };
        // A failure measures no response time (otherwise e.g. the timeout shows up as a spike in the
        // chart, also during the grace period while the state is still OK): the last value stays.
        let failed = matches!(outcome, Outcome::Fail(_));
        let (mut snap, changed, alert) = {
            let mut s = state.write().unwrap();
            let st = &mut s[idx];
            let before = st.state;
            let alert = apply(st, outcome, fail_after, now());
            st.runs += 1;
            st.detail = detail;
            let alert = alert || remind(st, repeat, last_alert, now());
            if alert && st.state == State::Fail {
                last_alert = now();
            }
            if !failed {
                let ms = measured_ms.unwrap_or_else(|| t0.elapsed().as_secs_f64() * 1000.0);
                st.latency_ms = (ms * 1000.0).round() / 1000.0;
            }
            (st.clone(), st.state != before, alert)
        };
        if let Err(e) = app.db.record(&snap, changed) {
            eprintln!("db ({}): {e}", snap.name);
        }
        if alert && snap.state == State::Fail {
            snap.msg = with_affected(&snap.msg, &affected); // only in the notification, not in the history
        }
        // ponytail: sinks run serially in the check task; a slow webhook only delays this check
        let sinks = app.sinks.read().unwrap().clone();
        let wanted = |s: &&sinks::Sink| m.notify.as_ref().map_or(s.is_default, |n| n.contains(&s.name));
        for sink in sinks.iter().filter(wanted) {
            sink.send(&snap, alert).await;
        }
    }
}

// ---------- Startup ----------

pub fn die(msg: String) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}

#[tokio::main]
async fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "yasmon.toml".into());
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| die(format!("{path}: {e}")));
    let cfg: Config = toml::from_str(&text).unwrap_or_else(|e| die(format!("{path}: {e}")));
    let db = db::Db::open(&cfg.db).unwrap_or_else(|e| die(format!("{}: {e}", cfg.db)));
    if cfg.web.admin_token.is_none() {
        eprintln!("note: no [web] admin_token set – admin area locked");
    }
    let app = Arc::new(App {
        db,
        token: cfg.web.admin_token.clone().filter(|t| !t.is_empty()),
        sinks: RwLock::default(),
        defaults: cfg.defaults,
        live: RwLock::default(),
        edit: Mutex::new(()),
        uptime_cache: Mutex::new(None),
    });
    let list = app.db.load_list(db::List::Monitors).unwrap_or_else(|e| die(format!("db: {e}")));
    match parse_monitors(&list) {
        Ok(cfgs) => app.start(cfgs),
        Err(e) => eprintln!("checks in the DB are invalid, starting without: {e}"),
    }
    let list = app.db.load_list(db::List::Sinks).unwrap_or_else(|e| die(format!("db: {e}")));
    match parse_sinks(&list) {
        Ok(s) => *app.sinks.write().unwrap() = Arc::new(s),
        Err(e) => eprintln!("notifications in the DB are invalid, starting without: {e}"),
    }

    // thin out the history: fully at startup, then hourly only the new window
    let a = app.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_secs(3600));
        let mut full = true;
        loop {
            t.tick().await;
            let db = a.clone();
            // own thread: blocks no runtime worker (the web UI stays responsive)
            let res = tokio::task::spawn_blocking(move || db.db.compact(now() as i64, full)).await;
            if let Ok(Err(e)) = res {
                eprintln!("db compact: {e}");
            }
            full = false;
        }
    });

    web::serve(app, &cfg.web, &cfg.db).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transitions() {
        let mut s = Status {
            name: "x".into(),
            kind: "ping",
            state: State::Unknown,
            msg: String::new(),
            last_check: 0,
            since: 0,
            failures: 0,
            latency_ms: 0.0,
            tags: vec![],
            runs: 0,
            detail: None,
        };
        assert!(!apply(&mut s, Outcome::Ok("".into()), 2, 1)); // start OK: no alert
        assert!(!apply(&mut s, Outcome::Fail("".into()), 2, 2)); // grace period
        assert_eq!(s.state, State::Ok);
        assert!(apply(&mut s, Outcome::Fail("".into()), 2, 3)); // now FAIL
        assert_eq!((s.state, s.since), (State::Fail, 3));
        assert!(!apply(&mut s, Outcome::Fail("".into()), 2, 4)); // stays FAIL, no new alert
        assert!(apply(&mut s, Outcome::Ok("".into()), 2, 5)); // Recovery
        assert!(!apply(&mut s, Outcome::Skipped("".into()), 2, 6)); // skip does not alert
        assert!(apply(&mut s, Outcome::Fail("".into()), 1, 7)); // Skipped -> FAIL alerts
        assert!(!apply(&mut s, Outcome::Skipped("".into()), 1, 8)); // FAIL -> Skipped is silent
        assert!(!apply(&mut s, Outcome::Ok("".into()), 1, 9)); // Skipped -> OK is silent
    }

    #[test]
    fn affected_checks() {
        let p = |n: &str, d: &[&str]| json!({"name": n, "type": "ping", "host": "h", "depends": d});
        // listed before its dependency, indirect, and unrelated
        let l = parse_monitors(&[p("c", &["b"]), p("a", &[]), p("b", &["a"]), p("x", &[])]).unwrap();
        assert_eq!(dependents("a", &l), ["c", "b"]);
        assert_eq!(dependents("b", &l), ["c"]);
        assert!(dependents("x", &l).is_empty());
        assert_eq!(with_affected("down", &[]), "down");
        assert_eq!(with_affected("down", &dependents("a", &l)), "down – also affected: c, b");
        let many: Vec<_> = (1..=12).map(|i| i.to_string()).collect();
        assert!(with_affected("down", &many).ends_with("9, 10 and 2 more"));
    }

    #[test]
    fn reminders() {
        let mut s = Status {
            name: "x".into(),
            kind: "ping",
            state: State::Fail,
            msg: String::new(),
            last_check: 0,
            since: 1000,
            failures: 3,
            latency_ms: 0.0,
            tags: vec![],
            runs: 0,
            detail: None,
        };
        assert!(!remind(&s, None, 0, 99_999)); // no repeat set
        assert!(!remind(&s, Some(3600), 1000, 4599));
        assert!(remind(&s, Some(3600), 1000, 4600));
        assert!(!remind(&s, Some(3600), 4600, 8000)); // counts from the last reminder
        assert!(!remind(&s, Some(3600), 0, 4000)); // new task after a reload: from `since`
        s.state = State::Ok;
        assert!(!remind(&s, Some(3600), 0, 99_999));
    }

    #[test]
    fn dependencies() {
        let st = |name: &str, state, failures| Status {
            name: name.into(),
            kind: "ping",
            state,
            msg: String::new(),
            last_check: 0,
            since: 0,
            failures,
            latency_ms: 0.0,
            tags: vec![],
            runs: 0,
            detail: None,
        };
        let all = [
            st("ok", State::Ok, 0),
            st("grace", State::Ok, 2),
            st("fail", State::Fail, 5),
            st("skip", State::Skipped, 0),
        ];
        let deps = |d: &[&str]| d.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(down_dependency(&deps(&["ok"]), &all), None);
        assert_eq!(down_dependency(&deps(&["ok", "grace"]), &all), Some("grace".into())); // already within the grace period
        assert_eq!(down_dependency(&deps(&["fail"]), &all), Some("fail".into()));
        assert_eq!(down_dependency(&deps(&["skip"]), &all), Some("skip".into())); // transitive
        assert_eq!(down_dependency(&deps(&["deaktiviert"]), &all), None);
    }

    #[test]
    fn monitor_validation() {
        let p = |n: &str, d: &[&str]| json!({"name": n, "type": "ping", "host": "h", "depends": d});
        assert!(parse_monitors(&[p("a", &[]), p("b", &["a"]), p("c", &["b"])]).is_ok());
        assert!(parse_monitors(&[p("b", &["a"]), p("a", &[])]).is_ok()); // order does not matter
        assert!(parse_monitors(&[p("a", &["b"]), p("b", &["a"])]).err().unwrap().contains("cyclic"));
        assert!(parse_monitors(&[p("a", &["a"])]).err().unwrap().contains("cyclic"));
        assert!(parse_monitors(&[p("a", &["x"])]).err().unwrap().contains("does not exist"));
        assert!(parse_monitors(&[p("a", &[]), p("a", &[])]).err().unwrap().contains("unique"));
        assert!(parse_monitors(&[json!({"name": "a", "type": "nope"})]).is_err());
        // simplemonitor migration: tcp, several status codes, insecure, disabled
        assert!(parse_monitors(&[json!({"name": "t", "type": "tcp", "host": "h", "port": 8883})]).is_ok());
        assert!(
            parse_monitors(&[json!({"name": "s", "type": "ssh", "target": "admin@server1", "command": "uptime"})])
                .is_ok()
        );
        assert!(
            parse_monitors(&[json!({"name": "s", "type": "ssh", "target": "-oProxyCommand=x", "command": "uptime"})])
                .is_err()
        );
        assert!(
            parse_monitors(&[json!({"name": "h", "type": "http", "url": "u", "status": [200, 401], "insecure": true})])
                .is_ok()
        );
        assert!(parse_monitors(&[json!({"name": "h", "type": "http", "url": "u", "status": "200"})]).is_err());
        let l = parse_monitors(&[json!({"name": "a", "type": "ping", "host": "h", "disabled": true}), p("b", &["a"])])
            .unwrap();
        assert!(l[0].disabled && !l[1].disabled);
        let push = |n: &str, t: &str| json!({"name": n, "type": "push", "token": t, "max_age": "1h"});
        assert!(parse_monitors(&[push("a", "0123456789abcdef"), push("b", "0123456789abcdeF")]).is_ok());
        assert!(parse_monitors(&[push("a", "short")]).is_err());
        assert!(parse_monitors(&[push("a", "0123456789/abcdef")]).is_err());
        let same = [push("a", "0123456789abcdef"), push("b", "0123456789abcdef")];
        assert!(parse_monitors(&same).err().unwrap().contains("token"));
        let h = |extra: Value| {
            let mut v = json!({"name": "h", "type": "http", "url": "u"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            parse_monitors(&[v])
        };
        assert!(h(json!({"method": "post", "headers": "X-A: 1\nX-B: 2", "body": "{}", "max_ms": 500})).is_ok());
        assert!(h(json!({"method": "FETCH"})).is_err());
        assert!(h(json!({"headers": "no colon"})).is_err());
        let d = |v: Value| parse_monitors(&[v]);
        assert!(
            d(json!({"name": "d", "type": "dns", "host": "example.com", "record": "MX", "server": "9.9.9.9"})).is_ok()
        );
        assert!(d(json!({"name": "d", "type": "dns", "host": "example.com", "server": "resolver.lan"})).is_err());
        assert!(d(json!({"name": "d", "type": "dns", "host": " "})).is_err());
        assert!(parse_monitors(&[json!({"name": "a", "type": "http"})]).err().unwrap().contains("url"));
    }
}
