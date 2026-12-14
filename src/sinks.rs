use crate::{State, Status};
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
        let Kind::Webhook { url, .. } = &self.kind;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(format!("'{}': url muss mit http:// oder https:// beginnen", self.name));
        }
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
        let Kind::Webhook { url, format } = &self.kind;
        let body = match format {
            Format::Json => serde_json::to_string(s).unwrap(),
            Format::Teams => teams_card(s).to_string(),
        };
        let r = crate::http()
            .post(url)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| crate::monitors::chain(&e))?;
        if r.status().is_success() {
            Ok(())
        } else {
            let code = r.status();
            Err(format!("HTTP {code}: {}", r.text().await.unwrap_or_default().chars().take(200).collect::<String>()))
        }
    }
}

/// Teams-Workflows erwarten eine "message" mit Adaptive Card. Die Zeit geht als UTC hinein,
/// Teams zeigt sie mit DATE()/TIME() in der Ortszeit des Lesers.
fn teams_card(s: &Status) -> Value {
    let (title_color, icon) = match s.state {
        State::Fail => ("attention", "🔴"),
        State::Ok => ("good", "🟢"),
        _ => ("default", "⚪"),
    };
    let iso = time::OffsetDateTime::from_unix_timestamp(s.last_check as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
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
