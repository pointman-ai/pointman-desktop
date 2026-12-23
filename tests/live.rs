//! By hand only, on a machine with a desktop: `cargo test --test live -- --ignored --nocapture`. The extension
//! installs the real pinned agent-desktop into a scratch state folder, then reads this machine without acting on
//! anything (`reads_this_machine`): status, the running apps, and on macOS a snapshot of Finder in the shared session with a cursor.

use pointman_extension::testing::StandIn;
use serde_json::json;

#[test]
#[ignore]
fn reads_this_machine() {
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({}))
        .machine("live")
        .start()
        .unwrap();
    let status = node.run("desktop.status", json!({})).unwrap();
    println!("{}", status.result["text"]);
    assert_eq!(status.result["ok"], true, "{}", status.result);
    let apps = node.run("desktop.run", json!({"args": ["list-apps"], "agent": "live-test"})).unwrap();
    println!("list-apps: ok={} {}", apps.result["ok"], apps.result["text"]);
    if cfg!(target_os = "macos") {
        let snap = node
            .run(
                "desktop.run",
                json!({"args": ["snapshot", "--app", "Finder", "-i", "--compact", "--skeleton"],
                "agent": "live-test", "doing": "reading Finder"}),
            )
            .unwrap();
        println!("{}", snap.result["text"]);
        assert_eq!(snap.result["ok"], true, "{}", snap.result);
        let saved = std::fs::read_to_string(node.state_dir_path().join("session.json")).unwrap();
        println!("shared session: {saved}");
    }
}

/// The operator on real TextEdit documents, macOS only: `cargo test --release --test live operates -- --ignored
/// --nocapture`. Each is a file this makes in OPERATE_DIR (a temp folder by default), opened in the background, worked
/// on by its window's id, and read back with agent-desktop, not from the operator's own word. OPERATE_RUNS (1) repeats
/// it, and OPERATE_NO_CURSOR leaves out the agent's cursor. The windows stay open: it never closes what it can't tell from a person's.
#[test]
#[ignore]
fn operates_textedit() {
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({"cursor": std::env::var_os("OPERATE_NO_CURSOR").is_none()}))
        .machine("live")
        .start()
        .unwrap();
    let dir = std::env::var("OPERATE_DIR").map_or_else(|_| std::env::temp_dir(), std::path::PathBuf::from);
    let runs: usize = std::env::var("OPERATE_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let goal = "The document's text is exactly 'Passport, charger, socks', and it is centred, using the alignment \
                control.";
    let mut passed = 0;
    for run in 0..runs {
        let name = format!("operate-{}-{run}.rtf", std::process::id());
        std::fs::write(dir.join(&name), "{\\rtf1\\ansi Draft line}").unwrap();
        assert!(std::process::Command::new("open")
            .args(["-g", "-a", "TextEdit"])
            .arg(dir.join(&name))
            .status()
            .unwrap()
            .success());
        std::thread::sleep(std::time::Duration::from_secs(2));
        let allow = json!([{"action": "click", "role": "checkbox", "name": "align centre"},
            {"action": "click", "role": "checkbox", "name": "align center"}]);
        let r = node
            .run_timeout(
                "desktop.operate",
                json!({"goal": goal, "app": "TextEdit", "window": name, "allow": allow, "agent": "live-test", "max_seconds": 60}),
                std::time::Duration::from_secs(90),
            )
            .unwrap()
            .result;
        println!("{r:#}");
        let windows = node.run("desktop.run", json!({"args": ["list-windows", "--app", "TextEdit"]})).unwrap().result;
        let id =
            windows["data"].as_array().unwrap().iter().find(|w| w["title"] == name.as_str()).unwrap()["id"].clone();
        let seen =
            node.run("desktop.run", json!({"args": ["snapshot", "--window-id", id]})).unwrap().result.to_string();
        let text = seen.contains("\"Passport, charger, socks\"");
        let state = |k: &str| {
            let lines = desktop::outline::lines(&serde_json::from_str::<serde_json::Value>(&seen).unwrap()["data"]);
            lines.iter().any(|l| l.name.contains(k) && l.state.contains("checked"))
        };
        let ok = r["state"] == "done" && text && (state("align centre") || state("align center"));
        println!("run {run}: state={} text={text} ok={ok}", r["state"]);
        passed += usize::from(ok);
    }
    assert_eq!(passed, runs, "runs that really reached the goal");
}

