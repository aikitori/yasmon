use crate::Status;
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

const MIN: i64 = 60;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

/// Historie-Auflösung: Einträge älter als .0 werden zu Buckets der Größe .1 zusammengefasst.
// ponytail: fest verdrahtet; in die TOML heben, wenn jemand andere Stufen braucht
const TIERS: [(i64, i64); 3] = [(2 * DAY, 10 * MIN), (30 * DAY, HOUR), (365 * DAY, DAY)];
/// ±AROUND um jeden Zustandswechsel bleiben die Rohdaten erhalten – für AROUND_KEEP lang.
const AROUND: i64 = HOUR;
const AROUND_KEEP: i64 = 30 * DAY;
/// Stündlicher Lauf schaut nur so weit hinter die Altersgrenze (Überlappung = Puffer für verspätete Läufe).
/// Wer länger als das gestoppt war, bekommt beim Start ohnehin einen vollen Lauf.
const LOOKBACK: i64 = 6 * HOUR;

pub struct Db(Mutex<Connection>);

/// Welche gespeicherte Liste; der Tabellenname kommt nur von hier (kein SQL aus Eingaben).
#[derive(Clone, Copy)]
pub enum List {
    Monitors,
    Sinks,
}
impl List {
    fn table(self) -> &'static str {
        match self {
            List::Monitors => "monitors",
            List::Sinks => "sinks",
        }
    }
}

#[derive(Serialize)]
pub struct Row {
    ts: i64,
    state: String,
    msg: String,
    latency_ms: f64,
    checks: i64,
    changed: bool,
}

fn read_list(c: &Connection, list: List) -> Result<Vec<Value>, String> {
    let mut st = c.prepare(&format!("SELECT config FROM {} ORDER BY pos", list.table())).map_err(|e| e.to_string())?;
    let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    rows.map(|r| serde_json::from_str(&r.map_err(|e| e.to_string())?).map_err(|e| e.to_string())).collect()
}

/// Checks und Benachrichtigungen aus einer Sicherungsdatei; Fehler, wenn es keine yasmon-Datenbank ist.
pub fn read_backup(path: &std::path::Path) -> Result<(Vec<Value>, Vec<Value>), String> {
    let no = |e: rusqlite::Error| format!("keine yasmon-Sicherung: {e}");
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(no)?;
    c.query_row("SELECT count(*) FROM results", [], |_| Ok(())).map_err(no)?;
    let monitors = read_list(&c, List::Monitors).map_err(|e| format!("keine yasmon-Sicherung: {e}"))?;
    // sehr alte Sicherungen haben noch keine sinks-Tabelle
    let sinks = read_list(&c, List::Sinks).unwrap_or_default();
    Ok((monitors, sinks))
}

impl Db {
    pub fn open(path: &str) -> Result<Self, String> {
        let c = Connection::open(path).map_err(|e| e.to_string())?;
        Self::init(c)
    }

