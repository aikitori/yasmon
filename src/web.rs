use crate::db::List;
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

/// HTTP und optional HTTPS starten; kehrt nur bei Fehlern zurück (dann Prozessende).
pub async fn serve(app: Arc<App>, web: &WebCfg, db_path: &str) {
    let router = router(app);
    if let Some(addr) = web.https_listen.clone() {
        let (cert, key) = tls_files(web, db_path).unwrap_or_else(|e| die(format!("https: {e}")));
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
            .await
            .unwrap_or_else(|e| die(format!("https: {} / {}: {e}", cert.display(), key.display())));
        let sock: std::net::SocketAddr = addr.parse().unwrap_or_else(|e| die(format!("https_listen '{addr}': {e}")));
        let r = router.clone();
        eprintln!("yasmon läuft auf https://{addr}");
        tokio::spawn(async move {
            if let Err(e) = axum_server::bind_rustls(sock, tls).serve(r.into_make_service()).await {
                die(format!("https {addr}: {e}"));
            }
        });
    }
    let listener =
        tokio::net::TcpListener::bind(&web.listen).await.unwrap_or_else(|e| die(format!("{}: {e}", web.listen)));
    eprintln!("yasmon läuft auf http://{}", web.listen);
    axum::serve(listener, router).await.unwrap_or_else(|e| die(format!("http: {e}")));
}

const NO_CACHE: [(&str, &str); 1] = [("cache-control", "no-cache")];

fn router(app: Arc<App>) -> Router {
    Router::new()
        // no-cache: nach einem Update soll der Browser nie die alte Seite zeigen
        .route("/", get(|| async { (NO_CACHE, Html(include_str!("../static/index.html"))) }))
        .route("/admin", get(|| async { (NO_CACHE, Html(include_str!("../static/admin.html"))) }))
        // ECharts 6 (Apache-2.0) eingebettet: läuft auch ohne Internetzugang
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
            "/style.css",
            get(|| async { (NO_CACHE, [("content-type", "text/css")], include_str!("../static/style.css")) }),
        )
        // öffentlich
        .route("/api/status", get(status))
        .route("/api/history", get(history))
        // Admin (Bearer-Token)
        .route("/api/monitors", get(list).post(create))
        .route("/api/monitors/import", post(import))
        .route("/api/monitors/{name}", put(update).delete(remove))
        .route("/api/sinks", get(list_sinks).post(create_sink))
        .route("/api/sinks/test", post(test_sink))
        .route("/api/sinks/{name}", put(update_sink).delete(remove_sink))
        .route("/api/ssh-key", get(ssh_key).post(create_ssh_key))
        .route("/api/backup", get(backup))
        // ponytail: Datei liegt einmal im RAM; bei sehr großen Verläufen auf Streaming umstellen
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

// ---------- Admin ----------

fn auth(app: &App, h: &HeaderMap) -> Result<(), Fail> {
    let Some(token) = &app.token else {
        return Err((StatusCode::FORBIDDEN, "Admin gesperrt: [web] admin_token in yasmon.toml setzen".into()));
    };
    let given =
        h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    // konstante Laufzeit, damit das Token nicht zeichenweise erraten werden kann
    let same = given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0;
    if same { Ok(()) } else { Err((StatusCode::UNAUTHORIZED, "Token falsch".into())) }
}

fn bad(e: String) -> Fail {
    (StatusCode::BAD_REQUEST, e)
}

/// Lesen-Ändern-Validieren-Speichern-Aktivieren unter einem Lock.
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

/// Neuen Eintrag anhängen, Name muss frei sein.
fn add(list: &mut Vec<Value>, v: Value) -> Result<(), String> {
    let name = name_of(&v)?;
    if list.iter().any(|m| m["name"] == name.as_str()) {
        return Err(format!("'{name}' existiert bereits"));
    }
    list.push(v);
    Ok(())
}

/// Eintrag `old` ersetzen (auch umbenennen).
fn replace(list: &mut [Value], old: &str, v: Value) -> Result<(), String> {
    name_of(&v)?;
    let i = list.iter().position(|m| m["name"] == old).ok_or(format!("'{old}' nicht gefunden"))?;
    list[i] = v;
    Ok(())
}

