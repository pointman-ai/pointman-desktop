//! What each agent last saw, so an action's answer can say what it changed instead of the whole window again.
//!
//! A ref works for as long as its element is there, not only until the next snapshot: so what didn't change needn't
//! be answered again, and its older refs are still good.

use std::collections::VecDeque;

use serde_json::Value;

use crate::cli::clip;
use crate::outline::{self, Line};

/// How many looks are kept: agent-desktop itself keeps a session's newest 128 snapshots.
const KEPT: usize = 128;
/// The commands that change something, so are followed by a look.
const ACTS: [&str; 24] = [
    "click",
    "double-click",
    "triple-click",
    "right-click",
    "type",
    "set-value",
    "clear",
    "focus",
    "select",
    "toggle",
    "check",
    "uncheck",
    "expand",
    "collapse",
    "scroll",
    "scroll-to",
    "press",
    "hover",
    "drag",
    "mouse-click",
    "mouse-wheel",
    "launch",
    "resize-window",
    "batch",
];

#[derive(Debug, Clone)]
pub struct Look {
    pub agent: String,
    pub snapshot: String,
    pub app: String,
    pub window: String,
    /// How it looked (`-i`, `--root`…), without which window: the next look is the same.
    pub how: Vec<String>,
    pub lines: Vec<Line>,
}

#[derive(Default)]
pub struct Looks(VecDeque<Look>);

impl Looks {
    /// Keeps the snapshot in `data`, if there is one, as what `agent` saw with `args`. A `find`'s refs have a
    /// snapshot too, but only its app is known.
    pub fn keep(&mut self, agent: &str, args: &[String], data: &Value) {
        let Some(snapshot) = data["snapshot_id"].as_str() else { return };
        self.0.push_back(Look {
            agent: agent.into(),
            snapshot: snapshot.into(),
            app: data["app"].as_str().or(flag(args, "--app")).unwrap_or_default().into(),
            window: data["window"]["id"].as_str().or(flag(args, "--window-id")).unwrap_or_default().into(),
            how: how(args),
            lines: outline::lines(data),
        });
        if self.0.len() > KEPT {
            self.0.pop_front();
        }
    }

    /// The look `args` act on: the one a ref in them came from, else the agent's last at their `--app`.
    pub fn of(&self, agent: &str, args: &[String]) -> Option<Look> {
        let text = args.join(" ");
        let has = |l: &&Look| text.contains(&format!("@{}:", l.snapshot));
        let app = flag(args, "--app");
        let last = || self.0.iter().rev().find(|l| l.agent == agent && Some(l.app.as_str()) == app);
        self.0.iter().rev().find(has).or_else(last).cloned()
    }

    /// What `agent` last saw of `window`, looking the same way.
    pub fn before(&self, agent: &str, window: &str, how: &[String]) -> Option<Vec<Line>> {
        let same = |l: &&Look| l.agent == agent && l.window == window && l.how == how && !l.lines.is_empty();
        self.0.iter().rev().find(same).map(|l| l.lines.clone())
    }
}

impl Look {
    /// The words that look at the same window, or the same part of it, again. By the window's id: once an app has two
    /// windows, its name is ambiguous.
    pub fn again(&self) -> Vec<String> {
        let mut args = vec!["snapshot".to_string(), "--compact".to_string()];
        if !self.is_part() {
            let (by, which) = if self.window.is_empty() { ("--app", &self.app) } else { ("--window-id", &self.window) };
            args.extend([by.to_string(), which.clone()]);
        }
        args.extend(self.how.iter().cloned());
        args
    }

