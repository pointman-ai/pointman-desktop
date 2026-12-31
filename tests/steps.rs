//! A goal's steps on a pretend settings page: what code does without a model, whom it asks when it can't tell, and
//! that nothing gets pressed twice, past the gate, or on a guess.

mod common;

use std::time::{Duration, Instant};

use desktop::gate::{Allow, Pending};
use desktop::kept::Kept;
use desktop::operator::{self, Desk, End, Goal, Mind, Report};
use desktop::script::Step;
use serde_json::{json, Value};

/// A page with a name, two switches, a table of orders and Save. Each look is a new snapshot.
#[derive(Default)]
struct Page {
    looks: usize,
    name: String,
    weekly: bool,
    saved: bool,
    /// Looks after Save before "Saved" shows; it never does at 99.
    late: usize,
    /// "Saved" is on the page from the start.
    stale: bool,
    /// A message lies over the page, and only its own button can be pressed.
    popup: bool,
    /// The switch is neither on nor off.
    mute: bool,
    /// Pressing the switch does nothing.
    stuck: bool,
    /// Firefox: the orders' buttons again, by column.
    columns: bool,
    /// Actions are done, and answered with an error that doesn't say so.
    unsure: bool,
    /// The email switch is there twice, the second at the bottom.
    twice: bool,
    /// Every step that would be kept.
    kept: Vec<Kept>,
    /// Every action that reached the window, by name.
    acts: Vec<String>,
}

const ORDERS: [&str; 3] = ["1042", "1043", "1044"];

impl Page {
    fn tree(&self, bounds: bool) -> Value {
        let id = |n: usize| format!("@s{}:e{n}", self.looks);
        if self.popup {
            return json!([{"role": "statictext", "name": "What's new"},
                {"role": "button", "name": "Not now", "ref_id": id(90)}]);
        }
        let weekly = match (self.mute, self.weekly) {
            (true, _) => {
                json!({"role": "checkbox", "name": "Email summaries", "ref_id": id(2), "states": ["indeterminate"]})
            }
            (_, on) => json!({"role": "checkbox", "name": "Email summaries", "ref_id": id(2),
                "value": u8::from(on).to_string(), "states": if on { json!(["checked"]) } else { json!([]) }}),
        };
        let place =
            |n: usize| if bounds { json!({"x": 10, "y": 30 * n, "width": 60, "height": 20}) } else { Value::Null };
        let button = |n: usize, at: usize| json!({"role": "button", "name": "Details", "ref_id": id(at + n), "bounds": place(n)});
        let rows: Vec<Value> = (0..ORDERS.len())
            .map(|n| json!({"role": "row", "name": "", "children": [{"role": "statictext", "name": ORDERS[n]}, button(n, 10)]}))
            .collect();
        let mut all = vec![
            json!({"role": "textfield", "name": "Display name", "value": self.name, "ref_id": id(1)}),
            weekly,
            json!({"role": "checkbox", "name": "Sounds", "ref_id": id(3), "value": "1", "states": ["checked"]}),
            json!({"role": "table", "name": "Orders", "children": rows}),
            json!({"role": "button", "name": "Save changes", "ref_id": id(4)}),
            json!({"role": "button", "name": "Delete account", "ref_id": id(5)}),
        ];
        if self.twice {
            let mut again = all[1].clone();
            again["ref_id"] = json!(id(6));
            all.push(json!({"role": "group", "name": "Footer", "children": [again]}));
        }
        if self.columns {
            let again: Vec<Value> = (0..ORDERS.len()).map(|n| button(n, 20)).collect();
            all.push(json!({"role": "group", "name": "", "children": again}));
        }
        if self.stale || (self.saved && self.late == 0) {
            all.push(json!({"role": "statictext", "name": "Saved"}));
        }
        json!(all)
    }
}

