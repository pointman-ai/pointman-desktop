//! A goal's steps, written by the agent that asked: done here one by one, each control found by code, without a model
//! while the window is as the steps say.
//!
//! A step that names exactly one control is done. Anything else (several could fit, or none does, it's only
//! described, or what should be so after a step isn't): the model settles that one step, and the steps go on. Whoever picks, `Loop` finds the control in a look taken just before, and the gate has its say.

use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use serde_json::{json, Value};

use crate::cli::clip;
use crate::gate::{self, Action, Done, Target};
use crate::kept::Kept;
use crate::operator::{self, Did, End, Loop, Mind, Seen, LOOKS, SETTLE};
use crate::outline::{self, Line};

/// Steps in one call.
const MOST: usize = 40;
/// How long what a step says comes after it gets to show.
const SHOWS: Duration = Duration::from_secs(3);
/// Replies the model gets to settle one step.
const HELPS: usize = 3;
/// What can be turned on or off.
pub(crate) const SWITCHES: [&str; 3] = ["checkbox", "switch", "radiobutton"];
/// What shows or holds others: pressed only when the step gives this role.
#[rustfmt::skip]
const HOLDERS: [&str; 18] = [
    "statictext", "group", "window", "webarea", "scrollarea", "toolbar", "tablist", "tabpanel", "list", "table",
    "outline", "scrollbar", "splitter", "handle", "ruler", "progressbar", "heading", "element",
];

/// One step, as the call gave it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Step {
    /// One of the gate's verbs, or `check` or `uncheck`.
    pub verb: String,
    pub name: Option<String>,
    pub role: Option<String>,
    /// What it's in: a group's or a row's name, or one of the row's words.
    pub within: Option<String>,
    /// The control in words, when its name isn't known.
    pub about: Option<String>,
    pub text: Option<String>,
    pub after: After,
}

/// What is so once a step is done: all of it. Empty when the step doesn't say.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct After {
    /// The whole text of something on screen, or its start when it ends in `…`.
    pub sees: Option<String>,
    pub gone: Option<String>,
    /// What the step's own control holds.
    pub value: Option<String>,
    pub checked: Option<bool>,
}

impl After {
    fn is_empty(&self) -> bool {
        *self == After::default()
    }
}

/// Where a paused goal's steps go on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub step: usize,
    /// The paused action is that step itself, not something the model did first.
    pub itself: bool,
    /// How many actions had been done when that step began.
    pub from: usize,
}

impl Step {
    pub fn list(v: &Value) -> anyhow::Result<Vec<Step>> {
        let Some(all) = v.as_array() else {
            if v.is_null() {
                return Ok(Vec::new());
            }
            bail!("steps is a list of {{do, name, ...}}");
        };
        if all.len() > MOST {
            bail!("{} steps are too many for one call: {MOST} at most", all.len());
        }
        all.iter().enumerate().map(|(i, s)| Step::read(s).with_context(|| format!("step {}: {s}", i + 1))).collect()
    }

    fn read(v: &Value) -> anyhow::Result<Step> {
        only(v, &["do", "name", "role", "in", "about", "text", "after"])?;
        let get = |k: &str| match &v[k] {
            Value::Null => Ok(None),
            Value::String(s) if !s.trim().is_empty() => Ok(Some(s.trim().to_string())),
            _ => bail!("{k} is some text"),
        };
        let verb = get("do")?.context("it needs a `do`: click, set, check, ...")?;
        if !gate::VERBS.contains(&verb.as_str()) && !["check", "uncheck"].contains(&verb.as_str()) {
            bail!("do is one of {}, check, uncheck, not {verb}", gate::VERBS.join(", "));
        }
        let text = match &v["text"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => bail!("text is a text"),
        };
        if gate::WITH_TEXT.contains(&verb.as_str()) != text.is_some() {
            bail!("a text goes with {}, and only with those", gate::WITH_TEXT.join(", "));
        }
        let a = &v["after"];
        if !a.is_null() {
            only(a, &["sees", "gone", "value", "checked"])?;
        }
        let said = |k: &str| match &a[k] {
            Value::Null => Ok(None),
            // a field can be left empty; nothing else is seen by an empty text
            Value::String(s) if k == "value" || !s.trim().is_empty() => Ok(Some(s.clone())),
            _ => bail!("after's {k} is some text"),
        };
        let checked = match &a["checked"] {
            Value::Null => None,
            Value::Bool(b) => Some(*b),
            _ => bail!("after's checked is true or false"),
        };
        let after = After { sees: said("sees")?, gone: said("gone")?, value: said("value")?, checked };
        let step = Step {
            verb,
            name: get("name")?,
            role: get("role")?,
            within: get("in")?,
            about: get("about")?,
            text,
            after,
        };
        if step.name.is_none() && step.about.is_none() && step.role.is_none() {
            bail!("it needs a name, or `about`: the control in words");
        }
        Ok(step)
    }