    /// A look at one part (`--root`): its refs are replaced by the next one, so that is answered whole.
    pub fn is_part(&self) -> bool {
        self.how.iter().any(|a| a == "--root")
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// Of a snapshot's args, those that say how it looks.
fn how(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (short, long) in [("-i", "--interactive-only"), ("", "--skeleton")] {
        if args.iter().any(|a| a == long || a == short) {
            out.push(long.to_string());
        }
    }
    for name in ["--max-depth", "--root"] {
        if let Some(v) = flag(args, name) {
            out.extend([name.to_string(), v.to_string()]);
        }
    }
    out
}

/// Whether this answer wants a look after it: something may have changed, or its ref no longer finds its element.
/// Not when it brought a snapshot of its own (`--wait-for`, or a batch that ends with one).
pub fn wanted(env: &Value) -> bool {
    let last = env["data"]["results"].as_array().and_then(|r| r.last()).unwrap_or(env);
    if last["data"]["tree"].is_object() || !env["command"].as_str().is_some_and(|c| ACTS.contains(&c)) {
        return false;
    }
    let e = &env["error"];
    env["ok"] == true
        || e["disposition"]["delivery"] != "not_delivered"
        || matches!(e["code"].as_str(), Some("STALE_REF" | "AMBIGUOUS_TARGET" | "SNAPSHOT_NOT_FOUND"))
}

/// What's gone and what's new between two looks at a window, wherever it moved: None when nothing is.
pub fn changed<'a>(old: &'a [Line], new: &'a [Line]) -> Option<(Vec<&'a Line>, Vec<&'a Line>)> {
    let mut gone: Vec<&Line> = old.iter().collect();
    let mut fresh = Vec::new();
    for l in new {
        match gone.iter().position(|o| o.words == l.words && o.state == l.state) {
            Some(i) => {
                gone.remove(i);
            }
            None => fresh.push(l),
        }
    }
    (!gone.is_empty() || !fresh.is_empty()).then_some((gone, fresh))
}

/// The look after an action, as an agent reads it: what changed since `before`, or the whole outline when there's
/// nothing to compare it with, or most of it changed.
pub fn after(before: Option<&[Line]>, data: &Value, max: usize) -> String {
    let lines = outline::lines(data);
    let whole = || format!("{}\n{}", outline::head(data), outline::fit(&lines, max));
    let Some(old) = before else { return whole() };
    let head = outline::head(data);
    let Some((gone, fresh)) = changed(old, &lines) else {
        return format!("Nothing changed. {head} Older refs still work.");
    };
    if (gone.len() + fresh.len()) * 2 > lines.len().max(8) {
        return whole();
    }
    let mut s = format!("Changed (older refs still work for the rest). {head}");
    for l in gone.iter().take(10) {
        s.push_str(&format!("\n- {}{}", clip(&l.words, 60), l.state));
    }
    if gone.len() > 10 {
        s.push_str(&format!("\n- … {} more", gone.len() - 10));
    }
    if !fresh.is_empty() {
        let flat: Vec<Line> = fresh.iter().map(|l| Line { depth: 0, ..(*l).clone() }).collect();
        for l in outline::fit(&flat, max).lines() {
            s.push_str(&format!("\n+ {l}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// A window with a count, and ten rows: `n` counts, and `id` is the snapshot's.
    fn data(id: &str, n: usize) -> Value {
        let mut all = vec![json!({"role": "statictext", "name": format!("Count {n}")})];
        all.extend(
            (0..10).map(|i| json!({"role": "button", "name": format!("Row {i}"), "ref_id": format!("@{id}:e{i}")})),
        );
        json!({"app": "Probe", "snapshot_id": id, "window": {"id": "w-1", "title": "Probe"}, "tree": {"role": "window",
            "children": all}})
    }

    #[test]
    fn only_what_changed_is_answered() {
        let old = outline::lines(&data("s1", 0));
        assert_eq!(
            after(Some(&old), &data("s2", 1), 4000),
            "Changed (older refs still work for the rest). Probe, Probe (w-1). Refs: @s2:e1 for e1.\n\
             - text Count 0\n+ text Count 1"
        );
        assert!(after(Some(&old), &data("s2", 0), 4000).starts_with("Nothing changed. Probe"));
        assert!(after(None, &data("s2", 0), 4000).contains("\ne9 button Row 9"), "no look before: all of it");
        let other = outline::lines(&json!({"tree": {"children": [{"role": "button", "name": "Else"}]}}));
        assert!(after(Some(&other), &data("s2", 0), 4000).contains("\ne9 button Row 9"), "all new: all of it");
    }

    #[test]
    fn an_action_finds_the_window_its_ref_came_from() {
        let mut looks = Looks::default();
        looks.keep("a", &args(&["snapshot", "--app", "Probe", "-i"]), &data("s1", 0));
        let look = looks.of("a", &args(&["click", "@s1:e2"])).unwrap();
        assert_eq!(look.again(), ["snapshot", "--compact", "--window-id", "w-1", "--interactive-only"]);
        let before = |agent: &str, window: &str| looks.before(agent, window, &look.how).is_some();
        assert!(before("a", "w-1") && !before("b", "w-1") && !before("a", "w-2"), "each agent and window has its own");
        let batch = r#"[{"command":"click","args":{"ref_id":"@s1:e2"}}]"#;
        assert!(looks.of("a", &args(&["batch", batch])).is_some());
        assert!(looks.of("a", &args(&["press", "escape", "--app", "Probe"])).is_some());
        assert!(looks.of("a", &args(&["click", "@s9:e2"])).is_none());

        let found = json!({"snapshot_id": "s2", "matches": []});
        looks.keep("a", &args(&["find", "--app", "Probe", "--name", "Row 1"]), &found);
        let look = looks.of("a", &args(&["click", "@s2:e1"])).unwrap();
        assert_eq!(look.again(), ["snapshot", "--compact", "--app", "Probe"]);

        looks.keep("a", &args(&["snapshot", "--root", "@s1:e2"]), &data("s1", 0));
        let part = looks.of("a", &args(&["click", "@s1:e2"])).unwrap();
        assert!(part.is_part());
        assert_eq!(part.again(), ["snapshot", "--compact", "--root", "@s1:e2"]);
    }

    #[test]
    fn a_look_follows_what_may_have_changed_something() {
        let ok = |c: &str| json!({"ok": true, "command": c, "data": {}});
        assert!(wanted(&ok("click")) && wanted(&ok("batch")));
        assert!(!wanted(&ok("list-apps")) && !wanted(&ok("snapshot")));
        assert!(!wanted(&json!({"ok": true, "command": "click", "data": {"tree": {}}})), "it waited for its own");
        let own = json!({"ok": true, "command": "batch", "data": {"results": [ok("click"), {"data": {"tree": {}}}]}});
        assert!(!wanted(&own));
        let e = |code: &str, delivery: &str| json!({"ok": false, "command": "click", "error": {"code": code, "disposition": {"delivery": delivery}}});
        assert!(wanted(&e("STALE_REF", "not_delivered")) && wanted(&e("TIMEOUT", "delivery_uncertain")));
        assert!(!wanted(&e("POLICY_DENIED", "not_delivered")));
    }
}