fn name_of(v: &Value) -> Result<String, String> {
    v.as_object().ok_or("JSON-Objekt erwartet")?;
    v["name"].as_str().map(str::to_string).ok_or_else(|| "name fehlt".into())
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
            // Umbenennen: Abhängigkeiten der anderen mitziehen
            for m in list.iter_mut() {
                if let Some(deps) = m.get_mut("depends").and_then(Value::as_array_mut) {
                    deps.iter_mut().filter(|d| **d == old.as_str()).for_each(|d| *d = new.clone().into());
                }
            }
        }
        Ok(())
    })?;
    if new != old {
        app.db.rename_history(&old, &new).map_err(bad)?; // Verlauf zieht mit um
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
            return Err(format!("'{name}' wird noch gebraucht von: {}", users.join(", ")));
        }
        list.retain(|m| m["name"] != name.as_str());
        Ok(())
    })?;
    // sonst erbt ein späterer Check gleichen Namens den alten Verlauf
    app.db.delete_history(&name).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Massenimport: gleichnamige werden ersetzt, neue angehängt – alles oder nichts.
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

// ---------- Benachrichtigungen ----------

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
    edit(&app, &h, List::Sinks, |list| replace(list, &old, v))
}

async fn remove_sink(State(app): S, h: HeaderMap, Path(name): Path<String>) -> Result<StatusCode, Fail> {
    edit(&app, &h, List::Sinks, |list| {
        list.retain(|m| m["name"] != name.as_str());
        Ok(())
    })
}

/// Sendet eine Beispielmeldung mit der übergebenen (noch nicht gespeicherten) Einstellung.
async fn test_sink(State(app): S, h: HeaderMap, Json(v): Json<Value>) -> Result<StatusCode, Fail> {
    auth(&app, &h)?;
    let sink = crate::parse_sinks(&[v]).map_err(bad)?.pop().unwrap();
    let demo = crate::Status {
        name: "yasmon Testnachricht".into(),
        kind: "test",
        state: crate::State::Fail,
        msg: "Wenn du das liest, funktioniert die Benachrichtigung.".into(),
        last_check: crate::now(),
        since: crate::now(),
        failures: 1,
        latency_ms: 0.0,
        tags: vec!["test".into()],
    };
    sink.deliver(&demo).await.map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Sicherung ----------

/// Temporäre Datei, die beim Verlassen des Gültigkeitsbereichs gelöscht wird.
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

/// Ersetzt Checks, Benachrichtigungen und Verlauf durch die hochgeladene Sicherung.
/// Erst wird alles gelesen und geprüft, dann ersetzt – eine ungültige Datei ändert nichts.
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

// ---------- SSH-Schlüssel für ssh-Checks ----------

/// Öffentlicher Schlüssel des Benutzers, unter dem yasmon läuft (den nutzt auch ssh).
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

/// Erzeugt ein ed25519-Schlüsselpaar ohne Passphrase – nie über einen vorhandenen Schlüssel hinweg.
async fn create_ssh_key(State(app): S, h: HeaderMap) -> Result<Json<Value>, Fail> {
    auth(&app, &h)?;
    if public_key().is_none() {
        let dir = std::env::home_dir().ok_or(bad("kein Home-Verzeichnis".into()))?.join(".ssh");
        // ältere ssh-keygen-Versionen legen ~/.ssh nicht selbst an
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

// ---------- HTTPS-Zertifikat ----------

/// Zertifikat für HTTPS: konfiguriert, oder selbstsigniert erzeugen und wiederverwenden
/// (damit eine einmal bestätigte Browser-Ausnahme Neustarts überlebt).
fn tls_files(web: &WebCfg, db: &str) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    use std::path::Path;
    match (&web.tls_cert, &web.tls_key) {
        (Some(c), Some(k)) => return Ok((c.into(), k.into())),
        (None, None) => {}
        _ => return Err("tls_cert und tls_key nur zusammen angeben".into()),
    }
    let dir = Path::new(db).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let (cert, key) = (dir.join("yasmon-cert.pem"), dir.join("yasmon-key.pem"));
    // vorhandenes wiederverwenden, außer es läuft in < 30 Tagen ab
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
    // eigene LAN-IP: UDP-"connect" sendet nichts, legt aber die ausgehende Adresse fest
    if let Some(ip) = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .ok()
        .map(|a| a.ip().to_string())
    {
        names.push(ip);
    }
    // 800 Tage: macOS/iOS lehnen TLS-Zertifikate > 825 Tage ab, auch selbst vertraute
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
            .mode(0o600) // privater Schlüssel: nur für den yasmon-Benutzer lesbar
            .open(&key)
            .map_err(|e| format!("{}: {e}", key.display()))?;
        f.write_all(ck.signing_key.serialize_pem().as_bytes()).map_err(|e| e.to_string())?;
    }
    eprintln!("Selbstsigniertes Zertifikat erzeugt ({}): {}", names.join(", "), cert.display());
    Ok((cert, key))
}
