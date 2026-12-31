//! Every step kept on this machine, when its person turned that on (`keep_steps`): a line of JSON each in
//! `<state>/steps/<day>.jsonl`, to train a decision model on later. Nothing here sends them anywhere.
//!
//! A line is one decision: what was wanted, the controls there were, which was picked, by whom, and what came of it.
//! Texts that were typed aren't kept, and whatever is in a password field, or was typed into one, is blanked wherever
//! else it shows. The work is done on a thread of its own, so no step waits for it or fails with it.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::cli::clip;
use crate::gate::{self, Target};
use crate::operator::code;
use crate::outline;
use crate::script;

/// The format of a line: a change to what a field means is a new number.
const FORMAT: u32 = 1;
/// All the days together, in bytes: the oldest goes first.
pub const MOST: u64 = 1 << 30;
/// Runs waiting to be written: more than this are dropped, not waited for.
const WAITING: usize = 64;
const BLANK: &str = "***";
/// A shorter text is blanked only where it's all there is: inside others it would take letters out of every word.
const INSIDE: usize = 4;
/// Fields whose names say that what's in them is a secret, beside those `gate` knows.
const PRIVATE: [&str; 10] = [
    "passcode",
    "passphrase",
    "passwor",
    "secret",
    "token",
    "api key",
    "card number",
    "security code",
    "verification code",
    "cvc",
];

/// The controls there were when it was picked.
#[derive(Debug, Clone, Default)]
pub enum View {
    /// Not known: its look isn't kept any more, or was taken before this was turned on.
    #[default]
    Unknown,
    Read {
        window: String,
        targets: Arc<Vec<Target>>,
    },
    /// A look's `data`, as agent-desktop gave it.
    Raw(Arc<str>),
}

/// One decision, and what came of it.
#[derive(Debug, Clone, Default)]
pub struct Kept {
    pub want: Option<String>,
    /// Which of the call's steps, from 1.
    pub step: Option<usize>,
    /// `code`, the model's name, `agent`, or `person` for a yes.
    pub by: &'static str,
    /// The agent that called.
    pub agent: String,
    pub verb: String,
    /// The picked control's ref in `view`.
    pub pick: Option<String>,
    /// What was typed: never kept, only blanked elsewhere when it went into a password field.
    pub typed: Vec<String>,
    /// How long the picking took, when that's known.
    pub ms: Option<u64>,
    /// `worked` only when a check in code said so; see the README for the others.
    pub result: &'static str,
    /// Why code couldn't settle the step by itself.
    pub unclear: Option<&'static str>,
    pub at: Option<SystemTime>,
    pub view: View,
    /// Where it is among the actions done, for a check that comes later.
    pub done: Option<usize>,
}

/// What one call did.
#[derive(Debug, Default)]
pub struct Run {
    pub id: String,
    /// The call it began with: another one when it went on after a yes.
    pub run: String,
    pub app: String,
    pub all: Vec<Kept>,
    /// A saved login's hidden values.
    pub secrets: Vec<String>,
}

/// Hands runs to the thread that writes them.
pub struct Keeper(SyncSender<Run>);

impl Keeper {
    pub fn start(dir: PathBuf, most: u64, log: impl Fn(String) + Send + 'static) -> Keeper {
        let (tx, runs) = sync_channel::<Run>(WAITING);
        std::thread::spawn(move || {
            let (mut secrets, mut failed) = (BTreeSet::new(), false);
            for run in runs {
                let at = run.all.iter().filter_map(|k| k.at).next_back().unwrap_or_else(SystemTime::now);
                let text = lines(run, &mut secrets);
                let wrote = write(&dir, &day(at), &text, most);
                // said once, not for every step
                if let Some(e) = wrote.as_ref().err().filter(|_| !failed) {
                    log(format!("steps aren't being kept in {}: {e}", dir.display()));
                }
                failed = wrote.is_err();
            }
        });
        Keeper(tx)
    }

    /// Never waits: with too many before it, or its thread gone, this one isn't kept.
    pub fn keep(&self, run: Run) {
        if !run.all.is_empty() {
            let _ = self.0.try_send(run);
        }
    }
}

