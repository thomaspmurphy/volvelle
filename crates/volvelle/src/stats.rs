//! `volvelle log stats`: a report over the JSONL session logs volvelle-mcp
//! writes. Records are read as loose JSON so this crate needs no dependency
//! on the server, and so old or newer logs still count.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Longest message or shape printed on one line of the text report.
const WIDTH: usize = 100;

type Counts = BTreeMap<String, usize>;

#[derive(Default)]
pub struct Report {
    pub sessions: usize,
    pub kinds: Counts,
    pub atoms: Counts,
    pub patterns: Counts,
    /// Renders of a saved view, by library name.
    pub saved_renders: Counts,
    /// Views saved to a library, by name.
    pub saves: Counts,
    pub refusals: Counts,
    pub errors: Counts,
    /// Spec structure to its render count and the sessions it appeared in.
    shapes: BTreeMap<String, (usize, BTreeSet<usize>)>,
}

/// The directory volvelle-mcp logs to. Mirrors `Log::from_env` in
/// `crates/volvelle-mcp/src/log.rs`.
pub fn default_dir() -> PathBuf {
    let var = |k| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("VOLVELLE_LOG_DIR")
        .or_else(|| var("XDG_STATE_HOME").map(|s| s.join("volvelle/sessions")))
        .or_else(|| var("HOME").map(|h| h.join(".local/state/volvelle/sessions")))
        .unwrap_or_else(|| std::env::temp_dir().join("volvelle/sessions"))
}

impl Report {
    /// Reads every `*.jsonl` in `dir`. A missing directory is an empty report.
    pub fn read(dir: &Path) -> Self {
        let mut report = Self::default();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return report;
        };
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(text) = std::fs::read_to_string(path) {
                report.session(&text);
            }
        }
        report
    }

    /// Adds one session's log. Lines that are not records are skipped.
    pub fn session(&mut self, text: &str) {
        let records: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .filter(|r: &Value| r["kind"].is_string())
            .collect();
        if records.is_empty() {
            return;
        }
        let session = self.sessions;
        self.sessions += 1;
        for rec in &records {
            let kind = rec["kind"].as_str().unwrap_or_default();
            bump(&mut self.kinds, kind);
            match kind {
                "render" => {
                    if let Some(name) = rec["saved"].as_str() {
                        bump(&mut self.saved_renders, name);
                    }
                    let spec = &rec["spec"];
                    self.count_types(spec);
                    let mut found = Vec::new();
                    shapes(spec, &mut found);
                    if !found.is_empty() {
                        let entry = self.shapes.entry(found.join(",")).or_default();
                        entry.0 += 1;
                        entry.1.insert(session);
                    }
                }
                "saved" | "save" => {
                    if let Some(name) = rec["name"].as_str() {
                        bump(&mut self.saves, name);
                    }
                }
                "refusal" | "error" => {
                    let message = rec["message"].as_str().unwrap_or("(no message)");
                    let into = if kind == "error" {
                        &mut self.errors
                    } else {
                        &mut self.refusals
                    };
                    bump(into, &generic(message));
                }
                _ => {}
            }
        }
    }

    fn count_types(&mut self, v: &Value) {
        match v {
            Value::Object(o) => {
                match (o.get("type").and_then(Value::as_str), o.get("name")) {
                    (Some("pattern"), Some(Value::String(name))) => bump(&mut self.patterns, name),
                    (Some(t), _) => bump(&mut self.atoms, t),
                    (None, _) => {}
                }
                o.values().for_each(|c| self.count_types(c));
            }
            Value::Array(a) => a.iter().for_each(|c| self.count_types(c)),
            _ => {}
        }
    }

    /// Shapes rendered more than once, most frequent first, as
    /// `(shape, renders, sessions)`.
    pub fn repeated_shapes(&self) -> Vec<(&str, usize, usize)> {
        let mut out: Vec<_> = self
            .shapes
            .iter()
            .filter(|(_, (n, _))| *n > 1)
            .map(|(s, (n, sessions))| (s.as_str(), *n, sessions.len()))
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        out
    }

    pub fn json(&self) -> Value {
        let list = |c: &Counts, key: &str| -> Value {
            ranked(c)
                .into_iter()
                .map(|(k, n)| json!({key: k, "count": n}))
                .collect()
        };
        let shapes: Value = self
            .repeated_shapes()
            .into_iter()
            .map(|(shape, n, sessions)| json!({"shape": shape, "count": n, "sessions": sessions}))
            .collect();
        json!({
            "sessions": self.sessions,
            "kinds": self.kinds,
            "atoms": list(&self.atoms, "type"),
            "patterns": list(&self.patterns, "name"),
            "saved_renders": list(&self.saved_renders, "name"),
            "saves": list(&self.saves, "name"),
            "refusals": list(&self.refusals, "message"),
            "errors": list(&self.errors, "message"),
            "repeated_shapes": shapes,
        })
    }
}

