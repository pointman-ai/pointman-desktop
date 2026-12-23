//! What each agent last saw, so an action's answer can say what it changed instead of the whole window again.
//!
//! A ref works for as long as its element is there, not only until the next snapshot: so what didn't change needn't
//! be answered again, and its older refs are still good.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use serde_json::Value;

use crate::outline::{self, Line};

/// How many looks are kept: agent-desktop itself keeps a session's newest 128 snapshots.
const KEPT: usize = 128;
/// How many lines that are gone an answer has.
const GONE: usize = 10;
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

/// How many pairs of lines are compared at most: past it, all between the first and the last change counts as changed.
const PAIRS: usize = 4_000_000;

/// What two looks at a window differ in: the indexes of the lines gone from the old one, and new in the new one.
#[derive(Debug, PartialEq)]
pub struct Diff {
    pub gone: Vec<usize>,
    pub fresh: Vec<usize>,
    /// The changed lines alone don't say which element is which: something moved, or a changed one has a twin with
    /// the same words in the same place.
    unclear: bool,
}

/// Each line's place, the same number for the same words under the same parents, and its parent's index.
fn places<'a>(lines: &'a [Line], known: &mut HashMap<(usize, &'a str), usize>) -> Vec<(usize, Option<usize>)> {
    let mut out: Vec<(usize, Option<usize>)> = Vec::with_capacity(lines.len());
    let mut open: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        while open.last().is_some_and(|p| lines[*p].depth >= l.depth) {
            open.pop();
        }
        let parent = open.last().copied();
        let next = known.len() + 1; // 0 is the window
        let place = *known.entry((parent.map_or(0, |p| out[p].0), &l.words)).or_insert(next);
        out.push((place, parent));
        open.push(i);
    }
    out
}

/// What's gone and what's new between two looks at a window, in order and by what each line is in: None when nothing
/// is.
pub fn changed(old: &[Line], new: &[Line]) -> Option<Diff> {
    let mut known = HashMap::new();
    let (was, is) = (places(old, &mut known), places(new, &mut known));
    let same = |i: usize, j: usize| was[i].0 == is[j].0 && old[i].state == new[j].state;
    let most = old.len().min(new.len());
    let start = (0..most).take_while(|k| same(*k, *k)).count();
    let end = (0..most - start).take_while(|k| same(old.len() - 1 - k, new.len() - 1 - k)).count();
    let (n, m) = (old.len() - start - end, new.len() - start - end);
    // the longest run of lines the two have in common, in order: `len[i][j]` is its length from there on
    let compare = n * m <= PAIRS;
    let mut len = vec![0u32; if compare { (n + 1) * (m + 1) } else { 0 }];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    if compare {
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                len[at(i, j)] = if same(start + i, start + j) {
                    len[at(i + 1, j + 1)] + 1
                } else {
                    len[at(i + 1, j)].max(len[at(i, j + 1)])
                };
            }
        }
    }
    let (mut gone, mut fresh) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if compare && i < n && j < m && same(start + i, start + j) {
            (i, j) = (i + 1, j + 1);
        } else if i < n && (j == m || !compare || len[at(i + 1, j)] >= len[at(i, j + 1)]) {
            gone.push(start + i);
            i += 1;
        } else {
            fresh.push(start + j);
            j += 1;
        }
    }
    if gone.is_empty() && fresh.is_empty() {
        return None;
    }
    let twins = |all: &[(usize, Option<usize>)], which: &[usize]| {
        let mut count = vec![0u32; known.len() + 1];
        all.iter().for_each(|p| count[p.0] += 1);
        which.iter().any(|i| count[all[*i].0] > 1)
    };
    let went: HashSet<(usize, &str)> = gone.iter().map(|i| (was[*i].0, old[*i].state.as_str())).collect();
    let moved = fresh.iter().any(|j| went.contains(&(is[*j].0, new[*j].state.as_str())));
    let unclear = moved || twins(&was, &gone) || twins(&is, &fresh);
    Some(Diff { gone, fresh, unclear })
}