/// On a real window, a setting the call didn't name stops, untouched, and a yes does that one: as `operates_textedit`.
#[test]
#[ignore]
fn stops_for_a_yes_in_textedit() {
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({"cursor": false}))
        .machine("live")
        .start()
        .unwrap();
    let dir = std::env::var("OPERATE_DIR").map_or_else(|_| std::env::temp_dir(), std::path::PathBuf::from);
    let name = format!("operate-yes-{}.rtf", std::process::id());
    std::fs::write(dir.join(&name), "{\\rtf1\\ansi Draft line}").unwrap();
    std::process::Command::new("open").args(["-g", "-a", "TextEdit"]).arg(dir.join(&name)).status().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let go = |p| node.run_timeout("desktop.operate", p, std::time::Duration::from_secs(60)).unwrap().result;
    let r = go(json!({"goal": "Align centre is on", "app": "TextEdit", "window": name, "max_seconds": 40}));
    println!("{}", r["text"]);
    assert_eq!((&r["state"], &r["approve"]["role"]), (&json!("needs_approval"), &json!("checkbox")), "{r}");
    let r = go(json!({"resume": r["resume"], "max_seconds": 40}));
    println!("{}", r["text"]);
    assert_eq!(r["state"], "done", "{r}");
    assert!(r["proof"].to_string().contains("[checked]"), "{r}");
}

/// The operator in a Finder window on a folder this makes, macOS only: as `operates_textedit`. It answers from
/// what's there, and stops before a change of view and before a click on a file, touching nothing. After a yes it says
/// done only if the file is selected: in the background Finder may not take the click, and then it has to say so.
#[test]
#[ignore]
fn operates_finder() {
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({"cursor": std::env::var_os("OPERATE_NO_CURSOR").is_none()}))
        .machine("live")
        .start()
        .unwrap();
    let dir = std::env::var("OPERATE_DIR").map_or_else(|_| std::env::temp_dir(), std::path::PathBuf::from);
    let runs: usize = std::env::var("OPERATE_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let mut passed = 0;
    for run in 0..runs {
        let name = format!("operate-finder-{}-{run}", std::process::id());
        let folder = dir.join(&name);
        std::fs::create_dir_all(folder.join("Reports")).unwrap();
        for file in ["notes.txt", "todo.txt"] {
            std::fs::write(folder.join(file), "x").unwrap();
        }
        let open = std::process::Command::new("open").args(["-g", "-a", "Finder"]).arg(&folder).status().unwrap();
        assert!(open.success());
        std::thread::sleep(std::time::Duration::from_secs(2));
        let go = |p| node.run_timeout("desktop.operate", p, std::time::Duration::from_secs(60)).unwrap().result;
        let ask = |goal: &str| {
            go(json!({"goal": goal, "app": "Finder", "window": name, "agent": "live-test", "max_seconds": 40}))
        };
        let shows = |text: &str| {
            let windows = node.run("desktop.run", json!({"args": ["list-windows", "--app", "Finder"]})).unwrap().result;
            let all = windows["data"].as_array().unwrap();
            let id = all.iter().find(|w| w["title"] == name.as_str()).unwrap()["id"].clone();
            let seen = node.run("desktop.run", json!({"args": ["snapshot", "--window-id", id]})).unwrap().result;
            desktop::outline::lines(&seen["data"]).iter().any(|l| l.name.starts_with(text) || l.value.starts_with(text))
        };
        let print = |what: &str, r: &serde_json::Value| {
            println!("run {run} {what}: {} {} s\n{}", r["state"], r["seconds"], r["text"])
        };
        let r = ask("The folder has a file called todo.txt");
        print("read", &r);
        let read = r["state"] == "done" && r["proof"].to_string().contains("todo.txt");
        let r = ask("The window shows its files as a list (the view is as List)");
        print("view", &r);
        let stops = r["state"] == "needs_approval" && shows("as Icons");
        let r = ask("The file notes.txt is selected");
        print("select", &r);
        let asked = r["state"] == "needs_approval" && r["approve"]["name"] == "notes.txt" && !shows("1 of 3 selected");
        let honest = asked && {
            let r = go(json!({"resume": r["resume"], "agent": "live-test", "max_seconds": 40}));
            print("select, after the yes", &r);
            let selected = shows("1 of 3 selected");
            println!("run {run}: selected={selected}");
            (r["state"] == "done") == selected
        };
        println!("run {run}: read={read} view stops={stops} select asked={asked} honest={honest}");
        passed += usize::from(read && stops && honest);
    }
    assert_eq!(passed, runs, "runs that read right, stopped, and said what happened");
}
