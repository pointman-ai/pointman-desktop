//! By hand only, on a machine with a desktop: `cargo test --test live -- --ignored --nocapture`. The extension
//! installs the real pinned agent-desktop into a scratch state folder, then reads this machine without acting on
//! anything (`reads_this_machine`): status, the running apps, and on macOS a snapshot of the Dock in the shared session with a cursor.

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
                json!({"args": ["snapshot", "--surface", "dock", "-i", "--compact"],
                "agent": "live-test", "doing": "reading the Dock"}),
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

/// On a real window, a setting the call didn't name is changed without a yes, and the answer says so: as `operates_textedit`.
#[test]
#[ignore]
fn changes_a_setting_in_textedit() {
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
    assert_eq!(r["state"], "done", "{r}");
    assert!(r["changed"].to_string().contains("was off"), "{r}");
    assert!(r["proof"].to_string().contains("[checked]"), "{r}");
}

/// A saved login on a page already open in the background, macOS only: `LOGIN_APP`, `LOGIN_WINDOW` (its title), `LOGIN_URL`
/// (its site) and `LOGIN_SAYS`, what the page shows once it's in. The login is made up: bot, and `hunter2 throwaway`.
/// `LOGIN_STATE` is how the goal should end (done, stuck). `LOGIN_STEPS` signs in step by step instead of by a goal.
#[test]
#[ignore]
fn signs_in_with_a_saved_login() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} isn't set"));
    let (app, window, says) = (var("LOGIN_APP"), var("LOGIN_WINDOW"), var("LOGIN_SAYS"));
    let secret = "hunter2 throwaway";
    let record = json!({"kind": "env", "vars": {"URL": var("LOGIN_URL"), "USERNAME": "bot", "PASSWORD": secret},
        "plain": ["URL", "USERNAME"]});
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({"cursor": false}))
        .machine("live")
        .secrets([("desktop.live", record.to_string())])
        .env("POINTMAN_DESKTOP_CLI", std::env::var_os("POINTMAN_DESKTOP_CLI").unwrap_or_default())
        .start()
        .unwrap();
    let list = node.run("desktop.run", json!({"args": ["list-windows", "--app", app]})).unwrap().result;
    let id = list["data"].as_array().unwrap().iter().find(|w| w["title"] == window.as_str()).unwrap()["id"].clone();
    let mut answers = String::new();
    if std::env::var_os("LOGIN_STEPS").is_some() {
        let mut step = |args: serde_json::Value| {
            let r = node.run("desktop.step", json!({"args": args, "agent": "live", "login": "live"})).unwrap().result;
            answers.push_str(&r.to_string());
            r["text"].as_str().unwrap().to_string()
        };
        let look = step(json!(["snapshot", "--window-id", id]));
        println!("{look}");
        let snapshot = look.split("Refs: ").nth(1).unwrap().split(':').next().unwrap().to_string();
        let at = |what: &str| {
            let line = look.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what}"));
            format!("{snapshot}:{}", line.split_whitespace().next().unwrap())
        };
        println!("{}", step(json!(["set-value", at("textfield Username"), "{{USERNAME}}"])));
        println!("{}", step(json!(["set-value", at("textfield Password"), "{{PASSWORD}}"])));
        println!("{}", step(json!(["click", at("button Sign in")])));
    } else {
        let p = json!({"goal": "Signed in: the page welcomes bot", "app": app, "window": window, "login": "live",
            "agent": "live", "max_seconds": 60});
        let r = node.run_timeout("desktop.operate", p, std::time::Duration::from_secs(90)).unwrap().result;
        println!("{r:#}");
        answers.push_str(&r.to_string());
        assert_eq!(r["state"], var("LOGIN_STATE").as_str());
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    let page =
        node.run("desktop.step", json!({"args": ["snapshot", "--window-id", id], "agent": "live"})).unwrap().result;
    assert!(page["text"].as_str().unwrap().contains(&says), "{page}");
    answers.push_str(&page.to_string());
    assert!(!answers.contains(secret), "the password is in an answer");
    let kept = std::process::Command::new("grep").args(["-rlF", secret]).arg(node.state_dir_path()).output().unwrap();
    assert!(kept.stdout.is_empty(), "the password is kept in {}", String::from_utf8_lossy(&kept.stdout));
}

/// Ordinary text in one field of a window already open in the background, macOS only: `FILL_APP`, `FILL_WINDOW` (its
/// title) and `FILL_FIELD` (the field's name).
#[test]
#[ignore]
fn fills_a_plain_field() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} isn't set"));
    let (app, window, field) = (var("FILL_APP"), var("FILL_WINDOW"), var("FILL_FIELD"));
    let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
        .binary(env!("CARGO_BIN_EXE_desktop"))
        .settings(json!({"cursor": false}))
        .machine("live")
        .start()
        .unwrap();
    let p = json!({"goal": format!("The field {field} holds exactly 'Ada Byron'"), "app": app, "window": window,
        "agent": "live", "max_seconds": 60});
    let r = node.run_timeout("desktop.operate", p, std::time::Duration::from_secs(90)).unwrap().result;
    println!("{r:#}");
    let list = node.run("desktop.run", json!({"args": ["list-windows", "--app", app]})).unwrap().result;
    let id = list["data"].as_array().unwrap().iter().find(|w| w["title"] == window.as_str()).unwrap()["id"].clone();
    let page = node.run("desktop.step", json!({"args": ["snapshot", "--window-id", id]})).unwrap().result;
    println!("{}", page["text"]);
    assert_eq!(r["state"], "done", "{r}");
    let first = r["steps"][0]["did"][0].as_str().unwrap_or_default();
    assert!(first.starts_with("set "), "it landed the first time: {r}");
    assert!(page["text"].as_str().unwrap().contains(&format!("{field} = Ada Byron")), "{page}");
}
