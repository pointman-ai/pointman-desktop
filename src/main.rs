//! The extension's process: the node starts it (`bin/desktop`, from the extension's folder) and talks to it over
//! stdin and stdout (the SDK handles that). Log with `h.log(…)`: stdout is the node's.
//!
//! `desktop.run` runs one agent-desktop command on this machine for an agent anywhere (create_job with
//! `machine`). Every call shares one agent-desktop session here, made with a cursor for each agent (macOS), so a
//! person watching the screen pane sees whose cursor acts and where. Each call runs on a thread of its own (no
//! lane), and can be cancelled: the CLI is killed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use desktop::cli::{self, Call};
use desktop::kept::{self, Keeper, Kept, View};
use desktop::login::{self, Login};
use desktop::looks::{self, Looks, Now};
use desktop::operator::{self, Claude, End, Goal, Mind};
use desktop::script;
use desktop::{gate, install, outline, session};
use pointman_extension::protocol::output_request::Role;
use pointman_extension::protocol::{HealthCheckRequest, HealthCheckResponse, HealthFixRequest, HealthFixResponse};
use pointman_extension::v1::health::part::State;
use pointman_extension::v1::health::{Action, Part};
use pointman_extension::{Extension, Handle, Job};
use serde_json::{json, Value};

/// A call nobody gave a deadline: most take a second or two; `wait` and slow apps take longer.
const DEFAULT_TIMEOUT: u64 = 60;
const MAX_TIMEOUT: u64 = 600;
/// The extension's own calls (sessions, cursors, health).
const QUICK: Duration = Duration::from_secs(30);
/// The shared session starts again after this: its refs are long stale, and its files are cleared.
const SESSION_DAYS: u64 = 1;
/// Health reads permissions at most this often.
const HEALTH_KEPT: Duration = Duration::from_secs(60);
/// An answer bigger than this goes back as a file, with the envelope's small parts.
const ANSWER_MAX: usize = 512 * 1024;
/// A step's answer, in characters, unless it asks for more.
const STEP_MAX: u64 = 3600;
/// After an action that shows nothing yet, the window is looked at again this many times, this far apart.
const LOOKS: usize = 3;
const SETTLE: Duration = Duration::from_millis(250);
/// What an action did shows in its window a moment after it's done.
const LANDS: Duration = Duration::from_millis(100);
/// How each agent's cursor moves: it folds into a dot and darts to its target, and no action waits for it.
const CURSOR_MOTION: [&str; 2] = ["--dot-dash", "--no-wait"];

/// An operator's limits, unless its call says; the most seconds is under the node's own 600 for a tool.
const OPERATE_STEPS: u64 = 25;
const OPERATE_SECONDS: u64 = 120;
const OPERATE_MAX: u64 = 540;
/// How long a paused operator waits for its yes, and how many wait.
const PAUSED_FOR: Duration = Duration::from_secs(3600);
const PAUSED_MAX: usize = 32;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Default)]
struct Shared {
    /// The session every call runs in, and when it started.
    id: Option<String>,
    started: u64,
    /// Each agent's cursor label, as last set in that session.
    cursors: HashMap<String, String>,
}

/// An operator that stopped for a yes.
struct Paused {
    at: Instant,
    agent: String,
    /// Without its login, which is read from the vault again.
    goal: Goal,
    login: Option<String>,
    /// The call it began with, for the steps that are kept.
    run: String,
    pending: gate::Pending,
}

struct Ext {
    h: Handle,
    /// The last install's error; held while one runs.
    installing: Mutex<Option<String>>,
    session: Mutex<Shared>,
    looks: Mutex<Looks>,
    paused: Mutex<HashMap<String, Paused>>,
    health: Mutex<Option<(Instant, Result<Value, String>)>>,
    keeper: OnceLock<Keeper>,
}

impl Ext {
    /// Whether this machine's person has steps kept.
    fn keeps(&self) -> bool {
        self.setting("keep_steps", false)
    }

    fn keep(&self, run: kept::Run) {
        let start = || {
            let h = self.h.clone();
            Keeper::start(self.state().join("steps"), kept::MOST, move |why| h.log(why))
        };
        self.keeper.get_or_init(start).keep(run);
    }

    fn state(&self) -> PathBuf {
        let s = self.h.state_dir();
        if s.is_absolute() {
            s
        } else {
            std::env::current_dir().map(|d| d.join(&s)).unwrap_or(s)
        }
    }

    fn setting(&self, name: &str, default: bool) -> bool {
        self.h.settings()[name].as_bool().unwrap_or(default)
    }

    /// The CLI: the pinned release, installed now if it isn't yet. POINTMAN_DESKTOP_CLI points the tests at a fake.
    fn cli(&self) -> anyhow::Result<PathBuf> {
        if let Some(p) = std::env::var_os("POINTMAN_DESKTOP_CLI").filter(|p| !p.is_empty()) {
            return Ok(PathBuf::from(p));
        }
        if let Some(why) = session::no_loader() {
            bail!(why);
        }
        let state = self.state();
        if let Some(p) = install::installed(&state) {
            return Ok(p);
        }
        let mut last = lock(&self.installing);
        if let Some(p) = install::installed(&state) {
            return Ok(p);
        }
        let releases = std::env::var("POINTMAN_DESKTOP_RELEASES").unwrap_or_else(|_| install::RELEASES.to_string());
        match install::install(&state, &releases) {
            Ok(p) => {
                *last = None;
                self.h.log(format!("installed agent-desktop {} at {}", install::VERSION, p.display()));
                Ok(p)
            }
            Err(e) => {
                *last = Some(format!("{e:#}"));
                Err(e.context(format!("installing agent-desktop {}", install::VERSION)))
            }
        }
    }

