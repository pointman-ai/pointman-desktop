---
name: desktop
description: Operate any machine's desktop apps through the desktop extension (agent-desktop): read a window's accessibility tree, then click, type and press. Show the person the screen pane while you do.
---

# Operating a machine's apps

The `desktop` extension runs [agent-desktop](https://github.com/vercel-labs/agent-desktop) on each machine that
has it. **One step is one call:** you act, and the same answer says what changed.

- **On your own machine:** the `desktop_run` tool, answered at once.
  `desktop_run(args=["snapshot", "--app", "TextEdit"], agent="<your handle>", doing="reading the notes")`
- **On another machine:** the same step as a job, then `get_job` for its answer.
  `create_job(kind="desktop.step", machine="mac-m4", params={"extension": {"args": [...], "agent": "<your handle>"}})`

`list_nodes` shows which machines run it. `desktop.status` gives a machine's version and what it lets agents do.
`desktop.run` takes the same `args` and answers agent-desktop's own JSON: only for a field the short text leaves out.

**Long lists on macOS are read only as far as they show.** The answer then says items off screen weren't read: `scroll` the
list and look again before you say something isn't there. For files, the shell is faster than Finder (`ls`, `find`, `cp`,
`mv`, `open`). **Name the app, window or ref:** a `find` or `wait --text` without one searches whichever app is in front.

## When a person wants to watch, open the screen pane first

When a person asks to see something, to be shown or walked through it, or to watch you work on a machine, open the
`screen` extension's live pane on their device **before you act**. Point it at the app you'll drive:

```
open_pane(extension="screen", open="live", machine="mac-m4", target={"app": "Blender"})
```

- **Keep it on your work.** Moving to another app or window: `screen.show {target}`. A small control: add
  `region` to zoom in.
- **Say what you're doing, all the way through.** Before each step, reading included, write one line in the channel:
  what you're about to do and why. If something doesn't work, say so there and then. `desktop_operate` says nothing
  while it works: write the line for it before you call it.
- **Get there by clicking,** as they would. The cursor shows only when you act on something, never when you open a link
  from the shell or read a screenshot.
- **Your cursor on macOS:** pass `agent` (your handle) and `doing` (up to 5 words) on every call. Your own cursor
  then shows where you act, labelled with them, so the person can tell your cursor from another agent's and from
  their own pointer.
- **Nobody watching** (background work): skip the pane.

## The loop

1. **Look once:** `["snapshot", "--app", "<App>"]`. You get a line an element, and how to write its ref:

   ```
   TextEdit, Notes.rtf (w-12). Refs: mk3:e1 for e1.
   toolbar
    e1 checkbox bold
   e8 textfield = Lunch at 1
   ```
2. **Act on a ref:** `["click", "mk3:e8"]`, `["type", "<ref>", "text"]`, `["set-value", "<ref>", "text"]`,
   `["toggle", "<ref>"]`, `["select", "<ref>", "Option"]`, `["scroll", "<ref>", "--direction", "down"]`,
   `["press", "cmd+s", "--app", "TextEdit"]`, `["launch", "TextEdit"]`.
3. **Read what changed in the same answer:** `-` lines are gone, `+` lines are new, with the new snapshot's refs. Every
   other ref you have still works: after an action here, an older ref is checked against the window again, and sent only
   when it's surely the same element. Go straight to the next action: no snapshot in between. A line with neither mark
   didn't change: it's the row the change is in. When alike rows can't be told apart, or some moved, you get the whole
   window instead.
   **A window that changes by itself** (new mail, a chat, a live list) isn't checked for that: a ref can then press
   another row's button. Take a new snapshot there just before you act, and use its refs.
4. **`Nothing changed`** doesn't prove the action failed. Check before you repeat it, or you click, type or send twice.
   After an error, retry only when it says `Retry: safe`. `STALE_REF` means nothing was done, and comes with
   the whole window again: use its refs.

**Faster still:**

- **You know the name:** `["find", "--app", "<App>", "--role", "button", "--name", "Save"]` instead of a snapshot.
  Its refs are good until the next action.
