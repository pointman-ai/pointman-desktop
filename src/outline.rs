//! An answer as short text for an agent: a window's tree as one line an element (`e12 button Back`), folded to fit.
//!
//! agent-desktop's JSON spends most of a big window on what an agent never reads (each element's actions, native ids,
//! whole refs, nameless groups): Slack's 45 KB holds 4 KB of names.

use serde_json::Value;

use crate::cli::{clip, summary};

/// How long an element's name or value may be.
const WORDS: usize = 80;
/// How long an element's words may be, and how many alike in a row are kept: tried in this order until it fits.
const TRIES: [(usize, usize); 6] = [(usize::MAX, usize::MAX), (40, 20), (40, 10), (30, 5), (30, 3), (30, 1)];

/// One element: its words in full, without its ref, so the same element in two snapshots compares equal.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    pub depth: usize,
    pub role: String,
    pub name: String,
    /// Empty when it only says the name or a state again.
    pub value: String,
    /// Its states, and how many it holds when they aren't here.
    pub state: String,
    /// `e12` when it's of this answer's snapshot, else the whole ref.
    pub at: Option<String>,
}

impl Line {
    fn new(v: &Value, depth: usize, snapshot: &str) -> Line {
        let role = v["role"].as_str().unwrap_or("element").to_string();
        let (name, mut value) = (words(&v["name"]), words(&v["value"]));
        // a checkbox's or radio button's 0 or 1 is its `checked`
        if value == name || matches!(role.as_str(), "checkbox" | "radiobutton") {
            value.clear();
        }
        // Chromium says `collapsed` of everything, so only `expanded` tells an agent something
        let states: Vec<&str> = v["states"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| *s != "collapsed")
            .collect();
        let mut state = String::new();
        if !states.is_empty() {
            state.push_str(&format!(" [{}]", states.join(", ")));
        }
        if let Some(n) = v["children_count"].as_u64().filter(|n| *n > 0) {
            state.push_str(&format!(" ({n} inside)"));
        }
        let at = v["ref_id"].as_str().map(|r| match r.trim_start_matches('@').split_once(':') {
            Some((id, e)) if id == snapshot => e.to_string(),
            _ => r.to_string(),
        });
        Line { depth, role, name, value, state, at }
    }

    /// Its role, name and value, the last two each shortened by `short`.
    pub fn words(&self, short: fn(&str, usize) -> String) -> String {
        let mut s = if self.role == "statictext" { "text".to_string() } else { self.role.clone() };
        if !self.name.is_empty() {
            s.push_str(&format!(" {}", short(&self.name, WORDS)));
        }
        if !self.value.is_empty() {
            s.push_str(&format!(" = {}", short(&self.value, WORDS)));
        }
        s
    }

    /// Whether `said` is its name as `fit` shows it, whole or cut short, or its role when it has none. A name typed
    /// again with plain punctuation (`plain`) is still the same name.
    pub fn is_called(&self, said: &str) -> bool {
        let said = plain(said);
        let named = Line { value: String::new(), ..self.clone() };
        let all = named.words(clip);
        let name = plain(&self.name);
        if name.is_empty() {
            return said == plain(&all) || said == self.role;
        }
        let role = all.chars().count() - clip(&self.name, WORDS).chars().count();
        let shown = |words: usize| plain(&clip(&all, words).chars().skip(role).collect::<String>());
        said == name || TRIES.iter().any(|(words, _)| said == shown(*words))
    }

    fn show(&self, words: usize) -> String {
        self.with(&clip(&self.words(clip), words))
    }

    /// `words` where it is, with its ref and states.
    pub fn with(&self, words: &str) -> String {
        let at = self.at.as_deref().map(|r| format!("{r} ")).unwrap_or_default();
        format!("{}{at}{words}{}", " ".repeat(self.depth), self.state)
    }
}

/// `s` as a model types it again: straight quotes, `…` as three dots, one space between words, and none of the marks
/// that only set the text's direction, which nobody sees.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{201c}' | '\u{201d}' => out.push('"'),
            '…' => out.push_str("..."),
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether two texts are the same to a reader (`plain`).
pub fn same_words(a: &str, b: &str) -> bool {
    plain(a) == plain(b)
}

/// Whether `s` begins with the whole words of `start`.
pub fn starts_with(s: &str, start: &str) -> bool {
    let (s, start) = (plain(s), plain(start));
    s.strip_prefix(&start).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

fn words(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        other => other.to_string(),
    }
}