    fn init(c: Connection) -> Result<Self, String> {
        c.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS monitors (
                pos INTEGER NOT NULL, name TEXT PRIMARY KEY, config TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sinks (
                pos INTEGER NOT NULL, name TEXT PRIMARY KEY, config TEXT NOT NULL);
             -- ein Eintrag = ein Check (checks=1) oder ein zusammengefasster Bucket (checks>1)
             CREATE TABLE IF NOT EXISTS results (
                ts INTEGER NOT NULL, monitor TEXT NOT NULL, state TEXT NOT NULL, msg TEXT NOT NULL,
                latency_ms REAL NOT NULL, checks INTEGER NOT NULL DEFAULT 1, changed INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS results_monitor_ts ON results(monitor, ts);
             CREATE INDEX IF NOT EXISTS results_ts ON results(ts);",
        )
        .map_err(|e| e.to_string())?;
        Ok(Db(Mutex::new(c)))
    }

    // ---------- Konfigurationslisten (Checks, Benachrichtigungen) ----------

    pub fn load_list(&self, list: List) -> Result<Vec<Value>, String> {
        read_list(&self.0.lock().unwrap(), list)
    }

    /// Ersetzt die komplette Liste in einer Transaktion.
    pub fn save_list(&self, list: List, items: &[Value]) -> Result<(), String> {
        let table = list.table();
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        tx.execute(&format!("DELETE FROM {table}"), []).map_err(|e| e.to_string())?;
        for (i, v) in items.iter().enumerate() {
            tx.execute(
                &format!("INSERT INTO {table} (pos, name, config) VALUES (?1, ?2, ?3)"),
                params![i as i64, v["name"].as_str().unwrap_or_default(), v.to_string()],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    // ---------- Sicherung ----------

    /// Konsistente Kopie der ganzen Datenbank, auch während Checks schreiben.
    pub fn backup(&self, to: &std::path::Path) -> Result<(), String> {
        let to = to.to_str().ok_or("Pfad ist kein UTF-8")?;
        self.0.lock().unwrap().execute("VACUUM INTO ?1", [to]).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Ersetzt den Verlauf durch den aus der Sicherung `from` (Checks/Benachrichtigungen: über App::set_*).
    pub fn restore_results(&self, from: &std::path::Path) -> Result<(), String> {
        let from = from.to_str().ok_or("Pfad ist kein UTF-8")?;
        let mut c = self.0.lock().unwrap();
        c.execute("ATTACH ?1 AS up", [from]).map_err(|e| e.to_string())?;
        let copy = (|| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM main.results", [])?;
            tx.execute(
                "INSERT INTO main.results (ts, monitor, state, msg, latency_ms, checks, changed)
                 SELECT ts, monitor, state, msg, latency_ms, checks, changed FROM up.results",
                [],
            )?;
            tx.commit()
        })();
        let detach = c.execute("DETACH up", []);
        copy.map_err(|e| e.to_string())?;
        detach.map(|_| ()).map_err(|e| e.to_string())
    }

    // ---------- Historie ----------

    /// `changed`: Zustand hat sich mit diesem Check geändert (markiert Wechsel für Verlauf und Ausdünnung).
    pub fn record(&self, s: &Status, changed: bool) -> Result<(), String> {
        // ponytail: synchroner Insert unter globalem Lock, µs-schnell; eigener Writer-Thread falls je zu langsam
        self.0
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO results (ts, monitor, state, msg, latency_ms, checks, changed) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
                params![s.last_check as i64, s.name, s.state.as_str(), s.msg, s.latency_ms, changed],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn rename_history(&self, old: &str, new: &str) -> Result<(), String> {
        let c = self.0.lock().unwrap();
        c.execute("UPDATE results SET monitor = ?2 WHERE monitor = ?1", params![old, new])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn delete_history(&self, monitor: &str) -> Result<(), String> {
        let c = self.0.lock().unwrap();
        c.execute("DELETE FROM results WHERE monitor = ?1", [monitor]).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn history(&self, monitor: &str, from: i64) -> Result<Vec<Row>, String> {
        let c = self.0.lock().unwrap();
        let mut st = c
            .prepare("SELECT ts, state, msg, latency_ms, checks, changed FROM results WHERE monitor = ?1 AND ts >= ?2 ORDER BY ts")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![monitor, from], |r| {
                Ok(Row {
                    ts: r.get(0)?,
                    state: r.get(1)?,
                    msg: r.get(2)?,
                    latency_ms: r.get(3)?,
                    checks: r.get(4)?,
                    changed: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// Verfügbarkeit in % seit `from` (nur OK/FAIL zählen, SKIPPED/UNKNOWN nicht).
    pub fn uptime(&self, from: i64) -> Result<HashMap<String, f64>, String> {
        let c = self.0.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT monitor, 100.0 * SUM(CASE WHEN state = 'ok' THEN checks ELSE 0 END) / SUM(checks)
                 FROM results WHERE ts >= ?1 AND state IN ('ok', 'fail') GROUP BY monitor",
            )
            .map_err(|e| e.to_string())?;
        let rows = st.query_map([from], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// Dünnt alte Einträge aus. Gleiche Zustände pro Bucket werden zusammengefasst (FAIL nie mit OK),
    /// Rohdaten um Zustandswechsel bleiben AROUND_KEEP lang erhalten. Idempotent.
    /// full=false: nur das Fenster, das seit dem letzten Lauf die Altersgrenze überschritten hat.
    pub fn compact(&self, now: i64, full: bool) -> Result<(), String> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        for (age, bucket) in TIERS {
            // nur vollständige Buckets, sonst entstünden pro Lauf halbe Buckets an den Fenstergrenzen
            let hi = (now - age).div_euclid(bucket) * bucket;
            let lo = if full { i64::MIN / 2 } else { (now - age - LOOKBACK).div_euclid(bucket) * bucket };
            tx.execute_batch(&format!(
                "CREATE TEMP TABLE c AS
                   SELECT rowid AS id, monitor, ts / {bucket} AS b, state, ts, msg, latency_ms, checks, changed
                   FROM results r
                   WHERE ts >= {lo} AND ts < {hi}
                     AND NOT (ts > {now} - {AROUND_KEEP} AND EXISTS (
                       SELECT 1 FROM results x WHERE x.monitor = r.monitor AND x.changed = 1
                         AND x.ts BETWEEN r.ts - {AROUND} AND r.ts + {AROUND}));
                 CREATE TEMP TABLE g AS
                   SELECT monitor, b, state FROM c GROUP BY monitor, b, state HAVING COUNT(*) > 1;
                 DELETE FROM results WHERE rowid IN (SELECT id FROM c JOIN g USING (monitor, b, state));
                 INSERT INTO results (ts, monitor, state, msg, latency_ms, checks, changed)
                   SELECT bts, monitor, state, msg, lat, n, ch FROM (
                     -- MAX(ts) als einziges min/max-Aggregat -> msg stammt vom jüngsten Eintrag
                     SELECT c.b * {bucket} AS bts, monitor, state, MAX(c.ts), c.msg,
                            1.0 * SUM(c.latency_ms * c.checks) / SUM(c.checks) AS lat, SUM(c.checks) AS n,
                            SUM(c.changed) > 0 AS ch
                     FROM c JOIN g USING (monitor, b, state) GROUP BY monitor, c.b, state);
                 DROP TABLE c; DROP TABLE g;"
            ))
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_thins_but_keeps_failures() {
        let db = Db::init(Connection::open_in_memory().unwrap()).unwrap();
        let now = 400 * DAY;
        let fail_at = now - 10 * DAY; // 10 Tage her: 1h-Fenster muss roh bleiben
        fill(&db, now, fail_at); // 40 Tage jede Minute ein Check, 30 min FAIL um fail_at
        let q = |sql: &str| -> i64 { db.0.lock().unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
        let total = q("SELECT SUM(checks) FROM results");
        db.compact(now, true).unwrap();
        let rows = q("SELECT COUNT(*) FROM results");

        assert_eq!(q("SELECT SUM(checks) FROM results"), total, "keine Checks verloren");
        assert_eq!(q("SELECT SUM(checks) FROM results WHERE state = 'fail'"), 30, "FAIL nie mit OK vermischt");
        // 2 T roh (2880) + 28 T à 144 (4032) + 10 T à 24 (240) + Rohfenster um den Wechsel (~151)
        assert!((7200..7400).contains(&rows), "ausgedünnt: {rows} Zeilen statt {total}");
        // letzte 2 Tage roh
        assert_eq!(
            q(&format!("SELECT COUNT(*) FROM results WHERE ts >= {} AND checks = 1", now - 2 * DAY)),
            2 * 24 * 60
        );
        // um den Wechsel herum roh (±1h)
        let around = q(&format!(
            "SELECT COUNT(*) FROM results WHERE checks = 1 AND ts BETWEEN {} AND {}",
            fail_at - HOUR,
            fail_at + 30 * MIN + HOUR
        ));
        assert_eq!(around, 2 * 60 + 30 + 1);
        // Älter als 30 Tage: Stundenbuckets
        assert!(q(&format!("SELECT MIN(checks) FROM results WHERE ts < {}", now - 31 * DAY)) == 60);
        // idempotent
        db.compact(now, true).unwrap();
        assert_eq!(q("SELECT COUNT(*) FROM results"), rows);

        // Stündliche inkrementelle Läufe über die ganze Zeit ergeben dasselbe wie ein voller Lauf
        let inc = Db::init(Connection::open_in_memory().unwrap()).unwrap();
        fill(&inc, now, fail_at);
        let mut t = now - 38 * DAY;
        while t <= now {
            inc.compact(t, false).unwrap();
            t += HOUR;
        }
        let qi = |sql: &str| -> i64 { inc.0.lock().unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(qi("SELECT COUNT(*) FROM results"), rows, "inkrementell = voll");
        assert_eq!(qi("SELECT SUM(checks) FROM results"), total);
    }

    fn fill(db: &Db, now: i64, fail_at: i64) {
        let c = db.0.lock().unwrap();
        let mut ts = now - 40 * DAY;
        while ts < now {
            let fail = ts >= fail_at && ts < fail_at + 30 * MIN;
            let changed = ts == fail_at || ts == fail_at + 30 * MIN;
            c.execute(
                "INSERT INTO results VALUES (?1, 'm', ?2, 'x', 10, 1, ?3)",
                params![ts, if fail { "fail" } else { "ok" }, changed],
            )
            .unwrap();
            ts += MIN;
        }
    }
}