fn bump(counts: &mut Counts, key: &str) {
    *counts.entry(key.to_string()).or_default() += 1;
}

/// Most frequent first, then by name.
fn ranked(counts: &Counts) -> Vec<(&str, usize)> {
    let mut out: Vec<_> = counts.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    out
}

/// The structure under `v`: each typed object becomes its type (a pattern
/// its name) followed by its typed descendants in brackets. Ids, labels and
/// every other value are dropped.
fn shapes(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            let name = match (o.get("type").and_then(Value::as_str), o.get("name")) {
                (Some("pattern"), Some(Value::String(name))) => Some(name.as_str()),
                (t, _) => t,
            };
            let mut inner = Vec::new();
            o.values().for_each(|c| shapes(c, &mut inner));
            match name {
                Some(name) if inner.is_empty() => out.push(name.to_string()),
                Some(name) => out.push(format!("{name}({})", inner.join(","))),
                None => out.append(&mut inner),
            }
        }
        Value::Array(a) => a.iter().for_each(|c| shapes(c, out)),
        _ => {}
    }
}

/// A message with its particulars blanked, so the same failure groups
/// across views, pids and socket paths: quoted text becomes `"…"` and each
/// run of digits becomes `#`.
fn generic(message: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut digits = false;
    for c in message.chars() {
        if c == '"' {
            quoted = !quoted;
            out.push_str(if quoted { "\"…" } else { "\"" });
        } else if !quoted {
            if !c.is_ascii_digit() {
                out.push(c);
            } else if !digits {
                out.push('#');
            }
        }
        digits = c.is_ascii_digit();
    }
    out
}

