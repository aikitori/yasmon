use crate::db::List;
use crate::monitors::PushState;
use crate::{App, WebCfg, die};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Html;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

type Fail = (StatusCode, String);
type S = State<Arc<App>>;

/// Starts HTTP and optionally HTTPS; only returns on errors (then the process exits).
pub async fn serve(app: Arc<App>, web: &WebCfg, db_path: &str) {
    let router = router(app);
    if let Some(addr) = web.https_listen.clone() {
        let (cert, key) = tls_files(web, db_path).unwrap_or_else(|e| die(format!("https: {e}")));
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
            .await
            .unwrap_or_else(|e| die(format!("https: {} / {}: {e}", cert.display(), key.display())));
        let sock: std::net::SocketAddr = addr.parse().unwrap_or_else(|e| die(format!("https_listen '{addr}': {e}")));
        let r = router.clone();
        eprintln!("yasmon running on https://{addr}");
        tokio::spawn(async move {
            if let Err(e) = axum_server::bind_rustls(sock, tls).serve(r.into_make_service()).await {
                die(format!("https {addr}: {e}"));
            }
        });
    }
    let listener =
        tokio::net::TcpListener::bind(&web.listen).await.unwrap_or_else(|e| die(format!("{}: {e}", web.listen)));
    eprintln!("yasmon running on http://{}", web.listen);
    axum::serve(listener, router).await.unwrap_or_else(|e| die(format!("http: {e}")));
}

const NO_CACHE: [(&str, &str); 1] = [("cache-control", "no-cache")];

/// Admin page with version, commit and repository filled into the footer.
static ADMIN_HTML: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    include_str!("../static/admin.html")
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"))
        .replace("{{COMMIT}}", env!("YASMON_COMMIT"))
        .replace("{{REPO}}", env!("CARGO_PKG_REPOSITORY"))
});

fn router(app: Arc<App>) -> Router {
    Router::new()
        // no-cache: after an update the browser must never show the old page
        .route("/", get(|| async { (NO_CACHE, Html(include_str!("../static/index.html"))) }))
        .route("/log", get(|| async { (NO_CACHE, Html(include_str!("../static/log.html"))) }))
        .route("/admin", get(|| async { (NO_CACHE, Html(ADMIN_HTML.as_str())) }))
        // ECharts 6 (Apache-2.0) embedded: works without internet access
        .route(
            "/echarts.min.js",
            get(|| async {
                (
                    [("content-type", "text/javascript"), ("cache-control", "public, max-age=86400")],
                    include_str!("../static/echarts.min.js"),
                )
            }),
        )
        .route(
            "/favicon.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml"), ("cache-control", "public, max-age=86400")],
                    include_str!("../static/favicon.svg"),
                )
            }),
        )
        .route(
            "/manifest.webmanifest",
            get(|| async {
                (
                    NO_CACHE,
                    [("content-type", "application/manifest+json")],
                    include_str!("../static/manifest.webmanifest"),
                )
            }),
        )
        .route(
            "/icon-512.png",
            get(|| async {
                (
                    [("content-type", "image/png"), ("cache-control", "public, max-age=86400")],
                    include_bytes!("../static/icon-512.png").as_slice(),
                )
            }),
        )
        .route(
            "/i18n.js",
            get(|| async { (NO_CACHE, [("content-type", "text/javascript")], include_str!("../static/i18n.js")) }),
        )
        .route(
            "/style.css",
            get(|| async { (NO_CACHE, [("content-type", "text/css")], include_str!("../static/style.css")) }),
        )
        // public
        .route("/api/status", get(status))
        .route("/api/history", get(history))
        .route("/api/log", get(log))
        // push checks: the token in the path is the authorisation
        .route("/push/{token}", get(push).post(push))
        .route("/push/{token}/{signal}", get(push_signal).post(push_signal))
        // admin (bearer token)
        .route("/api/monitors", get(list).post(create))
        .route("/api/monitors/import", post(import))
        .route("/api/monitors/{name}", put(update).delete(remove))
        .route("/api/monitors/{name}/check", post(check_now))
        .route("/api/sinks", get(list_sinks).post(create_sink))
        .route("/api/sinks/test", post(test_sink))
        .route("/api/sinks/{name}", put(update_sink).delete(remove_sink))
        .route("/api/ssh-key", get(ssh_key).post(create_ssh_key))
        .route("/api/backup", get(backup))
        // ponytail: the file is held in RAM once; switch to streaming for very large histories
        .route("/api/restore", post(restore).layer(DefaultBodyLimit::max(1 << 30)))
        .with_state(app)
}

