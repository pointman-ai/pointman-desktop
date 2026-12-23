//! Finder is off on macOS for now: reading a big folder through accessibility makes Finder build every row of it, and
//! it can take tens of gigabytes. So a call that could read Finder is refused before agent-desktop is run.
//!
//! What a call works in is said by name, by a window's id or by a ref. One that says none of them works in whichever
//! app is in front, which may be Finder by the time it runs: so it's asked to name its app.

use std::path::Path;

use serde_json::{json, Value};

use crate::looks;

pub const OFF: &str = "Finder is off for now on this Mac: reading it can use up the Mac's memory";
pub const INSTEAD: &str = "Use the shell for files: ls, find, cp, mv, open";

/// The commands that work in the app in front when nothing says which. Every other one needs a ref or an app, takes a
/// point on the screen, or reads no app.
const FRONT: [&str; 13] = [
    "snapshot",
    "find",
    "list-surfaces",
    "wait",
    "press",
    "key-down",
    "key-up",
    "focus-window",
    "resize-window",
    "move-window",
    "minimize",
    "maximize",
    "restore",
];
/// What may name Finder: `list-windows` asks an app for its windows, never for what's in them.
const LISTS: [&str; 3] = ["list-apps", "list-windows", "list-notifications"];
/// What a `wait` reads an app for; with none of them it waits for a time or a notification.
const WAITS: [&str; 6] = ["window", "text", "surface", "event", "menu", "menu-closed"];
/// The surfaces that are macOS's own, whichever app is in front.
const SHELL: [&str; 3] = ["dock", "menu-bar-extras", "notification-center"];
/// agent-desktop's own flags with a value, which may come before the command.
const VALUED: [&str; 8] =
    ["--session", "--agent-id", "--trace", "--screenshot", "--wait-for", "--wait-for-gone", "--wait-timeout", "-w"];

/// Whether `name` is Finder: its name, its name on a Mac in Chinese, its bundle id, or its path.
pub fn is(name: &str) -> bool {
    let name = name.trim().trim_end_matches('/').to_lowercase();
    let name = name.rsplit('/').next().unwrap_or_default();
    matches!(name.strip_suffix(".app").unwrap_or(name), "finder" | "com.apple.finder" | "访达")
}

/// One command, and what it says it works in.
#[derive(Debug, Default, PartialEq)]
struct Step {
    command: String,
    apps: Vec<String>,
    windows: Vec<String>,
    refs: Vec<String>,
    surface: String,
    /// As a `wait`, it reads no app.
    idle: bool,
}

/// Why `args` can't be run, or None when they keep clear of Finder. `app_of_ref` and `app_of_window` say which app one
/// is in: None when that isn't known.
pub fn refusal(
    args: &[String],
    app_of_ref: &dyn Fn(&str) -> Ref,
    app_of_window: &dyn Fn(&str) -> Option<String>,
) -> Option<Value> {
    steps(args).iter().find_map(|s| {
        let (message, how) = refused(s, app_of_ref, app_of_window)?;
        Some(json!({"ok": false, "command": command_of(args), "error": {"code": "FINDER_OFF", "message": message,
            "suggestion": how, "disposition": {"delivery": "not_delivered"}}}))
    })
}

/// Which app a ref is in.
pub enum Ref {
    App(String),
    /// agent-desktop has no such ref either, and says so itself.
    None,
    Unknown,
}