    /// Whether code can tell from the window that it worked, once it's the last one.
    pub fn proves(&self) -> bool {
        !self.after.is_empty()
    }

    /// Whether something says what is so once it's done: its `after`, or what it writes or turns on.
    fn shows(&self) -> bool {
        self.proves() || ["set", "select", "check", "uncheck"].contains(&self.verb.as_str())
    }

    /// For people and models: `set "Display name"`.
    pub fn words(&self) -> String {
        let what = match (&self.name, &self.about, &self.role) {
            (Some(n), _, _) => format!("{:?}", clip(n, 60)),
            (_, Some(a), _) => clip(a, 80),
            (_, _, r) => format!("the {}", r.as_deref().unwrap_or("element")),
        };
        let within = self.within.as_ref().map(|w| format!(" in {:?}", clip(w, 60))).unwrap_or_default();
        format!("{} {what}{within}", self.verb)
    }

    /// The same as a decision model is asked it: `click: turn on email summaries`.
    pub(crate) fn want(&self) -> String {
        let what = self.about.as_ref().or(self.name.as_ref()).or(self.role.as_ref()).cloned().unwrap_or_default();
        let within = self.within.as_ref().map(|w| format!(" (in {w})")).unwrap_or_default();
        format!("{}: {what}{within}", self.verb)
    }

    fn json(&self) -> Value {
        let mut v = json!({"do": self.verb});
        let some = [("name", &self.name), ("role", &self.role), ("in", &self.within), ("about", &self.about)];
        for (k, s) in some.into_iter().chain([("text", &self.text)]) {
            if let Some(s) = s {
                v[k] = json!(s);
            }
        }
        v
    }

    /// Whether an element with this role can be what the step acts on.
    fn takes(&self, t: &Target) -> bool {
        if let Some(r) = &self.role {
            return t.role == r.to_lowercase().replace(' ', "");
        }
        let role = t.role.as_str();
        match self.verb.as_str() {
            "check" | "uncheck" => SWITCHES.contains(&role),
            "type" | "clear" => t.holds_text(),
            "set" => t.holds_text() || ["slider", "incrementor"].contains(&role),
            "select" => t.opens() || role == "list",
            "click" => !HOLDERS.contains(&role),
            _ => role != "statictext",
        }
    }

    /// Whether an action with this verb does what the step does: a text can be written with more than one.
    fn is_done_by(&self, verb: &str) -> bool {
        match self.verb.as_str() {
            "check" | "uncheck" => verb == "click",
            v => verb == v || [v, verb].iter().all(|v| gate::WITH_TEXT.contains(v)),
        }
    }

    /// Whether the control on `line` is what the step calls by name. A description or a role fits too many to say.
    fn names(&self, seen: &Seen, line: usize) -> bool {
        let named = self.name.as_ref().is_some_and(|n| seen.lines[line].is_called(n));
        named && seen.target(line).is_some_and(|t| self.takes(&seen.targets[t]) && self.is_in(&seen.targets[t]))
    }

    /// Whether `t` is in what `in` says: exactly that name, so "Small" isn't "Extra Small".
    fn is_in(&self, t: &Target) -> bool {
        let Some(w) = &self.within else { return true };
        holders(t).iter().any(|h| outline::same_words(h, w))
    }
}

fn only(v: &Value, keys: &[&str]) -> anyhow::Result<()> {
    let all = v.as_object().context("it has to be an object")?;
    match all.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => bail!("there is no `{k}` here: {}", keys.join(", ")),
        None => Ok(()),
    }
}

/// What tells `t` from others like it: the names of what it's inside, without the window's title, then its row's words.
pub(crate) fn holders(t: &Target) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let near = t.near.iter().filter(|_| !t.page);
    for w in t.within.iter().skip(usize::from(t.titled)).chain(near) {
        if *w != t.name && !all.contains(w) {
            all.push(w.clone());
        }
    }
    all
}

/// How the steps ended.
pub(crate) enum Ran {
    End(End),
    /// All done, and nothing in the window that code can check says the goal is met: the model looks. What it's told.
    Look(String),
}

/// Which control a step means, in one look.
enum Fit {
    /// Its line.
    One(usize),
    /// These lines could all be it.
    Several(Vec<usize>),
    None(String),
}

/// What's next for one step.
enum Now {
    Find,
    Do(usize),
    /// Done, or so already: `None`. Whether what should be so is.
    Check(Option<Pressed>),
    /// The model is asked, and why. With what was done, when the step itself was: it's never done twice.
    Help(String, Option<Pressed>),
    Next,
}