async fn status(State(app): S) -> Json<Value> {
    let mut cache = app.uptime_cache.lock().unwrap();
    if cache.as_ref().is_none_or(|(t, _)| t.elapsed().as_secs() >= 60) {
        *cache = Some((std::time::Instant::now(), app.db.uptime(crate::now() as i64 - 86400).unwrap_or_default()));
    }
    let uptime = &cache.as_ref().unwrap().1;
    Json(json!({ "monitors": app.status(), "uptime_24h": uptime }))
}

#[derive(Deserialize)]
struct HistQ {
    monitor: String,
    hours: Option<i64>,
}

async fn history(State(app): S, Query(q): Query<HistQ>) -> Result<Json<Vec<crate::db::Row>>, Fail> {
    let from = crate::now() as i64 - q.hours.unwrap_or(24).clamp(1, 24 * 400) * 3600;
    app.db.history(&q.monitor, from).map(Json).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn log(State(app): S) -> Result<Json<Vec<crate::db::Event>>, Fail> {
    app.db.log(1000).map(Json).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

#[derive(Deserialize)]
struct PushQ {
    state: Option<PushState>,
    #[serde(default)]
    msg: String,
}

async fn push(State(app): S, Path(token): Path<String>, Query(q): Query<PushQ>) -> Result<StatusCode, Fail> {
    store_push(&app, &token, Some(q.state.unwrap_or(PushState::Ok)), &q.msg)
}

/// Healthchecks-style suffixes, e.g. for the borgmatic hook: /fail, /<exit code> (0 = OK);
/// /start and /log are accepted but change nothing (there is no "running" state).
async fn push_signal(
    State(app): S,
    Path((token, signal)): Path<(String, String)>,
    Query(q): Query<PushQ>,
) -> Result<StatusCode, Fail> {
    let state = match signal.as_str() {
        "fail" => Some(PushState::Fail),
        "start" | "log" => None,
        s => match s.parse::<u8>() {
            Ok(0) => Some(PushState::Ok),
            Ok(_) => Some(PushState::Fail),
            Err(_) => return Err((StatusCode::NOT_FOUND, "unknown push signal".into())),
        },
    };
    store_push(&app, &token, state, &q.msg)
}

fn store_push(app: &App, token: &str, state: Option<PushState>, msg: &str) -> Result<StatusCode, Fail> {
    let msg: String = msg.lines().next().unwrap_or("").trim().chars().take(200).collect();
    match app.push(token, state, &msg).map_err(fail)? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err((StatusCode::NOT_FOUND, "unknown push token".into())),
    }
}

// ---------- Admin ----------

fn auth(app: &App, h: &HeaderMap) -> Result<(), Fail> {
    let Some(token) = &app.token else {
        return Err((StatusCode::FORBIDDEN, "admin locked: set [web] admin_token in yasmon.toml".into()));
    };
    let given =
        h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    // constant time, so the token cannot be guessed character by character
    let same = given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0;
    if same { Ok(()) } else { Err((StatusCode::UNAUTHORIZED, "wrong token".into())) }
}

fn bad(e: String) -> Fail {
    (StatusCode::BAD_REQUEST, e)
}

/// Read-modify-validate-store-activate under one lock.
fn edit(
    app: &Arc<App>,
    h: &HeaderMap,
    which: List,
    f: impl FnOnce(&mut Vec<Value>) -> Result<(), String>,
) -> Result<StatusCode, Fail> {
    auth(app, h)?;
    let _g = app.edit.lock().unwrap();
    let mut list = app.db.load_list(which).map_err(bad)?;
    f(&mut list).map_err(bad)?;
    match which {
        List::Monitors => app.set_monitors(list),
        List::Sinks => app.set_sinks(list),
    }
    .map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Appends a new entry; the name must be free.
fn add(list: &mut Vec<Value>, v: Value) -> Result<(), String> {
    let name = name_of(&v)?;
    if list.iter().any(|m| m["name"] == name.as_str()) {
        return Err(format!("'{name}' already exists"));
    }
    list.push(v);
    Ok(())
}

/// Replaces entry `old` (also renames).
fn replace(list: &mut [Value], old: &str, v: Value) -> Result<(), String> {
    name_of(&v)?;
    let i = list.iter().position(|m| m["name"] == old).ok_or(format!("'{old}' not found"))?;
    list[i] = v;
    Ok(())
}

fn name_of(v: &Value) -> Result<String, String> {
    v.as_object().ok_or("JSON object expected")?;
    v["name"].as_str().map(str::to_string).ok_or_else(|| "name missing".into())
}

// ---------- Checks ----------

async fn list(State(app): S, h: HeaderMap) -> Result<Json<Vec<Value>>, Fail> {
    auth(&app, &h)?;
    app.db.load_list(List::Monitors).map(Json).map_err(bad)
}

async fn create(State(app): S, h: HeaderMap, Json(v): Json<Value>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Monitors, |list| add(list, v))
}

async fn update(
    State(app): S,
    h: HeaderMap,
    Path(old): Path<String>,
    Json(v): Json<Value>,
) -> Result<StatusCode, Fail> {
    let new = name_of(&v).map_err(bad)?;
    let res = edit(&app, &h, List::Monitors, |list| {
        replace(list, &old, v)?;
        if new != old {
            // rename: update the dependencies of the others
            for m in list.iter_mut() {
                if let Some(deps) = m.get_mut("depends").and_then(Value::as_array_mut) {
                    deps.iter_mut().filter(|d| **d == old.as_str()).for_each(|d| *d = new.clone().into());
                }
            }
        }
        Ok(())
    })?;
    if new != old {
        app.db.rename_history(&old, &new).map_err(bad)?; // the history moves along
    }
    Ok(res)
}

async fn remove(State(app): S, h: HeaderMap, Path(name): Path<String>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Monitors, |list| {
        let users: Vec<_> = list
            .iter()
            .filter(|m| m["depends"].as_array().is_some_and(|d| d.iter().any(|x| x == name.as_str())))
            .filter_map(|m| m["name"].as_str())
            .collect();
        if !users.is_empty() {
            return Err(format!("'{name}' is still needed by: {}", users.join(", ")));
        }
        list.retain(|m| m["name"] != name.as_str());
        Ok(())
    })?;
    // otherwise a later check with the same name inherits the old history
    app.db.delete_history(&name).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Runs the check right away and returns its new status.
async fn check_now(State(app): S, h: HeaderMap, Path(name): Path<String>) -> Result<Json<crate::Status>, Fail> {
    auth(&app, &h)?;
    match app.check_now(&name).await {
        Some(Some(s)) => Ok(Json(s)),
        Some(None) => Err((StatusCode::GATEWAY_TIMEOUT, format!("'{name}' did not finish in time"))),
        None => Err((StatusCode::NOT_FOUND, format!("'{name}' is not running (disabled?)"))),
    }
}

/// Bulk import: same names are replaced, new ones appended – all or nothing.
async fn import(State(app): S, h: HeaderMap, Json(items): Json<Vec<Value>>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Monitors, |list| {
        for v in items {
            let name = name_of(&v)?;
            match list.iter().position(|m| m["name"] == name.as_str()) {
                Some(i) => list[i] = v,
                None => list.push(v),
            }
        }
        Ok(())
    })
}

