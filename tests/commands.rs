//! The commands against the stand-in node and the fake CLI: the envelope back with a line about it, one shared
//! session with a cursor per agent (macOS), physical input only where it's allowed, screenshots posted, and calls
//! stopped at their deadline.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::*;
use desktop::looks::mark;
use pointman_extension::testing::{Done, RunOptions, StandIn};
use serde_json::{json, Value};

const MAC: bool = cfg!(target_os = "macos");

/// The name of the one file a call posted.
fn name(done: &Done) -> String {
    assert_eq!(done.outputs.len(), 1, "{:?}", done.outputs);
    done.outputs[0].path.rsplit('/').next().unwrap().to_string()
}

#[test]
fn a_call_answers_its_envelope_and_a_line() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let done = node
        .run("desktop.run", json!({"args": ["snapshot", "--app", "TextEdit", "-i"], "agent": "@patchbay"}))
        .unwrap();
    let r = &done.result;
    assert_eq!(r["ok"], true);
    assert_eq!(r["data"]["tree"]["children"][0]["ref_id"], "@s1:e1");
    assert_eq!(r["text"], "snapshot: TextEdit, Downloads, 3 refs (snapshot s1)");
    assert_eq!(r["machine"], "testbox");

    let snap = &fake.calls_of("snapshot")[0];
    let home = node.state_dir_path().join("home");
    assert_eq!(std::path::Path::new(&snap.home), home, "agent-desktop's state is the extension's own");
    assert_eq!(std::fs::metadata(&home).unwrap().permissions().mode() & 0o777, 0o700, "and private, as it requires");
    let cwd = std::path::Path::new(&snap.cwd).canonicalize().unwrap();
    assert!(cwd.starts_with(node.work_dir().canonicalize().unwrap()), "it runs in the job's folder: {}", snap.cwd);
    for c in fake.calls() {
        assert_eq!(c.scope, "<none>|<none>", "the node's own AGENT_DESKTOP_ variables never reach it");
    }
}

#[test]
fn a_step_answers_in_its_text() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let step = |args: serde_json::Value| node.run("desktop.step", json!({"args": args, "agent": "a"})).unwrap().result;
    let look = step(json!(["snapshot", "--app", "TextEdit"]));
    let m = mark("testbox");
    assert_eq!(look["text"], format!("TextEdit, Downloads (w-1). Refs: {m}1:e1 for e1.\ne1 button Back"));
    assert!(look.get("data").is_none(), "the tree is answered once, as text: {look}");
    assert!(fake.calls_of("cursor-overlay").is_empty(), "looking sets no cursor");
    assert!(step(json!(["click", "@s1:e1"]))["text"].as_str().unwrap().starts_with("click, delivered\n"));
    assert_eq!(fake.calls_of("cursor-overlay").len(), usize::from(MAC), "acting does");
    let e = step(json!(["nonsense"]));
    assert_eq!((&e["ok"], &e["error"]["code"]), (&json!(false), &json!("INVALID_ARGS")));
    assert_eq!(e["error"]["disposition"]["retry"], "safe");
    assert!(e["text"].as_str().unwrap().contains("unknown command"), "{e}");

    let shot = node.run("desktop.step", json!({"args": ["screenshot", "--app", "TextEdit"]})).unwrap();
    assert_eq!(shot.outputs.len(), 1);
    assert!(shot.result["text"].as_str().unwrap().contains(&format!("posted as {}", name(&shot))), "{}", shot.result);
    let e = node.run("desktop.step", json!({"args": ["click", "@s1:e1"], "headed": true})).unwrap_err().to_string();
    assert!(e.contains("Physical input is off on testbox"), "{e}");
}

#[test]
fn a_short_ref_is_sent_as_the_engines_own() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let step = |agent: &str, args: serde_json::Value| {
        node.run("desktop.step", json!({"args": args, "agent": agent})).unwrap().result["text"].to_string()
    };
    let short = |n: u8| format!("{}{n}:e1", mark("testbox"));
    let given = |n: u8| format!("Refs: {} for e1.", short(n));
    assert!(step("a", json!(["snapshot", "--app", "TextEdit"])).contains(&given(1)));
    assert!(step("b", json!(["snapshot", "--app", "TextEdit"])).contains(&given(2)), "b's name for it");
    node.run("desktop.run", json!({"args": ["get", short(2)], "agent": "b"})).unwrap();
    assert!(fake.calls_of("get")[0].args.ends_with(&["@s1:e1".into()]), "{:?}", fake.calls_of("get"));
    assert!(step("a", json!(["click", short(2)])).contains("nothing was done"), "b's, not a's");
    assert!(fake.calls_of("click").is_empty());
    assert!(step("b", json!(["click", short(2)])).contains(&given(3)));
    assert!(fake.calls_of("click")[0].args.ends_with(&["@s1:e1".into()]), "{:?}", fake.calls_of("click"));
}

