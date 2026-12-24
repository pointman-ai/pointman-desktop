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
| `desktop.step` | the same, `max?` | The same command answered as short text: a window as one line an element (`e12 button Back`), folded to `max` characters (3,600). An action's answer says what it changed in its window. Agents on this machine have it as the `desktop_run` tool, answered in the same call |
| `desktop.operate` | `goal`, `app`, `window?`, `allow?`, `agent?`, `max_steps?`, `max_seconds?`, `resume?` | Works at a goal in one window by itself, on this machine: looks, has Claude (Sonnet, with this machine's own Claude Code sign-in and no tools) pick the next actions, checks each in code, does them. Answers `done` with what's on screen, `stuck`, `limit`, or `needs_approval` with the exact action. The `desktop_operate` tool is the same |
| `desktop.status` | | agent-desktop's version, platform and permissions here |

- **The operator's gate is code (`src/gate.rs`), never the model.** Looking around and writing in fields runs. A
  setting, a menu's choice, a link or an unknown button stops for a yes, unless `allow` names it by action, role, name
  and, for a choice, its text. A name or a choice that says send, delete, buy, sign in, OK and the like stops every
  time. Password fields are refused, and there are no key presses. A yes shows the app and what the window's fields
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

## Searching Finder is off (macOS)

`find` reads every item of a long list, off screen too, which makes Finder build each one: a big folder can take tens of
gigabytes. `wait --text`, `snapshot --root`, `--wait-for` and `--wait-for-gone` read the same way, and `right-click` and
`select` haven't been measured. Any command on a column's own `list`, or on the `browser` around it, does it too.
`src/finder.rs` refuses all of them in Finder with `FINDER_OFF`, before anything is run: by
its name, bundle id or path, a window's id, a ref from any snapshot, or a command in a `batch`. A search that names no app
works in the one in front, which may be Finder, so it needs `--app`, `--window-id` or a ref. To know whose a window id is,
it runs `list-windows`, which reads an app's windows but not what's in them.

## Sessions and cursors (macOS)

Every call shares one agent-desktop session on the machine, started with `--cursor --multi-agent --no-trace`. Each
call runs with `--agent-id <agent>`, so each agent gets a cursor of its own, labelled `@<agent>: <doing>`. The
session lasts a day, then the next call starts a new one and clears the old one's files. If the session ends under
a call (`session_ended`), the extension starts a new one and runs the call once more. A call that names its own
`--session` or `--agent-id` is left as it is. With the `cursor` setting off, calls run without a session.

agent-desktop holds an action until its cursor has arrived, so the extension gives cursors the shortest travel it
allows (30 ms). A call that only reads (`snapshot`, `find`, `list-*`) sets no label: no cursor moves for it.

agent-desktop keeps its state (snapshots' refs, sessions) in the extension's state folder (`home/`, mode 0700, as
it requires). The node's own `AGENT_DESKTOP_*` variables never reach it.

## Settings

| Setting | Default | |
|---|---|---|
| `headed` | false | "Physical input". On, it lets agents ask for physical input, which moves the pointer and types into the focused window. Each machine's person turns it on. Off: only accessibility actions, which leave the pointer and focus alone |
| `cursor` | true | On macOS, draws each agent's own cursor, with its name, where it acts |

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