/// The tree's elements, top to bottom, without the groups that only hold others.
pub fn lines(data: &Value) -> Vec<Line> {
    let mut out = Vec::new();
    // the window itself is the answer's first line
    let title = words(&data["tree"]["name"]);
    walk(&data["tree"], 0, false, &title, data["snapshot_id"].as_str().unwrap_or_default(), &mut out);
    out
}

/// `above` is the name of the nearest element shown over it (at first the window's title).
fn walk(v: &Value, depth: usize, in_ref: bool, above: &str, snapshot: &str, out: &mut Vec<Line>) {
    let children = v["children"].as_array().map(Vec::as_slice).unwrap_or_default();
    let (name, value, has_ref) = (words(&v["name"]), words(&v["value"]), v["ref_id"].is_string());
    let counted = v["children_count"].as_u64().is_some_and(|n| n > 0);
    let nameless = name.is_empty() && value.is_empty();
    let holder = matches!(v["role"].as_str(), None | Some("group" | "window" | "webarea"));
    let label = matches!(v["role"].as_str(), Some("statictext" | "image"));
    let skip = !counted
        && if has_ref {
            // a nameless group you can press: kept only when nothing else stands for it
            holder && nameless && (in_ref || !children.is_empty())
        } else {
            let says_more = !value.is_empty() && value != name;
            nameless || (!says_more && ((holder && name == above) || (label && repeats(&name, above))))
        };
    if !skip {
        out.push(Line::new(v, depth, snapshot));
    }
    let above = if skip || name.is_empty() { above } else { &name };
    for c in children {
        walk(c, depth + usize::from(!skip), in_ref || (has_ref && !skip), above, snapshot, out);
    }
}

/// Whether a label only says again what's `above` it: the same, or whole words of it. A number has to be all of it: the
/// 1 under "channel-1" is its unread count.
fn repeats(name: &str, above: &str) -> bool {
    if name == above {
        return true;
    }
    let (stem, cut) = match name.strip_suffix('…') {
        Some(stem) => (stem, true),
        None => (name, false),
    };
    if !stem.chars().any(char::is_alphabetic) {
        return false;
    }
    let edge = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
    above
        .match_indices(stem)
        .any(|(i, _)| edge(above[..i].chars().next_back()) && (cut || edge(above[i + stem.len()..].chars().next())))
}

/// `lines` in at most `max` characters: runs of alike siblings are folded first, then the end is cut.
pub fn fit(lines: &[Line], max: usize) -> String {
    let mut shown = Vec::new();
    for (words, keep) in TRIES {
        shown = fold(lines, words, keep);
        if size(&shown) <= max {
            if keep == usize::MAX {
                return shown.join("\n");
            }
            break;
        }
    }
    let all = shown.len();
    while size(&shown) > max {
        shown.pop();
    }
    if shown.len() < all {
        shown.push(format!("… {} more lines", all - shown.len()));
    }
    shown.push("(Shortened. To see more: find by --role or --name, snapshot --root <ref>, or a bigger max.)".into());
    shown.join("\n")
}

fn size(lines: &[String]) -> usize {
    lines.iter().map(|l| l.chars().count() + 1).sum()
}

/// Of each run of siblings with the same role, the first `keep` with what's inside them, then how many more.
fn fold(lines: &[Line], words: usize, keep: usize) -> Vec<String> {
    let mut out = Vec::new();
    // at each depth, the run going on: its role and how many so far
    let mut runs: Vec<(&str, usize)> = Vec::new();
    let mut hidden: Vec<&Line> = Vec::new();
    let flush = |hidden: &mut Vec<&Line>, out: &mut Vec<String>| {
        let Some(first) = hidden.first() else { return };
        let n = hidden.iter().filter(|l| l.depth == first.depth).count();
        let refs: Vec<&str> = hidden.iter().filter_map(|l| l.at.as_deref()).collect();
        let span = match refs.as_slice() {
            [] => String::new(),
            [one] => format!(" ({one})"),
            [a, .., b] => format!(" ({a} to {b})"),
        };
        out.push(format!("{}… {n} more {}{span}", " ".repeat(first.depth), first.role));
        hidden.clear();
    };
    for l in lines {
        if hidden.first().is_some_and(|h| l.depth > h.depth) {
            hidden.push(l);
            continue;
        }
        runs.truncate(l.depth + 1);
        runs.resize(l.depth + 1, ("", 0));
        let run = &mut runs[l.depth];
        *run = if run.0 == l.role { (run.0, run.1 + 1) } else { (&l.role, 1) };
        if run.1 > keep {
            hidden.push(l);
        } else {
            flush(&mut hidden, &mut out);
            out.push(l.show(words));
        }
    }
    flush(&mut hidden, &mut out);
    out
}