impl Desk for Page {
    fn call(&mut self, args: &[String]) -> anyhow::Result<Value> {
        if args[0] == "snapshot" {
            self.looks += 1;
            if self.saved && self.late < 99 {
                self.late = self.late.saturating_sub(1);
            }
            let children = self.tree(args.iter().any(|a| a == "--include-bounds"));
            return Ok(json!({"ok": true, "command": "snapshot", "data": {"app": "Shop", "complete": true,
                "window": {"id": "w-1", "title": "Settings"}, "snapshot_id": format!("s{}", self.looks),
                "tree": {"role": "window", "name": "Settings", "children": children}}}));
        }
        let at = args.iter().find(|a| a.starts_with('@')).unwrap();
        let (look, n) = at.trim_start_matches("@s").split_once(":e").unwrap();
        assert_eq!(look, self.looks.to_string(), "acted on a ref that isn't of the look just before");
        let what = match n.parse::<usize>().unwrap() {
            1 => {
                self.name = args.last().unwrap().clone();
                "name".into()
            }
            2 | 6 => {
                self.weekly ^= !self.stuck;
                "weekly".into()
            }
            3 => "sounds".into(),
            4 => {
                self.saved = true;
                "save".into()
            }
            5 => "delete".into(),
            90 => {
                self.popup = false;
                "not now".into()
            }
            n => format!("details {} {}", ORDERS[n % 10], if n >= 20 { "column" } else { "row" }),
        };
        self.acts.push(what);
        if self.unsure {
            return Ok(json!({"ok": false, "command": args[0], "error": {"code": "ACTION_FAILED",
                "disposition": {"delivery": "delivery_uncertain"}}}));
        }
        Ok(json!({"ok": true, "command": args[0], "data": {}}))
    }
    fn check(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn progress(&self, _: &str) {}
    fn keeps(&self) -> bool {
        true
    }
    fn keep(&mut self, all: Vec<Kept>) {
        self.kept.extend(all);
    }
}

/// The model: replies in order, and what it was shown.
#[derive(Default)]
struct Told(Vec<Value>, Vec<String>);

impl Mind for Told {
    fn next(&mut self, shown: &str) -> anyhow::Result<Value> {
        self.1.push(shown.into());
        Ok(if self.0.is_empty() { json!({"stuck": "no more replies"}) } else { self.0.remove(0) })
    }
    fn cost(&self) -> Option<f64> {
        None
    }
}

fn goal(steps: Value) -> Goal {
    let allow = json!([{"action": "click", "role": "button", "name": "Save changes"},
        {"action": "click", "role": "button", "name": "Not now"}]);
    Goal {
        goal: "The name is Ada, summaries are on, and it's saved".into(),
        app: "Shop".into(),
        window: "w-1".into(),
        allow: Allow::list(&allow).unwrap(),
        max_steps: 8,
        login: None,
        steps: Step::list(&steps).unwrap(),
    }
}

fn run_with(page: &mut Page, steps: Value, replies: Vec<Value>, yes: Option<Pending>) -> (Report, Vec<String>) {
    let mut mind = Told(replies, vec![]);
    let until = Instant::now() + Duration::from_secs(20);
    let r = operator::run(page, &mut mind, &goal(steps), until, yes).unwrap();
    (r, mind.1)
}

fn run(page: &mut Page, steps: Value, replies: Vec<Value>) -> (Report, Vec<String>) {
    run_with(page, steps, replies, None)
}

fn by(r: &Report) -> Vec<&'static str> {
    r.steps.iter().filter(|s| s.script.is_some()).map(|s| s.by).collect()
}

fn whole() -> Value {
    json!([{"do": "set", "name": "Display name", "text": "Ada"}, {"do": "check", "name": "Email summaries"},
        {"do": "click", "name": "Save changes", "after": {"sees": "Saved"}}])
}

fn stuck(r: &Report) -> &str {
    match &r.end {
        End::Stuck(why) => why,
        end => panic!("{end:?}"),
    }
}

