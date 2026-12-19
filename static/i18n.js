// UI language. The source text is English and serves as the key; DE translates it.
// ponytail: a dictionary instead of an i18n library; another language = another object like DE
const LANG = localStorage.getItem('yasmon_lang') || 'en';
document.documentElement.lang = LANG;

const DE = {
  "Search…": "Suchen…",
  "Filter checks": "Checks filtern",
  "Filter log": "Log filtern",
  "Time": "Zeit",
  "No matches": "Keine Treffer",
  "No failures yet": "Noch keine Ausfälle",
  "Failures and recoveries of all checks, newest first (the latest 1000) · refreshes every 10 s": "Ausfälle und Wiederherstellungen aller Checks, neueste zuerst (die letzten 1000) · aktualisiert alle 10 s",
  "Type": "Typ",
  "Save": "Speichern",
  "Cancel": "Abbrechen",
  "Edit": "Bearbeiten",
  "Delete": "Löschen",
  "Disabled": "Deaktiviert",
  "disabled": "deaktiviert",
  "Wrong token": "Token falsch",
  "{n} of {m}": "{n} von {m}",
  "loading…": "lade…",
  "Filter by tag": "Nach Tag filtern",
  "Since": "seit",
  "Failures": "Fehler",
  "Value": "Wert",
  "{n} d": "{n} T",
  "Checked": "geprüft",
  "Message": "Meldung",
  "Refreshes every 10 s · click a row for its history": "Aktualisiert alle 10 s · Zeile anklicken für Verlauf",
  "7 d": "7 T",
  "30 d": "30 T",
  "1 y": "1 J",
  "🔕 Notifications blocked": "🔕 Benachrichtigungen blockiert",
  "🔔 Enable notifications": "🔔 Benachrichtigungen aktivieren",
  "yasmon: {name} is {state}": "yasmon: {name} ist {state}",
  "No checks yet. <a href=\"admin\">Add them in the admin area →</a>": "Noch keine Checks. <a href=\"admin\">Im Admin-Bereich anlegen →</a>",
  "No checks yet": "Noch keine Checks",
  "✕ {n} of {m} failing": "✕ {n} von {m} gestört",
  "✓ All {n} OK": "✓ Alle {n} OK",
  "! yasmon unreachable": "! yasmon nicht erreichbar",
  "{n} checks": "{n} Checks",
  ", {n} failing": ", {n} gestört",
  ", {n} with failures": ", {n} mit Fehlschlägen",
  "Response time": "Antwortzeit",
  "Availability ": "Verfügbarkeit ",
  "check": "Check",
  "No data in this period": "Keine Daten im Zeitraum",
  "History {name}": "Verlauf {name}",
  " ({n} checks)": " ({n} Checks)",
  "first check ": "erster Check ",
  "now": "jetzt",
  "No state changes in this period": "Keine Zustandswechsel im Zeitraum",
  "Log out": "Abmelden",
  "Log in": "Anmelden",
  "Token = <code>admin_token</code> from <code>yasmon.toml</code>.": "Token = <code>admin_token</code> aus der <code>yasmon.toml</code>.",
  "Section": "Bereich",
  "Notifications": "Benachrichtigungen",
  "Backup": "Sicherung",
  "Import CSV": "CSV importieren",
  "CSV file": "CSV-Datei",
  "+ New check": "+ Neuer Check",
  "Field": "Feld",
  "Action": "Aktion",
  "Apply": "Anwenden",
  "Clear selection": "Auswahl aufheben",
  "Select all visible": "Alle sichtbaren auswählen",
  "Target": "Ziel",
  "Interval": "Intervall",
  "Depends on": "Abhängig von",
  "CSV format": "CSV-Format",
  "First row = field names (<code>name;type;host;url;port;topic;condition;…</code>), separator <code>;</code> or <code>,</code>. Empty cells are ignored, checks with the same name are replaced. <code>depends</code> and <code>tags</code>: comma-separated.": "Erste Zeile = Feldnamen (<code>name;type;host;url;port;topic;condition;…</code>), Trenner <code>;</code> oder <code>,</code>. Leere Zellen werden ignoriert, gleichnamige Checks ersetzt. <code>depends</code> und <code>tags</code>: mit Komma getrennt.",
  "+ New notification": "+ Neue Benachrichtigung",
  "e.g. ntfy IT": "z. B. ntfy Technik",
  "Webhook URL": "Webhook-URL",
  "empty = status object. Example: {\"text\": \"{icon} {name} is {STATE}: {msg}\"}": "leer = Status-Objekt. Beispiel: {\"text\": \"{icon} {name} ist {STATE}: {msg}\"}",
  "Placeholders: <code>{name}</code> <code>{state}</code> <code>{STATE}</code> <code>{icon}</code> <code>{state_text}</code> (failed/successful) <code>{msg}</code> <code>{kind}</code> <code>{tags}</code> <code>{failures}</code> <code>{latency_ms}</code> <code>{time}</code> <code>{since}</code> – in webhook payloads values are JSON-escaped; a result that is not JSON is sent as text (e.g. ntfy).": "Platzhalter: <code>{name}</code> <code>{state}</code> <code>{STATE}</code> <code>{icon}</code> <code>{state_text}</code> (failed/successful) <code>{msg}</code> <code>{kind}</code> <code>{tags}</code> <code>{failures}</code> <code>{latency_ms}</code> <code>{time}</code> <code>{since}</code> – in Webhook-Payloads sind die Werte JSON-sicher; ist das Ergebnis kein JSON, geht es als Text raus (z. B. ntfy).",
  "Headers (optional)": "Header (optional)",
  "Authorization: Bearer …\none header per line": "Authorization: Bearer …\neine Zeile je Header",
  "Send on": "Senden bei",
  "State change (FAIL and back to OK)": "Zustandswechsel (FAIL und wieder OK)",
  "every check (logger)": "jedem Check (Logger)",
  "Send test": "Test senden",
  "Download backup": "Sicherung herunterladen",
  "The whole database: checks, notifications (including webhook URLs, headers and MQTT passwords) and history. Keep it safe.": "Die ganze Datenbank: Checks, Benachrichtigungen (mit Webhook-URLs, Headern, MQTT-Passwörtern) und Verlauf. Sicher aufbewahren.",
  "Restore": "Wiederherstellen",
  "Replaces <strong>all</strong> checks, notifications and the history with those from the file. The file is validated first; if it is invalid, nothing changes. Best download a current backup first.": "Ersetzt <strong>alle</strong> Checks, Benachrichtigungen und den Verlauf durch die der Datei. Die Datei wird vorher geprüft; ist sie ungültig, ändert sich nichts. Vorher am besten eine aktuelle Sicherung herunterladen.",
  "Upload backup …": "Sicherung hochladen …",
  "Backup file": "Sicherungsdatei",
  "default from yasmon.toml, e.g. 60s": "Standard aus yasmon.toml, z. B. 60s",
  "e.g. 10s": "z. B. 10s",
  "FAIL after n failures": "FAIL nach n Fehlern",
  "names, comma-separated": "Namen, kommagetrennt",
  "e.g. vpn, customer-a": "z. B. vpn, kunde-a",
  "Expected status": "Erwarteter Status",
  "200 or 200, 401": "200 oder 200, 401",
  "Body contains": "Body enthält",
  "Skip certificate check": "Zertifikat nicht prüfen",
  "Warn days before expiry": "Warnen ab Tagen",
  "User": "Benutzer",
  "Password": "Passwort",
  "empty = only check the connection; + and # allowed": "leer = nur Verbindung prüfen; + und # erlaubt",
  "JSON field": "JSON-Feld",
  "optional, e.g. temp or a.b": "optional, z. B. temp oder a.b",
  "Condition": "Bedingung",
  "e.g. > 20, <= 5, = ON": "z. B. > 20, <= 5, = ON",
  "Max. age": "Max. Alter",
  "e.g. 5m": "z. B. 5m",
  "user@host or alias from ~/.ssh/config": "user@host oder Alias aus ~/.ssh/config",
  "Command": "Befehl",
  "\"{s}\" is not a number": "\"{s}\" ist keine Zahl",
  "\"{s}\" are not numbers": "\"{s}\" sind keine Zahlen",
  "default": "Standard",
  "Select {name}": "{name} auswählen",
  "No checks yet – use \"+ New check\" or import a CSV.": "Noch keine Checks – „+ Neuer Check“ oder CSV importieren.",
  "{n} selected:": "{n} ausgewählt:",
  "Edit \"{name}\"": "„{name}“ bearbeiten",
  "New check": "Neuer Check",
  "yasmon has no SSH key yet.": "yasmon hat noch keinen SSH-Schlüssel.",
  "Create key": "Schlüssel erzeugen",
  "Copy key": "Schlüssel kopieren",
  "Copy command": "Befehl kopieren",
  "Copied ✓": "Kopiert ✓",
  "Copying not allowed (HTTPS only) – please select the text": "Kopieren nicht erlaubt (nur über HTTPS) – bitte markieren",
  "Public key of yasmon – add it to ~/.ssh/authorized_keys of the target user:": "Öffentlicher Schlüssel von yasmon – beim Ziel-Benutzer in ~/.ssh/authorized_keys eintragen:",
  "or run this on the target host as that user:": "oder auf dem Zielrechner als dieser Benutzer ausführen:",
  "Remove {v}": "{v} entfernen",
  "\"{name}\" saved": "„{name}“ gespeichert",
  "Delete \"{name}\"?": "„{name}“ löschen?",
  "\"{name}\" deleted": "„{name}“ gelöscht",
  "add": "hinzufügen",
  "remove": "entfernen",
  "replace with": "ersetzen durch",
  "disable": "deaktivieren",
  "enable": "aktivieren",
  "set to": "setzen auf",
  "reset to default": "auf Standard zurücksetzen",
  "Values…": "Werte…",
  "Value missing": "Wert fehlt",
  "Change {n} checks: {what}?": "{n} Checks ändern: {what}?",
  "{n} checks changed": "{n} Checks geändert",
  "CSV is empty": "CSV ist leer",
  "CSV needs the columns name and type": "CSV braucht die Spalten name und type",
  "Line {n}": "Zeile {n}",
  "{line}: unknown type \"{type}\"": "{line}: unbekannter type \"{type}\"",
  "{line}: column \"{k}\" does not exist for type {type}": "{line}: Spalte \"{k}\" gibt es bei type {type} nicht",
  "{n} checks imported": "{n} Checks importiert",
  "Import aborted, nothing changed:\n": "Import abgebrochen, nichts geändert:\n",
  "every check": "jedem Check",
  "state change": "Zustandswechsel",
  "No notifications yet – add an ntfy webhook, for example.": "Noch keine Benachrichtigung – z. B. einen ntfy-Webhook anlegen.",
  "New notification": "Neue Benachrichtigung",
  "Test message sent – did it arrive?": "Testnachricht gesendet – kam sie an?",
  "Test failed: ": "Test fehlgeschlagen: ",
  "Delete notification \"{name}\"?": "Benachrichtigung „{name}“ löschen?",
  "Backup failed: ": "Sicherung fehlgeschlagen: ",
  "Restore \"{name}\"?\n\nAll checks, notifications and the history will be replaced.": "„{name}“ wiederherstellen?\n\nAlle Checks, Benachrichtigungen und der Verlauf werden ersetzt.",
  "Restored: {m} checks, {s} notifications, history": "Wiederhergestellt: {m} Checks, {s} Benachrichtigungen, Verlauf",
  "Restore aborted, nothing changed:\n": "Wiederherstellen abgebrochen, nichts geändert:\n",
  // notification channels
  "JSON / text (optional)": "JSON / Text (optional)",
  "Insert template": "Vorlage einfügen",
  "– choose –": "– auswählen –",
  "Replace the current template?": "Aktuellen Inhalt ersetzen?",
  "ntfy: the webhook URL is the server without the topic, e.g. https://ntfy.sh – enter your topic in the JSON. Access token: header \"Authorization: Bearer tk_…\".": "ntfy: Die Webhook-URL ist der Server ohne Topic, z. B. https://ntfy.sh – das Topic im JSON eintragen. Zugriffstoken: Header „Authorization: Bearer tk_…“.",
  "Telegram: create a bot with @BotFather; the webhook URL is https://api.telegram.org/bot<token>/sendMessage. Send the bot a message first, then https://api.telegram.org/bot<token>/getUpdates shows your chat id (groups: negative number).": "Telegram: Mit @BotFather einen Bot anlegen; die Webhook-URL ist https://api.telegram.org/bot<token>/sendMessage. Dem Bot zuerst eine Nachricht schreiben, dann zeigt https://api.telegram.org/bot<token>/getUpdates die Chat-ID (Gruppen: negative Zahl).",
  "Gotify: the webhook URL is https://<server>/message, the app token goes into the header \"X-Gotify-Key: …\".": "Gotify: Die Webhook-URL ist https://<server>/message, das App-Token kommt in den Header „X-Gotify-Key: …“.",
  "Email": "E-Mail",
  "SMTP server": "SMTP-Server",
  "Security": "Verschlüsselung",
  "STARTTLS (port 587)": "STARTTLS (Port 587)",
  "TLS (port 465)": "TLS (Port 465)",
  "none (port 25)": "keine (Port 25)",
  "From": "Absender",
  "To": "Empfänger",
  "Default channel": "Standardkanal",
  "used for checks without their own selection": "für Checks ohne eigene Auswahl",
  "empty = standard mail text": "leer = Standard-Mailtext",
  "empty = default channels": "leer = Standardkanäle",
  "none = no notifications": "none = keine Benachrichtigung",
  "empty = login shell; e.g. bash, python3": "leer = Login-Shell; z. B. bash, python3",
  "empty = sh -c; e.g. bash, python3": "leer = sh -c; z. B. bash, python3",
  "Example: ping several devices": "Beispiel: mehrere Geräte anpingen",
  "Example: ping several devices in the network of the target": "Beispiel: mehrere Geräte im Netz des Ziels anpingen",
  "Interpreter: bash. Takes up to 2 s per device that does not answer – keep the timeout of the check above that.": "Interpreter: bash. Dauert bis zu 2 s je Gerät, das nicht antwortet – den Timeout des Checks entsprechend höher setzen.",
  "required, e.g. 10m or 26h": "Pflicht, z. B. 10m oder 26h",
  "Copy URL": "URL kopieren",
  "Call this URL regularly (GET or POST). If no call arrives within the max. age, the check fails:": "Diese URL regelmäßig aufrufen (GET oder POST). Kommt innerhalb des max. Alters kein Aufruf, schlägt der Check fehl:",
  "Optional: ?state=fail reports a failure, &msg=… sets the message. Example for the end of a job:": "Optional: ?state=fail meldet einen Fehler, &msg=… setzt die Meldung. Beispiel für das Ende eines Jobs:",
  "Check now": "Jetzt prüfen",
  "checking…": "prüfe…",
  "Body must not contain": "Body darf nicht enthalten",
  "optional, e.g. error": "optional, z. B. error",
  "Max. response time (ms)": "Max. Antwortzeit (ms)",
  "optional, e.g. 2000": "optional, z. B. 2000",
  "Method": "Methode",
  "GET; or HEAD, POST, PUT …": "GET; oder HEAD, POST, PUT …",
  "Headers": "Header",
  "optional; Authorization: Bearer …, one header per line": "optional; Authorization: Bearer …, eine Zeile je Header",
  "Request body": "Request-Body",
  "optional, e.g. JSON for POST": "optional, z. B. JSON für POST",
  "Host name": "Hostname",
  "Record type": "Record-Typ",
  "A; or AAAA, CNAME, MX, NS, TXT …": "A; oder AAAA, CNAME, MX, NS, TXT …",
  "Expected value": "Erwarteter Wert",
  "optional, e.g. 192.0.2.10": "optional, z. B. 192.0.2.10",
  "DNS server": "DNS-Server",
  "empty = system resolver; e.g. 9.9.9.9 or 192.168.1.1:53": "leer = System-Resolver; z. B. 9.9.9.9 oder 192.168.1.1:53",
  "Remind while FAIL": "Erinnern bei Dauerausfall",
  "empty = alert once; e.g. 30m, 6h, 1d": "leer = nur einmal melden; z. B. 30m, 6h, 1d",
  "⚠ Up to {n} reminder emails per day while FAIL (to {sinks}). Better 6h or more.": "⚠ Bis zu {n} Erinnerungs-Mails pro Tag während FAIL (an {sinks}). Besser 6h oder mehr.",
  "⚠ Up to {n} reminders per day while FAIL.": "⚠ Bis zu {n} Erinnerungen pro Tag während FAIL.",
  "\"{name}\" would send up to {n} reminder emails per day while FAIL (to {sinks}). Save anyway?": "„{name}“ würde während FAIL bis zu {n} Erinnerungs-Mails pro Tag senden (an {sinks}). Trotzdem speichern?",
  "⚠ {n} of them would send hourly or more frequent reminder emails while FAIL.": "⚠ {n} davon würden während FAIL stündlich oder öfter Erinnerungs-Mails senden.",
  "⚠ Every check result becomes an email: one check every minute alone sends 1440 emails per day. \"Every check\" is meant for webhooks/loggers.": "⚠ Jedes Check-Ergebnis wird eine Mail: Schon ein Check pro Minute sendet 1440 Mails am Tag. „Jedem Check“ ist für Webhooks/Logger gedacht.",
  "Icon for OK": "Symbol für OK",
  "Icon for FAIL": "Symbol für FAIL",
  "none": "keins",
  "The template does not contain {icon}, the icons are not shown.": "Die Vorlage enthält kein {icon}, die Symbole werden nicht angezeigt.",
  "Use example": "Beispiel übernehmen",
  "Without interpreter the command runs with sh -c. With an interpreter (bash, python3 -u, …) that program is started and gets the command on stdin. Several lines run one after another. Exit code 0 = OK, anything else = FAIL (with sh/bash the last line decides; \"set -e\" in the first line stops at the first error). The first line of output (stdout, else stderr) becomes the message.": "Ohne Interpreter läuft der Befehl mit sh -c. Mit Interpreter (bash, python3 -u, …) wird dieses Programm gestartet und bekommt den Befehl über die Standardeingabe. Mehrere Zeilen laufen nacheinander. Exit-Code 0 = OK, alles andere = FAIL (bei sh/bash entscheidet die letzte Zeile; „set -e“ in der ersten Zeile bricht beim ersten Fehler ab). Die erste Zeile der Ausgabe (stdout, sonst stderr) wird zur Meldung.",
  "Runs on the target as its user, via ssh with yasmon's key. Without interpreter the login shell of the target user runs the command; with an interpreter (bash, python3, …) it is started on the target and gets the command on stdin, so it must be installed there. Exit code 0 = OK, anything else = FAIL (with sh/bash the last line decides; \"set -e\" stops at the first error). The first line of output becomes the message.": "Läuft auf dem Ziel als dessen Benutzer, per ssh mit dem Schlüssel von yasmon. Ohne Interpreter führt die Login-Shell des Ziel-Benutzers den Befehl aus; mit Interpreter (bash, python3, …) wird dieser auf dem Ziel gestartet und bekommt den Befehl über die Standardeingabe – er muss dort also installiert sein. Exit-Code 0 = OK, alles andere = FAIL (bei sh/bash entscheidet die letzte Zeile; „set -e“ bricht beim ersten Fehler ab). Die erste Zeile der Ausgabe wird zur Meldung.",
  "🔔 Test notification": "🔔 Test-Benachrichtigung",
  "yasmon test notification": "yasmon Test-Benachrichtigung",
  "If you can see this, browser notifications work.": "Wenn du das siehst, funktionieren die Browser-Benachrichtigungen.",
};