/// The whole answer to one call, as an agent reads it: at most about `max` characters.
pub fn answer(env: &Value, max: usize) -> String {
    let d = &env["data"];
    if env["ok"] != true {
        // which windows or elements it could have meant: what the next call picks from
        let could = &env["error"]["details"]["candidates"];
        let could =
            if could.is_null() { String::new() } else { format!("\nCandidates: {}", clip(&could.to_string(), max)) };
        // `complete: false` is in many errors' details: only this one is about what was read
        let details = &env["error"]["details"];
        let unread = if details["offscreen_items_unread"] == true { missing(details) } else { "" };
        return format!("{}{unread}{could}", summary(env));
    }
    if d["tree"].is_object() {
        // `--wait-for` answers an action with its own snapshot
        let act = match d["after_action"]["disposition"]["delivery"].as_str() {
            Some(delivery) => format!("{}, {delivery}\n", env["command"].as_str().unwrap_or("done")),
            None => String::new(),
        };
        return format!("{act}{}\n{}", head(d), fit(&lines(d), max));
    }
    if let Some(found) = d["matches"].as_array() {
        let id = d["snapshot_id"].as_str().unwrap_or_default();
        let lines: Vec<Line> = found.iter().map(|m| Line::new(m, 0, id)).collect();
        return format!("{} found.{} {}\n{}", d["total_matches"], missing(d), refs(id), fit(&lines, max));
    }
    if let Some(steps) = d["results"].as_array().filter(|_| env["command"] == "batch") {
        let each = max / steps.len().max(1);
        return steps.iter().map(|s| answer(s, each)).collect::<Vec<_>>().join("\n");
    }
    let line = summary(env);
    if d["disposition"].is_object() {
        return line;
    }
    // anything else (list-apps, get, status): its data, as compact JSON
    let data = d.to_string();
    if data.chars().count() > max {
        return format!("{line}\n{}\n(Shortened: a bigger max shows more.)", clip(&data, max));
    }
    format!("{line}\n{data}")
}

/// A snapshot's first line: the app, its window, and how its refs are written.
pub fn head(d: &Value) -> String {
    let refs = refs(d["snapshot_id"].as_str().unwrap_or_default());
    format!("{}. {refs}{}", window(d), missing(d))
}

/// The same without the refs, for a reader who is given others.
pub fn title(d: &Value) -> String {
    format!("{}.{}", window(d), missing(d))
}

fn window(d: &Value) -> String {
    let mut s = d["app"].as_str().unwrap_or("window").to_string();
    if let Some(title) = d["window"]["title"].as_str().filter(|t| !t.is_empty()) {
        s.push_str(&format!(", {}", clip(title, WORDS)));
    }
    if let Some(w) = d["window"]["id"].as_str() {
        s.push_str(&format!(" ({w})"));
    }
    s
}

/// The window's web page may not be in what was read: it hasn't been drawn (covered or off screen), or, since
/// 1.4.1-pointman.6, a browser in sight gave none.
pub fn page_may_be_missing(d: &Value) -> bool {
    d["page_may_be_missing"] == true
}

fn missing(d: &Value) -> &'static str {
    if page_may_be_missing(d) {
        " Incomplete: a web page may be missing here. Look again: it may still be loading. Still missing in a window \
         that's covered or off screen? It can be read once it has been in front for a second."
    } else if d["offscreen_items_unread"] == true {
        " Incomplete: a long list's items off screen weren't read. Scroll it and look again."
    } else if d["complete"] == false || d["truncated"] == true {
        " Incomplete: what's missing here may still be in the window."
    } else {
        ""
    }
}