/// The ref a model reads beside `line`, from what it was shown last.
fn code(shown: &[String], line: &str) -> String {
    let l = shown.last().unwrap().lines().find(|l| l.trim().ends_with(line)).unwrap();
    l.trim().split(' ').next().unwrap().into()
}

#[test]
fn clear_steps_need_no_model_and_one_look_each() {
    let mut page = Page::default();
    let (r, shown) = run(&mut page, whole(), vec![]);
    let End::Done { proof, .. } = &r.end else { panic!("{:?}", r.end) };
    assert_eq!((proof.as_slice(), shown.len()), (["text Saved".to_string()].as_slice(), 0));
    assert_eq!(page.acts, ["name", "weekly", "save"]);
    assert_eq!(page.looks, 4, "one before each press, and one after the last");
    assert_eq!(by(&r), ["code", "code", "code"]);
    assert_eq!(r.changed, ["checkbox Email summaries, was off"]);
}

#[test]
fn a_late_save_is_waited_for() {
    let mut page = Page { late: 4, ..Default::default() };
    let (r, shown) = run(&mut page, whole(), vec![]);
    assert!(matches!(r.end, End::Done { .. }) && shown.is_empty(), "{:?}", r.end);
    assert_eq!(page.acts, ["name", "weekly", "save"]);
}

#[test]
fn a_press_that_may_have_landed_is_looked_at_and_not_repeated() {
    let mut page = Page { unsure: true, ..Default::default() };
    let (r, shown) = run(&mut page, whole(), vec![]);
    assert!(matches!(r.end, End::Done { .. }) && shown.is_empty(), "{:?}", r.end);
    assert_eq!(page.acts, ["name", "weekly", "save"]);
}

#[test]
fn whats_so_already_isnt_pressed() {
    let mut page = Page { weekly: true, ..Default::default() };
    let (r, _) =
        run(&mut page, json!([{"do": "check", "name": "Email summaries", "after": {"checked": true}}]), vec![]);
    assert!(matches!(r.end, End::Done { .. }) && page.acts.is_empty(), "{:?} {:?}", r.end, page.acts);
    let (r, _) =
        run(&mut page, json!([{"do": "uncheck", "name": "Email summaries", "after": {"checked": false}}]), vec![]);
    assert!(matches!(r.end, End::Done { .. }) && !page.weekly, "{:?}", r.end);
}

#[test]
fn a_switch_that_doesnt_say_its_state_isnt_pressed() {
    let mut page = Page { mute: true, ..Default::default() };
    let (r, shown) = run(&mut page, json!([{"do": "check", "name": "Email summaries"}]), vec![]);
    assert!(shown[0].contains("doesn't say whether it's on") && page.acts.is_empty(), "{shown:?}");
    assert!(stuck(&r).starts_with("Step 1 of 1 (check \"Email summaries\") stopped"), "{:?}", r.end);
}

#[test]
fn what_was_on_screen_before_proves_nothing() {
    let mut page = Page { stale: true, ..Default::default() };
    let done = json!({"done": true, "summary": "Saved", "proof": []});
    let steps = json!([{"do": "check", "name": "Email summaries", "after": {"sees": "Saved"}}]);
    let (r, shown) = run(&mut page, steps, vec![done]);
    assert!(matches!(&r.end, End::Done { summary, .. } if summary == "Saved"), "{:?}", r.end);
    assert_eq!(shown.len(), 1, "the model looks");
}

#[test]
fn a_last_step_without_an_after_is_confirmed_by_the_model() {
    let mut page = Page::default();
    let steps = json!([{"do": "set", "name": "Display name", "text": "Ada"}]);
    let (r, shown) = run(&mut page, steps, vec![json!({"done": true, "summary": "Written"})]);
    assert!(matches!(&r.end, End::Done { summary, .. } if summary == "Written"), "{:?}", r.end);
    assert!(shown[0].contains("These steps are done, in this order") && shown[0].contains("= Ada"), "{shown:?}");
    assert_eq!(page.acts, ["name"]);
}