/// The lines at `which`, each after `mark`. One whose words are elsewhere in the window too comes under what it's in
/// (unmarked when that didn't change), so it's never taken for the other.
fn show(lines: &[Line], which: &[usize], mark: char, refs: bool) -> Vec<String> {
    let places = places(lines, &mut HashMap::new());
    let mut shown: BTreeSet<usize> = which.iter().copied().collect();
    for i in which {
        if lines.iter().filter(|l| l.words == lines[*i].words).count() > 1 {
            shown.extend(std::iter::successors(places[*i].1, |p| places[*p].1));
        }
    }
    shown
        .iter()
        .map(|i| {
            let depth = std::iter::successors(places[*i].1, |p| places[*p].1).filter(|p| shown.contains(p)).count();
            let at = lines[*i].at.clone().filter(|_| refs);
            let mark = if which.binary_search(i).is_ok() { mark } else { ' ' };
            format!("{mark} {}", Line { depth, at, ..lines[*i].clone() }.show(usize::MAX))
        })
        .collect()
}

/// The look after an action, as an agent reads it: what changed since `before`, or the whole outline when there's
/// nothing to compare it with, most of it changed, or what changed can't be told apart without the rest.
pub fn after(before: Option<&[Line]>, data: &Value, max: usize) -> String {
    let lines = outline::lines(data);
    let whole = || format!("{}\n{}", outline::head(data), outline::fit(&lines, max));
    let Some(old) = before else { return whole() };
    let head = outline::head(data);
    let Some(diff) = changed(old, &lines) else {
        return format!("Nothing changed. {head} Older refs still work.");
    };
    if diff.unclear || (diff.gone.len() + diff.fresh.len()) * 2 > lines.len().max(8) {
        return whole();
    }
    let mut s = format!("Changed (older refs still work for the rest). {head}");
    let gone = show(old, &diff.gone, '-', false);
    for l in gone.iter().take(GONE) {
        s.push_str(&format!("\n{l}"));
    }
    if gone.len() > GONE {
        s.push_str(&format!("\n- … {} more lines", gone.len() - GONE));
    }
    let fresh = show(&lines, &diff.fresh, '+', true);
    let mut left = max;
    for (i, l) in fresh.iter().enumerate() {
        let size = l.chars().count() + 1;
        if size > left {
            s.push_str(&format!("\n+ … {} more lines. To see them: snapshot, or a bigger max.", fresh.len() - i));
            break;
        }
        left -= size;
        s.push_str(&format!("\n{l}"));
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

    /// What `after` answers, without its first line, when a window with `old` in it becomes one with `new`. Every look
    /// has 20 more buttons at its end, so a small change isn't most of it.
    fn turned(old: Vec<Value>, new: Vec<Value>) -> String {
        let data = |id: &str, mut all: Vec<Value>| {
            all.extend((0..20).map(|i| json!({"role": "button", "name": format!("Tool {i}")})));
            let mut n = 0;
            number(&mut all, id, &mut n);
            json!({"app": "Probe", "snapshot_id": id, "tree": {"role": "window", "children": all}})
        };
        let old = outline::lines(&data("s1", old));
        let text = after(Some(&old), &data("s2", new), 4000);
        let (head, rest) = text.split_once('\n').unwrap_or((&text, ""));
        format!("{}{rest}", if head.starts_with("Changed") { "" } else { "WHOLE\n" })
    }

    /// Gives every element but text its ref, top to bottom.
    fn number(all: &mut [Value], id: &str, n: &mut usize) {
        for v in all {
            if v["role"] != "statictext" {
                *n += 1;
                v["ref_id"] = json!(format!("@{id}:e{n}"));
            }
            if let Some(inside) = v["children"].as_array_mut() {
                number(inside, id, n);
            }
        }
    }

    const NAMES: [&str; 6] = ["Ann", "Bob", "Cat", "Dan", "Eve", "Fay"];

    fn rows(names: &[&str]) -> Vec<Value> {
        let delete = json!({"role": "button", "name": "Delete"});
        names.iter().map(|n| json!({"role": "row", "name": n, "children": [delete]})).collect()
    }

    fn flat(names: &[&str]) -> Vec<Value> {
        let one = |n: &&str| [json!({"role": "statictext", "name": n}), json!({"role": "button", "name": "Delete"})];
        names.iter().flat_map(one).collect()
    }

    #[test]
    fn a_new_rows_button_is_its_own() {
        let with = |at: usize| {
            let mut names = NAMES.to_vec();
            names.insert(at, "NEW");
            names
        };
        assert_eq!(turned(rows(&NAMES), rows(&with(0))), "+ e1 row NEW\n+  e2 button Delete");
        assert_eq!(turned(rows(&NAMES), rows(&with(3))), "+ e7 row NEW\n+  e8 button Delete");
        // side by side, order alone can't say whose button it is: all of it, in order
        for at in [0, 3, 6] {
            let text = turned(flat(&NAMES), flat(&with(at)));
            assert!(text.starts_with("WHOLE\ntext Ann\n") == (at > 0), "{text}");
            assert!(text.contains(&format!("text NEW\ne{} button Delete", at + 1)), "{text}");
        }
    }

    #[test]
    fn a_row_gone_is_the_one_that_went() {
        let left = ["Ann", "Bob", "Dan", "Eve", "Fay"];
        assert_eq!(turned(rows(&NAMES), rows(&left)), "- row Cat\n-  button Delete");
        let text = turned(flat(&NAMES), flat(&left));
        assert!(text.starts_with("WHOLE\ntext Ann\ne1 button Delete\ntext Bob\ne2 button Delete\ntext Dan"), "{text}");
    }

    #[test]
    fn rows_in_another_order_are_a_change() {
        let mut back = NAMES;
        back.reverse();
        for make in [rows, flat] {
            let text = turned(make(&NAMES), make(&back));
            assert!(text.starts_with("WHOLE\n") && text.find("Fay") < text.find("Ann"), "{text}");
        }
        let text = turned(rows(&NAMES), rows(&["Bob", "Ann", "Cat", "Dan", "Eve", "Fay"]));
        assert!(text.starts_with("WHOLE\ne1 row Bob\n e2 button Delete\ne3 row Ann"), "one moved: {text}");
    }

    #[test]
    fn a_change_inside_one_of_many_alike_names_its_row() {
        let list = |done: &str, names: &[&str]| -> Vec<Value> {
            let tick = |n: &str| json!({"role": "checkbox", "name": "Done", "states": if n == done { json!(["checked"]) } else { json!([]) }});
            names.iter().map(|n| json!({"role": "row", "name": n, "children": [tick(n)]})).collect()
        };
        assert_eq!(
            turned(list("", &NAMES), list("Bob", &NAMES)),
            "  row Bob\n-  checkbox Done\n  e3 row Bob\n+  e4 checkbox Done [checked]"
        );
        // two rows with the same name: their row doesn't tell them apart either
        let twins = ["Ann", "Bob", "Bob"];
        assert!(turned(list("", &twins), list("Bob", &twins)).starts_with("WHOLE\n"));
    }

    #[test]
    fn a_long_change_is_cut_and_says_so() {
        let old = outline::lines(&data("s1", 0));
        let mut new = data("s2", 0);
        let all = new["tree"]["children"].as_array_mut().unwrap();
        all.extend((0..5).map(|i| json!({"role": "link", "name": format!("Link {i}"), "ref_id": format!("@s2:n{i}")})));
        let text = after(Some(&old), &new, 40);
        assert!(
            text.ends_with("+ n1 link Link 1\n+ … 3 more lines. To see them: snapshot, or a bigger max."),
            "{text}"
        );
    }

    #[test]
    fn a_huge_window_is_still_compared() {
        let line = |i: usize| json!({"role": "text", "name": format!("{i}")});
        let look = |from: usize| {
            outline::lines(&json!({"tree": {"children": (from..from + 3000).map(line).collect::<Vec<_>>()}}))
        };
        assert_eq!(changed(&look(0), &look(0)), None);
        let diff = changed(&look(0), &look(3000)).unwrap();
        assert_eq!((diff.gone.len(), diff.fresh.len()), (3000, 3000));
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