fn refs(snapshot: &str) -> String {
    format!("Refs: @{snapshot}:e1 for e1.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snap(children: Value) -> Value {
        json!({"ok": true, "command": "snapshot", "data": {"app": "Chat", "snapshot_id": "s1", "complete": true,
            "window": {"id": "w-1", "title": "general"},
            "tree": {"role": "window", "name": "general", "children": children}}})
    }

    #[test]
    fn a_window_is_a_line_an_element() {
        let env = snap(json!([{"role": "group", "available_actions": ["SetFocus"], "children": [
            {"role": "webarea", "name": "general", "children": [
                {"role": "toolbar", "name": "Main", "children": [
                    {"role": "button", "name": "Back", "ref_id": "@s1:e1", "states": ["disabled", "collapsed"]},
                    {"role": "checkbox", "name": "Mute", "ref_id": "@s1:e2", "value": "1", "states": ["checked"]}]},
                {"role": "treeitem", "name": "news", "ref_id": "@s1:e3", "children": [
                    {"role": "statictext", "name": "news"},
                    {"role": "group", "ref_id": "@s1:e4"}]},
                {"role": "group", "ref_id": "@s1:e5"},
                {"role": "textfield", "name": "Message", "value": "hi\n there", "ref_id": "@s1:e6"},
                {"role": "statictext", "name": "3 new", "value": "3 new"},
                {"role": "list", "ref_id": "@s1:e7", "children_count": 40}]}]}]));
        assert_eq!(
            answer(&env, 4000),
            "Chat, general (w-1). Refs: @s1:e1 for e1.\n\
             toolbar Main\n e1 button Back [disabled]\n e2 checkbox Mute [checked]\ne3 treeitem news\ne5 group\n\
             e6 textfield Message = hi there\ntext 3 new\ne7 list (40 inside)"
        );
    }

    #[test]
    fn a_page_that_may_be_missing_is_said_first() {
        let mut env = snap(json!([{"role": "button", "name": "Back", "ref_id": "@s1:e1"}]));
        env["data"]["complete"] = json!(false);
        assert!(answer(&env, 4000).contains("Incomplete: what's missing here"));
        env["data"]["page_may_be_missing"] = json!(true);
        let text = answer(&env, 4000);
        assert!(
            text.contains("a web page may be missing here. Look again") && text.contains("e1 button Back"),
            "{text}"
        );
    }

    #[test]
    fn a_label_is_left_out_only_when_it_says_nothing_more() {
        let under = |role: &str, above: &str, label: Value| {
            let env = snap(json!([{"role": role, "name": above, "children": [label]}]));
            answer(&env, 4000).lines().skip(1).collect::<Vec<_>>().join("|")
        };
        let text = |name: &str| json!({"role": "statictext", "name": name});
        assert_eq!(under("treeitem", "channel-10", text("1")), "treeitem channel-10| text 1");
        assert_eq!(under("treeitem", "channel-1", text("1")), "treeitem channel-1| text 1");
        assert_eq!(under("button", "Renewals", text("new")), "button Renewals| text new");
        for same in ["news, 3 unread", "news", "3 unread", "news, 3 unr…"] {
            assert_eq!(under("treeitem", "news, 3 unread", text(same)), "treeitem news, 3 unread", "{same}");
        }
        for role in ["statictext", "group"] {
            let shown = if role == "group" { "group" } else { "text" };
            let status = |value: &str| json!({"role": role, "name": "Status", "value": value});
            assert_eq!(under("group", "Status", status("Failed")), format!("group Status| {shown} Status = Failed"));
            assert_eq!(under("group", "Status", status("Status")), "group Status");
        }
    }

    #[test]
    fn a_big_window_folds_its_runs_and_says_so() {
        let rows: Vec<Value> = (1..=200)
            .map(|i| json!({"role": "row", "name": format!("Row {i}"), "ref_id": format!("@s1:e{i}")}))
            .collect();
        let env = snap(json!([{"role": "table", "name": "Files", "children": rows},
            {"role": "button", "name": "Send", "ref_id": "@s1:e201"}]));
        let short = answer(&env, 1000);
        assert!(short.chars().count() < 1200, "{short}");
        assert!(
            short.contains("\n e20 row Row 20\n … 180 more row (e21 to e200)\ne201 button Send\n(Shortened."),
            "{short}"
        );
        let all = answer(&env, 100_000);
        assert!(all.contains("e200 row Row 200") && !all.contains("Shortened"), "{all}");
    }

    #[test]
    fn an_element_is_called_what_its_line_shows() {
        let line = |name: &str| Line { role: "row".into(), name: name.into(), value: "9".into(), ..Default::default() };
        let long = "Quarterly report for the whole company and everyone who works with it, in three parts and more";
        let l = line(long);
        for (words, _) in TRIES {
            let shown = l.show(words);
            let name = shown.trim_start_matches("row ").split(" = ").next().unwrap();
            assert!(l.is_called(name), "{name}");
        }
        assert!(l.is_called(long) && line("8").is_called(" 8 ") && line("").is_called("row"));
        for not in ["", "…", "Q…", "Quarterly", "row", "Quarterly report for the whole country…"] {
            assert!(!l.is_called(not), "{not}");
        }
        assert!(!line("8").is_called("9") && !line("8").is_called("") && !line("").is_called("9"));
    }

    #[test]
    fn a_name_typed_with_plain_punctuation_is_the_same_name() {
        let called = |name: &str, said: &str| {
            Line { role: "button".into(), name: name.into(), ..Default::default() }.is_called(said)
        };
        for (name, said) in [
            ("Don\u{2019}t Save", "Don't Save"),
            ("Don't Save", "Don\u{2019}t Save"),
            ("Open \u{201c}a.txt\u{201d}", "Open \"a.txt\""),
            ("Save As…", "Save As..."),
            ("\u{200e}Mute", "Mute"),
            ("\u{2068}Ada\u{2069} \u{200f} Lee", "Ada Lee"),
            ("\u{200e}", "button"),
        ] {
            assert!(called(name, said), "{name:?} is {said:?}");
        }
        let long = "Quarterly report for the whole company and everyone who works with it, in three parts and more";
        let cut = clip(long, WORDS);
        assert!(cut.ends_with('…') && called(long, &cut.replace('…', "...")), "{cut}");
        for (name, said) in [
            ("Save As…", "Save As"),
            ("Save As", "Save As..."),
            ("Save As…", "Save As.."),
            ("Don\u{2019}t Save", "Dont Save"),
            ("Don\u{2019}t Save", "don't save"),
            ("Don\u{2019}t Save", "Save"),
            ("\u{200e}", ""),
            ("\u{200e}Mute", ""),
        ] {
            assert!(!called(name, said), "{name:?} isn't {said:?}");
        }
    }

    #[test]
    fn what_cant_fold_is_cut_at_the_end() {
        let odd: Vec<Value> = (1..=200)
            .map(|i| json!({"role": if i % 2 == 0 { "button" } else { "link" }, "name": format!("Thing {i}")}))
            .collect();
        let short = answer(&snap(json!(odd)), 1000);
        assert!(short.chars().count() < 1200 && short.contains("more lines\n(Shortened."), "{short}");
    }

    #[test]
    fn other_answers_are_short_too() {
        let find = json!({"ok": true, "command": "find", "data": {"snapshot_id": "s2", "total_matches": 1, "matches": [
            {"role": "button", "name": "Save", "ref_id": "@s2:e1", "states": [], "value": null, "path": ["window:x"]}]}});
        assert_eq!(answer(&find, 4000), "1 found. Refs: @s2:e1 for e1.\ne1 button Save");
        let mut unread = find.clone();
        unread["data"]["offscreen_items_unread"] = json!(true);
        assert!(answer(&unread, 4000).starts_with("1 found. Incomplete: a long list's items off screen weren't read."));
        let late = json!({"ok": false, "command": "wait", "error": {"code": "TIMEOUT", "message": "No match.",
            "details": {"offscreen_items_unread": true}}});
        assert!(answer(&late, 4000).starts_with("wait: TIMEOUT No match. Incomplete: a long list's items"));
        let clipboard = json!({"ok": false, "command": "clipboard-get", "error": {"code": "TIMEOUT",
            "message": "The clipboard helper failed.", "details": {"complete": false}}});
        assert_eq!(answer(&clipboard, 4000), "clipboard-get: TIMEOUT The clipboard helper failed.");
        let click = json!({"ok": true, "command": "click", "data": {"disposition": {"delivery": "delivered_verified"},
            "steps": [{"label": "AXPress"}]}});
        assert_eq!(answer(&click, 4000), "click, delivered_verified");
        let mut waited = snap(json!([]));
        waited["command"] = json!("click");
        waited["data"]["after_action"] = json!({"disposition": {"delivery": "delivered_verified"}});
        assert!(answer(&waited, 4000).starts_with("click, delivered_verified\nChat, general"));
        let get = json!({"ok": true, "command": "get", "data": {"value": "abc"}});
        assert_eq!(answer(&get, 4000), "get\n{\"value\":\"abc\"}");
        let two = json!({"ok": false, "command": "snapshot", "error": {"code": "AMBIGUOUS_TARGET", "message": "Two",
            "details": {"candidates": [{"id": "w-1"}, {"id": "w-2"}]}}});
        assert_eq!(
            answer(&two, 4000),
            "snapshot: AMBIGUOUS_TARGET Two\nCandidates: [{\"id\":\"w-1\"},{\"id\":\"w-2\"}]"
        );
        let batch = json!({"ok": true, "command": "batch", "data": {"results": [click, {"ok": false, "command": "click",
            "error": {"code": "STALE_REF", "message": "Ref is stale"}}]}});
        assert_eq!(answer(&batch, 4000), "click, delivered_verified\nclick: STALE_REF Ref is stale");
    }
}