#[test]
fn a_step_that_did_nothing_isnt_done_again() {
    let mut page = Page { stuck: true, ..Default::default() };
    // a pick, after the step was done, is no way to press it again
    let again = json!({"pick": ["Email summaries", operator::code(1)]});
    let (r, shown) = run(&mut page, whole(), vec![again.clone(), again.clone(), again]);
    assert_eq!(page.acts, ["name", "weekly"]);
    assert!(shown[0].contains("never do it again") && shown[0].contains("isn't on"), "{shown:?}");
    let why = stuck(&r);
    assert!(why.starts_with("Step 2 of 3 (check \"Email summaries\") stopped"), "{why}");
    assert!(why.contains("Done before it: set \"Display name\". Not started: click \"Save changes\""), "{why}");
}

#[test]
fn a_save_that_never_shows_is_said_not_repeated() {
    let mut page = Page { late: 99, ..Default::default() };
    let (r, shown) = run(&mut page, whole(), vec![]);
    assert!(shown[0].contains("\"Saved\" doesn't show"), "{shown:?}");
    assert!(stuck(&r).starts_with("Step 3 of 3"), "{:?}", r.end);
    assert_eq!(page.acts, ["name", "weekly", "save"]);
}

#[test]
fn the_model_clears_the_way_and_the_steps_go_on() {
    let mut page = Page { popup: true, ..Default::default() };
    let close = json!({"actions": [["click", "Not now", operator::code(0)]]});
    let (r, shown) = run(&mut page, whole(), vec![close]);
    assert!(matches!(r.end, End::Done { .. }), "{:?} {shown:?}", r.end);
    assert_eq!((shown.len(), by(&r)), (1, vec!["model", "code", "code"]));
    assert_eq!(page.acts, ["not now", "name", "weekly", "save"]);
}

#[test]
fn several_alike_are_told_apart_by_their_row() {
    let details = |within: Option<&str>| {
        let mut s = json!({"do": "click", "name": "Details", "after": {"sees": "nothing"}});
        within.iter().for_each(|w| s["in"] = json!(w));
        json!([s])
    };
    for columns in [false, true] {
        let mut page = Page { columns, ..Default::default() };
        let (r, _) = run(&mut page, details(Some("1043")), vec![]);
        // a button that may change something still waits for a yes, and it's for this one
        let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
        assert_eq!((p.json()["beside"].clone(), page.acts.len()), (json!(["1043"]), 0));

        let mut page = Page { columns, ..Default::default() };
        // the last of the three is the sixth control: the columns' copies aren't among them
        let pick = json!({"pick": ["Details", operator::code(5)]});
        let (r, shown) = run(&mut page, details(None), vec![pick]);
        let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
        assert_eq!((p.json()["beside"].clone(), shown.len()), (json!(["1044"]), 1));
        assert!(shown[0].contains("3 elements here could be it"), "columns {columns}: {shown:?}");
    }
}

#[test]
fn a_part_of_a_rows_name_isnt_the_row() {
    let mut page = Page::default();
    let (r, shown) = run(&mut page, json!([{"do": "click", "name": "Details", "in": "104"}]), vec![]);
    assert!(shown[0].contains("is called \"Details\" in \"104\""), "{shown:?}");
    assert!(page.acts.is_empty(), "{:?}", r.end);
}

#[test]
fn a_description_is_for_the_model() {
    let steps = json!([{"do": "check", "about": "the weekly mail", "after": {"checked": true}}]);
    let mut page = Page::default();
    let pick = json!({"pick": ["Email summaries", operator::code(1)]});
    let (r, shown) = run(&mut page, steps.clone(), vec![pick]);
    assert!(matches!(r.end, End::Done { .. }), "{:?}", r.end);
    assert_eq!((by(&r), shown.len(), page.acts), (vec!["model"], 1, vec!["weekly".to_string()]));

    // the wrong name for a ref presses nothing
    let mut page = Page::default();
    let off = json!({"pick": ["Sounds", operator::code(1)]});
    let (r, shown) = run(&mut page, steps, vec![off]);
    assert!(shown[1].contains("isn't called Sounds") && page.acts.is_empty(), "{:?} {shown:?}", r.end);
    assert_eq!(code(&shown, "checkbox Email summaries"), operator::code(1));
}

