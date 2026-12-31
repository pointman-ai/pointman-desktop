//! What each agent last saw, so an action's answer can say what it changed instead of the whole window again.
//!
//! A ref works for as long as its element is there, not only until the next snapshot: so what didn't change needn't
//! be answered again. But an app may use an element again for another row, and agent-desktop doesn't check its name:
//! so an older ref is sent as the newest look's ref for the same line, and not at all when no one line is it.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::cli::{clip_middle, reads};
use crate::operator::code;
use crate::outline::{self, Line};

/// How many looks are kept: agent-desktop itself keeps a session's newest 128 snapshots.
const KEPT: usize = 128;
/// How many lines that are gone an answer has.
const GONE: usize = 10;
/// The elements whose value is what someone put in them, not which element it is.
const INPUTS: [&str; 4] = ["textfield", "combobox", "slider", "incrementor"];
/// The commands that change something, so are followed by a look.
pub const ACTS: [&str; 24] = [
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

/// The commands that write a text.
pub const TYPES: [&str; 2] = ["type", "set-value"];
/// Their flags that have a value.
const VALUED: [&str; 11] = [
    "--timeout-ms",
    "--interval-ms",
    "--only-on",
    "--screenshot",
    "--session",
    "--agent-id",
    "--trace",
    "-w",
    "--wait-for",
    "--wait-for-gone",
    "--wait-timeout",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub agent: String,
    pub snapshot: String,
    /// What its agent is given for `snapshot`, to read and write less: `mk3`.
    pub short: String,
    pub app: String,
    pub window: String,
    /// How it looked (`-i`, `--root`…), without which window: the next look is the same.
    pub how: Vec<String>,
    pub lines: Vec<Line>,
    /// Whether its agent was answered it, not only taken to check a ref.
    pub shown: bool,
    /// Something was done in its app since.
    old: bool,
    /// What agent-desktop answered, while steps are kept.
    raw: Option<Arc<str>>,
}

/// Where a ref from an earlier look is now.
#[derive(Debug, PartialEq)]
pub enum Now {
    /// This one: the same ref, or the newest look's for the same line.
    Ref(String),
    /// Its window has to be looked at again to know.
    Look(Box<Look>),
    /// No one line of the window is it: which line it was, when that's known.
    Gone(Option<String>),
}

#[derive(Default)]
pub struct Looks {
    kept: VecDeque<Look>,
    /// This machine's (`mark`), so that its short names mean nothing on another.
    mark: String,
    last: u64,
    /// Keeps `last`: a name given before a restart, or by another copy of this, never names another look.
    file: Option<PathBuf>,
    /// Steps are being kept: each look whole, for the one that acts on it.
    pub whole: bool,
}

impl Looks {
    pub fn open(&mut self, machine: &str, file: PathBuf) {
        self.mark = mark(machine);
        self.file = Some(file);
    }

    /// The next short name; agent-desktop's own when the number can't be read or kept.
    fn name(&mut self, snapshot: &str) -> String {
        let next = || -> Option<u64> {
            let file = self.file.as_ref()?;
            let last = match std::fs::read_to_string(file) {
                Ok(n) => n.trim().parse().ok()?,
                Err(e) if e.kind() == ErrorKind::NotFound => 0,
                Err(_) => return None,
            };
            let next = self.last.max(last) + 1;
            let new = file.with_extension("new");
            std::fs::write(&new, next.to_string()).and_then(|_| std::fs::rename(&new, file)).ok()?;
            Some(next)
        };
        let Some(next) = next() else { return format!("@{snapshot}") };
        self.last = next;
        format!("{}{next}", self.mark)
    }

    /// `args` with agent-desktop's own ref for each short one. Only `agent`'s: a number written wrong isn't another
    /// agent's window.
    pub fn full(&self, agent: &str, args: &[String]) -> Vec<String> {
        let own = |r: &String| {
            let (short, e) = r.split_once(':')?;
            let look = self.kept.iter().rev().find(|l| l.agent == agent && l.short == short)?;
            Some((r.clone(), format!("@{}:{e}", look.snapshot)))
        };
        with_refs(args, &refs(args).iter().filter_map(own).collect())
    }

    /// `text` with `agent`'s short name for each look it has refs of.
    pub fn short(&self, agent: &str, text: String) -> String {
        let one = |t: String, l: &Look| t.replace(&format!("@{}:", l.snapshot), &format!("{}:", l.short));
        self.kept.iter().filter(|l| l.agent == agent).fold(text, one)
    }

    /// Keeps the snapshot in `data`, if there is one, as what `agent` saw with `args`. A `find`'s refs have a
    /// snapshot too, but only its app is known.
    pub fn keep(&mut self, agent: &str, args: &[String], data: &Value, shown: bool) {
        let Some(snapshot) = data["snapshot_id"].as_str() else { return };
        let named = self.kept.iter().find(|l| l.snapshot == snapshot && l.agent == agent).map(|l| l.short.clone());
        let short = named.unwrap_or_else(|| self.name(snapshot));
        self.kept.push_back(Look {
            agent: agent.into(),
            snapshot: snapshot.into(),
            short,
            app: data["app"].as_str().or(flag(args, "--app")).unwrap_or_default().into(),
            window: data["window"]["id"].as_str().or(flag(args, "--window-id")).unwrap_or_default().into(),
            how: how(args),
            lines: outline::lines(data),
            shown,
            old: false,
            raw: self.whole.then(|| whole(args, data)),
        });
        if self.kept.len() > KEPT {
            self.kept.pop_front();
        }
    }

    /// `args` are about to be run: unless they only read, what was seen of that app may not be so any more. Of every
    /// app, when they don't say which.
    pub fn acting(&mut self, agent: &str, args: &[String]) {
        if reads(args) || args.first().is_some_and(|c| c == "wait") {
            return;
        }
        let app = match self.of(agent, args) {
            Some(look) => look.app,
            None => flag(args, "--app").unwrap_or_default().to_string(),
        };
        for l in &mut self.kept {
            l.old |= app.is_empty() || l.app.is_empty() || l.app.eq_ignore_ascii_case(&app);
        }
    }

    /// Where the element of `at` (`@s1:e2`) is now, by the newest look at its window.
    pub fn now(&self, at: &str) -> Now {
        let Some((snapshot, e)) = at.trim_start_matches('@').split_once(':') else { return Now::Gone(None) };
        let from = |l: &&Look| l.snapshot == snapshot;
        let line = |l: &Look| l.lines.iter().position(|l| l.at.as_deref() == Some(e));
        // looks at parts of a window (`--root`) share its snapshot, each with refs of its own
        let of = self.kept.iter().rev().filter(from).find(|l| line(l).is_some());
        let Some(look) = of.or_else(|| self.kept.iter().rev().find(from)) else { return Now::Gone(None) };
        // a `find` has no lines: only its own refs, good until something is done
        let same = |l: &&Look| l.window == look.window && l.app == look.app && !l.lines.is_empty();
        let newest = self.kept.iter().rev().find(same).filter(|_| !look.lines.is_empty()).unwrap_or(look);
        if !newest.old && newest.snapshot == look.snapshot {
            return Now::Ref(at.to_string());
        }
        let Some(i) = line(look) else { return Now::Gone(None) };
        let was = Now::Gone(Some(look.lines[i].words(clip_middle)));
        if look.is_part() {
            return was;
        }
        if newest.old || newest.how != look.how {
            return Now::Look(Box::new(look.clone()));
        }
        match same_line(&look.lines, &newest.lines, i).and_then(|j| newest.lines[j].at.as_ref()) {
            Some(e) => Now::Ref(format!("@{}:{e}", newest.snapshot)),
            None => was,
        }
    }

    /// The look `args` act on: the one a ref in them came from, else the agent's last at their `--app`.
    pub fn of(&self, agent: &str, args: &[String]) -> Option<Look> {
        let text = args.join(" ");
        let has = |l: &&Look| text.contains(&format!("@{}:", l.snapshot));
        let app = flag(args, "--app");
        let last = || self.kept.iter().rev().find(|l| l.agent == agent && Some(l.app.as_str()) == app);
        self.kept.iter().rev().find(has).or_else(last).cloned()
    }

    /// The look the ref in `args` came from, else the agent's last at their `--app`, as agent-desktop answered it.
    pub fn raw(&self, agent: &str, args: &[String], at: Option<&str>) -> Option<Arc<str>> {
        let Some(at) = at else { return self.of(agent, args)?.raw };
        // looks at parts of a window share its snapshot
        let quoted = format!("\"{at}\"");
        self.kept.iter().rev().filter_map(|l| l.raw.as_ref()).find(|r| r.contains(&quoted)).cloned()
    }

    /// What `agent` last saw of `window`, looking the same way.
    pub fn before(&self, agent: &str, window: &str, how: &[String]) -> Option<Vec<Line>> {
        let same = |l: &&Look| l.agent == agent && l.window == window && l.how == how && l.shown && !l.lines.is_empty();
        self.kept.iter().rev().find(same).map(|l| l.lines.clone())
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

/// The two letters that stand for `machine` in a short ref.
pub fn mark(machine: &str) -> String {
    let mut h = DefaultHasher::new();
    machine.hash(&mut h);
    code((h.finish() % 400) as usize)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// The refs in a command's words, as they're written: a word of its own, a flag's (`--root=@s1:e2`), or in a batch's
/// JSON. Not in the text to type.
pub fn refs(args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in args {
        let parts: Vec<&str> = if is_batch(args) { a.split('"').collect() } else { vec![own(a).1] };
        for r in parts.into_iter().filter(|p| is_ref(p)) {
            if !out.iter().any(|o| o == r) {
                out.push(r.to_string());
            }
        }
    }
    out
}

/// The text in the `words` after `type` or `set-value`, without its ref `at` and the flags.
pub fn typed<'a>(words: &[&'a str], at: Option<&str>) -> Vec<&'a str> {
    let (mut out, mut words) = (Vec::new(), words.iter().copied());
    while let Some(w) = words.next() {
        if w == "--" {
            out.extend(words.by_ref());
        } else if VALUED.contains(&w) {
            words.next();
        } else if !w.starts_with("--") {
            out.push(w);
        }
    }
    out.retain(|w| Some(*w) != at);
    out
}

/// `args` with each ref in `to` in place of its older one.
pub fn with_refs(args: &[String], to: &HashMap<String, String>) -> Vec<String> {
    let new = |r: &str| to.get(r).cloned().unwrap_or_else(|| r.to_string());
    let one = |a: &String| {
        if is_batch(args) {
            return a.split('"').map(new).collect::<Vec<_>>().join("\"");
        }
        let (flag, r) = own(a);
        format!("{flag}{}", new(r))
    };
    args.iter().map(one).collect()
}

fn is_batch(args: &[String]) -> bool {
    args.iter().find(|a| !a.starts_with("--")).is_some_and(|a| a == "batch")
}

/// A word as its flag, with the `=`, and what may be a ref.
fn own(a: &str) -> (&str, &str) {
    match a.find('=').filter(|_| a.starts_with("--")) {
        Some(i) => a.split_at(i + 1),
        None => ("", a),
    }
}

fn is_ref(s: &str) -> bool {
    let number = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
    let Some((id, _)) = s.split_once(":e").filter(|(_, n)| number(n)) else { return false };
    match id.strip_prefix('@') {
        Some(id) => !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        // a short one: two letters and a number
        None => id.is_char_boundary(2) && id[..2].chars().all(|c| c.is_ascii_lowercase()) && number(&id[2..]),
    }
}

/// `data` as text. A `find`'s doesn't say its app, but its `args` do.
fn whole(args: &[String], data: &Value) -> Arc<str> {
    let Some(app) = flag(args, "--app").filter(|_| data["app"].is_null()) else { return data.to_string().into() };
    let mut data = data.clone();
    data["app"] = app.into();
    data.to_string().into()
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

type Place = (usize, Option<usize>);
type Known<'a> = HashMap<(usize, &'a str, &'a str, &'a str), usize>;

/// Each line's place, the same number for the same words under the same parents, and its parent's index.
fn places<'a>(lines: &'a [Line], known: &mut Known<'a>) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::with_capacity(lines.len());
    let mut open: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        while open.last().is_some_and(|p| lines[*p].depth >= l.depth) {
            open.pop();
        }
        let parent = open.last().copied();
        let next = known.len() + 1; // 0 is the window
        let key = (parent.map_or(0, |p| out[p].0), l.role.as_str(), l.name.as_str(), l.value.as_str());
        let place = *known.entry(key).or_insert(next);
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
    let twins = |all: &[Place], which: &[usize]| {
        let mut count = vec![0u32; known.len() + 1];
        all.iter().for_each(|p| count[p.0] += 1);
        which.iter().any(|i| count[all[*i].0] > 1)
    };
    let went: HashSet<(usize, &str)> = gone.iter().map(|i| (was[*i].0, old[*i].state.as_str())).collect();
    let moved = fresh.iter().any(|j| went.contains(&(is[*j].0, new[*j].state.as_str())));
    let unclear = moved || twins(&was, &gone) || twins(&is, &fresh);
    Some(Diff { gone, fresh, unclear })
}