/// What a step was done on, and the window just before.
#[derive(Clone)]
pub(crate) struct Pressed {
    pub target: Target,
    pub was: Vec<Line>,
    /// Where it is among the actions done.
    n: usize,
}

impl Pressed {
    pub fn nth(done: &[Done], n: usize) -> Option<Pressed> {
        done.get(n).map(|d| Pressed { target: d.target.clone(), was: d.was.clone(), n })
    }
}

/// What the model said about one step.
enum Said {
    Pick(usize),
    Did,
    Skip,
    Not(String),
    End(End),
}

/// Whether what a step says comes after it is so.
enum So {
    Yes,
    /// It was so before too, so it doesn't show that the step did anything.
    Before,
    Not(String),
}

pub(crate) struct Script<'a, 'b> {
    pub lp: &'a mut Loop<'b>,
    pub mind: &'a mut dyn Mind,
    pub until: Instant,
    /// Replies the model may still give.
    pub replies: usize,
    pub steps: Vec<operator::Step>,
    /// What on screen shows the last step's `after`: None when it doesn't say, or was so before too.
    pub shown: Option<String>,
}

impl Script<'_, '_> {
    /// Does the steps from `at` on; `done` is what an approved action was done on, when it was that step itself.
    pub fn run(&mut self, seen: &mut Seen, at: Place, mut done: Option<Pressed>) -> anyhow::Result<Ran> {
        let goal = self.lp.goal;
        for (i, step) in goal.steps.iter().enumerate().skip(at.step) {
            let from = if i == at.step { at.from } else { self.lp.done.len() };
            let mut now = match done.take() {
                Some(d) => Now::Check(Some(d)),
                None => Now::Find,
            };
            let mut rec = operator::Step { script: Some(i + 1), by: "code", ..Default::default() };
            let mut helps = 0;
            self.lp.keeps.now = Kept { want: Some(step.want()), step: Some(i + 1), ..Default::default() };
            // why code couldn't settle it: the first reason
            let mut unclear = None;
            let ended = loop {
                self.lp.desk.check()?;
                if Instant::now() >= self.until {
                    let why = format!("all the time this call allowed. {}", self.story(i, None));
                    break Some(End::Limit(why));
                }
                now = match now {
                    Now::Next => break None,
                    Now::Find => {
                        (self.lp.keeps.now.by, self.lp.keeps.now.ms) = ("code", Some(0));
                        let found = self.find(step, seen, &mut rec)?;
                        self.lp.keeps.now.view = seen.view();
                        match found {
                            Ok(Fit::One(line)) => Now::Do(line),
                            Ok(Fit::Several(lines)) => {
                                unclear.get_or_insert(if step.about.is_some() { "described" } else { "several" });
                                Now::Help(self.unclear(step, seen, &lines), None)
                            }
                            Ok(Fit::None(why)) => {
                                unclear.get_or_insert("not_there");
                                Now::Help(why, None)
                            }
                            Err(why) => break Some(End::Stuck(format!("{why}. {}", self.story(i, None)))),
                        }
                    }
                    // the model pressed it before, as something to do first: it was the step
                    Now::Do(line) if self.before(step, from, seen, line).is_some() => {
                        Now::Check(self.before(step, from, seen, line))
                    }
                    Now::Do(line) => match self.act(step, line, seen, &mut rec)? {
                        Ok(next) => {
                            if matches!(next, Now::Help(..)) {
                                unclear.get_or_insert("not_done");
                            }
                            next
                        }
                        Err(End::NeedsApproval(mut p)) => {
                            p.place = Some(Place { step: i, itself: true, from });
                            break Some(End::NeedsApproval(p));
                        }
                        Err(end) => break Some(end),
                    },
                    Now::Check(pressed) => {
                        let at = Instant::now();
                        let checked = self.check(step, pressed.as_ref(), seen)?;
                        rec.look_ms += at.elapsed().as_millis();
                        if let (Some(p), Ok(so)) = (&pressed, &checked) {
                            let result = match so {
                                So::Yes => "worked",
                                // so before too, not said what to look for, or no time to see it
                                So::Not(_) if step.shows() && Instant::now() < self.until => "failed",
                                So::Before | So::Not(_) => "unknown",
                            };
                            self.lp.keeps.mark(p.n, result);
                        }
                        match checked {
                            Err(why) => break Some(End::Stuck(why)),
                            Ok(So::Yes) => {
                                self.shown = self.proof(step, pressed.as_ref(), seen);
                                Now::Next
                            }
                            Ok(So::Before) => {
                                self.shown = None;
                                Now::Next
                            }
                            Ok(So::Not(why)) => {
                                unclear.get_or_insert("not_confirmed");
                                Now::Help(why, pressed)
                            }
                        }
                    }
                    Now::Help(why, pressed) => {
                        helps += 1;
                        if helps > HELPS || self.replies == 0 {
                            break Some(End::Stuck(self.story(i, Some(&why))));
                        }
                        rec.by = "model";
                        self.lp.keeps.now.unclear = unclear;
                        match self.help(i, from, &why, pressed.as_ref(), seen, &mut rec)? {
                            Said::Pick(line) => Now::Do(line),
                            // what was done first may have brought about what the step says comes after it
                            Said::Did if pressed.is_some() => Now::Check(pressed),
                            Said::Did => Now::Find,
                            Said::Skip => {
                                self.lp.keeps.add(&step.verb, None, "skipped");
                                // only the model says it worked after all
                                pressed.iter().for_each(|p| self.lp.keeps.mark(p.n, "unknown"));
                                self.shown = None;
                                Now::Next
                            }
                            Said::Not(again) => Now::Help(format!("{why}. Then: {again}"), pressed),
                            Said::End(End::Stuck(s)) => break Some(End::Stuck(self.story(i, Some(&s)))),
                            Said::End(End::NeedsApproval(mut p)) => {
                                p.place = Some(Place { step: i, itself: false, from });
                                break Some(End::NeedsApproval(p));
                            }
                            Said::End(end) => break Some(end),
                        }
                    }
                };
            };
            self.steps.push(rec);
            if let Some(end) = ended {
                return Ok(Ran::End(end));
            }
        }
        if self.lp.still_signing_in(seen) {
            return Ok(Ran::End(End::Stuck(operator::NOT_SIGNED_IN.into())));
        }
        let all = goal.steps.len();
        match self.shown.take() {
            Some(shown) => {
                let summary = format!("all {all} steps are done, and what the last one says comes after it is so");
                Ok(Ran::End(End::Done { summary, proof: vec![shown] }))
            }
            None => {
                let steps: Vec<Value> = goal.steps.iter().map(Step::json).collect();
                Ok(Ran::Look(format!(
                    "These steps are done, in this order: {}. If the screen shows the goal is met, say done. If not, do \
                     what's left, and never a step again that may have worked.\n",
                    json!(steps)
                )))
            }
        }
    }