fn refused(
    s: &Step,
    app_of_ref: &dyn Fn(&str) -> Ref,
    app_of_window: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, String)> {
    let off = || Some((format!("{OFF}. Nothing was done."), INSTEAD.to_string()));
    if LISTS.contains(&s.command.as_str()) {
        return None;
    }
    if s.apps.iter().any(|a| is(a)) {
        return off();
    }
    for w in &s.windows {
        match app_of_window(w) {
            Some(app) if is(&app) => return off(),
            Some(_) => {}
            None => {
                let message = format!("Can't tell whose window {w} is, and {OFF}. Nothing was done.");
                return Some((message, "Take its id from list-windows, or name the app with --app".into()));
            }
        }
    }
    for r in &s.refs {
        match app_of_ref(r) {
            Ref::App(app) if is(&app) => return off(),
            Ref::App(_) | Ref::None => {}
            Ref::Unknown => {
                let message = format!("Can't tell which app {r} is in, and {OFF}. Nothing was done.");
                return Some((message, "Take a snapshot with --app and use its ref".into()));
            }
        }
    }
    let named = !(s.apps.is_empty() && s.windows.is_empty() && s.refs.is_empty());
    let idle = s.command == "wait" && s.idle;
    if named || idle || !FRONT.contains(&s.command.as_str()) || SHELL.contains(&s.surface.as_str()) {
        return None;
    }
    let message = format!(
        "`{}` names no app, so it works in the one in front, which may be Finder, and {OFF}. Nothing was done.",
        s.command
    );
    Some((message, "Name the app: --app TextEdit".into()))
}

/// The commands in `args`: one, or each of a batch's. A batch that can't be read has none: agent-desktop checks all of
/// it before it runs any.
fn steps(args: &[String]) -> Vec<Step> {
    let Some(at) = command_at(args) else { return Vec::new() };
    if args[at] != "batch" {
        return vec![step(&args[at], args, at)];
    }
    let of = |a: &String| serde_json::from_str::<Vec<Value>>(a).ok();
    args[at + 1..].iter().filter_map(of).flatten().map(|v| entry(&v)).collect()
}

fn command_of(args: &[String]) -> &str {
    command_at(args).map_or("agent-desktop", |i| args[i].as_str())
}

/// Where the command is: the first word that isn't a flag or a flag's value.
fn command_at(args: &[String]) -> Option<usize> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        if !a.starts_with('-') {
            return Some(i);
        }
        i += if VALUED.contains(&a.as_str()) { 2 } else { 1 };
    }
    None
}

fn step(command: &str, args: &[String], at: usize) -> Step {
    let values = |name: &str| -> Vec<String> {
        let mut out = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if a == name {
                out.extend(args.get(i + 1).cloned());
            } else if let Some(v) = a.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                out.push(v.to_string());
            }
        }
        out
    };
    let mut apps = values("--app");
    if matches!(command, "launch" | "close-app") {
        // the app is a word of its own there
        apps.extend(args[at + 1..].iter().filter(|a| !a.starts_with('-')).cloned());
    }
    let has = |name: &str| args.iter().any(|a| a.split('=').next() == Some(&format!("--{name}")));
    Step {
        command: command.into(),
        apps,
        windows: values("--window-id"),
        refs: looks::refs(args),
        surface: values("--surface").pop().unwrap_or_default().replace('_', "-"),
        idle: has("notification") || !WAITS.iter().any(|w| has(w)),
    }
}

/// A batch's `{command, args}`.
fn entry(v: &Value) -> Step {
    let a = &v["args"];
    let text = |k: &str| a[k].as_str().map(String::from);
    let command = v["command"].as_str().unwrap_or_default().to_string();
    let words: Vec<String> =
        a.as_object().into_iter().flatten().filter_map(|(_, v)| v.as_str().map(String::from)).collect();
    let set = |k: &str| !(a[k].is_null() || a[k] == false);
    Step {
        apps: text("app").into_iter().collect(),
        windows: text("window_id").into_iter().collect(),
        refs: looks::refs(&words),
        surface: text("surface").unwrap_or_default().replace('_', "-"),
        idle: set("notification") || !WAITS.iter().any(|w| set(&w.replace('-', "_"))),
        command,
    }
}

