use crate::{State, Status};
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

/// Notification (alerter/logger), maintained in the admin area, stored in the DB.
#[derive(Deserialize)]
pub struct Sink {
    pub name: String,
    /// change: only on state changes (alert), every: every check result (logger)
    #[serde(default)]
    on: On,
    #[serde(default)]
    disabled: bool,
    /// used by checks without their own notification list
    #[serde(default = "yes", rename = "default")]
    pub is_default: bool,
    #[serde(flatten)]
    kind: Kind,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum On {
    #[default]
    Change,
    Every,
}

/// New sink type = new variant + branch in deliver().
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Kind {
    Webhook {
        url: String,
        #[serde(default)]
        format: Format,
        /// json only: custom payload with placeholders {name}, {state} …; empty = status object
        template: Option<String>,
        /// custom HTTP headers, one "Name: Value" per line (e.g. Authorization)
        headers: Option<String>,
    },
    Email {
        host: String,
        /// default: 465 for tls, 587 for starttls, 25 for none
        port: Option<u16>,
        #[serde(default)]
        security: Security,
        username: Option<String>,
        password: Option<String>,
        from: String,
        /// recipients, comma-separated
        to: String,
        /// body with placeholders like the webhook template; empty = MAIL_BODY
        template: Option<String>,
    },
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Security {
    /// implicit TLS (smtps, port 465)
    Tls,
    /// plain connection upgraded with STARTTLS (port 587)
    #[default]
    Starttls,
    /// unencrypted, e.g. a local relay on port 25
    None,
}

const MAIL_SUBJECT: &str = "{icon} {name}: {STATE}";
const MAIL_BODY: &str = "{name} is {STATE}\n\n{msg}\n\nType: {kind}\nTime: {time}\nTags: {tags}\n";

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Format {
    /// the status as JSON (ntfy, Gotify, Node-RED …)
    #[default]
    Json,
    /// Microsoft Teams (Workflows webhook) as an Adaptive Card
    Teams,
}

impl Sink {
    pub fn validate(&self) -> Result<(), String> {
        let err = |e: String| format!("'{}': {e}", self.name);
        match &self.kind {
            Kind::Webhook { url, headers, .. } => {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(err("url must start with http:// or https://".into()));
                }
                header_map(headers.as_deref()).map_err(err)?;
            }
            Kind::Email { host, from, to, .. } => {
                if host.trim().is_empty() {
                    return Err(err("host missing".into()));
                }
                mail(from, to, String::new(), String::new()).map_err(err)?;
            }
        }
        Ok(())
    }

    /// Called after every check; decides itself whether to send.
    pub async fn send(&self, s: &Status, alert: bool) {
        if self.disabled || (self.on == On::Change && !alert) {
            return;
        }
        if let Err(e) = self.deliver(s).await {
            eprintln!("notification '{}' ({}): {e}", self.name, s.name);
        }
    }

    /// Sends right away – also used by "Send test" in the admin area.
    pub async fn deliver(&self, s: &Status) -> Result<(), String> {
        let (url, format, template, headers) = match &self.kind {
            Kind::Webhook { url, format, template, headers } => (url, format, template, headers),
            Kind::Email { host, port, security, username, password, from, to, template } => {
                let body = template.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(MAIL_BODY);
                let msg = mail(from, to, fill(MAIL_SUBJECT, s, false), fill(body, s, false))?;
                let t = match security {
                    Security::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
                    Security::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
                    Security::None => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)),
                };
                let mut t = t.map_err(|e| e.to_string())?.timeout(Some(Duration::from_secs(20)));
                if let Some(p) = port {
                    t = t.port(*p);
                } else if matches!(security, Security::None) {
                    t = t.port(25);
                }
                if let (Some(u), Some(p)) = (username.as_ref().filter(|u| !u.is_empty()), password) {
                    t = t.credentials(Credentials::new(u.clone(), p.clone()));
                }
                return t.build().send(msg).await.map(|_| ()).map_err(|e| crate::monitors::chain(&e));
            }
        };
        let body = match (format, template.as_deref().filter(|t| !t.trim().is_empty())) {
            (Format::Json, Some(t)) => fill(t, s, true),
            (Format::Json, None) => serde_json::to_string(s).unwrap(),
            (Format::Teams, _) => teams_card(s).to_string(),
        };
        // a custom template may also be plain text (e.g. ntfy)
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

/// Builds a plain-text mail; also validates the addresses.
fn mail(from: &str, to: &str, subject: String, body: String) -> Result<Message, String> {
    let mut b =
        Message::builder().from(from.trim().parse().map_err(|e| format!("from '{from}': {e}"))?).subject(subject);
    let mut any = false;
    for addr in to.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        b = b.to(addr.parse().map_err(|e| format!("to '{addr}': {e}"))?);
        any = true;
    }
    if !any {
        return Err("to missing".into());
    }
    b.header(ContentType::TEXT_PLAIN).body(body).map_err(|e| e.to_string())
}