    /// Which step stopped, what was done before it and what wasn't started.
    fn story(&self, i: usize, why: Option<&str>) -> String {
        let steps = &self.lp.goal.steps;
        let list = |s: &[Step]| s.iter().map(Step::words).collect::<Vec<_>>().join("; ");
        let mut s = format!("Step {} of {} ({}) stopped", i + 1, steps.len(), steps[i].words());
        if let Some(why) = why {
            s.push_str(&format!(": {}", clip(why, 600)));
        }
        if i > 0 {
            s.push_str(&format!(". Done before it: {}", list(&steps[..i])));
        }
        if i + 1 < steps.len() {
            s.push_str(&format!(". Not started: {}", list(&steps[i + 1..])));
        }
        s
    }

    /// The control, waiting a moment for one that isn't there or can't be used yet. An error: the window can't be read.
    fn find(&mut self, s: &Step, seen: &mut Seen, rec: &mut operator::Step) -> anyhow::Result<Result<Fit, String>> {
        let at = Instant::now();
        let mut fit = fits(s, seen);
        for _ in 1..LOOKS {
            if !matches!(fit, Fit::None(_)) {
                break;
            }
            thread::sleep(SETTLE);
            self.lp.desk.check()?;
            match operator::look(self.lp.desk, self.lp.goal)? {
                Ok(now) => *seen = now,
                Err(e) => return Ok(Err(e.why)),
            }
            fit = fits(s, seen);
        }
        // Firefox lists a table's buttons by row and again by column: the same ones, and where they are says so
        if let Fit::Several(lines) = &fit {
            let row = |i: &usize| seen.target(*i).is_some_and(|t| seen.targets[t].row);
            if lines.iter().any(row) && !lines.iter().all(row) {
                match operator::look_where(self.lp.desk, self.lp.goal)? {
                    Ok(now) => *seen = now,
                    Err(e) => return Ok(Err(e.why)),
                }
                fit = match fits(s, seen) {
                    Fit::Several(lines) => one_or_more(without_copies(&lines, seen)),
                    fit => fit,
                };
            }
        }
        rec.look_ms += at.elapsed().as_millis();
        Ok(Ok(fit))
    }

    fn unclear(&self, s: &Step, seen: &Seen, lines: &[usize]) -> String {
        if s.about.is_some() && lines.len() > 1 {
            return "the step describes the control in words, and which one that is isn't sure".into();
        }
        let ids: Vec<&str> = lines.iter().take(12).filter_map(|i| seen.coded[*i].at.as_deref()).collect();
        format!("{} elements here could be it: {}", lines.len(), ids.join(", "))
    }

