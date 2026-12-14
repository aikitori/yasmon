use crate::{State, Status};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};

/// Benachrichtigung (Alerter/Logger), gepflegt im Admin-Bereich, gespeichert in der DB.
#[derive(Deserialize)]
pub struct Sink {
    pub name: String,
    /// change: nur bei Zustandswechsel (Alarm), every: jedes Prüfergebnis (Logger)
    #[serde(default)]
    on: On,
    #[serde(default)]
    disabled: bool,
    #[serde(flatten)]
    kind: Kind,
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum On {
    #[default]
    Change,
    Every,
}

/// Neuer Sink-Typ = neue Variante + Zweig in deliver().
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Kind {
    Webhook {
        url: String,
        #[serde(default)]
        format: Format,
        /// nur bei json: eigene Payload mit Platzhaltern {name}, {state} …; leer = Status-Objekt
        template: Option<String>,
        /// eigene HTTP-Header, eine Zeile je "Name: Wert" (z. B. Authorization)
        headers: Option<String>,
    },
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Format {
    /// der Status als JSON (ntfy, Gotify, Node-RED …)
    #[default]
    Json,
    /// Microsoft Teams (Workflows-Webhook) als Adaptive Card
    Teams,
}

impl Sink {
    pub fn validate(&self) -> Result<(), String> {
        let Kind::Webhook { url, headers, .. } = &self.kind;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(format!("'{}': url muss mit http:// oder https:// beginnen", self.name));
        }
        header_map(headers.as_deref()).map_err(|e| format!("'{}': {e}", self.name))?;
        Ok(())
    }

    /// Wird nach jedem Check aufgerufen; filtert selbst, ob gesendet wird.
    pub async fn send(&self, s: &Status, alert: bool) {
        if self.disabled || (self.on == On::Change && !alert) {
            return;
        }
        if let Err(e) = self.deliver(s).await {
            eprintln!("Benachrichtigung '{}' ({}): {e}", self.name, s.name);
        }
    }

    /// Sendet sofort – auch für "Test senden" im Admin-Bereich.
    pub async fn deliver(&self, s: &Status) -> Result<(), String> {
        let Kind::Webhook { url, format, template, headers } = &self.kind;
        let body = match (format, template.as_deref().filter(|t| !t.trim().is_empty())) {
            (Format::Json, Some(t)) => fill(t, s),
            (Format::Json, None) => serde_json::to_string(s).unwrap(),
            (Format::Teams, _) => teams_card(s).to_string(),
        };
        // eigene Vorlage kann auch reiner Text sein (z. B. ntfy)
        let ctype =
            if serde_json::from_str::<Value>(&body).is_ok() { "application/json" } else { "text/plain; charset=utf-8" };
        let mut h = header_map(headers.as_deref())?;
        if !h.contains_key(CONTENT_TYPE) {
            h.insert(CONTENT_TYPE, HeaderValue::from_static(ctype));
        }
        let r = crate::http().post(url).headers(h).body(body).send().await.map_err(|e| crate::monitors::chain(&e))?;
        if r.status().is_success() {
            Ok(())
        } else {
            let code = r.status();
            Err(format!("HTTP {code}: {}", r.text().await.unwrap_or_default().chars().take(200).collect::<String>()))
        }
    }
}

/// "Name: Wert" je Zeile; leere Zeilen werden ignoriert.
fn header_map(text: Option<&str>) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for line in text.unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once(':').ok_or(format!("Header '{line}': Doppelpunkt fehlt"))?;
        let k = HeaderName::try_from(k.trim()).map_err(|_| format!("Header '{line}': ungültiger Name"))?;
        let v = HeaderValue::try_from(v.trim()).map_err(|_| format!("Header '{line}': ungültiger Wert"))?;
        map.append(k, v);
    }
    Ok(map)
}

fn rfc3339(unix: u64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn icon(state: State) -> &'static str {
    match state {
        State::Fail => "\u{274C}", // ❌ CROSS MARK
        State::Ok => "\u{2713}",   // ✓ CHECK MARK
        _ => "⚪",
    }
}

/// Platzhalter der eigenen Payload; Liste auch im Admin-Formular.
fn placeholder(key: &str, s: &Status) -> Option<String> {
    Some(match key {
        "name" => s.name.clone(),
        "kind" => s.kind.into(),
        "state" => s.state.as_str().into(),
        "STATE" => s.state.as_str().to_uppercase(),
        "icon" => icon(s.state).into(),
        "state_text" => match s.state {
            State::Fail => "fehlgeschlagen",
            State::Ok => "erfolgreich",
            State::Skipped => "übersprungen",
            State::Unknown => "unbekannt",
        }
        .into(),
        "msg" => s.msg.clone(),
        "failures" => s.failures.to_string(),
        "latency_ms" => s.latency_ms.to_string(),
        "tags" => s.tags.join(", "),
        "time" => rfc3339(s.last_check),
        "since" => rfc3339(s.since),
        _ => return None,
    })
}