#[test]
fn an_action_answers_what_it_changed() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let step = |args: serde_json::Value| {
        let r = node.run("desktop.step", json!({"args": args, "agent": "a"})).unwrap().result;
        r["text"].as_str().unwrap().to_string()
    };
    assert_eq!(step(json!(["press", "escape", "--app", "TextEdit"])).lines().count(), 1, "nothing seen yet: no look");
    step(json!(["snapshot", "--app", "TextEdit"]));
    assert_eq!(
        step(json!(["click", "@s1:e1"])),
        format!(
            "click, delivered\nChanged (older refs still work for the rest). TextEdit, Downloads (w-1). Refs: {}2:e1 \
             for e1.\n+ e2 button Forward",
            mark("testbox")
        )
    );
    let last = fake.calls_of("snapshot").pop().unwrap();
    assert!(last.args.ends_with(&["--window-id".into(), "w-1".into()]), "{:?}", last.args);
    let looks = fake.calls_of("snapshot").len();
    assert!(step(json!(["click", "@s1:e1"])).contains("\nNothing changed. TextEdit"));
    assert_eq!(fake.calls_of("snapshot").len(), looks + 3, "it waits a little for something to change");
    assert_eq!(fake.calls_of("click").len(), 2, "and never acts twice");
    step(json!(["list-apps"]));
    assert_eq!(fake.calls_of("snapshot").len(), looks + 3, "only an action is followed by a look");
}

#[test]
fn a_click_whose_effect_is_slow_is_looked_at_again() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let step = |args: serde_json::Value| node.run("desktop.step", json!({"args": args, "agent": "a"})).unwrap().result;
    step(json!(["snapshot", "--app", "TextEdit"]));
    fake.late();
    let r = step(json!(["click", "@s1:e1"]));
    assert!(r["text"].as_str().unwrap().ends_with("+ e2 button Forward"), "{r}");
    assert_eq!(fake.calls_of("snapshot").len(), 3, "the look before, and two after");
}

#[test]
fn an_older_ref_acts_on_its_own_row_or_not_at_all() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let step = |args: serde_json::Value| node.run("desktop.step", json!({"args": args, "agent": "a"})).unwrap().result;
    let clicked = || fake.calls_of("click").iter().map(|c| c.args.last().unwrap().clone()).collect::<Vec<_>>();
    fake.list("Ann Bob Cat Dan Eve Fay");
    step(json!(["snapshot", "--app", "TextEdit"]));
    step(json!(["press", "cmd+n", "--app", "TextEdit"]));
    // the list used its rows' elements again, one down: agent-desktop would press the new row's
    fake.list("NEW Ann Bob Cat Dan Eve Fay");
    step(json!(["press", "cmd+n", "--app", "TextEdit"]));
    step(json!(["click", "@l1:e1"]));
    assert_eq!(clicked().len(), 1);
    assert!(clicked()[0].ends_with(":e2"), "Ann's Delete is the second now: {:?}", clicked());

    fake.list("NEW Bob Cat Dan Eve Fay");
    step(json!(["press", "delete", "--app", "TextEdit"]));
    let r = step(json!(["click", "@l1:e1"]));
    assert_eq!((&r["ok"], &r["error"]["code"]), (&json!(false), &json!("STALE_REF")));
    assert_eq!(r["error"]["disposition"]["delivery"], "not_delivered");
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("nothing was done") && text.contains("row NEW\n e1 button Delete\nrow Bob"), "{text}");
    let r = step(json!(["click", "@gone:e1"]));
    assert_eq!(r["error"]["code"], "STALE_REF", "a look nobody here took");
    assert_eq!(clicked().len(), 1, "and neither was sent");
}

