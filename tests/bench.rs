//! By hand only, on a Mac with a desktop: how long each step of everyday tasks takes, from the node's side of the
//! extension (its command in, its answer out), and how many bytes come back.
//!
//!   cargo test --test bench -- --ignored --nocapture
//!
//! BENCH_BINARY times these builds of the extension (paths, comma separated: main's beside this one's), taking turns
//! so they meet the same load; this one when unset. BENCH_RUNS is how often each task runs (5). BENCH_APPS adds a
//! snapshot of each of these open apps, read only ("Slack,System Settings"). The board's own part (create_job, the
//! node, a picture's upload) isn't here: the node's log has it, as `command N (desktop.run) done in`.
//!
//! It acts only on a TextEdit document and a Finder window it opens on a temp folder, and closes both. It skips
//! the menu while TextEdit has another window: File > Save goes to whichever document is in front.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use pointman_extension::testing::StandIn;
use serde_json::{json, Value};

struct Bench {
    node: StandIn,
    /// Each step's times in ms, the most bytes it answered, and how often it failed (a capture that timed out).
    steps: BTreeMap<String, (Vec<f64>, usize, usize)>,
    /// Each task's times in ms, end to end.
    tasks: BTreeMap<String, Vec<f64>>,
}

impl Bench {
    /// One step as an agent sends it: what it's doing changes every time, as it does in real use.
    fn step(&mut self, name: &str, args: &[&str]) -> Value {
        let doing = format!("{name} {}", self.steps.get(name).map_or(0, |s| s.0.len()));
        let at = Instant::now();
        let done = self
            .node
            .run("desktop.run", json!({"args": args, "agent": "bench", "doing": doing}))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let ms = at.elapsed().as_secs_f64() * 1000.0;
        let s = self.steps.entry(name.into()).or_default();
        s.0.push(ms);
        s.1 = s.1.max(done.result.to_string().len());
        if done.result["ok"] != true {
            s.2 += 1;
            println!("{name} failed: {}", done.result["text"]);
        }
        done.result
    }

    /// A snapshot of `window`, and the ref in it of the first `roles` whose name holds `name`.
    fn look(&mut self, app: &str, window: &str, roles: &[&str], name: &str) -> String {
        let args = ["snapshot", "--app", app, "--window-id", window, "-i", "--compact"];
        let snap = self.step(&format!("snapshot {app}"), &args);
        find(&snap, roles, name).unwrap_or_else(|| panic!("no {name} {roles:?} in {app}: {snap}"))
    }

    fn task(&mut self, name: &str, f: impl FnOnce(&mut Bench)) {
        let at = Instant::now();
        f(self);
        self.tasks.entry(name.into()).or_default().push(at.elapsed().as_secs_f64() * 1000.0);
    }
}

fn windows(node: &StandIn, app: &str) -> Vec<String> {
    let r = node.run("desktop.run", json!({"args": ["list-windows", "--app", app]})).unwrap().result;
    let ids = |v: &Vec<Value>| v.iter().filter_map(|w| w["id"].as_str().map(String::from)).collect();
    r["data"].as_array().map(ids).unwrap_or_default()
}

/// Opens `path` in `app` behind what's in front, and answers its new window.
fn open(node: &StandIn, app: &str, path: &std::path::Path) -> String {
    let before = windows(node, app);
    assert!(std::process::Command::new("open").args(["-g", "-a", app]).arg(path).status().unwrap().success());
    let by = Instant::now() + Duration::from_secs(20);
    while Instant::now() < by {
        std::thread::sleep(Duration::from_millis(300));
        if let Some(new) = windows(node, app).into_iter().find(|w| !before.contains(w)) {
            return new;
        }
    }
    panic!("{app} didn't open {}", path.display())
}

/// The ref of the first element whose role is one of `roles` and whose name holds `name`.
fn find(v: &Value, roles: &[&str], name: &str) -> Option<String> {
    let hit = v["role"].as_str().is_some_and(|r| roles.contains(&r))
        && v["name"].as_str().unwrap_or_default().to_lowercase().contains(name);
    if let Some(r) = v["ref_id"].as_str().filter(|_| hit) {
        return Some(r.into());
    }
    match v {
        Value::Array(a) => a.iter().find_map(|v| find(v, roles, name)),
        Value::Object(o) => o.values().find_map(|v| find(v, roles, name)),
        _ => None,
    }
}