    /// The step itself, on `line`. An end stops everything.
    fn act(
        &mut self,
        s: &Step,
        line: usize,
        seen: &Seen,
        rec: &mut operator::Step,
    ) -> anyhow::Result<Result<Now, End>> {
        let (Some(at), Some(t)) = (seen.coded[line].at.clone(), seen.target(line)) else {
            return Ok(Ok(Now::Help("that can't be acted on".into(), None)));
        };
        let t = &seen.targets[t];
        let verb = match s.verb.as_str() {
            "check" | "uncheck" => {
                if s.verb == "uncheck" && t.role == "radiobutton" {
                    return Ok(Ok(Now::Help("a radio button is turned off by turning on another one".into(), None)));
                }
                match t.is_on() {
                    Some(on) if on == (s.verb == "check") => {
                        self.lp.keeps.add(&s.verb, Some(t), "already");
                        return Ok(Ok(Now::Check(None)));
                    }
                    Some(_) => "click",
                    None => {
                        let why = format!("{} {:?} doesn't say whether it's on, so it wasn't pressed", t.role, t.name);
                        self.lp.keeps.add(&s.verb, Some(t), "refused");
                        return Ok(Ok(Now::Help(why, None)));
                    }
                }
            }
            v => v,
        };
        let name = match &seen.lines[line] {
            l if l.name.is_empty() => l.role.clone(),
            l => l.name.clone(),
        };
        let a = Action { verb: verb.into(), at, name, text: s.text.clone() };
        let at = Instant::now();
        let did = self.lp.act_now(&a, seen)?;
        rec.act_ms += at.elapsed().as_millis();
        Ok(match did {
            Did::Ok => {
                rec.did.push(format!("{} {}", a.verb, clip(&a.name, 60)));
                Ok(Now::Check(self.pressed()))
            }
            Did::Not(why) => Ok(Now::Help(why, None)),
            // the window may show that it did after all
            Did::Maybe(_) if s.shows() => Ok(Now::Check(self.pressed())),
            Did::Maybe(why) => Ok(Now::Help(format!("the step may have been done, or not: {why}"), self.pressed())),
            Did::Unshown(why) => Err(End::Stuck(why)),
            Did::Pause(p) => Err(End::NeedsApproval(p)),
        })
    }

    fn pressed(&self) -> Option<Pressed> {
        Pressed::nth(&self.lp.done, self.lp.done.len().wrapping_sub(1))
    }

    /// What was done as step `s` does it, since it began at `from`, on the control on `line`.
    fn before(&self, s: &Step, from: usize, seen: &Seen, line: usize) -> Option<Pressed> {
        let t = &seen.targets[seen.target(line)?];
        let same = |d: &&Done| s.is_done_by(&d.action.verb) && may_be(&d.target, t, seen);
        let n = (from..self.lp.done.len()).rev().find(|n| same(&&self.lp.done[*n]))?;
        Pressed::nth(&self.lp.done, n)
    }

    /// Looks until what should be so is, or for as long as it gets. An error: the window can't be read any more.
    fn check(&mut self, s: &Step, pressed: Option<&Pressed>, seen: &mut Seen) -> anyhow::Result<Result<So, String>> {
        let Some(p) = pressed else {
            // nothing was pressed: what's so now was so before
            return Ok(Ok(match so(s, None, seen) {
                So::Yes if s.after.sees.is_some() || s.after.gone.is_some() => So::Before,
                so => so,
            }));
        };
        if !s.shows() {
            // nothing says what to wait for: anything new in the window
            let (now, changed) = self.lp.settle(&p.was)?;
            match now {
                Ok(now) => *seen = now,
                Err(e) => return Ok(Err(format!("the window can't be read any more: {}", e.why))),
            }
            let quiet = !changed && !["focus", "scroll"].contains(&s.verb.as_str());
            return Ok(Ok(if quiet {
                So::Not("it was done, and nothing changed in the window".into())
            } else {
                So::Before
            }));
        }
        let from = Instant::now();
        let mut tries = 0;
        loop {
            tries += 1;
            match operator::look(self.lp.desk, self.lp.goal)? {
                Ok(now) => *seen = now,
                Err(e) => return Ok(Err(format!("the window can't be read any more: {}", e.why))),
            }
            let is = so(s, Some(p), seen);
            let signing = self.lp.still_signing_in(seen) && from.elapsed() < operator::SIGNS_IN;
            let wait = if s.after.is_empty() { tries < LOOKS } else { from.elapsed() < SHOWS };
            let late = Instant::now() >= self.until;
            match is {
                So::Yes if !signing => return Ok(Ok(So::Yes)),
                // it may only not have changed yet
                So::Before if !signing && seen.lines != p.was => return Ok(Ok(So::Before)),
                So::Before if !signing && !wait => {
                    return Ok(Ok(So::Not("it was done, and nothing changed in the window".into())))
                }
                So::Not(why) if !signing && !wait => return Ok(Ok(So::Not(why))),
                _ if late => return Ok(Ok(So::Not("there was no time left to see what it did".into()))),
                _ => {}
            }
            self.lp.desk.check()?;
            thread::sleep(SETTLE);
        }
    }