#[test]
fn every_agent_has_its_own_cursor_in_one_session() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let act = |agent: &str| json!({"args": ["click", "@s1:e1"], "agent": agent, "doing": "opening the render"});
    node.run(
        "desktop.run",
        json!({"args": ["snapshot", "--app", "TextEdit"], "agent": "patchbay", "doing": "looking"}),
    )
    .unwrap();
    node.run("desktop.run", act("patchbay")).unwrap();
    node.run("desktop.run", json!({"args": ["click", "@s1:e1"], "agent": "@deskprobe"})).unwrap();
    node.run("desktop.run", act("patchbay")).unwrap();

    if !MAC {
        assert!(fake.calls_of("session").is_empty() && fake.calls_of("cursor-overlay").is_empty());
        assert!(fake.calls_of("snapshot").iter().all(|c| c.flag("--session").is_none()));
        return;
    }
    let starts = fake.calls_of("session");
    assert_eq!(starts.len(), 1, "one session for every call: {starts:?}");
    for f in ["--cursor", "--multi-agent", "--no-trace"] {
        assert!(starts[0].args.contains(&f.to_string()), "{:?}", starts[0].args);
    }
    let cursors = fake.calls_of("cursor-overlay");
    let labels: Vec<_> = cursors.iter().map(|c| (c.flag("--agent-id").unwrap(), c.flag("--label").unwrap())).collect();
    assert_eq!(
        labels,
        [("patchbay".into(), "@patchbay: opening the render".into()), ("deskprobe".into(), "@deskprobe".into())],
        "a cursor for each agent, set for its first action and once while its label stays: looking moves none"
    );
    let has = |c: &FakeCall, flag: &str| c.args.iter().any(|a| a == flag);
    assert!(cursors.iter().all(|c| has(c, "--dot-dash") && has(c, "--no-wait")), "no waiting on its travel");
    for c in fake.calls_of("snapshot").iter().chain(&fake.calls_of("click")) {
        assert_eq!(c.flag("--session").as_deref(), Some("run-1"), "{:?}", c.args);
    }
    assert_eq!(fake.calls_of("click")[1].flag("--agent-id").as_deref(), Some("deskprobe"));
}

#[test]
fn an_action_answers_before_its_watch_ends_and_a_look_has_none() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let click = json!({"args": ["click", "@s1:e1"], "agent": "a"});
    node.run("desktop.run", json!({"args": ["snapshot", "--app", "TextEdit"], "agent": "a"})).unwrap();
    node.run("desktop.run", click).unwrap();
    let ahead = |command: &str| fake.calls_of(command)[0].args.iter().any(|a| a == "--answer-first");
    assert!(ahead("click") && !ahead("snapshot"));
}

#[test]
fn another_versions_session_is_ended_for_a_new_one() {
    if !MAC {
        return;
    }
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let old = json!({"id": "run-old", "started": at, "version": "1.4.1-before"}).to_string();
    std::fs::write(node.state_dir_path().join("session.json"), old).unwrap();
    node.run("desktop.run", json!({"args": ["click"], "agent": "a"})).unwrap();
    let ended = fake.calls_of("session").iter().any(|c| c.args.ends_with(&["end".into(), "run-old".into()]));
    assert!(ended, "{:?}", fake.calls_of("session"));
    assert_eq!(fake.calls_of("click")[0].flag("--session").as_deref(), Some("run-1"));
}

#[test]
fn an_ended_session_starts_again_once() {
    if !MAC {
        return;
    }
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    node.run("desktop.run", json!({"args": ["click"], "agent": "a"})).unwrap();
    fake.end("run-1");
    let done = node.run("desktop.run", json!({"args": ["click"], "agent": "a"})).unwrap();
    assert_eq!(done.result["ok"], true, "{}", done.result);
    let clicks = fake.calls_of("click");
    assert_eq!(clicks.iter().map(|c| c.flag("--session").unwrap()).collect::<Vec<_>>(), ["run-1", "run-1", "run-2"]);
    assert_eq!(fake.calls_of("cursor-overlay").len(), 2, "the new session gets the agent's cursor again");
}

#[test]
fn no_cursor_no_session() {
    let fake = Fake::new();
    let node = node(&fake, json!({"cursor": false}));
    node.run("desktop.run", json!({"args": ["snapshot", "--app", "TextEdit"], "agent": "a"})).unwrap();
    assert!(fake.calls_of("session").is_empty());
    assert_eq!(fake.calls_of("snapshot")[0].args, ["snapshot", "--app", "TextEdit"]);
}

#[test]
fn a_call_with_its_own_scope_is_left_alone() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    node.run("desktop.run", json!({"args": ["--session", "mine", "snapshot", "--app", "TextEdit"], "agent": "a"}))
        .unwrap();
    assert_eq!(fake.calls_of("snapshot")[0].args, ["--session", "mine", "snapshot", "--app", "TextEdit"]);
}