#[test]
fn a_pick_gets_no_further_than_the_gate() {
    let mut page = Page::default();
    let steps = json!([{"do": "click", "about": "save it", "after": {"sees": "Saved"}}]);
    let wrong = json!({"pick": ["Delete account", operator::code(7)]});
    let (r, _) = run(&mut page, steps, vec![wrong]);
    assert!(matches!(&r.end, End::NeedsApproval(p) if p.json()["name"] == "Delete account"), "{:?}", r.end);
    assert!(page.acts.is_empty());
}

#[test]
fn a_step_that_was_done_isnt_done_again_by_an_action() {
    let mut page = Page { late: 99, ..Default::default() };
    let again = json!({"actions": [["click", "Save changes", operator::code(6)]]});
    let (r, shown) = run(&mut page, whole(), vec![again.clone(), again.clone(), again]);
    assert!(shown[1].contains("click \"Save changes\" was done already"), "{shown:?}");
    assert!(stuck(&r).starts_with("Step 3 of 3"), "{:?}", r.end);
    assert_eq!(page.acts, ["name", "weekly", "save"]);
    assert_eq!(code(&shown, "button Save changes"), operator::code(6), "it was the button that was asked for");
}

#[test]
fn an_action_that_is_the_step_counts_as_it() {
    // three are called Details: the model presses one instead of picking it
    let press = json!({"actions": [["click", "Details", operator::code(4)]]});
    let steps = json!([{"do": "click", "name": "Details"}, {"do": "check", "name": "Email summaries", "after": {"checked": true}}]);
    let mut page = Page::default();
    let (r, _) = run(&mut page, steps.clone(), vec![press]);
    let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
    assert_eq!((p.place.unwrap().itself, page.acts.len()), (true, 0));
    // the yes was to the step, so it's checked, and not found and pressed again
    let (r, shown) = run_with(&mut page, steps, vec![json!({"skip": "it opened"})], Some(*p));
    assert!(matches!(r.end, End::Done { .. }), "{:?}", r.end);
    assert_eq!(page.acts, ["details 1043 row", "weekly"]);
    assert!(shown.len() == 1 && shown[0].contains("never do it again"), "{shown:?}");

    // with no yes in between: straight to its check, with no second question, and not turned off again
    let mut page = Page { twice: true, ..Default::default() };
    let press = json!({"actions": [["click", "Email summaries", operator::code(1)]]});
    let steps = json!([{"do": "check", "name": "Email summaries", "after": {"checked": true}}]);
    let (r, shown) = run(&mut page, steps, vec![press]);
    assert!(matches!(r.end, End::Done { .. }), "{:?} {shown:?}", r.end);
    assert_eq!((page.acts, shown.len()), (vec!["weekly".to_string()], 1));
}