    /// What on screen shows the step's `after`, for the answer: None when it says nothing.
    fn proof(&self, s: &Step, pressed: Option<&Pressed>, seen: &Seen) -> Option<String> {
        if s.after.is_empty() {
            return None;
        }
        if let Some(l) = s.after.sees.as_ref().and_then(|w| seen.lines.iter().find(|l| reads(l, w))) {
            return Some(l.words(clip));
        }
        if let Some(w) = &s.after.gone {
            return Some(format!("{:?} is gone", clip(w, 80)));
        }
        let t = own(s, pressed, seen)?;
        let line =
            (0..seen.lines.len()).find(|i| seen.target(*i).is_some_and(|n| seen.targets[n].ref_id == t.ref_id))?;
        Some(format!("{}{}", seen.lines[line].words(clip), seen.lines[line].state))
    }

    /// Asks the model about step `i` only: which element, what has to happen first, or that it's so already.
    fn help(
        &mut self,
        i: usize,
        from: usize,
        why: &str,
        pressed: Option<&Pressed>,
        seen: &mut Seen,
        rec: &mut operator::Step,
    ) -> anyhow::Result<Said> {
        let goal = self.lp.goal;
        let (step, done) = (&goal.steps[i], pressed.is_some());
        let next: Vec<Value> = goal.steps[i + 1..].iter().map(Step::json).collect();
        let how = if done {
            "The step itself has been done: never do it again. Reply with ONLY one of these:\n\
             {\"actions\":[...]}: what else it takes for the step to show, as closing what's in the way.\n\
             {\"skip\":\"why\"}: the screen shows it worked, so the steps can go on."
        } else {
            "Reply with ONLY one of these:\n\
             {\"pick\":[\"Save\",\"kf\"]}: the one element this step means, its name and its ref. The step is then done on it.\n\
             {\"actions\":[...]}: what has to happen before this step can be done, as closing what's in the way. Not the step \
             itself, and none of the later ones.\n\
             {\"skip\":\"why\"}: the screen shows that what this step is for is so already."
        };
        let first: Vec<String> = self.lp.done[from..]
            .iter()
            .filter(|d| !done && step.is_done_by(&d.action.verb))
            .map(|d| format!("{} {:?}", d.action.verb, clip(&d.target.name, 60)))
            .collect();
        let first = match first.as_slice() {
            [] => String::new(),
            all => format!(
                "Done already for this step: {}. Never do that again. If it was the step itself, pick it: it's only \
                 checked then, not done twice.\n",
                all.join(", ")
            ),
        };
        let shown = format!(
            "Goal: {}\nIt's being done by steps, and you settle one of them. Step {} of {}: {}\nWhy you're asked: {}.\n\
             {first}Later steps, done without you: {}\n{how}\n{{\"stuck\":\"why\"}}: none of those can work.\n{}",
            goal.goal,
            i + 1,
            goal.steps.len(),
            step.json(),
            clip(why, 600),
            json!(next),
            operator::shown(seen, operator::SHOWN * operator::MORE)
        );
        self.lp.desk.progress(&format!("step {}: asking the model", i + 1));
        let at = Instant::now();
        let reply = self.mind.next(&shown)?;
        self.replies = self.replies.saturating_sub(1);
        rec.think_ms += at.elapsed().as_millis();
        let keeps = &mut self.lp.keeps;
        (keeps.now.by, keeps.now.ms, keeps.now.view) =
            (operator::MODEL, Some(at.elapsed().as_millis() as u64), seen.view());
        if let Some(why) = reply["stuck"].as_str() {
            return Ok(Said::End(End::Stuck(clip(why, 300))));
        }
        if reply["skip"].is_string() {
            return Ok(Said::Skip);
        }
        if let Some(p) = reply["pick"].as_array().filter(|_| !done) {
            let get = |i: usize| p.get(i).and_then(Value::as_str).unwrap_or_default();
            let Some(line) = seen.coded.iter().position(|l| l.at.as_deref() == Some(get(1))) else {
                self.lp.keeps.add(&step.verb, None, "refused");
                return Ok(Said::Not(format!("{} isn't on the screen", clip(get(1), 40))));
            };
            // the same check as for any action the model names: both have to be right
            if !seen.lines[line].is_called(get(0)) {
                let picked = seen.target(line).map(|t| &seen.targets[t]);
                self.lp.keeps.add(&step.verb, picked, "refused");
                return Ok(Said::Not(format!("{} isn't called {}", get(1), clip(get(0), 80))));
            }
            return Ok(Said::Pick(line));
        }
        let list = match operator::actions(&reply) {
            Ok(l) if !l.is_empty() => l,
            _ => {
                self.lp.keeps.add(&step.verb, None, "refused");
                return Ok(Said::Not("that reply wasn't one of those asked for".into()));
            }
        };
        let at = Instant::now();
        let mut not = None;
        let before = seen.lines.clone();
        let some = rec.did.len();
        for a in list.iter().filter(|a| a.verb != "more") {
            self.lp.desk.check()?;
            // one that isn't there, or isn't called that, is refused in `act`
            let line = seen.coded.iter().position(|l| l.at.as_deref() == Some(&a.at));
            if let Some(line) = line.filter(|l| seen.lines[*l].is_called(&a.name)) {
                let its = |t: usize| pressed.is_some_and(|p| may_be(&p.target, &seen.targets[t], seen));
                let repeats = step.is_done_by(&a.verb) && self.before(step, from, seen, line).is_some();
                if repeats || seen.target(line).is_some_and(its) {
                    let picked = seen.target(line).map(|t| &seen.targets[t]);
                    self.lp.keeps.add(&a.verb, picked, "refused");
                    not = Some(format!("{} {:?} was done already, and isn't done again", a.verb, clip(&a.name, 60)));
                    break;
                }
                if !done && step.is_done_by(&a.verb) && step.names(seen, line) {
                    // the step itself: done as the step is, so it's checked, and a yes to it is a yes to the step
                    if rec.did.len() == some {
                        return Ok(Said::Pick(line));
                    }
                    // after others, the window is another: the step is found there again
                    break;
                }
            }
            match self.lp.act(a, seen)? {
                Did::Ok => rec.did.push(format!("{} {}", a.verb, clip(&a.name, 60))),
                Did::Not(why) | Did::Maybe(why) => {
                    not = Some(why);
                    break;
                }
                Did::Unshown(why) => return Ok(Said::End(End::Stuck(why))),
                Did::Pause(p) => return Ok(Said::End(End::NeedsApproval(p))),
            }
        }
        rec.act_ms += at.elapsed().as_millis();
        if rec.did.len() > some || not.is_some() {
            let at = Instant::now();
            match self.lp.settle(&before)?.0 {
                Ok(now) => *seen = now,
                Err(e) => return Ok(Said::End(End::Stuck(e.why))),
            }
            rec.look_ms += at.elapsed().as_millis();
        }
        Ok(not.map_or(Said::Did, Said::Not))
    }
}