/// Adds `text` to the day's file, after making room for it. When only today is left and it's full, it isn't kept.
fn write(dir: &Path, day: &str, text: &str, most: u64) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    let mut open = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        make.mode(0o700);
        open.mode(0o600);
    }
    make.recursive(true).create(dir)?;
    let today = format!("{day}.jsonl");
    let mut days: Vec<(String, u64)> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|f| Some((f.file_name().into_string().ok()?, f.metadata().ok()?.len())))
        .filter(|(name, _)| name.ends_with(".jsonl"))
        .collect();
    days.sort();
    let mut size = days.iter().map(|(_, n)| n).sum::<u64>() + text.len() as u64;
    for (name, n) in days.iter().filter(|(name, _)| *name != today) {
        if size <= most {
            break;
        }
        std::fs::remove_file(dir.join(name))?;
        size -= n;
    }
    if size > most {
        return Err(std::io::Error::other("today's file is as big as it may be"));
    }
    open.append(true).create(true).open(dir.join(today))?.write_all(text.as_bytes())
}

/// A run's lines. What's secret is found in all of it first: a goal may say a password that's only typed later.
fn lines(run: Run, secrets: &mut BTreeSet<String>) -> String {
    let read: Vec<Screen> = run.all.iter().map(|k| k.view.read()).collect();
    let mut secret = |s: &str| {
        // as it is, and as a look's names have it
        for s in [s.trim().to_string(), s.split_whitespace().collect::<Vec<_>>().join(" ")] {
            if s.chars().any(|c| !matches!(c, '•' | '*' | '●')) {
                secrets.insert(s);
            }
        }
    };
    run.secrets.iter().for_each(|s| secret(s));
    for (k, (_, _, targets)) in run.all.iter().zip(&read) {
        if targets.is_none() {
            // nothing says what it went into
            k.typed.iter().for_each(|s| secret(s));
        }
        for t in targets.iter().flat_map(|t| t.iter()).filter(|t| private(t)) {
            // an empty one may show its own name
            if !outline::same_words(&t.value, &t.name) {
                secret(&t.value);
            }
            if k.pick.as_ref() == Some(&t.ref_id) {
                k.typed.iter().for_each(|s| secret(s));
            }
        }
    }
    let mut secrets: Vec<&String> = secrets.iter().collect();
    // one that holds another goes whole
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let safe = |s: &str, most: usize| clip(&blanked(s, &secrets), most);
    let mut out = String::new();
    // `sure` is a decision model's own: nobody who picks today says it
    for (n, (k, (app, window, targets))) in run.all.iter().zip(&read).enumerate() {
        let options = targets.as_ref().map(|all| {
            let one = |(i, t): (usize, &Target)| option(&code(i), t, &safe);
            all.iter().enumerate().map(one).collect::<Vec<_>>()
        });
        let pick = targets.as_ref().zip(k.pick.as_ref()).and_then(|(all, r)| all.iter().position(|t| t.ref_id == *r));
        let line = json!({"v": FORMAT, "id": format!("{}-{}", run.id, n + 1), "run": run.run,
            "at": k.at.map(stamp), "os": std::env::consts::OS, "agent": k.agent,
            "app": safe(if run.app.is_empty() { app } else { &run.app }, 80), "window": safe(window, 120),
            "want": k.want.as_ref().map(|w| safe(w, 2000)), "step": k.step, "unclear": k.unclear,
            "options": options, "pick": pick.map(code), "sure": null, "ms": k.ms,
            "by": k.by, "verb": k.verb, "result": k.result});
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out
}

fn private(t: &Target) -> bool {
    let name = t.name.to_lowercase();
    // a search for tokens isn't one
    let named = PRIVATE.iter().any(|p| name.contains(p)) && !["search", "filter"].iter().any(|p| name.contains(p));
    t.secret() || (t.holds_text() && named)
}

fn blanked(s: &str, secrets: &[&String]) -> String {
    secrets.iter().fold(s.to_string(), |s, x| {
        if s.trim() == x.as_str() {
            BLANK.into()
        } else if x.chars().count() >= INSIDE {
            s.replace(x.as_str(), BLANK)
        } else {
            s
        }
    })
}

/// A control in the shape a decision model is asked with.
fn option(id: &str, t: &Target, safe: &dyn Fn(&str, usize) -> String) -> Value {
    let switch = script::SWITCHES.contains(&t.role.as_str());
    let states = t.states.iter().filter(|s| *s != "collapsed" && !(switch && *s == "checked"));
    let mut state: Vec<&str> = states.map(String::as_str).collect();
    if switch {
        state.extend(t.is_on().map(|on| if on { "on" } else { "off" }));
    }
    let value = if switch || private(t) || t.value == t.name { String::new() } else { safe(&t.value, 80) };
    let within: Vec<String> = script::holders(t).iter().map(|w| safe(w, 80)).collect();
    json!({"id": id, "role": t.role, "name": safe(&t.name, 120), "in": within, "value": value, "state": state})
}

/// An app, a window's title and its controls, when they're known.
type Screen = (String, String, Option<Arc<Vec<Target>>>);

impl View {
    /// The app and the window it's of, when it says, and its controls.
    fn read(&self) -> Screen {
        match self {
            View::Unknown => Default::default(),
            View::Read { window, targets } => (String::new(), window.clone(), Some(targets.clone())),
            View::Raw(data) => {
                let mut d: Value = serde_json::from_str(data).unwrap_or_default();
                // a `find` has only what it found
                if d["matches"].is_array() {
                    d["tree"] = json!({"children": d["matches"].take()});
                } else if d["match"].is_object() {
                    d["tree"] = json!({"children": [d["match"].take()]});
                }
                let said = |v: &Value| v.as_str().unwrap_or_default().to_string();
                (said(&d["app"]), said(&d["window"]["title"]), Some(Arc::new(gate::targets(&d))))
            }
        }
    }
}

/// `2026-12-31`, in UTC.
fn day(at: SystemTime) -> String {
    stamp(at)[..10].to_string()
}

/// `2026-12-31T07:09:00.276Z`.
fn stamp(at: SystemTime) -> String {
    let ms = at.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let (days, ms) = (ms / 86_400_000, ms % 86_400_000);
    // Howard Hinnant's days to a date, counted from 1 March of the year 0
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    let (h, min, s) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{:03}Z", ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn view(children: Value) -> View {
        View::Raw(
            json!({"app": "Shop", "window": {"title": "Door"}, "tree": {"role": "window", "children": children}})
                .to_string()
                .into(),
        )
    }

    fn one(k: Kept, secrets: &mut BTreeSet<String>) -> Value {
        serde_json::from_str(&lines(Run { id: "r".into(), all: vec![k], ..Default::default() }, secrets)).unwrap()
    }

    #[test]
    fn a_password_is_in_no_line_typed_or_read() {
        let page = |typed: &str| {
            view(json!([{"role": "textfield", "name": "PIN", "states": ["secure"], "ref_id": "@s:e1"},
                {"role": "textfield", "name": "Password", "value": "shown  pass", "ref_id": "@s:e2"},
                {"role": "textfield", "name": "Email", "value": "a@b.example", "ref_id": "@s:e3"},
                {"role": "row", "children": [{"role": "statictext", "name": format!("you typed {typed}")},
                    {"role": "statictext", "name": "shown pass"}, {"role": "button", "name": "Show", "ref_id": "@s:e4"}]}]))
        };
        let mut secrets = BTreeSet::new();
        let k = |pick: &str, typed: &str, page: View| Kept {
            want: Some(format!("sign in with {typed}")),
            verb: "set".into(),
            pick: Some(pick.into()),
            typed: vec![typed.into()],
            view: page,
            ..Default::default()
        };
        let line = one(k("@s:e1", "hunter2", page("hunter2")), &mut secrets);
        let text = line.to_string();
        assert!(!text.contains("hunter2") && !text.contains("shown"), "{text}");
        assert_eq!((&line["want"], &line["pick"]), (&json!("sign in with ***"), &json!(code(0))));
        assert_eq!(line["options"][2]["value"], "a@b.example");
        // a later page that shows it, with no password field on it
        let after = view(json!([{"role": "button", "name": "Copy hunter2", "ref_id": "@s:e1"}]));
        let line = one(Kept { view: after, ..Default::default() }, &mut secrets);
        assert_eq!(line["options"][0]["name"], "Copy ***");
        // what goes into any other field isn't kept either, but isn't a secret
        let line = one(k("@s:e3", "Lunch", page("x")), &mut secrets);
        assert_eq!(line["want"], "sign in with Lunch");
        assert!(line.get("typed").is_none() && line.get("text").is_none(), "{line}");
    }

    #[test]
    fn a_finds_options_are_what_it_found() {
        let it = json!({"role": "textfield", "name": "PIN", "states": ["secure"], "ref_id": "@s:e1"});
        for found in [json!({"app": "Shop", "match": it}), json!({"app": "Shop", "matches": [it]})] {
            let k = Kept {
                pick: Some("@s:e1".into()),
                typed: vec!["hunter2".into()],
                want: Some("typing hunter2".into()),
                view: View::Raw(found.to_string().into()),
                ..Default::default()
            };
            let line = one(k, &mut BTreeSet::new());
            assert_eq!((&line["app"], &line["options"][0]["name"]), (&json!("Shop"), &json!("PIN")));
            assert_eq!((&line["pick"], &line["want"]), (&json!(code(0)), &json!("typing ***")));
        }
    }

    #[test]
    fn a_word_that_isnt_a_secret_stays_in_the_next_lines() {
        let mut secrets = BTreeSet::new();
        // an empty password field that says its name, and a search
        let page = view(json!([{"role": "textfield", "name": "Password", "value": "Password", "ref_id": "@s:e1"},
            {"role": "textfield", "name": "Search tokens", "value": "Settings", "ref_id": "@s:e2"}]));
        let line = one(Kept { view: page, ..Default::default() }, &mut secrets);
        assert_eq!(
            (&line["options"][0]["name"], &line["options"][1]["value"]),
            (&json!("Password"), &json!("Settings"))
        );
        let next = view(json!([{"role": "button", "name": "Settings", "ref_id": "@s:e1"},
            {"role": "button", "name": "Forgot Password?", "ref_id": "@s:e2"}]));
        let line = one(Kept { view: next, ..Default::default() }, &mut secrets);
        let names = (&line["options"][0]["name"], &line["options"][1]["name"]);
        assert_eq!(names, (&json!("Settings"), &json!("Forgot Password?")));
    }

    #[test]
    fn a_long_password_isnt_left_by_cutting() {
        let long = "p4ss".repeat(60);
        let page = view(json!([{"role": "button", "name": format!("Copy {long}"), "ref_id": "@s:e1"}]));
        let run =
            Run { all: vec![Kept { view: page, ..Default::default() }], secrets: vec![long], ..Default::default() };
        let text = lines(run, &mut BTreeSet::new());
        assert!(text.contains("Copy ***") && !text.contains("p4ss"), "{text}");
    }

    #[test]
    fn the_oldest_day_goes_first_and_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("steps");
        for day in ["2026-12-29", "2026-12-30", "2026-12-31"] {
            write(&dir, day, "0123456789", 30).unwrap();
        }
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("2026-12-31.jsonl"))), (0o700, 0o600));
        write(&dir, "2026-12-31", "0123456789", 30).unwrap();
        let there = |day: &str| dir.join(format!("{day}.jsonl")).exists();
        assert!(!there("2026-12-29") && there("2026-12-30") && there("2026-12-31"));
        // today alone is never dropped, nor let past it
        write(&dir, "2026-12-31", "0123456789", 30).unwrap();
        assert!(write(&dir, "2026-12-31", "0123456789", 30).is_err() && !there("2026-12-30"));
        assert_eq!(std::fs::metadata(dir.join("2026-12-31.jsonl")).unwrap().len(), 30);
    }

    #[test]
    fn days_are_the_calendars() {
        let at = |s: u64| stamp(UNIX_EPOCH + Duration::from_millis(s));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_709_208_000_123), "2024-02-29T12:00:00.123Z");
        assert_eq!(at(1_798_700_940_276), "2026-12-31T07:09:00.276Z");
    }
}