#[test]
fn physical_input_only_where_its_allowed() {
    let fake = Fake::new();
    for settings in [json!({}), json!({"headed": false})] {
        let node = node(&fake, settings);
        for params in
            [json!({"args": ["click", "@s1:e1"], "headed": true}), json!({"args": ["--headed", "click", "@s1:e1"]})]
        {
            let e = node.run("desktop.run", params).unwrap_err().to_string();
            assert!(e.contains("Physical input is off on testbox"), "{e}");
        }
    }
    assert!(fake.calls_of("click").is_empty(), "nothing ran: off unless the person turns it on");
    let ok = common::node(&fake, json!({"cursor": false, "headed": true}));
    ok.run("desktop.run", json!({"args": ["click", "@s1:e1"], "headed": true})).unwrap();
    assert_eq!(fake.calls_of("click")[0].args, ["--headed", "click", "@s1:e1"]);
}

#[test]
fn a_screenshot_is_posted_not_answered() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let done = node.run("desktop.run", json!({"args": ["screenshot", "--app", "TextEdit"]})).unwrap();
    assert_eq!(done.result["data"]["file"], name(&done));
    assert!(!done.result.to_string().contains("iVBORw0KGgo"), "no base64 in the answer");
    assert_eq!(done.outputs.len(), 1);
    assert_eq!(done.outputs[0].kind, "image");
    assert!(done.result["text"].as_str().unwrap().ends_with(&format!("posted {}", name(&done))));
    let another = node.run("desktop.run", json!({"args": ["screenshot", "--app", "Mail"], "agent": "b"})).unwrap();
    assert_ne!(name(&another), name(&done), "the board keeps one file per name: each job's picture is its own");

    let to_file = node.run("desktop.run", json!({"args": ["screenshot", "--app", "TextEdit", "out.png"]})).unwrap();
    assert_eq!(to_file.outputs.len(), 1, "a file it wrote where it ran is posted too");
    assert!(to_file.outputs[0].path.ends_with("out.png"), "{:?}", to_file.outputs[0]);
}

#[test]
fn a_huge_answer_goes_back_as_a_file() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let done = node.run("desktop.run", json!({"args": ["big"]})).unwrap();
    assert_eq!(done.result["data"]["file"], name(&done));
    let another = node.run("desktop.run", json!({"args": ["big"], "agent": "b"})).unwrap();
    assert_ne!(name(&another), name(&done), "a window's text is its job's own file too");
    assert!(done.result.to_string().len() < 2000);
    assert_eq!(done.outputs[0].kind, "document");
}

#[test]
fn errors_are_answers_and_crashes_are_failures() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let done = node.run("desktop.run", json!({"args": ["nonsense"]})).unwrap();
    assert_eq!(done.result["ok"], false);
    assert_eq!(done.result["error"]["code"], "INVALID_ARGS");
    assert!(done.result["text"].as_str().unwrap().starts_with("nonsense: INVALID_ARGS unknown command"));
    let e = node.run("desktop.run", json!({"args": ["crash"]})).unwrap_err().to_string();
    assert!(e.contains("without its JSON (exit 101)") && e.contains("panicked"), "{e}");
    let e = node.run("desktop.run", json!({"args": []})).unwrap_err().to_string();
    assert!(e.contains("args is empty"), "{e}");
}