/// The line of `new` that is `old[i]`: the only one with its name in its place, or one of several alike in a part of
/// the window that didn't change. None when there's no such line, or it can't be told which one it is.
pub fn same_line(old: &[Line], new: &[Line], i: usize) -> Option<usize> {
    // as if nothing was typed, ticked or selected: that doesn't make it another element
    let plain = |lines: &[Line]| -> Vec<Line> {
        let mut lines = lines.to_vec();
        for l in &mut lines {
            l.state.clear();
            if INPUTS.contains(&l.role.as_str()) {
                l.value.clear();
            }
        }
        lines
    };
    let (a, b) = (plain(old), plain(new));
    let mut known = HashMap::new();
    let (was, is) = (places(&a, &mut known), places(&b, &mut known));
    let up = |all: &[Place], i: usize| -> Vec<usize> {
        std::iter::successors(Some(i), |k| all[*k].1).collect() // itself, then what it's in
    };
    let parent = |all: &[Place], k: usize| all[k].1.map_or(0, |p| all[p].0);

    // something moved beside it, or beside what it's in: a label may be beside another button now
    if let Some(diff) = changed(&a, &b) {
        let went: HashSet<usize> = diff.gone.iter().map(|k| was[*k].0).collect();
        let moved: HashSet<usize> =
            diff.fresh.iter().filter(|j| went.contains(&is[**j].0)).map(|j| parent(&is, *j)).collect();
        if up(&was, i).iter().any(|k| moved.contains(&parent(&was, *k))) {
            return None;
        }
    }
    let only = |all: &[Place], place: usize| {
        let mut at = (0..all.len()).filter(|k| all[*k].0 == place);
        at.next().filter(|_| at.next().is_none())
    };
    // the nearest of what it's in, itself first, that there's one of in both
    let found = up(&was, i).into_iter().find_map(|k| only(&was, was[k].0).and(only(&is, was[k].0)).map(|j| (k, j)));
    if let Some((k, j)) = found {
        // what's before it, in a list without rows, is whose it is
        for (k, j) in up(&was, k).into_iter().zip(up(&is, j)) {
            let label = |lines: &[Line], all: &[Place], k: usize| {
                (0..k).rev().find(|p| all[*p].1 == all[k].1 && lines[*p].role != lines[k].role).map(|p| all[p].0)
            };
            let (p, q) = (label(&a, &was, k), label(&b, &is, j));
            let there = |all: &[Place], p: Option<usize>| p.is_none_or(|p| all.iter().any(|l| l.0 == p));
            if p != q && (there(&is, p) || there(&was, q)) {
                return None;
            }
        }
        if k == i {
            return Some(j);
        }
    }
    // one of several alike: the same one as long as everything in there with it is
    let mut known = HashMap::new();
    let (was, is) = (places(old, &mut known), places(new, &mut known));
    let inside = |lines: &[Line], k: usize| {
        k + 1..(k + 1..lines.len()).find(|n| lines[*n].depth <= lines[k].depth).unwrap_or(lines.len())
    };
    let (x, y) = found.map_or((0..old.len(), 0..new.len()), |(k, j)| (inside(old, k), inside(new, j)));
    let same = x.len() == y.len() && x.clone().zip(y.clone()).all(|(k, j)| was[k].0 == is[j].0);
    same.then(|| y.start + (i - x.start))
}