// ---------- Notifications ----------

async fn list_sinks(State(app): S, h: HeaderMap) -> Result<Json<Vec<Value>>, Fail> {
    auth(&app, &h)?;
    app.db.load_list(List::Sinks).map(Json).map_err(bad)
}

async fn create_sink(State(app): S, h: HeaderMap, Json(v): Json<Value>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Sinks, |list| add(list, v))
}

async fn update_sink(
    State(app): S,
    h: HeaderMap,
    Path(old): Path<String>,
    Json(v): Json<Value>,
) -> Result<StatusCode, Fail> {
    let new = name_of(&v).map_err(bad)?;
    let res = edit(&app, &h, List::Sinks, |list| replace(list, &old, v))?;
    if new != old {
        // rename: update the notification lists of the checks
        edit(&app, &h, List::Monitors, |list| {
            for m in list.iter_mut() {
                if let Some(n) = m.get_mut("notify").and_then(Value::as_array_mut) {
                    n.iter_mut().filter(|x| **x == old.as_str()).for_each(|x| *x = new.clone().into());
                }
            }
            Ok(())
        })?;
    }
    Ok(res)
}

async fn remove_sink(State(app): S, h: HeaderMap, Path(name): Path<String>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Sinks, |list| {
        // otherwise those checks would silently fall back to the default channels
        let monitors = app.db.load_list(List::Monitors)?;
        let users: Vec<_> = monitors
            .iter()
            .filter(|m| m["notify"].as_array().is_some_and(|n| n.iter().any(|x| x == name.as_str())))
            .filter_map(|m| m["name"].as_str())
            .collect();
        if !users.is_empty() {
            return Err(format!("'{name}' is still used by: {}", users.join(", ")));
        }
        list.retain(|m| m["name"] != name.as_str());
        Ok(())
    })
}