/// "Name: Value" per line; empty lines are ignored.
fn header_map(text: Option<&str>) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for line in text.unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once(':').ok_or(format!("header '{line}': colon missing"))?;
        let k = HeaderName::try_from(k.trim()).map_err(|_| format!("header '{line}': invalid name"))?;
        let v = HeaderValue::try_from(v.trim()).map_err(|_| format!("header '{line}': invalid value"))?;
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

/// Placeholders of the custom payload; the list is also shown in the admin form.
fn placeholder(key: &str, s: &Status) -> Option<String> {
    Some(match key {
        "name" => s.name.clone(),
        "kind" => s.kind.into(),
        "state" => s.state.as_str().into(),
        "STATE" => s.state.as_str().to_uppercase(),
        "icon" => icon(s.state).into(),
        // German on purpose: carried over from the simplemonitor Teams cards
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

/// Replaces {placeholders} in one pass. With `json`, values are JSON-escaped (without quotes)
/// so they fit into "…" of a JSON template. Unknown ones like {"a": …} stay as they are.
fn fill(tpl: &str, s: &Status, json: bool) -> String {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let value = rest[1..].find('}').and_then(|j| Some((j, placeholder(&rest[1..=j], s)?)));
        match value {
            Some((j, v)) => {
                if json {
                    let e = serde_json::to_string(&v).unwrap();
                    out.push_str(&e[1..e.len() - 1]);
                } else {
                    out.push_str(&v);
                }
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

/// Teams workflows expect a "message" with an Adaptive Card. The time goes in as UTC,
/// Teams shows it with DATE()/TIME() in the reader's local time.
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
        json!({"title": "Type", "value": s.kind}),
        json!({"title": "Time", "value": format!("{{{{DATE({iso}, SHORT)}}}} {{{{TIME({iso})}}}}")}),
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
                     "text": format!("{icon} {} is {}", s.name, s.state.as_str().to_uppercase())},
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
            fill(r#"{"title": "{name} is {STATE}", "tags": "{tags}", "x": {failures}, "keep": "{unknown}"}"#, &s, true);
        let v: Value = serde_json::from_str(&out).expect(&out);
        assert_eq!(v["title"], "0815 Lager – \"Router\" is FAIL");
        assert_eq!(v["tags"], "0815, lager");
        assert_eq!(v["x"], 3);
        assert_eq!(v["keep"], "{unknown}");
        assert_eq!(fill("{msg} at {time}", &s, true), "Host 192.0.2.1 is not alive at 2026-12-14T08:00:00Z");
        assert_eq!(fill("{icon} {state_text}", &s, true), "❌ fehlgeschlagen");
    }

    #[test]
    fn email() {
        let s = status();
        // plain text: no JSON escaping of the quotes in the name
        assert_eq!(fill(MAIL_SUBJECT, &s, false), "❌ 0815 Lager – \"Router\": FAIL");
        assert!(fill(MAIL_BODY, &s, false).contains("Host 192.0.2.1 is not alive\n"));
        assert!(mail("yasmon <y@example.com>", "a@example.com, b@example.com", "s".into(), "b".into()).is_ok());
        assert!(mail("y@example.com", " ", "s".into(), "b".into()).unwrap_err().contains("to missing"));
        assert!(mail("kaputt", "a@example.com", "s".into(), "b".into()).unwrap_err().contains("from"));
        let sink: Sink = serde_json::from_value(json!({"name": "m", "type": "email", "host": "smtp.example.com",
            "from": "y@example.com", "to": "a@example.com"}))
        .unwrap();
        assert!(sink.validate().is_ok() && sink.is_default);
    }

    #[test]
    fn headers() {
        let h = header_map(Some("Authorization: Bearer abc\n\n  X-Prio: 5 \nContent-Type: text/markdown")).unwrap();
        assert_eq!(h["authorization"], "Bearer abc");
        assert_eq!(h["x-prio"], "5");
        assert_eq!(h[CONTENT_TYPE], "text/markdown");
        assert!(header_map(Some("no colon")).is_err());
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