/// Which app the ref `at` (`@s1:e2`) is in, by what agent-desktop kept of its snapshot in `home`: that's where it
/// looks a ref up, whichever session it's from.
pub fn app_of_ref(home: &Path, at: &str) -> Ref {
    let Some((snapshot, e)) = at.trim_start_matches('@').split_once(':') else { return Ref::Unknown };
    let sessions = std::fs::read_dir(home.join("sessions")).into_iter().flatten().flatten().map(|d| d.path());
    let mut found = Ref::None;
    for dir in std::iter::once(home.to_path_buf()).chain(sessions) {
        let file = dir.join("snapshots").join(snapshot).join("refmap.json");
        let text = match std::fs::read(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Ref::Unknown,
        };
        let Ok(map) = serde_json::from_slice::<Value>(&text) else { return Ref::Unknown };
        let one = &map["inner"][format!("@{e}")];
        if one.is_null() {
            continue;
        }
        match one["source_app"].as_str() {
            Some(app) if is(app) => return Ref::App(app.into()),
            Some(app) => found = Ref::App(app.into()),
            None => return Ref::Unknown,
        }
    }
    found
}

/// Which app the window `id` is in, by a `list-windows` answer.
pub fn app_of_window(list: &Value, id: &str) -> Option<String> {
    let one = list["data"].as_array()?.iter().find(|w| w["id"] == id)?;
    one["app_name"].as_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(args: &[&str]) -> Option<String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let of_ref = |r: &str| match r {
            "@f:e1" => Ref::App("Finder".into()),
            "@t:e1" => Ref::App("TextEdit".into()),
            "@none:e1" => Ref::None,
            _ => Ref::Unknown,
        };
        let of_window = |w: &str| match w {
            "w-f" => Some("Finder".to_string()),
            "w-t" => Some("TextEdit".to_string()),
            _ => None,
        };
        let r = refusal(&args, &of_ref, &of_window)?;
        assert_eq!((&r["ok"], &r["error"]["code"]), (&json!(false), &json!("FINDER_OFF")), "{r}");
        assert_eq!(r["error"]["disposition"]["delivery"], "not_delivered");
        let message = r["error"]["message"].as_str().unwrap();
        assert!(message.contains("use up the Mac's memory"), "{message}");
        Some(format!("{message} {}", r["error"]["suggestion"].as_str().unwrap()))
    }

    #[test]
    fn finder_is_known_by_each_of_its_names() {
        for name in ["Finder", " finder ", "com.apple.finder", "COM.APPLE.Finder", "访达", "Finder.app"] {
            assert!(is(name), "{name}");
        }
        assert!(is("/System/Library/CoreServices/Finder.app/"));
        for name in ["", "TextEdit", "PathFinder", "Finder Helper", "com.apple.finder.sync"] {
            assert!(!is(name), "{name}");
        }
    }

    #[test]
    fn finder_is_refused_however_its_named() {
        for args in [
            &["snapshot", "--app", "Finder", "-i"][..],
            &["snapshot", "--app=com.apple.finder"],
            &["--session", "mine", "snapshot", "--app", "finder"],
            &["-w", "button:OK", "find", "--app", "Finder", "--role", "button"],
            &["list-surfaces", "--app", "Finder"],
            &["screenshot", "--app", "Finder"],
            &["press", "escape", "--app", "Finder"],
            &["wait", "--text", "x", "--app", "Finder"],
            &["launch", "Finder"],
            &["launch", "--timeout", "10", "/System/Library/CoreServices/Finder.app"],
            &["close-app", "--app", "Finder"],
            &["snapshot", "--window-id", "w-f"],
            &["snapshot", "--app", "TextEdit", "--window-id=w-f"],
            &["mouse-click", "--window-id", "w-f", "--window-xy", "1,1"],
            &["click", "@f:e1"],
            &["snapshot", "--root=@f:e1"],
            &["drag", "--from", "@t:e1", "--to", "@f:e1"],
        ] {
            assert!(code(args).is_some_and(|c| c.contains("Use the shell")), "{args:?}");
        }
    }

    #[test]
    fn a_batch_is_refused_for_any_of_its_commands() {
        let one = |v: Value| code(&["batch", &json!([{"command": "version", "args": {}}, v]).to_string()]);
        assert!(one(json!({"command": "snapshot", "args": {"app": "Finder"}})).is_some());
        assert!(one(json!({"command": "launch", "args": {"app": "Finder"}})).is_some());
        assert!(one(json!({"command": "snapshot", "args": {"window_id": "w-f"}})).is_some());
        assert!(one(json!({"command": "click", "args": {"ref_id": "@f:e1"}})).is_some());
        assert!(one(json!({"command": "snapshot", "args": {}})).is_some());
        assert!(one(json!({"command": "wait", "args": {"text": "x"}})).is_some());
        assert!(one(json!({"command": "wait", "args": {"ms": 10}})).is_none());
        assert!(one(json!({"command": "click", "args": {"ref_id": "@t:e1"}})).is_none());
        // written another way, it's the same name
        let escaped = r#"[{"command":"snapshot","args":{"app":"\u0046inder"}}]"#;
        assert!(code(&["--headed", "batch", "--stop-on-error", escaped]).is_some());
    }

    #[test]
    fn one_that_names_no_app_is_asked_to() {
        for args in [
            &["snapshot"][..],
            &["find", "--role", "button"],
            &["list-surfaces"],
            &["press", "escape"],
            &["wait", "--menu"],
            &["wait", "--event=surface-appeared"],
            &["focus-window", "--title", "Downloads"],
            &["snapshot", "--surface", "menubar"],
        ] {
            assert!(code(args).is_some_and(|c| c.contains("Name the app: --app")), "{args:?}");
        }
    }

    #[test]
    fn what_cant_be_told_is_refused() {
        assert!(code(&["snapshot", "--window-id", "w-9"]).unwrap().contains("whose window w-9 is"));
        assert!(code(&["click", "@odd:e1"]).unwrap().contains("which app @odd:e1 is in"));
    }

    #[test]
    fn everything_else_runs() {
        for args in [
            &["snapshot", "--app", "TextEdit"][..],
            &["snapshot", "--window-id", "w-t"],
            &["snapshot", "--surface", "dock"],
            &["snapshot", "--surface=notification_center"],
            &["click", "@t:e1"],
            &["click", "@none:e1"],
            &["type", "@t:e1", "Finder"],
            &["launch", "TextEdit"],
            &["list-apps", "--app", "Finder"],
            &["list-windows", "--app", "Finder"],
            &["list-windows"],
            &["wait", "500"],
            &["wait", "--notification", "--text", "Done"],
            &["mouse-click", "--xy", "1,1"],
            &["screenshot"],
            &["clipboard-get"],
            &["nonsense"],
            &["batch", "not json"],
            &["--version"],
            &[],
        ] {
            assert_eq!(code(args), None, "{args:?}");
        }
    }

    #[test]
    fn a_refs_app_is_read_from_its_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let keep = |at: &str, text: &str| {
            let dir = home.path().join(at);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("refmap.json"), text).unwrap();
        };
        keep("sessions/run-1/snapshots/s1", r#"{"inner": {"@e1": {"source_app": "Finder"}, "@e2": {}}}"#);
        keep("snapshots/s2", r#"{"inner": {"@e1": {"source_app": "TextEdit"}}}"#);
        keep("snapshots/s3", "cut sho");
        let of = |at: &str| app_of_ref(home.path(), at);
        assert!(matches!(of("@s1:e1"), Ref::App(a) if a == "Finder"));
        assert!(matches!(of("@s2:e1"), Ref::App(a) if a == "TextEdit"));
        assert!(matches!(of("@s2:e9"), Ref::None) && matches!(of("@gone:e1"), Ref::None));
        assert!(matches!(of("@s1:e2"), Ref::Unknown) && matches!(of("@s3:e1"), Ref::Unknown));
    }
}