    /// agent-desktop's own state (snapshots' refs, sessions): in the extension's folder, private, as it requires.
    fn home(&self) -> anyhow::Result<PathBuf> {
        let home = self.state().join("home");
        std::fs::create_dir_all(&home).with_context(|| format!("making {}", home.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(home)
    }

    fn env(&self, home: &Path) -> Vec<(String, String)> {
        let mut env = vec![("AGENT_DESKTOP_HOME".to_string(), home.to_string_lossy().to_string())];
        env.extend(session::env());
        env
    }

    /// One of the extension's own calls, in its scratch folder, read as an envelope.
    fn quick(&self, bin: &Path, home: &Path, argv: &[&str]) -> anyhow::Result<Value> {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let env = self.env(home);
        let call = Call {
            bin,
            argv: &argv,
            env: &env,
            unset: session::unset(),
            input: None,
            cwd: home,
            timeout: QUICK,
            ahead: false,
        };
        cli::envelope(&cli::run(&call, &|| false)?)
    }

    /// The session every call shares, with a cursor for each agent: started when there's none, or the day's is
    /// over. Only where a cursor can be drawn (macOS) and the `cursor` setting is on; elsewhere, none.
    fn shared_session(&self, bin: &Path, home: &Path) -> Option<String> {
        if !cfg!(target_os = "macos") || !self.setting("cursor", true) {
            return None;
        }
        let mut s = lock(&self.session);
        if s.id.is_none() {
            // the last process's, if it's still today's
            if let Ok(saved) = std::fs::read_to_string(self.state().join("session.json")) {
                let v: Value = serde_json::from_str(&saved).unwrap_or_default();
                if let (Some(id), Some(at)) = (v["id"].as_str(), v["started"].as_u64()) {
                    s.id = Some(id.to_string());
                    // another version's cursors are still drawn by it, and don't take this one's motion
                    s.started = if v["version"] == install::VERSION { at } else { 0 };
                }
            }
        }
        if s.id.is_some() && now().saturating_sub(s.started) < SESSION_DAYS * 86_400 {
            return s.id.clone();
        }
        if let Some(old) = s.id.take() {
            let _ = self.quick(bin, home, &["session", "end", &old]);
            let _ = self.quick(bin, home, &["session", "gc", "--ended"]);
        }
        s.cursors.clear();
        let started = self.quick(
            bin,
            home,
            &["session", "start", "--name", "pointman", "--no-trace", "--cursor", "--multi-agent"],
        );
        match started.as_ref().ok().and_then(|v| v["data"]["session_id"].as_str()) {
            Some(id) => {
                s.id = Some(id.to_string());
                s.started = now();
                let saved = json!({"id": id, "started": s.started, "version": install::VERSION}).to_string();
                let _ = std::fs::write(self.state().join("session.json"), saved);
                s.id.clone()
            }
            None => {
                self.h.log(format!("couldn't start the shared session: {started:?}"));
                None
            }
        }
    }

    fn forget_session(&self) {
        let mut s = lock(&self.session);
        s.id = None;
        s.cursors.clear();
        let _ = std::fs::remove_file(self.state().join("session.json"));
    }

    /// The agent's cursor, labelled with its handle and what it's doing: set when it's new or the label changed.
    fn cursor(&self, bin: &Path, home: &Path, id: &str, agent: &str, label: &str) {
        if lock(&self.session).cursors.get(agent).map(String::as_str) == Some(label) {
            return;
        }
        let mut argv = vec!["--session", id, "--agent-id", agent, "cursor-overlay", "enable", "--label", label];
        argv.extend(CURSOR_MOTION);
        let set = self.quick(bin, home, &argv);
        match set {
            Ok(v) if v["ok"] == true => {
                lock(&self.session).cursors.insert(agent.to_string(), label.to_string());
            }
            other => self.h.log(format!("couldn't set {agent}'s cursor: {other:?}")),
        }
    }
}

fn strings(v: &Value, name: &str) -> anyhow::Result<Vec<String>> {
    let Some(list) = v.as_array() else {
        bail!("{name} is the words after `agent-desktop`, as a list: [\"snapshot\", \"--app\", \"TextEdit\", \"-i\"]")
    };
    list.iter()
        .map(|a| a.as_str().map(String::from).context(format!("{name} has something that isn't a word")))
        .collect()
}

/// What an agent asked for, checked: physical input only where this machine's person allows it.
struct Asked {
    args: Vec<String>,
    headed: bool,
    agent: String,
    label: String,
    timeout: Duration,
    login: Option<Login>,
}

fn asked(x: &Ext, job: &Job) -> anyhow::Result<Asked> {
    let args = strings(&job.params["args"], "args")?;
    if args.is_empty() {
        bail!("args is empty: the words after `agent-desktop`, [\"snapshot\", \"--app\", \"TextEdit\", \"-i\"]");
    }
    let headed = job.params["headed"].as_bool().unwrap_or(false);
    if (headed || args.iter().any(|a| a == "--headed")) && !x.setting("headed", false) {
        bail!(
            "Physical input is off on {} (the Desktop extension's \"Physical input\" setting): act on refs without \
             headed, or ask this machine's person to turn it on.",
            x.h.machine()
        );
    }
    let agent = cli::agent_id(job.params["agent"].as_str());
    let mut looks = lock(&x.looks);
    looks.open(&x.h.machine(), x.state().join("last-look"));
    looks.whole = x.keeps();
    let args = looks.full(&agent, &args);
    drop(looks);
    let label = cli::label(&agent, job.params["doing"].as_str());
    let timeout = Duration::from_secs(job.params["timeout"].as_u64().unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT));
    Ok(Asked { args, headed, agent, label, timeout, login: None })
}

/// The saved login `label`, from the vault.
fn saved(x: &Ext, label: &str) -> anyhow::Result<Login> {
    let record = x.h.secret(&login::item(label)?).map_err(|_| {
        anyhow::anyhow!("there's no saved login called {label}: ask your person to add it with `/desktop add {label}`")
    })?;
    Login::parse(label, &record)
}

/// One agent-desktop command in the shared session, as the agent's cursor: its envelope.
fn call(x: &Ext, job: &Job, asked: &Asked, args: &[String]) -> anyhow::Result<Value> {
    call_with(x, job, asked, args, None)
}

/// `call` with `input` on its stdin. With a login, nothing it answers has a hidden value, whatever a page shows.
fn call_with(x: &Ext, job: &Job, asked: &Asked, args: &[String], input: Option<&str>) -> anyhow::Result<Value> {
    let Some(login) = &asked.login else { return envelope(x, job, asked, args, input) };
    match envelope(x, job, asked, args, input) {
        Ok(mut env) => {
            login.scrub(&mut env);
            Ok(env)
        }
        Err(e) if e.is::<pointman_extension::Cancelled>() => Err(e),
        Err(e) => bail!("{}", login.scrubbed(&format!("{e:#}"))),
    }
}

/// Types the login's `name` into the field `at`, only while its page is on the login's site.
fn fill(x: &Ext, job: &Job, asked: &Asked, at: &str, name: &str) -> anyhow::Result<Value> {
    let login = asked.login.as_ref().context("no login was given")?;
    let value = login
        .value(name)
        .with_context(|| format!("the login {} has no {name}: it has {}", login.label, login.tokens()))?;
    // Safari may leave a field empty that isn't focused
    let focused = call(x, job, asked, &["focus", at].map(String::from))?;
    if focused["ok"] != true {
        return Ok(focused);
    }
    let args = ["set-value", at, "--only-on", &login.site, "--stdin"].map(String::from);
    call_with(x, job, asked, &args, Some(value))
}

/// A step with a login: its `{{NAME}}` is the whole text of a `set-value`, and nowhere else.
fn step_fill(x: &Ext, job: &Job, asked: &Asked) -> anyhow::Result<Option<Value>> {
    let Some(login) = &asked.login else { return Ok(None) };
    let [verb, at, text] = asked.args.as_slice() else {
        if asked.args.iter().any(|a| a.contains("{{")) {
            bail!("{LOGIN_STEP}");
        }
        return Ok(None);
    };
    if !asked.args.iter().any(|a| a.contains("{{")) {
        return Ok(None);
    }
    let Some(name) = login::named(text).filter(|_| verb == "set-value" && at.starts_with('@')) else {
        bail!("{LOGIN_STEP}");
    };
    if login.hidden(name) {
        let states = call(x, job, asked, &["get", at, "--property", "states"].map(String::from))?;
        if states["ok"] != true {
            return Ok(Some(states));
        }
        let secure = states["data"]["value"].as_array().is_some_and(|s| s.iter().any(|s| s == "secure"));
        if !secure {
            bail!("nothing was typed: {name} is hidden, so it goes only into a password field, and {at} isn't one");
        }
    }
    fill(x, job, asked, at, name).map(Some)
}

const LOGIN_STEP: &str = "with a login, {{NAME}} is all of the text in [\"set-value\", \"<ref>\", \"{{PASSWORD}}\"], and goes nowhere else: nothing was done";

fn envelope(x: &Ext, job: &Job, asked: &Asked, args: &[String], input: Option<&str>) -> anyhow::Result<Value> {
    let bin = x.cli()?;
    let home = x.home()?;
    let mut tries = 0;
    loop {
        tries += 1;
        let shared = if cli::scoped(args) { None } else { x.shared_session(&bin, &home) };
        let mut argv = Vec::new();
        if let Some(id) = &shared {
            if !cli::reads(args) {
                x.cursor(&bin, &home, id, &asked.agent, &asked.label);
            }
            argv.extend(["--session".to_string(), id.clone(), "--agent-id".to_string(), asked.agent.clone()]);
        }
        if asked.headed && !args.iter().any(|a| a == "--headed") {
            argv.push("--headed".to_string());
        }
        // its answer comes when the action is done; it goes on giving the focus back to the person behind it
        let headed = asked.headed || args.iter().any(|a| a == "--headed");
        let ahead = !(cli::reads(args) || cli::scoped(args) || headed);
        if ahead {
            argv.push("--answer-first".to_string());
        }
        argv.extend(args.iter().cloned());
        let vars = x.env(&home);
        let call = Call {
            bin: &bin,
            argv: &argv,
            env: &vars,
            unset: session::unset(),
            input,
            cwd: &job.work,
            timeout: asked.timeout,
            ahead,
        };
        let ran = cli::run(&call, &|| job.cancelled())?;
        if ran.cancelled {
            bail!(pointman_extension::Cancelled);
        }
        let env = cli::envelope(&ran)?;
        if shared.is_some() && cli::session_ended(&env) && tries == 1 {
            x.forget_session();
            continue;
        }
        return Ok(env);
    }
}

/// `call`, and what it made posted: a screenshot's picture, and any file it wrote where it ran (a trace path).
fn call_and_post(x: &Ext, job: &Job, asked: &Asked) -> anyhow::Result<(Value, Option<PathBuf>)> {
    job.progress(None, "agent-desktop");
    std::fs::create_dir_all(&job.work).with_context(|| format!("making {}", job.work.display()))?;
    let before = files_in(&job.work);
    let mut env = call(x, job, asked, &asked.args)?;
    let shot = cli::take_screenshot(&mut env, &job.work, &job.id)?;
    for f in files_in(&job.work).iter().filter(|f| !before.contains(f)) {
        let image = matches!(ext(f).as_str(), "png" | "jpg" | "jpeg");
        job.output(f, if image { "image" } else { "document" }, Role::Main, json!({"file": name_of(f)}));
    }
    Ok((env, shot))
}

/// The actions `asked` is, each with the look its ref came from, to keep: none when it only reads, or steps aren't kept.
fn acts(x: &Ext, job: &Job, asked: &Asked) -> Vec<Kept> {
    if !x.keeps() {
        return Vec::new();
    }
    let looks = lock(&x.looks);
    let of = |command: &str, at: Option<&str>, typed: Vec<&str>| Kept {
        want: job.params["doing"].as_str().map(String::from),
        by: "agent",
        agent: asked.agent.clone(),
        verb: if command == "set-value" { "set" } else { command }.into(),
        pick: at.map(String::from),
        typed: typed.into_iter().map(String::from).collect(),
        at: Some(SystemTime::now()),
        view: looks.raw(&asked.agent, &asked.args, at).map_or(View::Unknown, View::Raw),
        ..Default::default()
    };
    let mut words = asked.args.iter().skip_while(|a| a.starts_with("--"));
    let Some(command) = words.next().filter(|c| looks::ACTS.contains(&c.as_str())) else { return Vec::new() };
    if command == "batch" {
        let all: Value = words.find_map(|a| serde_json::from_str(a).ok()).unwrap_or_default();
        // all of them, so each is beside its own result
        let one = |s: &Value| {
            let a = &s["args"];
            let command = s["command"].as_str().unwrap_or_default();
            let keys = if looks::TYPES.contains(&command) { &["value", "text"][..] } else { &[] };
            let typed = keys.iter().filter_map(|k| a[*k].as_str()).collect();
            of(command, a["ref_id"].as_str(), typed)
        };
        return all.as_array().into_iter().flatten().map(one).collect();
    }
    let refs = looks::refs(&asked.args);
    let at = refs.first().map(String::as_str);
    let words: Vec<&str> = words.map(String::as_str).collect();
    let typed = if looks::TYPES.contains(&command.as_str()) { looks::typed(&words, at) } else { Vec::new() };
    vec![of(command, at, typed)]
}

/// Keeps them, with what `env` says came of each: None when the call failed, so nobody knows.
fn keep_acts(x: &Ext, job: &Job, asked: &Asked, mut all: Vec<Kept>, env: Option<&Value>) {
    if all.is_empty() {
        return;
    }
    let result = |env: &Value| match env["data"]["disposition"]["delivery"].as_str() {
        Some("delivered_verified") if env["ok"] == true => "worked",
        _ if env["ok"] != true && env["error"]["disposition"]["delivery"] == "not_delivered" => "refused",
        _ => "unknown",
    };
    let batch = env.and_then(|e| e["data"]["results"].as_array());
    if let Some(each) = batch {
        // it stops at an error: what comes after wasn't done
        all.truncate(each.len());
        all.iter_mut().zip(each).for_each(|(k, env)| k.result = result(env));
    } else {
        all.iter_mut().for_each(|k| k.result = env.map_or("unknown", result));
    }
    all.retain(|k| looks::ACTS.contains(&k.verb.as_str()) || k.verb == "set");
    let secrets = asked.login.as_ref().map(Login::secrets).unwrap_or_default();
    x.keep(kept::Run { id: job.id.clone(), run: job.id.clone(), all, secrets, ..Default::default() });
}

/// desktop.run: one agent-desktop command, its envelope back, a screenshot or a file it wrote posted.
fn run(x: &Ext, job: &Job) -> anyhow::Result<Value> {
    let asked = asked(x, job)?;
    let acts = acts(x, job, &asked);
    lock(&x.looks).acting(&asked.agent, &asked.args);
    let ran = call_and_post(x, job, &asked);
    keep_acts(x, job, &asked, acts, ran.as_ref().ok().map(|(env, _)| env));
    let (mut answer, shot) = ran?;
    // a ref from here may be used in a step
    lock(&x.looks).keep(&asked.agent, &asked.args, &answer["data"], true);
    let text = cli::summary(&answer);
    let size = answer.to_string().len();
    if size > ANSWER_MAX {
        let name = format!("{}-{}.json", file_stem(answer["command"].as_str().unwrap_or_default()), job.id);
        let path = job.work.join(&name);
        std::fs::write(&path, serde_json::to_vec_pretty(&answer)?)?;
        job.output(&path, "document", Role::Main, json!({"file": name}));
        answer["data"] = json!({"file": name, "bytes": size, "note": "Too big to answer inline, so it's posted as a \
            file. Narrow it: snapshot -i --compact, --skeleton, then --root <ref>; or find."});
    }
    answer["text"] = Value::String(match shot {
        Some(p) => format!("{text}: posted {}", name_of(&p)),
        None => text,
    });
    answer["machine"] = Value::String(x.h.machine());
    Ok(answer)
}

/// desktop.step, the `desktop_run` tool: the same command, answered as short text (the node gives a tool's agent only
/// the result's `text`), with the error's code and disposition to branch on. An action's answer has what it changed.
fn step(x: &Ext, job: &Job) -> anyhow::Result<Value> {
    let max = job.params["max"].as_u64().unwrap_or(STEP_MAX) as usize;
    let mut asked = asked(x, job)?;
    asked.login = job.params["login"].as_str().map(|l| saved(x, l)).transpose()?;
    let env = match newest_refs(x, job, &mut asked)? {
        Some(refused) => {
            keep_acts(x, job, &asked, acts(x, job, &asked), Some(&refused));
            refused
        }
        None => {
            let acts = acts(x, job, &asked);
            lock(&x.looks).acting(&asked.agent, &asked.args);
            let ran = match step_fill(x, job, &asked) {
                Ok(None) => call_and_post(x, job, &asked).map(|(env, _)| env),
                filled => filled.map(Option::unwrap_or_default),
            };
            keep_acts(x, job, &asked, acts, ran.as_ref().ok());
            ran?
        }
    };
    let mut text = outline::answer(&env, max);
    if looks::wanted(&env) {
        if let Some(seen) = look_after(x, job, &asked, &env, max)? {
            text = format!("{text}\n{seen}");
        }
    }
    let mut looks = lock(&x.looks);
    looks.keep(&asked.agent, &asked.args, &env["data"], true);
    for r in env["data"]["results"].as_array().into_iter().flatten() {
        looks.keep(&asked.agent, &[], &r["data"], true);
    }
    let text = looks.short(&asked.agent, text);
    drop(looks);
    let mut out = json!({"ok": env["ok"], "text": text, "machine": x.h.machine()});
    if env["ok"] != true {
        out["error"] = json!({"code": env["error"]["code"], "disposition": env["error"]["disposition"]});
    }
    Ok(out)
}

/// Each older ref in what was asked becomes the newest look's ref for the same line: the app may have used its element
/// for another row since. When no one line is it, nothing is to be run: what to answer instead, as agent-desktop would
/// a stale ref.
fn newest_refs(x: &Ext, job: &Job, asked: &mut Asked) -> anyhow::Result<Option<Value>> {
    if cli::scoped(&asked.args) {
        return Ok(None);
    }
    let mut to = HashMap::new();
    for r in looks::refs(&asked.args) {
        let mut now = lock(&x.looks).now(&r);
        if let Now::Look(look) = &now {
            let seen = call(x, job, asked, &look.again())?;
            let mut looks = lock(&x.looks);
            looks.keep(&asked.agent, &look.again(), &seen["data"], false);
            now = looks.now(&r);
        }
        let (what, how) = match now {
            Now::Ref(new) => {
                to.insert(r, new);
                continue;
            }
            Now::Gone(None) => (
                "is from before the last action, or a look no longer kept".to_string(),
                "Take a snapshot and use its ref",
            ),
            Now::Gone(Some(was)) => (
                format!("was `{was}`, and can't be told for sure now"),
                "Use its new ref, from the window as it is now",
            ),
            Now::Look(_) => ("is in a window that can't be read now".to_string(), "Take a snapshot and use its ref"),
        };
        return Ok(Some(json!({"ok": false, "command": asked.args[0], "error": {"code": "STALE_REF",
            "message": format!("{r} {what}, so nothing was done."), "suggestion": how,
            "disposition": {"delivery": "not_delivered"}}})));
    }
    asked.args = looks::with_refs(&asked.args, &to);
    Ok(None)
}

/// What an action did to its window: the same look again, answered as what changed. None when nobody has looked at
/// that window since this process started. The action is done by now, so a look that fails is said, never an error.
fn look_after(x: &Ext, job: &Job, asked: &Asked, env: &Value, max: usize) -> anyhow::Result<Option<String>> {
    let Some(look) = lock(&x.looks).of(&asked.agent, &asked.args) else { return Ok(None) };
    let mut before = None;
    let counted =
        env["data"]["details"]["witness_diff"].as_array().is_some_and(|w| w.iter().any(|d| d == "window_count"));
    // agent-desktop has waited for a click's effect: no wait before the first look, but a slow one may still show
    let waited = asked.args[0].ends_with("click") && env["data"]["effect"].is_string();
    let sure = counted || env["data"]["disposition"]["delivery"] == "delivered_verified";
    if !sure && !waited {
        std::thread::sleep(LANDS);
    }
    let mut tries = 0;
    let seen = loop {
        tries += 1;
        let seen = match call(x, job, asked, &look.again()) {
            Ok(v) => v,
            Err(e) if e.is::<pointman_extension::Cancelled>() => return Err(e),
            Err(e) => return Ok(Some(format!("Couldn't look at the window after it: {e:#}"))),
        };
        // a stale ref's agent has the wrong picture: all of it again
        if env["ok"] == true && !look.is_part() {
            let window = seen["data"]["window"]["id"].as_str().unwrap_or_default();
            before = lock(&x.looks).before(&asked.agent, window, &look.how);
        }
        let same = before.as_ref().is_some_and(|b| looks::changed(b, &outline::lines(&seen["data"])).is_none());
        if seen["ok"] != true || !same || sure || tries == LOOKS {
            break seen;
        }
        std::thread::sleep(SETTLE);
    };
    let mut text = if seen["ok"] == true {
        lock(&x.looks).keep(&asked.agent, &look.again(), &seen["data"], true);
        looks::after(before.as_deref(), &seen["data"], max)
    } else {
        format!("The window after it: {}", cli::summary(&seen))
    };
    // a window opened or closed, or this one is gone: which there are now
    if counted || seen["ok"] != true {
        let list = ["list-windows", "--app", &look.app].map(String::from);
        if let Ok(v) = call(x, job, asked, &list) {
            let windows: Vec<String> = v["data"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| format!("{} {}", w["id"].as_str().unwrap_or("?"), w["title"].as_str().unwrap_or_default()))
                .collect();
            text.push_str(&format!("\n{}'s windows now: {}", look.app, windows.join("; ")));
        }
    }
    Ok(Some(text))
}

/// The operator's hands: this machine's agent-desktop, headless, in the shared session.
struct Hands<'a> {
    x: &'a Ext,
    job: &'a Job,
    asked: Asked,
    app: String,
    run: String,
}

