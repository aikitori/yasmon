use crate::Status;
use crate::monitors::{Push, PushState};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const MIN: i64 = 60;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

/// History resolution: entries older than .0 are merged into buckets of size .1.
// ponytail: hard-wired; move to the TOML once someone needs other tiers
const TIERS: [(i64, i64); 3] = [(2 * DAY, 10 * MIN), (30 * DAY, HOUR), (365 * DAY, DAY)];
/// ±AROUND around every state change the raw data is kept – for AROUND_KEEP.
const AROUND: i64 = HOUR;
const AROUND_KEEP: i64 = 30 * DAY;
/// The hourly run only looks this far behind the age limit (overlap = buffer for late runs).
/// Anything stopped for longer gets a full run at startup anyway.
const LOOKBACK: i64 = 6 * HOUR;

pub struct Db(Mutex<Connection>);

/// Which stored list; the table name only comes from here (no SQL from input).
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

/// Entry of the log: a check failed or recovered.
#[derive(Serialize)]
pub struct Event {
    ts: i64,
    monitor: String,
    state: String,
    msg: String,
}

fn read_list(c: &Connection, list: List) -> Result<Vec<Value>, String> {
    let mut st = c.prepare(&format!("SELECT config FROM {} ORDER BY pos", list.table())).map_err(|e| e.to_string())?;
    let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    rows.map(|r| {
        let mut v = serde_json::from_str(&r.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        if matches!(list, List::Sinks) {
            crate::sinks::migrate(&mut v);
        }
        Ok(v)
    })
    .collect()
}

/// Checks and notifications from a backup file; an error if it is not a yasmon database.
pub fn read_backup(path: &std::path::Path) -> Result<(Vec<Value>, Vec<Value>), String> {
    let no = |e: rusqlite::Error| format!("not a yasmon backup: {e}");
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(no)?;
    c.query_row("SELECT count(*) FROM results", [], |_| Ok(())).map_err(no)?;
    let monitors = read_list(&c, List::Monitors).map_err(|e| format!("not a yasmon backup: {e}"))?;
    // very old backups have no sinks table yet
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
             -- last call of /push/<token> per push check
             CREATE TABLE IF NOT EXISTS pushes (
                token TEXT PRIMARY KEY, ts INTEGER NOT NULL, state TEXT NOT NULL, msg TEXT NOT NULL);
             -- one row = one check (checks=1) or a merged bucket (checks>1)
             CREATE TABLE IF NOT EXISTS results (
                ts INTEGER NOT NULL, monitor TEXT NOT NULL, state TEXT NOT NULL, msg TEXT NOT NULL,
                latency_ms REAL NOT NULL, checks INTEGER NOT NULL DEFAULT 1, changed INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS results_monitor_ts ON results(monitor, ts);
             CREATE INDEX IF NOT EXISTS results_ts ON results(ts);
             CREATE INDEX IF NOT EXISTS results_changed ON results(monitor, ts) WHERE changed = 1;",
        )
        .map_err(|e| e.to_string())?;
        Ok(Db(Mutex::new(c)))
    }

    // ---------- Config lists (checks, notifications) ----------

    pub fn load_list(&self, list: List) -> Result<Vec<Value>, String> {
        read_list(&self.0.lock().unwrap(), list)
    }

    /// Replaces the whole list in one transaction.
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

    // ---------- Push checks ----------

    pub fn save_push(&self, token: &str, p: &Push) -> Result<(), String> {
        let state = if p.state == PushState::Fail { "fail" } else { "ok" };
        self.0
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO pushes (token, ts, state, msg) VALUES (?1, ?2, ?3, ?4)",
                params![token, p.ts as i64, state, p.msg],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Last push; for a new token the waiting time starts now.
    pub fn last_push(&self, token: &str, now: u64) -> Result<Push, String> {
        let c = self.0.lock().unwrap();
        c.execute("INSERT OR IGNORE INTO pushes VALUES (?1, ?2, 'waiting', '')", params![token, now as i64])
            .map_err(|e| e.to_string())?;
        c.query_row("SELECT ts, state, msg FROM pushes WHERE token = ?1", [token], |r| {
            let state = match r.get::<_, String>(1)?.as_str() {
                "ok" => PushState::Ok,
                "fail" => PushState::Fail,
                _ => PushState::Waiting,
            };
            Ok(Push { ts: r.get::<_, i64>(0)? as u64, state, msg: r.get(2)? })
        })
        .map_err(|e| e.to_string())
    }

    /// Forgets the pushes of deleted checks.
    pub fn retain_pushes(&self, tokens: &HashSet<String>) -> Result<(), String> {
        let keep = serde_json::to_string(tokens).map_err(|e| e.to_string())?;
        let c = self.0.lock().unwrap();
        c.execute("DELETE FROM pushes WHERE token NOT IN (SELECT value FROM json_each(?1))", [keep])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    // ---------- Backup ----------

    /// Consistent copy of the whole database, even while checks are writing.
    pub fn backup(&self, to: &std::path::Path) -> Result<(), String> {
        let to = to.to_str().ok_or("path is not UTF-8")?;
        self.0.lock().unwrap().execute("VACUUM INTO ?1", [to]).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Replaces the history with the one from the backup `from` (checks/notifications: via App::set_*).
    pub fn restore_results(&self, from: &std::path::Path) -> Result<(), String> {
        let from = from.to_str().ok_or("path is not UTF-8")?;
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

    // ---------- History ----------

    /// `changed`: the state changed with this check (marks changes for the history and thinning).
    pub fn record(&self, s: &Status, changed: bool) -> Result<(), String> {
        // ponytail: synchronous insert under a global lock, takes µs; own writer thread if it ever gets too slow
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

    /// Rows since `from`, plus the last one before it: it holds the state at the start of the period
    /// (otherwise a check that runs hourly shows an empty start and no line in the 1 h view).
    pub fn history(&self, monitor: &str, from: i64) -> Result<Vec<Row>, String> {
        let c = self.0.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT ts, state, msg, latency_ms, checks, changed FROM results WHERE monitor = ?1 AND ts >= ?2
                 UNION ALL
                 SELECT * FROM (SELECT ts, state, msg, latency_ms, checks, changed FROM results
                                WHERE monitor = ?1 AND ts < ?2 ORDER BY ts DESC LIMIT 1)
                 ORDER BY ts",
            )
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

    /// The latest failures and recoveries of all checks, newest first.
    /// Every restart records the first result as a change, and dependencies cause SKIPPED in between:
    /// only a state other than the previous OK/FAIL of the same check counts, a first-ever OK does not.
    pub fn log(&self, limit: i64) -> Result<Vec<Event>, String> {
        let c = self.0.lock().unwrap();
        // by state as well: a merged bucket has one ts for both, FAIL comes before its recovery
        let mut st = c
            .prepare(
                "SELECT ts, monitor, state, msg FROM (
                   SELECT ts, monitor, state, msg,
                          LAG(state, 1, 'ok') OVER (PARTITION BY monitor ORDER BY ts, state) AS prev
                   FROM results WHERE changed = 1 AND state IN ('ok', 'fail'))
                 WHERE state <> prev ORDER BY ts DESC, state DESC, monitor LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([limit], |r| Ok(Event { ts: r.get(0)?, monitor: r.get(1)?, state: r.get(2)?, msg: r.get(3)? }))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// Availability in % since `from` (only OK/FAIL count, SKIPPED/UNKNOWN do not).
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

    /// Thins out old entries. Equal states per bucket are merged (FAIL never with OK),
    /// raw data around state changes is kept for AROUND_KEEP. Idempotent.
    /// full=false: only the window that crossed the age limit since the last run.
    pub fn compact(&self, now: i64, full: bool) -> Result<(), String> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction().map_err(|e| e.to_string())?;
        for (age, bucket) in TIERS {
            // only complete buckets, otherwise every run would create half buckets at the window edges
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
                     -- MAX(ts) as the only min/max aggregate -> msg comes from the newest row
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
        let fail_at = now - 10 * DAY; // 10 days ago: the 1 h window must stay raw
        fill(&db, now, fail_at); // 40 days with a check every minute, 30 min FAIL at fail_at
        let q = |sql: &str| -> i64 { db.0.lock().unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
        let total = q("SELECT SUM(checks) FROM results");
        db.compact(now, true).unwrap();
        let rows = q("SELECT COUNT(*) FROM results");

        assert_eq!(q("SELECT SUM(checks) FROM results"), total, "keine Checks verloren");
        assert_eq!(q("SELECT SUM(checks) FROM results WHERE state = 'fail'"), 30, "FAIL nie mit OK vermischt");
        // 2 d raw (2880) + 28 d × 144 (4032) + 10 d × 24 (240) + raw window around the change (~151)
        assert!((7200..7400).contains(&rows), "thinned: {rows} rows instead of {total}");
        // last 2 days raw
        assert_eq!(
            q(&format!("SELECT COUNT(*) FROM results WHERE ts >= {} AND checks = 1", now - 2 * DAY)),
            2 * 24 * 60
        );
        // raw around the change (±1 h)
        let around = q(&format!(
            "SELECT COUNT(*) FROM results WHERE checks = 1 AND ts BETWEEN {} AND {}",
            fail_at - HOUR,
            fail_at + 30 * MIN + HOUR
        ));
        assert_eq!(around, 2 * 60 + 30 + 1);
        // older than 30 days: hourly buckets
        assert!(q(&format!("SELECT MIN(checks) FROM results WHERE ts < {}", now - 31 * DAY)) == 60);
        // idempotent
        db.compact(now, true).unwrap();
        assert_eq!(q("SELECT COUNT(*) FROM results"), rows);

        // hourly incremental runs over the whole time give the same as one full run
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

    #[test]
    fn history_starts_with_the_row_before() {
        let db = Db::init(Connection::open_in_memory().unwrap()).unwrap();
        let st = |name: &str, t: u64| Status {
            name: name.into(),
            kind: "http",
            state: crate::State::Ok,
            msg: String::new(),
            last_check: t,
            since: 0,
            failures: 0,
            latency_ms: 1.0,
            tags: vec![],
            runs: 0,
            detail: None,
        };
        for t in [100, 3700, 7300] {
            db.record(&st("a", t), false).unwrap();
            db.record(&st("b", t + 1), false).unwrap();
        }
        let ts = |from| db.history("a", from).unwrap().iter().map(|r| r.ts).collect::<Vec<_>>();
        assert_eq!(ts(5000), [3700, 7300]);
        assert_eq!(ts(3701), [3700, 7300]);
        assert_eq!(ts(0), [100, 3700, 7300]);
        assert_eq!(ts(9000), [7300]);
        assert!(db.history("x", 0).unwrap().is_empty());
    }

    #[test]
    fn log_only_failures_and_recoveries() {
        let db = Db::init(Connection::open_in_memory().unwrap()).unwrap();
        let add = |ts: i64, monitor: &str, state: &str| {
            let sql = "INSERT INTO results VALUES (?1, ?2, ?3, '', 1, 1, 1)";
            db.0.lock().unwrap().execute(sql, params![ts, monitor, state]).unwrap();
        };
        // start, FAIL, skipped, still FAIL, recovery, restart
        for (ts, state) in [(1, "ok"), (2, "fail"), (3, "skipped"), (4, "fail"), (6, "ok"), (7, "ok")] {
            add(ts, "a", state);
        }
        add(5, "b", "fail"); // fails from the very first check
        add(8, "b", "ok"); // merged bucket: same ts for both
        add(8, "b", "fail");
        let got: Vec<_> = db.log(10).unwrap().into_iter().map(|e| (e.ts, e.monitor + " " + &e.state)).collect();
        let want = [(8, "b ok"), (6, "a ok"), (5, "b fail"), (2, "a fail")];
        assert_eq!(got, want.map(|(ts, s)| (ts, s.to_string())));
        assert_eq!(db.log(1).unwrap().len(), 1);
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