#[test]
fn a_slow_call_is_stopped_at_its_deadline() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let started = std::time::Instant::now();
    let options = RunOptions { timeout: Duration::from_secs(20), ..Default::default() };
    let e = node.run_with("desktop.run", json!({"args": ["wait", "8"], "timeout": 1}), options).unwrap_err();
    assert!(e.to_string().contains("didn't answer in time"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
}

#[test]
fn status_and_health_say_what_it_may_do() {
    let fake = Fake::new();
    let node = node(&fake, json!({}));
    let s = node.run("desktop.status", json!({})).unwrap();
    assert_eq!(
        s.result["text"],
        "agent-desktop 1.0.2 on testbox (macos): accessibility granted, screen recording granted"
    );
    let cli = part(&node, "cli");
    assert_eq!(cli["state"], "STATE_OK", "{cli}");
    assert_eq!(part(&node, "access")["state"], "STATE_OK");

    let denied = Fake::new();
    denied.deny();
    let node = common::node(&denied, json!({}));
    let access = part(&node, "access");
    if MAC {
        assert_eq!(access["state"], "STATE_FAILING", "{access}");
        assert!(access["why"].as_str().unwrap().contains("Privacy & Security › Accessibility"), "{access}");
    } else {
        assert_ne!(access["state"], "STATE_OK", "{access}");
    }
}

/// The steps kept so far, once there are `n`: they're written on a thread of their own.
fn kept(node: &StandIn, n: usize) -> Vec<Value> {
    let dir = node.state_dir_path().join("steps");
    for _ in 0..100 {
        let files = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let text: String = files.map(|f| std::fs::read_to_string(f.path()).unwrap()).collect();
        if text.ends_with('\n') && text.lines().count() >= n {
            return text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no {n} steps in {}", dir.display());
}

#[test]
fn a_step_is_kept_only_where_its_person_said_so() {
    let fake = Fake::new();
    let step = |node: &StandIn, args: Value| {
        node.run("desktop.step", json!({"args": args, "agent": "a", "doing": "going back"})).unwrap()
    };
    let off = node(&fake, json!({}));
    step(&off, json!(["snapshot", "--app", "TextEdit"]));
    step(&off, json!(["click", "@s1:e1"]));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!off.state_dir_path().join("steps").exists(), "it's off unless it's turned on");

    let fake = Fake::new();
    let on = node(&fake, json!({"keep_steps": true}));
    step(&on, json!(["snapshot", "--app", "TextEdit"]));
    step(&on, json!(["click", "@s1:e1"]));
    let batch = r#"[{"command":"click","args":{"ref_id":"@s2:e2"}}]"#;
    on.run("desktop.run", json!({"args": ["batch", batch], "agent": "b"})).unwrap();
    step(&on, json!(["click", "@s9:e1"]));
    let all = kept(&on, 3);
    let k = &all[0];
    assert_eq!(
        (&k["want"], &k["verb"], &k["by"], &k["agent"]),
        (&json!("going back"), &json!("click"), &json!("agent"), &json!("a"))
    );
    assert_eq!((&k["app"], &k["window"], &k["result"]), (&json!("TextEdit"), &json!("Downloads"), &json!("unknown")));
    assert_eq!(
        k["options"],
        json!([{"id": k["pick"], "role": "button", "name": "Back", "in": [], "value": "", "state": []}])
    );
    // from the look after the click, by another command
    assert_eq!((&all[1]["agent"], &all[1]["options"][1]["id"]), (&json!("b"), &all[1]["pick"]));
    // one that was never seen: nothing was done, and what there was to pick from isn't known
    assert_eq!(
        (&all[2]["result"], &all[2]["options"], &all[2]["pick"]),
        (&json!("refused"), &Value::Null, &Value::Null)
    );
}

#[test]
fn an_app_or_a_key_isnt_blanked_in_the_next_lines() {
    for (first, doing) in [
        (json!(["launch", "TextEdit"]), "opening TextEdit"),
        (json!(["press", "Back", "--app", "TextEdit"]), "going Back"),
    ] {
        let fake = Fake::new();
        let node = node(&fake, json!({"keep_steps": true}));
        for args in [first, json!(["snapshot", "--app", "TextEdit"]), json!(["click", "@s1:e1"])] {
            node.run("desktop.step", json!({"args": args, "agent": "a", "doing": doing})).unwrap();
        }
        let last = &kept(&node, 2)[1];
        assert_eq!((&last["app"], &last["want"]), (&json!("TextEdit"), &json!(doing)));
        assert_eq!(last["options"][0]["name"], "Back");
    }
}

#[test]
fn a_text_typed_into_who_knows_what_is_blanked() {
    let fake = Fake::new();
    let node = node(&fake, json!({"keep_steps": true}));
    let batch = r#"[{"command":"type","args":{"ref_id":"@s9:e2","text":"hunter4"}}]"#;
    for args in [
        json!(["set-value", "@s9:e1", "hunter2"]),
        json!(["type", "@s9:e1", "--", "--hunter3"]),
        json!(["batch", batch]),
    ] {
        let p = json!({"args": args, "agent": "a", "doing": "typing hunter2 --hunter3 hunter4"});
        node.run("desktop.run", p).unwrap();
    }
    let all = kept(&node, 3);
    assert_eq!(all[2]["want"], "typing *** *** ***");
}

#[test]
fn a_file_that_cant_be_written_fails_no_step() {
    let fake = Fake::new();
    let node = node(&fake, json!({"keep_steps": true}));
    std::fs::write(node.state_dir_path().join("steps"), "in the way").unwrap();
    for args in [json!(["snapshot", "--app", "TextEdit"]), json!(["click", "@s1:e1"]), json!(["click", "@s2:e1"])] {
        assert_eq!(node.run("desktop.step", json!({"args": args, "agent": "a"})).unwrap().result["ok"], true);
    }
}

#[test]
fn a_saved_logins_values_are_never_kept() {
    let fake = Fake::new();
    std::fs::write(fake.dir.path().join("secure"), "").unwrap();
    let record = json!({"kind": "env", "plain": ["URL", "EMAIL"],
        "vars": {"URL": "https://shop.example/login", "EMAIL": "bot", "PASSWORD": "hunter2pass"}});
    let node = node_with(&fake, json!({"keep_steps": true}), &[("desktop.shop", &record.to_string())]);
    let step = |args: Value, login: Option<&str>| {
        let p = json!({"args": args, "agent": "a", "login": login, "doing": "typing hunter2pass"});
        node.run("desktop.step", p).unwrap();
    };
    step(json!(["snapshot", "--app", "TextEdit"]), Some("shop"));
    step(json!(["set-value", "@s1:e1", "{{PASSWORD}}"]), Some("shop"));
    // a page that shows it, read and pressed without the login
    fake.list("hunter2pass Bob");
    step(json!(["snapshot", "--app", "TextEdit"]), None);
    step(json!(["click", "@l1:e1"]), None);
    let all = kept(&node, 2);
    let text = json!(all).to_string();
    assert!(!text.contains("hunter2") && text.contains("typing ***"), "{text}");
    assert_eq!(all[1]["options"][0]["in"][0], "***");
}

#[test]
fn a_step_types_a_saved_login_by_its_name() {
    let fake = Fake::new();
    let record = json!({"kind": "env", "plain": ["URL", "EMAIL"],
        "vars": {"URL": "https://shop.example/login", "EMAIL": "bot", "PASSWORD": "hunter2 pass"}});
    let node = node_with(&fake, json!({}), &[("desktop.shop", &record.to_string())]);
    let step = |args: serde_json::Value, login: &str| {
        node.run("desktop.step", json!({"args": args, "agent": "a", "login": login})).map(|d| d.result.to_string())
    };
    let typed = || std::fs::read_to_string(fake.dir.path().join("typed"));
    step(json!(["snapshot", "--app", "TextEdit"]), "shop").unwrap();

    let e = step(json!(["set-value", "@s1:e1", "{{PASSWORD}}"]), "shop").unwrap_err().to_string();
    assert!(e.contains("only into a password field"), "{e}");
    std::fs::write(fake.dir.path().join("secure"), "").unwrap();
    for (args, login, why) in [
        (json!(["type", "@s1:e1", "{{PASSWORD}}"]), "shop", "goes nowhere else"),
        (json!(["set-value", "@s1:e1", "x{{PASSWORD}}"]), "shop", "goes nowhere else"),
        (json!(["set-value", "@s1:e1", "{{PASSWORD}}", "--headed=x"]), "shop", "goes nowhere else"),
        (json!(["batch", "[{\"a\":\"{{PASSWORD}}\"}]"]), "shop", "goes nowhere else"),
        (json!(["set-value", "@s1:e1", "{{OTP}}"]), "shop", "it has {{EMAIL}}, {{PASSWORD}}"),
        (json!(["set-value", "@s1:e1", "{{PASSWORD}}"]), "other", "/desktop add other"),
        (json!(["set-value", "@s1:e1", "{{PASSWORD}}"]), "../x", "login is the name"),
    ] {
        let e = step(args.clone(), login).unwrap_err().to_string();
        assert!(e.contains(why), "{args}: {e}");
    }
    assert!(typed().is_err(), "nothing was typed");

    let out = step(json!(["set-value", "@s1:e1", "{{PASSWORD}}"]), "shop").unwrap();
    assert_eq!(typed().unwrap(), "hunter2 pass");
    assert!(out.contains("page shows ***") && !out.contains("hunter2"), "a page that shows it: {out}");
    let set = &fake.calls_of("set-value")[0];
    assert_eq!(set.flag("--only-on").as_deref(), Some("https://shop.example"));
    assert!(set.args.contains(&"--stdin".to_string()) && fake.calls_of("focus").len() == 1);
    let log = std::fs::read_to_string(fake.dir.path().join("calls.log")).unwrap();
    assert!(!log.contains("hunter2"), "never on a command line");
}