/// Sends a sample message with the given (not yet saved) settings.
async fn test_sink(State(app): S, h: HeaderMap, Json(v): Json<Value>) -> Result<StatusCode, Fail> {
    auth(&app, &h)?;
    let sink = crate::parse_sinks(&[v]).map_err(bad)?.pop().unwrap();
    let demo = crate::Status {
        name: "yasmon test message".into(),
        kind: "test",
        state: crate::State::Fail,
        msg: "If you can read this, the notification works.".into(),
        last_check: crate::now(),
        since: crate::now(),
        failures: 1,
        latency_ms: 0.0,
        tags: vec!["test".into()],
        runs: 0,
        detail: None,
    };
    sink.deliver(&demo).await.map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Backup ----------

/// Temporary file that is deleted when it goes out of scope.
struct TempFile(std::path::PathBuf);
impl TempFile {
    fn new(what: &str) -> Self {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        TempFile(std::env::temp_dir().join(format!("yasmon-{what}-{}-{n}.db", std::process::id())))
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn fail(e: impl std::fmt::Display) -> Fail {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

async fn backup(State(app): S, h: HeaderMap) -> Result<([(&'static str, &'static str); 1], Vec<u8>), Fail> {
    auth(&app, &h)?;
    let bytes = tokio::task::spawn_blocking(move || {
        let tmp = TempFile::new("backup");
        app.db.backup(&tmp.0)?;
        std::fs::read(&tmp.0).map_err(|e| e.to_string())
    })
    .await
    .map_err(fail)?
    .map_err(fail)?;
    Ok(([("content-type", "application/vnd.sqlite3")], bytes))
}

/// Replaces checks, notifications and history with the uploaded backup.
/// Everything is read and validated first, then replaced – an invalid file changes nothing.
async fn restore(State(app): S, h: HeaderMap, body: Bytes) -> Result<Json<Value>, Fail> {
    auth(&app, &h)?;
    tokio::task::spawn_blocking(move || {
        let tmp = TempFile::new("restore");
        std::fs::write(&tmp.0, &body).map_err(fail)?;
        let (monitors, sinks) = crate::db::read_backup(&tmp.0).map_err(bad)?;
        crate::parse_monitors(&monitors).map_err(bad)?;
        crate::parse_sinks(&sinks).map_err(bad)?;
        let _g = app.edit.lock().unwrap();
        app.db.restore_results(&tmp.0).map_err(fail)?;
        let counts = json!({ "monitors": monitors.len(), "sinks": sinks.len() });
        app.set_monitors(monitors).map_err(fail)?;
        app.set_sinks(sinks).map_err(fail)?;
        *app.uptime_cache.lock().unwrap() = None;
        Ok(Json(counts))
    })
    .await
    .map_err(fail)?
}

// ---------- SSH key for ssh checks ----------

/// Public key of the user yasmon runs as (ssh uses it too).
fn public_key() -> Option<(std::path::PathBuf, String)> {
    let dir = std::env::home_dir()?.join(".ssh");
    ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"].iter().find_map(|f| {
        let p = dir.join(f);
        std::fs::read_to_string(&p).ok().map(|k| (p, k.trim().to_string()))
    })
}

fn key_json() -> Json<Value> {
    Json(match public_key() {
        Some((path, key)) => json!({ "path": path, "key": key }),
        None => json!({ "path": null, "key": null }),
    })
}

async fn ssh_key(State(app): S, h: HeaderMap) -> Result<Json<Value>, Fail> {
    auth(&app, &h)?;
    Ok(key_json())
}

/// Creates an ed25519 key pair without a passphrase – never over an existing key.
async fn create_ssh_key(State(app): S, h: HeaderMap) -> Result<Json<Value>, Fail> {
    auth(&app, &h)?;
    if public_key().is_none() {
        let dir = std::env::home_dir().ok_or(bad("no home directory".into()))?.join(".ssh");
        // older ssh-keygen versions do not create ~/.ssh themselves
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
            .create(&dir)
            .map_err(|e| bad(format!("{}: {e}", dir.display())))?;
        let file = dir.join("id_ed25519");
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let out = tokio::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", &format!("yasmon@{}", host.trim()), "-f"])
            .arg(&file)
            .output()
            .await
            .map_err(|e| bad(format!("ssh-keygen: {e}")))?;
        if !out.status.success() {
            return Err(bad(format!("ssh-keygen: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
    }
    Ok(key_json())
}

// ---------- HTTPS certificate ----------

/// Certificate for HTTPS: configured, or create a self-signed one and reuse it
/// (so a browser exception accepted once survives restarts).
fn tls_files(web: &WebCfg, db: &str) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    use std::path::Path;
    match (&web.tls_cert, &web.tls_key) {
        (Some(c), Some(k)) => return Ok((c.into(), k.into())),
        (None, None) => {}
        _ => return Err("set tls_cert and tls_key together".into()),
    }
    let dir = Path::new(db).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let (cert, key) = (dir.join("yasmon-cert.pem"), dir.join("yasmon-key.pem"));
    // reuse the existing one unless it expires within 30 days
    let days_left = std::fs::read(&cert).ok().and_then(|pem| {
        let (_, p) = x509_parser::pem::parse_x509_pem(&pem).ok()?;
        Some((p.parse_x509().ok()?.validity().not_after.timestamp() - crate::now() as i64) / 86400)
    });
    if key.exists() && days_left.is_some_and(|d| d > 30) {
        return Ok((cert, key));
    }
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if let Ok(h) = std::fs::read_to_string("/etc/hostname").map(|h| h.trim().to_string())
        && !h.is_empty()
    {
        names.push(h);
    }
    // own LAN IP: a UDP "connect" sends nothing but fixes the outgoing address
    if let Some(ip) = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .ok()
        .map(|a| a.ip().to_string())
    {
        names.push(ip);
    }
    // 800 days: macOS/iOS reject TLS certificates > 825 days, even self-trusted ones
    let mut params = rcgen::CertificateParams::new(names.clone()).map_err(|e| e.to_string())?;
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::days(1);
    params.not_after = time::OffsetDateTime::now_utc() + time::Duration::days(800);
    let signing_key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let ck = rcgen::CertifiedKey { cert: params.self_signed(&signing_key).map_err(|e| e.to_string())?, signing_key };
    std::fs::write(&cert, ck.cert.pem()).map_err(|e| format!("{}: {e}", cert.display()))?;
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600) // private key: readable by the yasmon user only
            .open(&key)
            .map_err(|e| format!("{}: {e}", key.display()))?;
        f.write_all(ck.signing_key.serialize_pem().as_bytes()).map_err(|e| e.to_string())?;
    }
    eprintln!("self-signed certificate created ({}): {}", names.join(", "), cert.display());
    Ok((cert, key))
}