#[test]
fn what_the_model_pressed_for_a_described_step_isnt_pressed_again() {
    let save = || json!(["click", "Save changes", operator::code(6)]);
    let steps = json!([{"do": "click", "about": "save it", "after": {"sees": "Saved"}}]);
    // it may have been something to do first, so the model says; its pick is then only checked
    let mut page = Page::default();
    let pick = json!({"pick": ["Save changes", operator::code(6)]});
    let (r, shown) = run(&mut page, steps.clone(), vec![json!({"actions": [save(), save()]}), pick]);
    assert!(matches!(r.end, End::Done { .. }), "{:?} {shown:?}", r.end);
    assert!(shown[1].contains("Done already for this step: click \"Save changes\""), "{shown:?}");
    assert_eq!((page.acts, shown.len()), (vec!["save".to_string()], 2));

    // nor by the same action, however often it's asked for
    let mut page = Page::default();
    let press = json!({"actions": [save()]});
    let (r, _) = run(&mut page, steps.clone(), vec![press.clone(), press.clone(), press]);
    assert!(stuck(&r).contains("was done already"), "{:?}", r.end);
    assert_eq!(page.acts, ["save"]);

    // closing what's in the way isn't the step
    let mut page = Page { popup: true, ..Default::default() };
    let close = json!({"actions": [["click", "Not now", operator::code(0)]]});
    let pick = json!({"pick": ["Save changes", operator::code(6)]});
    let (r, shown) = run(&mut page, steps, vec![close, pick]);
    assert!(matches!(r.end, End::Done { .. }), "{:?} {shown:?}", r.end);
    assert_eq!(page.acts, ["not now", "save"]);
}

#[test]
fn a_yes_to_what_may_have_been_the_step_isnt_asked_twice() {
    let mut page = Page::default();
    let steps = json!([{"do": "click", "about": "remove the account"}, {"do": "check", "name": "Email summaries", "after": {"checked": true}}]);
    let press = json!({"actions": [["click", "Delete account", operator::code(7)]]});
    let (r, _) = run(&mut page, steps.clone(), vec![press]);
    let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
    let pick = json!({"pick": ["Delete account", operator::code(7)]});
    let (r, shown) = run_with(&mut page, steps, vec![pick, json!({"skip": "it's gone"})], Some(*p));
    assert!(matches!(r.end, End::Done { .. }), "{:?} {shown:?}", r.end);
    assert_eq!(page.acts, ["delete", "weekly"]);
}

#[test]
fn a_yes_goes_on_with_the_steps_that_were_left() {
    let mut page = Page::default();
    let steps = json!([{"do": "set", "name": "Display name", "text": "Ada"}, {"do": "click", "name": "Details", "in": "1043"},
        {"do": "check", "name": "Email summaries"}, {"do": "click", "name": "Save changes", "after": {"sees": "Saved"}}]);
    let (r, _) = run(&mut page, steps.clone(), vec![]);
    let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
    assert_eq!(page.acts, ["name"]);
    // Details shows nothing here, so the model is asked about it, and can't have it pressed again
    let (r, shown) = run_with(&mut page, steps, vec![json!({"skip": "it opened"})], Some(*p));
    assert!(matches!(r.end, End::Done { .. }), "{:?}", r.end);
    assert_eq!(page.acts, ["name", "details 1043 row", "weekly", "save"], "nothing twice, nothing left out");
    assert!(shown.len() == 1 && shown[0].contains("Step 2 of 4"), "{shown:?}");
}

#[test]
fn a_yes_to_what_the_model_did_first_leaves_the_step_to_do() {
    let mut page = Page::default();
    let steps = json!([{"do": "check", "name": "Weekly mail"}, {"do": "click", "name": "Save changes", "after": {"sees": "Saved"}}]);
    // it isn't there, and the model wants something that needs a yes first
    let first = json!({"actions": [["click", "Delete account", operator::code(7)]]});
    let (r, shown) = run(&mut page, steps.clone(), vec![first]);
    let End::NeedsApproval(p) = r.end else { panic!("{:?} {shown:?}", r.end) };
    let pick = json!({"pick": ["Email summaries", operator::code(1)]});
    let (r, shown) = run_with(&mut page, steps, vec![pick], Some(*p));
    assert!(matches!(r.end, End::Done { .. }) && shown.len() == 1, "{:?} {shown:?}", r.end);
    assert_eq!(page.acts, ["delete", "weekly", "save"]);
}

/// Each kept step: which, who picked, verb, what came of it, and why it wasn't clear.
fn kept(page: &Page) -> Vec<(usize, &str, &str, &str, &str)> {
    let all = page.kept.iter();
    all.map(|k| (k.step.unwrap_or(0), k.by, k.verb.as_str(), k.result, k.unclear.unwrap_or(""))).collect()
}