fn one_or_more(lines: Vec<usize>) -> Fit {
    match lines.as_slice() {
        [one] => Fit::One(*one),
        _ => Fit::Several(lines),
    }
}

/// The controls `s` could mean in this look.
fn fits(s: &Step, seen: &Seen) -> Fit {
    let mut off = None;
    let mut all = Vec::new();
    for (i, l) in seen.lines.iter().enumerate() {
        let Some(t) = seen.target(i).map(|t| &seen.targets[t]) else { continue };
        if !s.takes(t) || !s.is_in(t) {
            continue;
        }
        if t.disabled() {
            off = off.or_else(|| s.name.as_ref().filter(|n| l.is_called(n)).cloned());
            continue;
        }
        all.push(i);
    }
    let called = |n: &String| -> Vec<usize> { all.iter().copied().filter(|i| seen.lines[*i].is_called(n)).collect() };
    match &s.name {
        Some(n) => {
            let named = outermost(called(n), seen);
            if !named.is_empty() {
                return one_or_more(named);
            }
            if let Some(n) = off {
                return Fit::None(format!("{n:?} is disabled"));
            }
        }
        // only a role: the one element that has it
        None if s.about.is_none() && !all.is_empty() => return one_or_more(all),
        None => {}
    }
    // a description never settles it by itself, even when only one is left
    if s.about.is_some() && !all.is_empty() {
        return Fit::Several(all);
    }
    let what = s.name.as_ref().map_or("nothing here is what the step says".into(), |n| {
        format!("nothing here that can be used for {} is called {:?}", s.verb, clip(n, 80))
    });
    Fit::None(match &s.within {
        Some(w) => format!("{what} in {:?}", clip(w, 80)),
        None => what,
    })
}

/// A row and the cell that fills it have one name and are one thing: the row.
fn outermost(lines: Vec<usize>, seen: &Seen) -> Vec<usize> {
    let inside = |i: usize, o: usize| {
        o < i
            && gate::is_row(&seen.lines[o].role)
            && seen.lines[o + 1..=i].iter().all(|l| l.depth > seen.lines[o].depth)
    };
    lines.iter().copied().filter(|i| !lines.iter().any(|o| inside(*i, *o))).collect()
}