impl operator::Desk for Hands<'_> {
    fn call(&mut self, args: &[String]) -> anyhow::Result<Value> {
        call(self.x, self.job, &self.asked, args)
    }

    fn fill(&mut self, at: &str, name: &str) -> anyhow::Result<Value> {
        fill(self.x, self.job, &self.asked, at, name)
    }

    fn check(&self) -> anyhow::Result<()> {
        self.job.check()
    }

    fn progress(&self, doing: &str) {
        self.job.progress(None, doing);
    }

    fn keeps(&self) -> bool {
        self.x.keeps()
    }

    fn keep(&mut self, mut all: Vec<Kept>) {
        all.iter_mut().for_each(|k| k.agent = self.asked.agent.clone());
        let secrets = self.asked.login.as_ref().map(Login::secrets).unwrap_or_default();
        self.x.keep(kept::Run { id: self.job.id.clone(), run: self.run.clone(), app: self.app.clone(), all, secrets });
    }
}

/// The model, started when it's first asked: steps that go as they say never need it.
struct Later<F, M> {
    start: F,
    mind: Option<M>,
}

impl<M: operator::Mind, F: Fn() -> anyhow::Result<M>> Later<F, M> {
    fn ready(&mut self) -> anyhow::Result<&mut M> {
        if self.mind.is_none() {
            self.mind = Some((self.start)()?);
        }
        self.mind.as_mut().context("the model isn't there")
    }
}