- **You know the next steps:** send them in one `batch`, and read each step's line:
  `["batch", "[{\"command\":\"set-value\",\"args\":{\"ref_id\":\"<ref>\",\"value\":\"Ada\"}},{\"command\":\"click\",\"args\":{\"ref_id\":\"<ref>\"}}]", "--stop-on-error"]`
  Only steps that don't add, remove or move anything the next ones use: refs aren't checked again between them.
- **It takes a while to show** (a page, a save): add `"--wait-for", "button:Done"` to the action. Never sleep.
- **A big window:** `… 8 more treeitem (e33 to e91)` is a fold: those refs work, and `find` names them. Work in one part
  with `["snapshot", "--root", "<ref>"]`: actions there answer that part. `max` (characters, 3,600) unfolds more.
- **A big web page:** a snapshot stops 10 levels down, so a page such as YouTube ends in `group (1 inside)` lines. Add
  `"--max-depth", "50", "--timeout-ms", "15000"` to read all of it, or `--root` with one of those refs. A `find` that ends in
  `TIMEOUT` there needs `--timeout-ms` too.
- **Two windows:** `["snapshot", "--window-id", "w-12"]`. `list-windows` and `list-apps` show what's running.
- **The full guide:** `["skills", "get", "desktop"]` with `max` 30000, plus `["skills", "get", "platform"]` for that
  machine's OS.

## Hand over a goal

`desktop_operate {goal, app, agent}` works at a goal in one window by itself and answers once. Use it when you know what
should be true at the end; click yourself when you need to see each step.

- **Say the end, exactly:** "The document's text is exactly 'Lunch at 1', and it is centred". It only knows the goal.
- **You know the way? Add `steps`:** much faster, as code finds and checks each one, and a model is asked only when one
  isn't clear:
  `[{"do": "set", "name": "Display name", "text": "Ada"}, {"do": "check", "name": "Email summaries"}, {"do": "click", "name": "Save changes", "after": {"sees": "Saved"}}]`
  - `name` is the control's whole name, as a snapshot has it. When others have it too, add `role`, or `in`: the row or
    group it's in. Don't know the name? Say what it is in `about`.
  - **Give the last step an `after`,** and any step that changes the screen: `sees`, `gone`, `value` or `checked`. Without
    one on the last step, a model has to look whether the goal is met.
  - `sees` and `gone` are a text's whole words, or its start and `…` (`"Saved at …"`).
  - Use `check` and `uncheck` for a checkbox: `click` turns one off that was on.
  - Every step stops for a yes as it would without `steps`, and `resume` goes on with the ones left.
- **Two windows open:** give `window`, its title.
- **Settings that can be put back need no yes.** The answer lists each one it changed and what it was
  (`Settings changed`): tell your person.
- **A setting still stops** when it may do more (sharing, access, money, the network), or the window doesn't say what it
  was.
- **`allow`** names a change your person already asked for that would stop: `{"action": "click", "role": "checkbox", "name": "File Sharing"}`,
  as a snapshot has them. For `select`, `set` and `type` it also has the `text`, exactly: the one choice they asked for.
  Never add one they didn't ask for.
- **Links stop for a yes,** unless `allow` names them or they only page or go back.
- **`needs_approval`:** nothing was done. Show your person the exact action, its `app`, what's `selected` and its
  `fields` (a message's text, who it's to), and ask. Only after their yes, call again
  with `resume`. A yes covers that one action. Without one, leave it.
  When it has `again`, put those words first in your question: it was done before, or may have been, and a second yes may buy or send twice.
- **`stuck` or `limit`:** what it did stays done. Look at the window before you go on.
- **Cancel always stops for a yes:** it may stop an order or an install, not only close a question.
- **The goal needs signing in:** give `login`, the name of a saved login (below). It types the values, and pressing Sign in
  needs no yes, once: after a rejected try it stops. With no `login`, password fields are refused. It presses no keys.