#[test]
fn a_kept_step_worked_only_when_a_check_said_so() {
    let mut page = Page::default();
    run(&mut page, whole(), vec![]);
    let all =
        [(1, "code", "set", "worked", ""), (2, "code", "click", "worked", ""), (3, "code", "click", "worked", "")];
    assert_eq!(kept(&page), all);
    assert_eq!(page.kept[1].want.as_deref(), Some("check: Email summaries"));

    // so already, and one nothing says what to look for after: the model says it's done, which isn't a check
    let mut page = Page { weekly: true, ..Default::default() };
    let steps = json!([{"do": "check", "name": "Email summaries"}, {"do": "click", "name": "Save changes"}]);
    run(&mut page, steps, vec![json!({"prose": 1}), json!({"done": true, "summary": "Saved"})]);
    let model = operator::MODEL;
    let all = [
        (1, "code", "check", "already", ""),
        (2, "code", "click", "unknown", ""),
        (0, model, "reply", "refused", ""),
        (0, model, "done", "unknown", ""),
    ];
    assert_eq!(kept(&page), all);

    let mut page = Page { late: 99, ..Default::default() };
    run(&mut page, whole(), vec![json!({"stuck": "it isn't saved"})]);
    assert_eq!(kept(&page)[2..], [(3, "code", "click", "failed", ""), (3, model, "stop", "stopped", "not_confirmed")]);
}

#[test]
fn an_unclear_step_is_kept_with_why_and_who_settled_it() {
    let model = operator::MODEL;
    let mut page = Page::default();
    let steps = json!([{"do": "check", "about": "the weekly mail", "after": {"checked": true}}]);
    let wrong = json!({"pick": ["Sounds", operator::code(1)]});
    run(&mut page, steps, vec![wrong, json!({"pick": ["Email summaries", operator::code(1)]})]);
    let all = [(1, model, "check", "refused", "described"), (1, model, "click", "worked", "described")];
    assert_eq!(kept(&page), all);
    assert_eq!(page.kept[1].want.as_deref(), Some("check: the weekly mail"));

    // a stop for a yes, then the yes
    let mut page = Page::default();
    let steps = json!([{"do": "click", "name": "Details"}, {"do": "check", "name": "Email summaries", "after": {"checked": true}}]);
    let (r, _) = run(&mut page, steps.clone(), vec![json!({"pick": ["Details", operator::code(4)]})]);
    let End::NeedsApproval(p) = r.end else { panic!("{:?}", r.end) };
    run_with(&mut page, steps, vec![json!({"skip": "it opened"})], Some(*p));
    let all = [
        (1, model, "click", "asked", "several"),
        (1, "person", "click", "unknown", ""),
        (1, model, "click", "skipped", "not_confirmed"),
        (2, "code", "click", "worked", ""),
    ];
    assert_eq!(kept(&page), all);
}

#[test]
fn steps_are_read_strictly() {
    let bad = |s: Value| format!("{:#}", Step::list(&json!([s])).unwrap_err());
    assert!(bad(json!({"do": "press", "name": "Save"})).contains("do is one of"));
    assert!(bad(json!({"do": "click"})).contains("it needs a name"));
    assert!(bad(json!({"do": "set", "name": "Name"})).contains("a text goes with"));
    assert!(bad(json!({"do": "click", "name": "Save", "text": "x"})).contains("a text goes with"));
    assert!(bad(json!({"do": "click", "name": "Save", "then": "x"})).contains("no `then`"));
    assert!(bad(json!({"do": "click", "name": "Save", "after": {"see": "x"}})).contains("no `see`"));
    assert!(bad(json!({"do": "click", "name": "Save", "after": {"sees": " "}})).contains("sees is some text"));
    assert!(Step::list(&Value::Null).unwrap().is_empty());
}
