# desktop

A Pointman extension: [agent-desktop](https://github.com/vercel-labs/agent-desktop) on each machine, so agents can
read its apps through the OS accessibility tree and act on them: click, type, set values, press keys, scroll,
launch apps. An agent anywhere sends a command to any machine with `create_job(kind="desktop.run", machine=…)`.

It pairs with the [screen](https://github.com/pointman-ai/pointman-screen) extension. When a person wants to watch,
the agent opens screen's live pane on their device first. On macOS, every agent then gets its own cursor, labelled
with its handle and what it's doing, where it acts.

One Rust binary, `bin/desktop`, built for each platform with the
[pointman-extension](https://github.com/pointman-ai/pointman-extension) crate.

## agent-desktop itself

The extension doesn't use npm or Homebrew. It installs one pinned release of
[our fork](https://github.com/pointman-ai/agent-desktop) of agent-desktop into its state folder
(`agent-desktop/<version>/`): the executable with its platform helper beside it, from
`agent-desktop-v<version>-<target>.tar.gz` on agent-desktop's GitHub releases. Before unpacking, it checks the
archive against a sha256 that `src/install.rs` carries.

- **Where the hashes come from:** the release's own `checksums.txt`. Each archive's build provenance was checked
  first with `gh attestation verify <archive> --repo pointman-ai/agent-desktop`.
- **A new version** is one change to `src/install.rs`: `VERSION` and all four hashes.
- **On startup:** the extension installs it in the background, so the first call doesn't wait.

| Platform | Archive | Needs |
|---|---|---|
| macOS (arm64, x86_64) | `*-apple-darwin` | Accessibility for the node (System Settings › Privacy & Security › Accessibility), granted once at the machine |
| Linux (x86_64, arm64) | `*-unknown-linux-gnu` (glibc) | glibc's loader at `/lib64` (NixOS: `programs.nix-ld.enable`), and AT-SPI on in the desktop session (NixOS: `services.gnome.at-spi2-core.enable`, `QT_ACCESSIBILITY=1`, then log out and in) |

On Linux, the node may run as a systemd user unit. A call there gets the session's variables it lacks from
`/run/user/<uid>`: the session bus (agent-desktop finds the AT-SPI bus through it), the Wayland socket, Hyprland's
instance and X11's display. The call also gets NixOS's system and per-user `bin` folders on its PATH (for
`wl-copy`), and `QT_ACCESSIBILITY=1`. `NO_AT_BRIDGE` and `GTK_A11Y` are removed, so apps it launches join the bus.
Under Hyprland, these work: listing apps and windows, snapshots, `click`, `type`, `set-value`, and the clipboard.
`press`, `focus-window` and pointer input need GNOME's Mutter on Wayland. Screenshots ask for consent on screen, so
`screen.still` is the way there.

## Commands

| Kind | Params | What |
|---|---|---|
| `desktop.run` | `args`, `agent?`, `doing?`, `headed?`, `timeout?` | `agent-desktop <args>` on this machine; its JSON envelope back, with `text` (a line about it) and `machine` |
| `desktop.step` | the same, `max?`, `login?` | The same command answered as short text: a window as one line an element (`e12 button Back`), folded to `max` characters (3,600). An action's answer says what it changed in its window. Agents on this machine have it as the `desktop_run` tool, answered in the same call |
| `desktop.operate` | `goal`, `app`, `window?`, `steps?`, `allow?`, `login?`, `agent?`, `max_steps?`, `max_seconds?`, `resume?` | Works at a goal in one window by itself, on this machine: looks, has Claude (Sonnet, with this machine's own Claude Code sign-in and no tools) pick the next actions, checks each in code, does them. Answers `done` with what's on screen, `stuck`, `limit`, or `needs_approval` with the exact action. The `desktop_operate` tool is the same |
| `desktop.add` | `name?` | The form that saves a login (`desktop.<name>` in the vault) |
| `desktop.status` | | agent-desktop's version, platform and permissions here |

- **The operator's gate is code (`src/gate.rs`), never the model.** Looking around and writing in fields runs. So does
  a setting that can be put back (a checkbox, a switch, a radio button, a menu's choice, a slider): the window says what
  it was, and nothing in it or around it says sharing, access, money or the network. The answer lists each one with what
  it was (`changed`). Any other setting, a link or an unknown button stops for a yes, unless `allow` names it by action,
  role, name and, for a choice, its text. A name or a choice that says send, delete, buy, sign in, OK and the like stops every
  time. Password fields are refused without a `login`, and there are no key presses. A yes shows the app and what the window's fields
  hold, covers one action, and only if that element, everything around it, what's selected and the fields are as they
  were: around it is its row, or all of the window when it's the only one of its kind there. One of several alike, or
  in a row that nothing read tells from another, is never pressed on a yes. Every Cancel stops for a yes.
- **Errors are answers.** agent-desktop's `error` (`STALE_REF`, `APP_NOT_FOUND`…) comes back as the result, for the
  agent to branch on. The job only fails when agent-desktop can't run: not installed, crashed, timed out, or
  physical input asked for where it's off.
- **Screenshots are posted, not answered.** A `screenshot` without a path comes back as a PNG output, and the
  answer names it instead of carrying base64. It's named after its job (`screenshot-173371.png`), so each one is a
  board file of its own. A Retina one is posted at the screen's own size (half its width and height), so the node
  needn't re-encode it. A file it writes where it ran (`screenshot … out.png`) is posted too, under its own name and
  with every pixel.
- **A huge answer goes back as a file.** Over 512 KB, the full JSON is posted as a document, named after its job too.
- **Deadlines:** each call has 60 s unless `timeout` says otherwise (at most 600). It can be cancelled, which kills
  the CLI. Output still arriving 0.5 s after the CLI exits is dropped: a process it left behind holding the pipe
  (`wl-copy`, owning a clipboard it set) isn't waited for.

## Saved logins (macOS)

`/desktop add <name>` seals `{"kind":"env","vars":{"URL":…,"EMAIL":…,"PASSWORD":…},"plain":["EMAIL","URL"]}` in the vault as
`desktop.<name>`. Names not in `plain` are hidden. The extension may open `desktop.*` and nothing else. They're apart
from the browser extension's `browser.*`, which are test logins for agents' own browsers.

- **The value never leaves the extension but to agent-desktop's stdin.** Agents and the operator's model write
  `{{PASSWORD}}`, so that is what a job's saved params hold. Exact copies of a hidden value are blanked from what
  agent-desktop answers before anyone, the model included, is shown it. A changed copy (base64, split) isn't caught.
  A screenshot isn't searched.
- **It's typed only on its own site:** `set-value --only-on <URL's origin>`. agent-desktop reads the address of the page or
  frame holding the field in the same call that types, and refuses unless scheme, host and port match. Plain http is
  only for this machine's own pages.
- **Where:** the whole text of a `set` or `set-value`; a hidden one only in a field marked as a password field.
- **What it lets the operator press without a yes** (`gate::check_login`): the only button of its kind called Sign in, Log
  in or the like, after a value was typed and while its field is still there; Next, after a password only when the window
  has exactly one password field; Continue after an email or username, not after a password; a link called Sign in, once.
  **One press per goal** once a hidden value is in: after it all of these stop, even if the password is typed again. All
  else stops as before.
- **Done is checked:** the site gets 5 s after the press. With the form still there, the answer is `stuck`, whatever the
  model says.

## Sessions and cursors (macOS)

Every call shares one agent-desktop session on the machine, started with `--cursor --multi-agent --no-trace`. Each
call runs with `--agent-id <agent>`, so each agent gets a cursor of its own, labelled `@<agent>: <doing>`. The
session lasts a day, then the next call starts a new one and clears the old one's files. If the session ends under
a call (`session_ended`), the extension starts a new one and runs the call once more. A call that names its own
`--session` or `--agent-id` is left as it is. With the `cursor` setting off, calls run without a session.

agent-desktop holds an action until its cursor has arrived, so the extension gives cursors the shortest travel it
allows (30 ms). A call that only reads (`snapshot`, `find`, `list-*`) sets no label: no cursor moves for it.

Agents get a snapshot's refs under a short name (`mk3:e16`), turned back into agent-desktop's own before it runs. The
letters stand for the machine, and the number goes on across restarts (`last-look` in the state folder), so a ref from
another machine or an older snapshot is refused.

agent-desktop keeps its state (snapshots' refs, sessions) in the extension's state folder (`home/`, mode 0700, as
it requires). The node's own `AGENT_DESKTOP_*` variables never reach it.

## Settings

| Setting | Default | |
|---|---|---|
| `headed` | false | "Physical input". On, it lets agents ask for physical input, which moves the pointer and types into the focused window. Each machine's person turns it on. Off: only accessibility actions, which leave the pointer and focus alone |
| `cursor` | true | On macOS, draws each agent's own cursor, with its name, where it acts |
| `keep_steps` | false | "Keep steps for training". On, each step is written down on this machine (below) |

## Kept steps

With `keep_steps` on, each step agents take here is a line of JSON in `<state>/steps/<day>.jsonl` (UTC; the folder is 0700, the
files 0600). They're for training a decision model later, and nothing sends them anywhere. The folder holds 1 GB at most: the
oldest day goes first. A thread of its own writes them, so no step waits for it, and one that can't be written is dropped.

| Field | |
|---|---|
| `v`, `id`, `run`, `at` | The format (1), this step, the call it began with (the same after a yes), when |
| `os`, `agent`, `app`, `window` | Where, and for whom |
| `want` | A step: `check: Email summaries`. A goal without steps: the goal. An agent's own action: its `doing`, or null |
| `options` | The controls there were: `id`, `role`, `name`, `in`, `value`, `state`. After a `find`, only what it found. Null when that look isn't known |
| `pick`, `verb` | The control's `id` in `options`, null when it was none of them, and what was done with it. A goal without steps also has `done`, `stop` and `reply` (one that couldn't be used) |
| `by`, `ms`, `sure` | `code`, the model's name, `agent`, or `person` (a yes); how long picking took. `sure` is for a decision model's own lines |
| `step`, `unclear` | Which of the call's steps, and why code couldn't settle it: `described`, `several`, `not_there`, `not_done`, `not_confirmed` |
| `result` | `worked`: a check in code, or agent-desktop's own, said so. `failed`: a check said it didn't. `unknown`: done, and nothing checked it. `already`: it was so. `refused`: not done. `asked`: stopped for a yes. `skipped`: the model said it wasn't needed. `stopped`: the goal ended there |

A typed text or a pressed key isn't a field of its own, but a goal can say one. What's in a password field, or was typed into one, and a saved login's hidden values are
blanked everywhere, also where a page shows them again. Everything else a window shows is kept: treat the files as private.

## Health

| Part | OK when | Fix |
|---|---|---|
| `cli` | the pinned agent-desktop is installed | Update: install it now |
| `access` | `agent-desktop status` says accessibility is granted | Check. On macOS it asks the OS to prompt on the machine's screen (`permissions --request`): someone there allows the node, then restarts it |

## Development

`cargo test`. The tests run the extension under the SDK's stand-in node with a fake `agent-desktop`, a shell script
(`tests/common`) that logs each call and answers as the real one does. No test reaches GitHub or a real desktop,
except `cargo test -- --ignored`, which downloads the pinned release and runs its `version`. CI runs `cargo fmt`,
`clippy` and the tests on macOS and Ubuntu.

`cargo test --test bench -- --ignored --nocapture` times everyday tasks with the real agent-desktop on this Mac, step
by step, with the bytes each answer takes. It opens a TextEdit document of its own, and closes it. `BENCH_BINARY=<main's>,<yours>` compares builds under the same load (more in `tests/bench.rs`).

A release is a tag that's extension.toml's version: `.github/workflows/release.yml` builds the four platforms and
attaches them.