/** Translates an English text; {placeholders} are filled from vars. */
function T(s, vars) {
  const r = LANG === 'de' ? (DE[s] ?? s) : s;
  return vars ? r.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? vars[k] : m)) : r;
}

// Static HTML: translate text nodes and the attributes placeholder/aria-label/title;
// elements with data-i18n-html (text with <code> etc.) as a whole.
(function translatePage() {
  if (LANG !== 'de') return;
  const norm = s => s.trim().replace(/\s+/g, ' ');
  for (const e of document.querySelectorAll('[data-i18n-html]')) e.innerHTML = T(norm(e.innerHTML));
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n; (n = w.nextNode()); ) {
    const k = norm(n.data);
    if (k && DE[k] !== undefined) n.data = n.data.match(/^\s*/)[0] + DE[k] + n.data.match(/\s*$/)[0];
  }
  for (const e of document.querySelectorAll('[placeholder],[aria-label],[title]'))
    for (const a of ['placeholder', 'aria-label', 'title']) {
      const v = e.getAttribute(a);
      if (v && DE[v] !== undefined) e.setAttribute(a, DE[v]);
    }
})();

// Toggle in the header: shows the other language, switching reloads the page
(function langButton() {
  const b = document.getElementById('langBtn');
  if (!b) return;
  b.textContent = LANG === 'en' ? 'DE' : 'EN';
  b.title = LANG === 'en' ? 'Deutsch' : 'English';
  b.onclick = () => { localStorage.setItem('yasmon_lang', LANG === 'en' ? 'de' : 'en'); location.reload(); };
})();

// Phone: the menu button in the header of every page; open or closed is remembered across the pages
(function menuButton() {
  const b = document.getElementById('menuBtn'), header = document.querySelector('.top');
  if (!b) return;
  const set = open => { header.classList.toggle('menu', open); b.ariaExpanded = open; };
  set(localStorage.getItem('yasmon_menu') === 'open');
  b.onclick = () => {
    const open = !header.classList.contains('menu');
    set(open);
    localStorage.setItem('yasmon_menu', open ? 'open' : 'closed');
  };
})();