impl<M: operator::Mind, F: Fn() -> anyhow::Result<M>> operator::Mind for Later<F, M> {
    fn next(&mut self, shown: &str) -> anyhow::Result<Value> {
        self.ready()?.next(shown)
    }

    fn cost(&self) -> Option<f64> {
        self.mind.as_ref().and_then(|m| m.cost())
    }
}

/// desktop.operate: a goal in one window, worked at here until it's done, stuck, or needs a yes.
fn operate(x: &Ext, job: &Job) -> anyhow::Result<Value> {
    let started = Instant::now();
    let p = &job.params;
    let said = |k: &str| p[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let agent = cli::agent_id(said("agent"));
    let limit = |k: &str, default: u64, max: u64| p[k].as_u64().unwrap_or(default).clamp(1, max);
    let until = started + Duration::from_secs(limit("max_seconds", OPERATE_SECONDS, OPERATE_MAX));
    let max_steps = limit("max_steps", OPERATE_STEPS, 100) as usize;
    let paused = match said("resume") {
        None => None,
        Some(id) => {
            let mut all = lock(&x.paused);
            all.retain(|_, w| w.at.elapsed() < PAUSED_FOR);
            if all.get(id).is_none_or(|w| w.agent != agent) {
                bail!("Nothing of @{agent}'s is paused as {id}: a yes is used once, within an hour. Start again.");
            }
            all.remove(id)
        }
    };
    let (goal, app) = match &paused {
        Some(w) => (w.goal.goal.clone(), w.goal.app.clone()),
        None => (
            said("goal").context("goal is missing: what should be true at the end")?.to_string(),
            said("app").context("app is missing: the one app to work in")?.to_string(),
        ),
    };
    let allow = gate::Allow::list(&p["allow"])?;
    let label = match &paused {
        Some(w) => w.login.as_deref(),
        None => said("login"),
    };
    let login = label.map(|l| saved(x, l)).transpose()?;
    std::fs::create_dir_all(&job.work).with_context(|| format!("making {}", job.work.display()))?;
    let steps = match &paused {
        Some(w) => w.goal.steps.clone(),
        None => script::Step::list(&p["steps"])?,
    };
    let check = || job.check();
    let mut mind = Later { start: || Claude::start(&operator::claude()?, &job.work, until, &check), mind: None };
    if steps.last().is_none_or(|s| !s.proves()) {
        // sure to be asked: started first, so it's warm by the time the window is read
        mind.ready()?;
    }
    let label = cli::label(&agent, Some(&goal));
    let asked =
        Asked { args: Vec::new(), headed: false, agent: agent.clone(), label, timeout: QUICK, login: login.clone() };
    let run = paused.as_ref().map_or(job.id.clone(), |w| w.run.clone());
    let mut hands = Hands { x, job, asked, app: app.clone(), run: run.clone() };
    let (goal, yes) = match paused {
        Some(w) => (Goal { max_steps, login, ..w.goal }, Some(w.pending)),
        None => {
            let window = operator::window(&mut hands, &app, said("window"))?;
            (Goal { goal, app, window, allow, max_steps, login, steps }, None)
        }
    };
    let report = operator::run(&mut hands, &mut mind, &goal, until, yes)?;
    let steps: Vec<Value> = report
        .steps
        .iter()
        .map(|s| {
            let mut v = json!({"did": s.did, "think_ms": s.think_ms as u64, "act_ms": s.act_ms as u64, "look_ms": s.look_ms as u64});
            if let Some(n) = s.script {
                v["step"] = json!(n);
                v["by"] = json!(s.by);
            }
            v
        })
        .collect();
    let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let mut out = json!({"machine": x.h.machine(), "seconds": seconds, "cost_usd": mind.cost(), "steps": steps});
    let mut changed = String::new();
    if !report.changed.is_empty() {
        out["changed"] = json!(report.changed);
        changed = format!("\nSettings changed (tell your person): {}", report.changed.join("; "));
    }
    let text = match report.end {
        End::Done { summary, proof } => {
            out["state"] = "done".into();
            out["proof"] = json!(proof);
            let proof = if proof.is_empty() { "nothing named".into() } else { proof.join("; ") };
            format!("Done: {summary}\nOn screen: {proof}")
        }
        End::Stuck(why) => {
            out["state"] = "stuck".into();
            format!("Stuck: {why}")
        }
        End::Limit(why) => {
            out["state"] = "limit".into();
            format!("Stopped after {why}. What it did stays done.")
        }
        End::NeedsApproval(pending) => {
            let id = format!("op_{:x}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
            out["state"] = "needs_approval".into();
            out["resume"] = json!(id);
            let mut approve = pending.json();
            approve["app"] = json!(goal.app);
            let again = pending.again.as_ref().map(|a| format!("{a} ")).unwrap_or_default();
            let text = format!(
                "Needs a yes: {again}{}\nNot done yet. Ask your person about exactly this; after their yes, call again with \
                 resume {id}. It covers this one action.",
                approve
            );
            out["approve"] = approve;
            let mut all = lock(&x.paused);
            all.retain(|_, w| w.at.elapsed() < PAUSED_FOR);
            if all.len() >= PAUSED_MAX {
                let oldest = all.iter().min_by_key(|(_, w)| w.at).map(|(k, _)| k.clone());
                oldest.and_then(|k| all.remove(&k));
            }
            let login = goal.login.as_ref().map(|l| l.label.clone());
            let goal = Goal { login: None, ..goal };
            all.insert(id, Paused { at: Instant::now(), agent, goal, login, run, pending: *pending });
            text
        }
    };
    let settled: Vec<String> = report
        .steps
        .iter()
        .filter_map(|s| {
            let took = (s.think_ms + s.act_ms + s.look_ms) as f64 / 1000.0;
            Some(format!("{} by {} in {took:.1} s", s.script?, s.by))
        })
        .collect();
    let settled = if settled.is_empty() { String::new() } else { format!(" Settled: step {}.", settled.join(", ")) };
    out["text"] = json!(format!("{text}{changed}\n{} steps, {seconds} s.{settled}", steps.len()));
    Ok(out)
}

/// A file name made from agent-desktop's `command`: only `[a-z0-9-]`, so it stays in the job's folder.
fn file_stem(command: &str) -> String {
    let stem: String = command
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(40)
        .collect();
    if stem.is_empty() {
        "answer".into()
    } else {
        stem
    }
}

/// desktop.status: the version, the platform and what this machine lets it do.
fn status(x: &Ext, _job: &Job) -> anyhow::Result<Value> {
    let bin = x.cli()?;
    let home = x.home()?;
    let v = x.quick(&bin, &home, &["status"])?;
    let mut out = v.clone();
    out["text"] = Value::String(status_line(&x.h.machine(), &v));
    Ok(out)
}

fn status_line(machine: &str, v: &Value) -> String {
    let d = &v["data"];
    if v["ok"] != true {
        return format!("agent-desktop on {machine}: {}", cli::summary(v));
    }
    let p = &d["permissions"];
    let perm = |k: &str| p[k]["state"].as_str().unwrap_or("unknown").to_string();
    format!(
        "agent-desktop {} on {machine} ({}): accessibility {}, screen recording {}",
        d["version"].as_str().unwrap_or("?"),
        d["platform"].as_str().unwrap_or("?"),
        perm("accessibility"),
        perm("screen_recording")
    )
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    files
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn part(id: &str, kind: &str, name: &str, state: State, needs: Vec<Action>, why: String) -> Part {
    Part {
        id: id.into(),
        kind: kind.into(),
        name: Some(name.into()),
        state: state.into(),
        needs: needs.into_iter().map(Into::into).collect(),
        why: Some(why),
        ..Default::default()
    }
}

/// The install's last error, or None while one is going.
fn lock_try(m: &Mutex<Option<String>>) -> Option<Option<String>> {
    match m.try_lock() {
        Ok(g) => Some(g.clone()),
        Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner().clone()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// Health's two parts: agent-desktop itself, and whether this machine lets it see and act on apps.
fn health(x: &Ext) -> Vec<Part> {
    let state = x.state();
    let pinned = format!("agent-desktop {} (pinned, sha256 checked)", install::VERSION);
    let found = std::env::var_os("POINTMAN_DESKTOP_CLI").map(PathBuf::from).or_else(|| install::installed(&state));
    let Some(bin) = found else {
        let why = match lock_try(&x.installing) {
            None => format!("installing {pinned}"),
            Some(Some(e)) => format!("couldn't install {pinned}: {e}"),
            Some(None) => format!("not installed yet: {pinned} installs at the first call"),
        };
        return vec![part("cli", "cli", "agent-desktop", State::Failing, vec![Action::Update], why)];
    };
    let cli = Part {
        version: Some(install::VERSION.into()),
        ..part("cli", "cli", "agent-desktop", State::Ok, vec![], pinned)
    };
    let mut kept = lock(&x.health);
    let read = match kept.as_ref().filter(|(at, _)| at.elapsed() < HEALTH_KEPT) {
        Some((_, r)) => r.clone(),
        None => {
            let r = x.home().and_then(|home| x.quick(&bin, &home, &["status"])).map_err(|e| format!("{e:#}"));
            *kept = Some((Instant::now(), r.clone()));
            r
        }
    };
    let access =
        |state: State, needs: Vec<Action>, why: String| part("access", "permission", "Access", state, needs, why);
    let access = match read {
        Err(e) => access(State::Failing, vec![Action::Check], format!("agent-desktop doesn't run: {e}")),
        Ok(v) if v["ok"] != true => access(State::Failing, vec![Action::Check], cli::summary(&v)),
        Ok(v) => {
            let a = v["data"]["permissions"]["accessibility"]["state"].as_str().unwrap_or("unknown");
            match a {
                "granted" | "not_required" => access(State::Ok, vec![], status_line(&x.h.machine(), &v)),
                "denied" if cfg!(target_os = "macos") => access(
                    State::Failing,
                    vec![Action::Check],
                    format!(
                        "macOS doesn't let the node control apps: System Settings › Privacy & Security › \
                         Accessibility, turn on {}, then restart the node",
                        node_program()
                    ),
                ),
                "denied" => access(
                    State::Failing,
                    vec![Action::Check],
                    "AT-SPI, Linux's accessibility bus, is off in this desktop session, so no app's tree can be read. \
                     On NixOS: services.gnome.at-spi2-core.enable = true and \
                     environment.sessionVariables.QT_ACCESSIBILITY = \"1\", rebuild, log out and back in, and \
                     restart the apps."
                        .to_string(),
                ),
                other => access(
                    State::Unspecified,
                    vec![Action::Check],
                    format!("accessibility {other}: {}", status_line(&x.h.machine(), &v)),
                ),
            }
        }
    };
    vec![cli, access]
}

/// The program macOS asks about: the node, which starts this extension and so agent-desktop. System Settings lists
/// a node inside an app (Pointman.app) under the app's name, and one on its own under the file's.
fn node_program() -> String {
    match parent_path() {
        Some(path) => program_named(&path),
        None => "the Pointman node (pointman-node)".into(),
    }
}

/// How System Settings lists the program at `path`, and where its + button finds it.
fn program_named(path: &str) -> String {
    let (name, at) = match path.find(".app/") {
        Some(i) => {
            let app = &path[..i + 4];
            (app.rsplit('/').next().unwrap_or(app).trim_end_matches(".app"), app)
        }
        None => (path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("pointman-node"), path),
    };
    format!("{name} (+ adds it from {at} if it isn't listed)")
}

/// The path of the program that started this one: the node.
#[cfg(target_os = "macos")]
fn parent_path() -> Option<String> {
    let mut buf = vec![0u8; 4096];
    // SAFETY: proc_pidpath writes at most the buffer's size into it, and says how much it wrote
    let n = unsafe { libc::proc_pidpath(libc::getppid(), buf.as_mut_ptr().cast(), buf.len() as u32) };
    let path = std::str::from_utf8(buf.get(..usize::try_from(n).ok()?)?).ok()?;
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(not(target_os = "macos"))]
fn parent_path() -> Option<String> {
    None
}

fn fix(x: &Ext, req: &HealthFixRequest) -> anyhow::Result<HealthFixResponse> {
    let message = match (req.part.as_str(), req.action.as_known()) {
        ("cli", Some(Action::Update)) => {
            let p = x.cli()?;
            format!("agent-desktop {} is at {}.", install::VERSION, p.display())
        }
        ("access", Some(Action::Check)) => {
            *lock(&x.health) = None;
            let bin = x.cli()?;
            let home = x.home()?;
            if cfg!(target_os = "macos") {
                // macOS's own prompt, on this machine's screen: only someone there can allow it
                let asked = x.quick(&bin, &home, &["permissions", "--request"])?;
                format!(
                    "Asked macOS on {}: someone at it allows the node in System Settings › Privacy & Security › \
                     Accessibility, then restarts the node. {}",
                    x.h.machine(),
                    status_line(&x.h.machine(), &x.quick(&bin, &home, &["status"]).unwrap_or(asked))
                )
            } else {
                status_line(&x.h.machine(), &x.quick(&bin, &home, &["status"])?)
            }
        }
        _ => "Nothing to fix from here.".to_string(),
    };
    Ok(HealthFixResponse { message, ..Default::default() })
}

fn main() -> anyhow::Result<()> {
    let mut ext = Extension::new()?;
    let x = Arc::new(Ext {
        h: ext.handle(),
        installing: Mutex::new(None),
        session: Mutex::new(Shared::default()),
        looks: Mutex::new(Looks::default()),
        paused: Mutex::default(),
        health: Mutex::new(None),
        keeper: OnceLock::new(),
    });

    // the pinned CLI is fetched as soon as the extension starts, so the first call doesn't wait for it
    let xs = x.clone();
    ext.on_start(move |_: &Handle| {
        let xs = xs.clone();
        std::thread::spawn(move || {
            if let Err(e) = xs.cli() {
                xs.h.log(format!("{e:#}"));
            }
        });
    });

    type Cmd = fn(&Ext, &Job) -> anyhow::Result<Value>;
    let commands: [(&str, Cmd); 4] =
        [("desktop.run", run), ("desktop.step", step), ("desktop.operate", operate), ("desktop.status", status)];
    for (kind, f) in commands {
        let xc = x.clone();
        ext.command(kind, move |job: &Job| f(&xc, job));
    }

    let xh = x.clone();
    ext.on(move |_: HealthCheckRequest| Ok(HealthCheckResponse { parts: health(&xh), ..Default::default() }));
    let xf = x.clone();
    ext.on(move |req: HealthFixRequest| fix(&xf, &req));

    ext.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_says_what_is_allowed() {
        let v = json!({"ok": true, "command": "status", "data": {"version": "1.0.2", "platform": "macos",
            "permissions": {"accessibility": {"state": "granted"}, "screen_recording": {"state": "denied"}}}});
        assert_eq!(
            status_line("mac-m4", &v),
            "agent-desktop 1.0.2 on mac-m4 (macos): accessibility granted, screen recording denied"
        );
    }

    #[test]
    fn macos_lists_an_apps_node_under_the_app() {
        assert_eq!(
            program_named("/Applications/Pointman.app/Contents/Resources/bin/pointman-node"),
            "Pointman (+ adds it from /Applications/Pointman.app if it isn't listed)"
        );
        assert_eq!(
            program_named("/Users/j/.local/bin/pointman-node"),
            "pointman-node (+ adds it from /Users/j/.local/bin/pointman-node if it isn't listed)"
        );
    }

    #[test]
    fn an_overflow_file_stays_in_the_jobs_folder() {
        assert_eq!(file_stem("snapshot"), "snapshot");
        assert_eq!(file_stem("list-apps"), "list-apps");
        assert_eq!(file_stem("../../.ssh/x"), "sshx");
        assert_eq!(file_stem("/etc/passwd"), "etcpasswd");
        assert_eq!(file_stem(""), "answer");
        assert_eq!(file_stem("../"), "answer");
    }
}