fn clip(s: &str) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= WIDTH {
        return line;
    }
    let mut cut: String = line.chars().take(WIDTH - 1).collect();
    cut.push('…');
    cut
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "sessions  {}", self.sessions)?;
        let mut section = |title: &str, rows: Vec<(&str, usize)>| -> fmt::Result {
            if rows.is_empty() {
                return Ok(());
            }
            writeln!(f, "\n{title}")?;
            rows.iter()
                .try_for_each(|(k, n)| writeln!(f, "{n:>6}  {}", clip(k)))
        };
        section("records", ranked(&self.kinds))?;
        section("atoms", ranked(&self.atoms))?;
        section("patterns", ranked(&self.patterns))?;
        section("renders from the library", ranked(&self.saved_renders))?;
        section("saves", ranked(&self.saves))?;
        section("refusals", ranked(&self.refusals))?;
        section("errors", ranked(&self.errors))?;
        let shapes = self.repeated_shapes();
        if !shapes.is_empty() {
            writeln!(f, "\nrepeated shapes (renders, sessions)")?;
            for (shape, n, sessions) in shapes {
                writeln!(f, "{n:>6} {sessions:>3}  {}", clip(shape))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(v: Value) -> String {
        v.to_string()
    }

    fn form(id: &str) -> Value {
        json!({"type": "box", "title": id, "children": [
            {"type": "text", "text": id},
            {"type": "select", "id": id, "options": ["a", {"label": "B", "value": "b"}]},
            {"type": "box", "direction": "row", "children": [
                {"type": "button", "id": "ok", "label": "OK"},
                {"type": "button", "id": "no", "label": "No"}
            ]}
        ]})
    }

    fn report() -> Report {
        let confirm = json!({"type": "box", "children": [
            {"type": "pattern", "name": "confirm-destructive@1", "id": "c", "action": "Drop"}
        ]});
        let first = [
            line(json!({"kind": "start", "version": "0.1.0"})),
            line(json!({"kind": "render", "view": "a", "spec": form("one")})),
            "not json".to_string(),
            String::new(),
            line(json!({"no_kind": true})),
            line(json!({"kind": "refusal", "view": "a", "message": "already answered"})),
            line(json!({"kind": "error", "message": "bad spec"})),
            line(json!({"kind": "error", "message": "bad spec"})),
            line(json!({"kind": "error", "message": "socket gone"})),
            line(json!({"kind": "from-the-future", "spec": form("x")})),
            line(json!({"kind": "saved", "name": "deploy", "scope": "user", "by": "agent"})),
        ]
        .join("\n");
        let second = [
            line(json!({"kind": "start"})),
            line(json!({"kind": "render", "view": "b", "spec": form("two"), "saved": "deploy"})),
            line(json!({"kind": "render", "view": "c", "spec": confirm})),
            line(json!({"kind": "close"})),
        ]
        .join("\n");
        let mut r = Report::default();
        r.session(&first);
        r.session(&second);
        r.session("garbage\n{\"truncated\":");
        r
    }

    #[test]
    fn counts_sessions_and_kinds_and_skips_bad_lines() {
        let r = report();
        assert_eq!(r.sessions, 2);
        assert_eq!(r.kinds["start"], 2);
        assert_eq!(r.kinds["render"], 3);
        assert_eq!(r.kinds["error"], 3);
        assert_eq!(r.kinds["from-the-future"], 1);
        assert_eq!(r.kinds.values().sum::<usize>(), 12);
    }

    #[test]
    fn counts_atoms_and_patterns_in_rendered_specs_only() {
        let r = report();
        assert_eq!(r.atoms["box"], 5);
        assert_eq!(r.atoms["button"], 4);
        assert_eq!(r.atoms["select"], 2);
        assert!(!r.atoms.contains_key("pattern"));
        assert_eq!(r.patterns["confirm-destructive@1"], 1);
    }

    #[test]
    fn groups_failures_by_message_most_frequent_first() {
        let r = report();
        assert_eq!(ranked(&r.errors), [("bad spec", 2), ("socket gone", 1)]);
        assert_eq!(ranked(&r.refusals), [("already answered", 1)]);
    }

    #[test]
    fn failures_differing_only_in_names_and_numbers_group_together() {
        let a = generic("no view \"one\" has been rendered; socket /tmp/v-14413.sock");
        let b = generic("no view \"two\" has been rendered; socket /tmp/v-9.sock");
        assert_eq!(a, b);
        assert_eq!(a, "no view \"…\" has been rendered; socket /tmp/v-#.sock");
    }

    #[test]
    fn tracks_library_renders_and_saves_by_name() {
        let r = report();
        assert_eq!(r.saved_renders["deploy"], 1);
        assert_eq!(r.saves["deploy"], 1);
    }

    #[test]
    fn shapes_ignore_content_and_only_repeats_are_listed() {
        let r = report();
        assert_eq!(
            r.repeated_shapes(),
            [("box(text,select,box(button,button))", 2, 2)]
        );
    }

    #[test]
    fn json_and_text_carry_the_same_report() {
        let r = report();
        let j = r.json();
        assert_eq!(j["sessions"], 2);
        assert_eq!(j["errors"][0], json!({"message": "bad spec", "count": 2}));
        assert_eq!(j["repeated_shapes"][0]["sessions"], 2);
        let text = r.to_string();
        assert!(text.starts_with("sessions  2\n"));
        assert!(text.contains("     2  bad spec\n"));
        assert!(text.contains("box(text,select,box(button,button))"));
    }

    #[test]
    fn long_messages_are_clipped_to_one_line() {
        let clipped = clip(&format!("first line\n{}", "x".repeat(300)));
        assert_eq!(clipped.chars().count(), WIDTH);
        assert!(clipped.starts_with("first line x"));
        assert!(clipped.ends_with('…'));
    }

    #[test]
    fn a_missing_directory_is_an_empty_report() {
        let r = Report::read(Path::new("/nonexistent/volvelle/logs"));
        assert_eq!(r.sessions, 0);
        assert_eq!(r.to_string(), "sessions  0\n");
    }
}