/// Ersetzt {platzhalter} in einem Durchgang. Werte werden JSON-escaped (ohne Anführungszeichen),
/// damit sie in "…" einer JSON-Vorlage passen. Unbekanntes wie {"a": …} bleibt stehen.
fn fill(tpl: &str, s: &Status) -> String {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let value = rest[1..].find('}').and_then(|j| Some((j, placeholder(&rest[1..=j], s)?)));
        match value {
            Some((j, v)) => {
                let e = serde_json::to_string(&v).unwrap();
                out.push_str(&e[1..e.len() - 1]);
                rest = &rest[j + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Teams-Workflows erwarten eine "message" mit Adaptive Card. Die Zeit geht als UTC hinein,
/// Teams zeigt sie mit DATE()/TIME() in der Ortszeit des Lesers.
fn teams_card(s: &Status) -> Value {
    let title_color = match s.state {
        State::Fail => "attention",
        State::Ok => "good",
        _ => "default",
    };
    let icon = icon(s.state);
    let iso = rfc3339(s.last_check);
    let mut facts = vec![
        json!({"title": "Status", "value": s.state.as_str().to_uppercase()}),
        json!({"title": "Typ", "value": s.kind}),
        json!({"title": "Zeit", "value": format!("{{{{DATE({iso}, SHORT)}}}} {{{{TIME({iso})}}}}")}),
    ];
    if !s.tags.is_empty() {
        facts.push(json!({"title": "Tags", "value": s.tags.join(", ")}));
    }
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "type": "AdaptiveCard",
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "version": "1.4",
                "body": [
                    {"type": "TextBlock", "size": "Medium", "weight": "Bolder", "wrap": true, "color": title_color,
                     "text": format!("{icon} {} ist {}", s.name, s.state.as_str().to_uppercase())},
                    {"type": "TextBlock", "wrap": true, "text": s.msg},
                    {"type": "FactSet", "facts": facts}
                ]
            }
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status {
            name: "0815 Lager – \"Router\"".into(),
            kind: "ping",
            state: State::Fail,
            msg: "Host 192.0.2.1 is not alive".into(),
            last_check: 1_797_235_200,
            since: 0,
            failures: 3,
            latency_ms: 1.5,
            tags: vec!["0815".into(), "lager".into()],
        }
    }

    #[test]
    fn template() {
        let s = status();
        let out =
            fill(r#"{"title": "{name} ist {STATE}", "tags": "{tags}", "x": {failures}, "keep": "{unknown}"}"#, &s);
        let v: Value = serde_json::from_str(&out).expect(&out);
        assert_eq!(v["title"], "0815 Lager – \"Router\" ist FAIL");
        assert_eq!(v["tags"], "0815, lager");
        assert_eq!(v["x"], 3);
        assert_eq!(v["keep"], "{unknown}");
        assert_eq!(fill("{msg} um {time}", &s), "Host 192.0.2.1 is not alive um 2026-12-14T08:00:00Z");
        assert_eq!(fill("{icon} {state_text}", &s), "❌ fehlgeschlagen");
    }

    #[test]
    fn headers() {
        let h = header_map(Some("Authorization: Bearer abc\n\n  X-Prio: 5 \nContent-Type: text/markdown")).unwrap();
        assert_eq!(h["authorization"], "Bearer abc");
        assert_eq!(h["x-prio"], "5");
        assert_eq!(h[CONTENT_TYPE], "text/markdown");
        assert!(header_map(Some("kein doppelpunkt")).is_err());
        assert!(header_map(Some("Bad Name: x")).is_err());
        assert!(header_map(None).unwrap().is_empty());
    }

    #[test]
    fn teams_payload() {
        let v = teams_card(&status());
        let body = &v["attachments"][0]["content"]["body"];
        assert_eq!(v["type"], "message");
        assert_eq!(body[0]["color"], "attention");
        assert!(body[0]["text"].as_str().unwrap().contains("0815 Lager"));
        assert_eq!(
            body[2]["facts"][2]["value"],
            "{{DATE(2026-12-14T08:00:00Z, SHORT)}} {{TIME(2026-12-14T08:00:00Z)}}"
        );
    }
}