#[test]
#[ignore]
fn everyday_tasks() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let setting = |name: &str| std::env::var(name).unwrap_or_default();
    let list = |name: &str| setting(name).split(',').filter(|v| !v.is_empty()).map(String::from).collect::<Vec<_>>();
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(5);
    let mut binaries = list("BENCH_BINARY");
    if binaries.is_empty() {
        binaries.push(env!("CARGO_BIN_EXE_desktop").into());
    }
    let apps = list("BENCH_APPS");

    let mut benches: Vec<Bench> = binaries
        .iter()
        .map(|binary| {
            let node = StandIn::new(env!("CARGO_MANIFEST_DIR"))
                .binary(binary)
                .settings(json!({}))
                .machine("bench")
                .start()
                .unwrap();
            // the first call installs agent-desktop: not part of any step
            node.run_timeout("desktop.status", json!({}), Duration::from_secs(120)).unwrap();
            Bench { node, steps: BTreeMap::new(), tasks: BTreeMap::new() }
        })
        .collect();

    let dir = tempfile::Builder::new().prefix("pointman-bench-").tempdir().unwrap();
    let doc = dir.path().join("bench.rtf");
    std::fs::write(&doc, r"{\rtf1\ansi bench\par}").unwrap();
    let text = open(&benches[0].node, "TextEdit", &doc);
    let folder = open(&benches[0].node, "Finder", dir.path());

    for _ in 0..runs {
        for b in &mut benches {
            b.task("find a window", |b| {
                b.step("list-apps", &["list-apps"]);
                b.step("list-windows", &["list-windows"]);
            });
            b.task("type a line", |b| {
                let field = b.look("TextEdit", &text, &["textfield", "textarea"], "");
                b.step("type", &["type", &field, "x"]);
            });
            b.task("press a button", |b| {
                let bold = b.look("TextEdit", &text, &["checkbox"], "bold");
                b.step("click", &["click", &bold]);
            });
            if windows(&b.node, "TextEdit").len() > 1 {
                println!("TextEdit has another window: not saving from the menu");
            } else {
                b.task("save from the menu", |b| {
                    let menus = ["snapshot", "--app", "TextEdit", "--surface", "menubar", "-i", "--compact"];
                    let snap = b.step("snapshot menubar", &menus);
                    let save = find(&snap, &["menuitem"], "save").expect("File > Save");
                    b.step("click menu item", &["click", &save]);
                });
            }
            b.task("read a folder", |b| {
                b.look("Finder", &folder, &["cell", "textfield", "statictext", "image", "row", "button"], "");
            });
            b.task("take a picture", |b| {
                b.step("screenshot", &["screenshot", "--app", "TextEdit", "--window-id", &text]);
            });
            for app in &apps {
                b.task(&format!("read {app}"), |b| {
                    b.step(&format!("snapshot {app}"), &["snapshot", "--app", app, "-i", "--compact"]);
                });
            }
        }
    }
    for (app, window) in [("TextEdit", &text), ("Finder", &folder)] {
        let close = benches[0].look(app, window, &["button"], "close");
        benches[0].step("close", &["click", &close]);
    }

    println!("{:24} {:>8} {:>8} {:>8} {:>8}", "step", "first ms", "p50 ms", "max ms", "bytes");
    let line = |name: &str, all: &[f64], bytes: Option<usize>| {
        let mut v = all.to_vec();
        v.sort_by(f64::total_cmp);
        let bytes = bytes.map_or(String::new(), |n| n.to_string());
        println!("{name:24} {:>8.0} {:>8.0} {:>8.0} {bytes:>8}", all[0], v[v.len() / 2], v[v.len() - 1]);
    };
    for (binary, b) in binaries.iter().zip(&benches) {
        println!("--- {binary}, {runs} runs each");
        for (name, (all, bytes, failed)) in &b.steps {
            let name = if *failed > 0 { format!("{name} ({failed} failed)") } else { name.clone() };
            line(&name, all, Some(*bytes));
        }
        println!("  tasks");
        for (name, all) in &b.tasks {
            line(name, all, None);
        }
    }
}