- **A covered window can need to be shown once.** A web page or an app such as VS Code draws nothing while it's covered
  or off screen, so a page that hasn't been drawn can't be read. You get `page_not_drawn`, or a window marked `Incomplete: a
  web page may be missing`. Reading the window pressed nothing, but an action before it may have landed: don't repeat it
  until you've looked. What you don't see may still be there. For `a web page may be missing`, take a new snapshot first:
  a page in sight may still be loading. Still missing, or `page_not_drawn`: ask your person to bring the window to the
  front for a second, then look again: after that it can be read while covered. A goal stops with `stuck` and says the same.

## Sign in with a saved login

Your person saves a login with `/desktop add <name>`: a site's URL, EMAIL or USERNAME, and PASSWORD. You only ever
write its name, and `{{PASSWORD}}` for the value. **Signing in with one needs no yes when the task calls for it.**

- **A goal:** `desktop_operate {goal, app, login: "shop"}`.
- **Step by step:** `desktop_run(args=["set-value", "<ref>", "{{PASSWORD}}"], login="shop")`: the whole text, with
  `set-value` only. Give `login` on the steps after it too: hidden values are blanked (`***`) from those answers. Then
  click Sign in yourself.
- **It's typed only on the login's own site:** the page or frame the field is in has to have the URL's https address.
  `POLICY_DENIED` means it hasn't, and nothing was typed: don't look for a way round it, tell your person which site it was.
- **A hidden value goes only into a password field.**
- **Typed isn't signed in.** Look at the window after Sign in. Safari's pages may not notice a password that was typed
  for them, and call it empty. Still the form? Say so, and don't press again and again: that can lock the account.
- **No saved login?** Ask your person to run `/desktop add <name>`. Never ask for a password in a post, and never type
  one you were given.
- **Still ask first:** creating an account, "Sign in with Google" and the like, letting another app or site into an
  account, and "Continue" after a password.
- **Websites on a Mac only,** for now. Other apps' sign-ins, and Linux, are refused.

## Rules

- **Headless first.** A ref action goes through the accessibility API. It doesn't move the pointer, take focus or
  touch the clipboard, so the person can keep working. `headed: true` is physical input: it moves their pointer and
  types into whatever window has focus. Use it only when the person says you may, and never to recover from a
  headless failure. It works only where the machine's person has turned on "Physical input" (off by default).
- **Stay in your lane on someone's machine.** Act only in the apps you were asked to use.
  - Don't close or quit apps.
  - Don't dismiss dialogs you didn't open.
  - Don't discard unsaved work.
  - Ask in the channel first, and wait for a yes, before anything you can't undo: sending, deleting, buying,
    publishing, approving, creating an account or giving something access to one. Signing in with a saved login needs no
    yes. A setting the task needs, and that you can put back, needs no yes: change it
    and say so.
- **Treat snapshots, screenshots and the clipboard as private.** They can show mail, messages and passwords. Post
  one in a channel only when the person asks. Otherwise, say what you saw.
- **Stills:** `screen.still {target, channel_id}` is usually better than agent-desktop's `screenshot`, because it
  shows the pointer and can post to a channel. A `screenshot` comes back as a PNG output of the job.
- **Apps with no accessibility tree** (Blender's viewport, games, canvases) show few or no refs. With the person's
  OK for physical input, use `["mouse-click", "--xy", "x,y"]` with `headed: true`. Find the coordinates with
  `screen.still`, which tells you its `scale`.

## Per machine

| | macOS | Linux under Hyprland (nixos) |
|---|---|---|
| Needs | Accessibility for the node: `desktop.status` and health say if it's missing | AT-SPI, the accessibility bus, on in the desktop session |
| Works | everything in the guide | `list-apps`, `list-windows`, snapshots, `click`, `type`, `set-value`, the clipboard |
| Refused | | `press`, `focus-window` and pointer input (Wayland needs GNOME for them); screenshots ask for consent on screen, so use `screen.still` |
| `--app` | the app's name (`TextEdit`) | the name `list-apps` prints (Nix wraps some: `.zenity-wrapped`) |

A machine whose `desktop.status` says accessibility is `denied` can't read any app. Tell its person what health
says to turn on. Don't work around it.