/// `lines` without those outside any row that are where one of the same role and name in a row is.
fn without_copies(lines: &[usize], seen: &Seen) -> Vec<usize> {
    let of = |i: usize| seen.target(i).map(|t| &seen.targets[t]);
    let rows: Vec<&Target> = lines.iter().filter_map(|i| of(*i)).filter(|t| t.row).collect();
    let copy = |t: &Target| {
        let here =
            |r: &&&Target| r.bounds.is_some() && r.bounds == t.bounds && (&r.role, &r.name) == (&t.role, &t.name);
        // exactly one row's: two in one place can't be told apart
        !t.row && rows.iter().filter(here).count() == 1
    };
    lines.iter().copied().filter(|i| of(*i).is_none_or(|t| !copy(t))).collect()
}

/// Something on screen whose whole text is `want`, or starts with it when it ends in `…`. Not what a field holds: the
/// step may have written it there itself.
fn reads(l: &Line, want: &str) -> bool {
    let start = want.strip_suffix('…').or_else(|| want.strip_suffix("..."));
    let is = |s: &str| {
        outline::same_words(s, want) || start.is_some_and(|w| !w.trim().is_empty() && outline::starts_with(s, w))
    };
    is(&l.name) || (!gate::holds_text(&l.role) && is(&l.value))
}

/// Whether `t`, in this look, may be the control `was`: when that can't be told, it may. What it's in can have got
/// another name since, as a page's title does.
fn may_be(was: &Target, t: &Target, seen: &Seen) -> bool {
    let alike = |t: &Target| (&t.role, &t.name, t.within.len()) == (&was.role, &was.name, was.within.len());
    if !alike(t) {
        return false;
    }
    let same: Vec<&Target> = seen.targets.iter().filter(|o| alike(o) && o.same(was)).collect();
    match same.as_slice() {
        [one] => one.ref_id == t.ref_id,
        _ => true,
    }
}

/// The step's own control as it is now.
fn own<'a>(s: &Step, pressed: Option<&Pressed>, seen: &'a Seen) -> Option<&'a Target> {
    match pressed {
        Some(p) => {
            let alike =
                |t: &&Target| (&t.role, &t.name, &t.within) == (&p.target.role, &p.target.name, &p.target.within);
            let mut all = seen.targets.iter().filter(alike);
            let one = all.next();
            match all.next() {
                None => one,
                // several: the words beside it say which
                Some(_) => {
                    let mut same = seen.targets.iter().filter(|t| t.same(&p.target));
                    same.next().filter(|_| same.next().is_none())
                }
            }
        }
        None => match fits(s, seen) {
            Fit::One(line) => seen.target(line).map(|t| &seen.targets[t]),
            _ => None,
        },
    }
}

/// Whether what `s` says comes after it is so, and wasn't before. Without words of its own, a step still leaves its
/// control as it said: written, or on.
fn so(s: &Step, pressed: Option<&Pressed>, seen: &Seen) -> So {
    let a = &s.after;
    let mut before = false;
    if let Some(w) = &a.sees {
        if !seen.lines.iter().any(|l| reads(l, w)) {
            return So::Not(format!("it was done, but {:?} doesn't show", clip(w, 80)));
        }
        before |= pressed.is_some_and(|p| p.was.iter().any(|l| reads(l, w)));
    }
    if let Some(w) = &a.gone {
        if seen.lines.iter().any(|l| reads(l, w)) {
            return So::Not(format!("it was done, but {:?} is still there", clip(w, 80)));
        }
        // it may only not have been read
        before |= !seen.whole || pressed.is_some_and(|p| !p.was.iter().any(|l| reads(l, w)));
    }
    let on = a.checked.or(match s.verb.as_str() {
        "check" => Some(true),
        "uncheck" => Some(false),
        _ => None,
    });
    let wrote = s.text.as_ref().filter(|t| ["set", "select"].contains(&s.verb.as_str()) && !t.contains("{{"));
    let value = a.value.as_ref().or(wrote);
    if on.is_some() || value.is_some() {
        let Some(t) = own(s, pressed, seen) else {
            return So::Not("it was done, but its control can't be found any more".into());
        };
        if on.is_some() && t.is_on() != on {
            return So::Not(format!(
                "it was done, but {} {:?} isn't {}",
                t.role,
                t.name,
                if on == Some(true) { "on" } else { "off" }
            ));
        }
        // what a password field holds isn't read
        if let Some(v) = value.filter(|_| !t.secret()) {
            if t.value != *v && !outline::same_words(&t.value, v) {
                return So::Not(format!(
                    "it was done, but {} {:?} holds {:?}, not {:?}",
                    t.role,
                    t.name,
                    clip(&t.value, 80),
                    clip(v, 80)
                ));
            }
        }
    }
    if before {
        So::Before
    } else {
        So::Yes
    }
}