/// The lines at `which`, each after `mark`. One whose words are elsewhere too, now or in the `other` look, comes under
/// what it's in (unmarked when that didn't change), so it's never taken for that one.
fn show(lines: &[Line], other: &[Line], which: &[usize], mark: char, refs: bool) -> Vec<String> {
    let mut known = HashMap::new();
    let (places, others) = (places(lines, &mut known), places(other, &mut known));
    let alike = |a: &Line, b: &Line| (&a.role, &a.name, &a.value) == (&b.role, &b.name, &b.value);
    let mut shown: BTreeSet<usize> = which.iter().copied().collect();
    for i in which {
        let here = lines.iter().filter(|l| alike(l, &lines[*i])).count() > 1;
        if here || other.iter().zip(&others).any(|(l, p)| p.0 != places[*i].0 && alike(l, &lines[*i])) {
            shown.extend(std::iter::successors(places[*i].1, |p| places[*p].1));
        }
    }
    shown
        .iter()
        .map(|i| {
            let depth = std::iter::successors(places[*i].1, |p| places[*p].1).filter(|p| shown.contains(p)).count();
            let at = lines[*i].at.clone().filter(|_| refs);
            let mark = if which.binary_search(i).is_ok() { mark } else { ' ' };
            let line = Line { depth, at, ..lines[*i].clone() };
            format!("{mark} {}", line.with(&line.words(clip_middle)))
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
    let gone = show(old, &lines, &diff.gone, '-', false);
    for l in gone.iter().take(GONE) {
        s.push_str(&format!("\n{l}"));
    }
    if gone.len() > GONE {
        s.push_str(&format!("\n- … {} more lines", gone.len() - GONE));
    }
    let fresh = show(&lines, old, &diff.fresh, '+', true);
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

    #[test]
    fn a_typed_text_is_told_from_flags() {
        let of = |words: &[&'static str]| typed(words, Some("@s1:e2"));
        assert_eq!(of(&["@s1:e2", "hunter2", "--wait-for", "button:Done", "--headed"]), ["hunter2"]);
        assert_eq!(of(&["--timeout-ms", "50", "@s1:e2", "--", "--hunter2"]), ["--hunter2"]);
        assert_eq!(of(&["@s1:e2", "--timeout-ms=50", "two words"]), ["two words"]);
    }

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
    fn a_lone_button_that_moved_comes_with_its_rows() {
        let with = |who: &str| -> Vec<Value> {
            let one = |n: &&str| json!({"role": "row", "name": n, "children": if *n == who { rows(&["x"])[0]["children"].clone() } else { json!([]) }});
            NAMES.iter().map(one).collect()
        };
        assert_eq!(turned(with("Ann"), with("Dan")), "  row Ann\n-  button Delete\n  e4 row Dan\n+  e5 button Delete");
    }

    #[test]
    fn text_is_compared_in_full() {
        let note = |end: &str| vec![json!({"role": "textfield", "name": "Note", "value": "a".repeat(100) + end})];
        let a = "a".repeat(40);
        assert_eq!(
            turned(note(""), note(" typed")),
            format!("- textfield Note = {a}…{a}\n+ e1 textfield Note = {a}…{} typed", "a".repeat(34))
        );
    }

    /// A window's lines: `all` with refs, in snapshot `id`.
    fn seen(mut all: Vec<Value>, id: &str) -> Vec<Line> {
        number(&mut all, id, &mut 0);
        outline::lines(&json!({"snapshot_id": id, "tree": {"role": "window", "children": all}}))
    }

    /// The new ref of `old`'s ref `e`.
    fn moved_to(old: Vec<Value>, new: Vec<Value>, e: &str) -> Option<String> {
        let (old, new) = (seen(old, "s1"), seen(new, "s2"));
        let i = old.iter().position(|l| l.at.as_deref() == Some(e)).unwrap();
        same_line(&old, &new, i).map(|j| new[j].at.clone().unwrap())
    }

    #[test]
    fn an_older_ref_is_its_lines_newest_or_none() {
        let more = ["NEW", "Ann", "Bob", "Cat", "Dan", "Eve", "Fay"];
        assert_eq!(moved_to(rows(&NAMES), rows(&more), "e2").as_deref(), Some("e4"), "Ann's Delete");
        assert_eq!(moved_to(rows(&NAMES), rows(&NAMES[1..]), "e2"), None, "Ann is gone");
        assert_eq!(moved_to(flat(&NAMES), flat(&more), "e1"), None, "no rows to tell by");
        assert_eq!(moved_to(flat(&NAMES), flat(&NAMES), "e3").as_deref(), Some("e3"), "nothing changed");
        assert_eq!(moved_to(rows(&["Ann", "Ann"]), rows(&["Ann", "Ann"]), "e4").as_deref(), Some("e4"));
        assert_eq!(moved_to(rows(&["Ann", "Ann"]), rows(&["NEW", "Ann", "Ann"]), "e4"), None, "which Ann?");

        let text = |n: &str| json!({"role": "statictext", "name": n});
        let button = |n: &str| json!({"role": "button", "name": n});
        let field = |v: &str| json!({"role": "textfield", "name": "Note", "value": v});
        let form = |v: &str, count: &str| vec![field(v), text(count), button("Add")];
        assert_eq!(moved_to(form("", "0"), form("hi", "1"), "e1").as_deref(), Some("e1"), "typing keeps the field");
        assert_eq!(moved_to(form("", "0"), form("hi", "1"), "e2").as_deref(), Some("e2"), "beside a count");
        // a lone button in a flat list, whose it is said by the name before it
        let ann = || vec![text("Ann"), button("Delete"), text("Bob"), text("Cat")];
        for other in [
            vec![text("Ann"), text("Bob"), text("Cat"), button("Delete")],
            vec![text("Ann"), text("NEW"), button("Delete"), text("Bob"), text("Cat")],
            vec![text("Bob"), button("Delete"), text("Cat")],
        ] {
            assert_eq!(moved_to(ann(), other, "e1"), None);
        }
        // names that are buttons themselves
        let list = |names: [&str; 4]| names.map(button).to_vec();
        assert_eq!(moved_to(list(["Ann", "Delete", "Bob", "Cat"]), list(["Ann", "Bob", "Cat", "Delete"]), "e2"), None);
    }

    #[test]
    fn an_older_ref_never_becomes_another_rows() {
        // xorshift: the same windows every run
        let mut x = 88172645463325252u64;
        let mut upto = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        const ALL: [&str; 9] = ["Ann", "Bob", "Cat", "Dan", "Eve", "Fay", "Gus", "Hal", "Ida"];
        let mut sent = 0;
        for round in 0..2_000 {
            let flat = round % 2 == 0;
            // some of the names in some order, each with Edit and Delete, or not
            let mut some = || {
                let mut left = ALL.to_vec();
                let mut out = Vec::new();
                for _ in 0..1 + upto(5) {
                    let at = if upto(3) == 0 { upto(left.len()) } else { 0 };
                    out.push((left.remove(at), upto(4) > 0, upto(4) > 0));
                }
                out
            };
            let build = |rows: &[(&'static str, bool, bool)]| {
                let (mut all, mut whose) = (Vec::new(), Vec::new());
                for (name, edit, delete) in rows {
                    let has = [("Edit", *edit), ("Delete", *delete)].into_iter().filter(|b| b.1);
                    let buttons: Vec<Value> = has.map(|b| json!({"role": "button", "name": b.0})).collect();
                    if !flat {
                        whose.push((*name, "row".to_string()));
                    }
                    whose.extend(buttons.iter().map(|b| (*name, b["name"].to_string())));
                    if flat {
                        all.push(json!({"role": "statictext", "name": name}));
                        all.extend(buttons);
                    } else {
                        all.push(json!({"role": "row", "name": name, "children": buttons}));
                    }
                }
                (all, whose)
            };
            let (a, b) = (some(), some());
            let ((old, was), (new, is)) = (build(&a), build(&b));
            for (k, who) in was.iter().enumerate() {
                let Some(e) = moved_to(old.clone(), new.clone(), &format!("e{}", k + 1)) else { continue };
                let now = &is[e[1..].parse::<usize>().unwrap() - 1];
                // a name nobody had before, where one that's gone was, may be the same one renamed
                let renamed = flat && !a.iter().any(|r| r.0 == now.0) && !b.iter().any(|r| r.0 == who.0);
                assert!(now == who || (renamed && now.1 == who.1), "{who:?} became {now:?}: {a:?} to {b:?}");
                sent += 1;
            }
        }
        assert!(sent > 500, "and it does find them: {sent}");
    }

    #[test]
    fn a_ref_is_checked_by_the_newest_look() {
        let look = |looks: &mut Looks, id: &str, names: &[&str], how: &[&str]| {
            let mut all = rows(names);
            number(&mut all, id, &mut 0);
            let d = json!({"app": "Probe", "snapshot_id": id, "window": {"id": "w-1"}, "tree": {"role": "window", "children": all}});
            looks.keep("a", &args(how), &d, true);
        };
        let mut looks = Looks::default();
        assert_eq!(looks.now("@s1:e2"), Now::Gone(None), "never seen");
        look(&mut looks, "s1", &NAMES, &[]);
        assert_eq!(looks.now("@s1:e2"), Now::Ref("@s1:e2".into()));
        looks.acting("a", &args(&["get", "@s1:e2"]));
        assert_eq!(looks.now("@s1:e2"), Now::Ref("@s1:e2".into()), "reading changes nothing");
        looks.acting("a", &args(&["click", "@s1:e2"]));
        assert!(matches!(looks.now("@s1:e2"), Now::Look(_)), "something was done since");
        look(&mut looks, "s2", &["NEW", "Ann"], &[]);
        assert_eq!(looks.now("@s1:e2"), Now::Ref("@s2:e4".into()));
        assert_eq!(looks.now("@s1:e4"), Now::Gone(Some("button Delete".into())), "Bob's");
        look(&mut looks, "s3", &["Ann"], &["-i"]);
        assert!(matches!(looks.now("@s1:e2"), Now::Look(_)), "a look of another kind can't be compared");

        for id in ["f1", "f2"] {
            looks.keep("a", &args(&["find", "--app", "Probe"]), &json!({"snapshot_id": id, "matches": []}), true);
        }
        assert_eq!(looks.now("@f1:e1"), Now::Ref("@f1:e1".into()));
        looks.acting("a", &args(&["press", "return", "--app", "probe"]));
        assert_eq!(looks.now("@f1:e1"), Now::Gone(None));
    }

    #[test]
    fn refs_are_short_and_never_another_looks() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("last-look");
        let start = |machine: &str| {
            let mut looks = Looks::default();
            looks.open(machine, file.clone());
            looks
        };
        let mut looks = start("mac");
        let m = looks.mark.clone();
        let full = |looks: &Looks, agent: &str, a: &[&str]| {
            let a: Vec<String> = a.iter().map(|w| w.replace('#', &m)).collect();
            looks.full(agent, &a).join(" ").replace(&m, "#")
        };
        looks.keep("a", &[], &data("s8f3k2p9", 0), true);
        looks.keep("a", &args(&["--root", "@s8f3k2p9:e1"]), &data("s8f3k2p9", 0), true);
        looks.keep("b", &[], &data("s7other", 0), true);
        assert_eq!(looks.short("a", "Refs: @s8f3k2p9:e1 for e1.".into()), format!("Refs: {m}1:e1 for e1."));
        assert_eq!(looks.short("b", "@s7other:e1 @s0unknown:e1".into()), format!("{m}2:e1 @s0unknown:e1"));
        assert_eq!(full(&looks, "a", &["type", "#1:e4", "see #1:e4"]), "type @s8f3k2p9:e4 see #1:e4");
        assert_eq!(full(&looks, "a", &["batch", r##"[{"ref_id":"#1:e4"}]"##]), r#"batch [{"ref_id":"@s8f3k2p9:e4"}]"#);
        assert_eq!(full(&looks, "a", &["click", "@s8f3k2p9:e4"]), "click @s8f3k2p9:e4", "the long one works too");
        assert_eq!(full(&looks, "a", &["click", "#2:e4"]), "click #2:e4", "another agent's");
        assert_eq!(looks.now(&format!("{m}2:e4")), Now::Gone(None), "so it's refused");

        // a restart, with the one before still running
        let mut new = start("mac");
        new.keep("a", &[], &data("s5new", 0), true);
        looks.keep("a", &[], &data("s6old", 0), true);
        assert_eq!(full(&new, "a", &["click", "#1:e4"]), "click #1:e4", "from before it");
        assert_eq!(full(&new, "a", &["click", "#3:e4"]), "click @s5new:e4");
        assert_eq!(full(&looks, "a", &["click", "#4:e4"]), "click @s6old:e4");
        assert_ne!(start("nixos").mark, m);

        std::fs::write(&file, "").unwrap();
        new.keep("a", &[], &data("s9", 0), true);
        assert_eq!(new.short("a", "@s9:e4".into()), "@s9:e4", "no number to go on from: the long one");
    }

    #[test]
    fn refs_are_found_and_replaced_where_theyre_refs() {
        let to = HashMap::from([("@s1:e2".to_string(), "@s2:e4".to_string())]);
        let turn = |a: &[&str]| (refs(&args(a)).len(), with_refs(&args(a), &to).join(" "));
        assert_eq!(turn(&["click", "@s1:e2"]), (1, "click @s2:e4".into()));
        assert_eq!(turn(&["snapshot", "--root=@s1:e2"]), (1, "snapshot --root=@s2:e4".into()));
        assert_eq!(turn(&["type", "@s1:e2", "see @s1:e2"]), (1, "type @s2:e4 see @s1:e2".into()));
        assert_eq!(turn(&["--headed", "batch", r#"["@s1:e2"]"#]), (1, r#"--headed batch ["@s2:e4"]"#.into()));
        assert_eq!(
            turn(&["batch", r#"[{"ref_id":"@s1:e2"},{"ref_id": "@s1:e20"}]"#]),
            (2, r#"batch [{"ref_id":"@s2:e4"},{"ref_id": "@s1:e20"}]"#.into())
        );
        for (word, is) in [("mk3:e16", true), ("3:16", false), ("S3:E16", false), ("s3:e16", false), ("é3:e1", false)]
        {
            assert_eq!(is_ref(word), is, "{word}");
        }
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
        looks.keep("a", &args(&["snapshot", "--app", "Probe", "-i"]), &data("s1", 0), true);
        let look = looks.of("a", &args(&["click", "@s1:e2"])).unwrap();
        assert_eq!(look.again(), ["snapshot", "--compact", "--window-id", "w-1", "--interactive-only"]);
        let before = |agent: &str, window: &str| looks.before(agent, window, &look.how).is_some();
        assert!(before("a", "w-1") && !before("b", "w-1") && !before("a", "w-2"), "each agent and window has its own");
        let batch = r#"[{"command":"click","args":{"ref_id":"@s1:e2"}}]"#;
        assert!(looks.of("a", &args(&["batch", batch])).is_some());
        assert!(looks.of("a", &args(&["press", "escape", "--app", "Probe"])).is_some());
        assert!(looks.of("a", &args(&["click", "@s9:e2"])).is_none());

        let found = json!({"snapshot_id": "s2", "matches": []});
        looks.keep("a", &args(&["find", "--app", "Probe", "--name", "Row 1"]), &found, true);
        let look = looks.of("a", &args(&["click", "@s2:e1"])).unwrap();
        assert_eq!(look.again(), ["snapshot", "--compact", "--app", "Probe"]);

        looks.keep("a", &args(&["snapshot", "--root", "@s1:e2"]), &data("s1", 0), true);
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
