# Moth

<img src="assets/branding/moth.png" alt="Moth app icon" width="128" height="128">

A terminal for macOS, Linux and Windows built with [gpui](https://github.com/zed-industries/zed/tree/main/crates/gpui) and the components from Zed's `ui` crate. It uses the alacritty emulator (the same fork Zed uses).

The name comes from the moth the Harvard Mark II team found stuck in a relay in 1947 and taped into the logbook as the "first actual case of bug being found".

## Download

Each [release](../../releases) has a download for every platform:

- **macOS** (Apple Silicon and Intel, one universal app): `Moth.app` in a `.dmg` to drag into Applications, and in a `.zip`. Releases aren't notarized, so macOS refuses it the first time: allow it in System Settings → Privacy & Security → "Open Anyway" (on macOS 14 and earlier, right-click → Open).
- **Windows** (x86_64): a `.zip` with a `Moth` folder holding `moth.exe`. Unzip it anywhere and run `moth.exe`; it needs no Visual C++ redistributable. The download isn't code-signed, so SmartScreen may warn the first time ("More info" → "Run anyway").
- **Linux** (x86_64, glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 or later): a `.tar.gz` with a `moth` folder. Run `./moth` from it; `./install.sh` adds Moth to the applications menu and links it as `~/.local/bin/moth` (`./install.sh --uninstall` removes both). It needs a Vulkan driver.

`SHA256SUMS` in each release lists the files' checksums. Once installed, Moth updates itself (see [Updates](#updates)), so keep it somewhere you can write to: `/Applications` or `~/Applications` on macOS, a folder of your own on Windows and Linux (not `/usr` or `/opt`).

## Building

```bash
cargo run
```

On Linux, gpui needs the X11, Wayland and font development packages first (Debian and Ubuntu names): `pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev`.

Requires Rust 1.99 (pinned in `rust-toolchain.toml`). Metal shaders are compiled at startup (`runtime_shaders`), so Xcode's Metal Toolchain isn't needed. For release builds it's worth installing it (`xcodebuild -downloadComponent MetalToolchain`) and dropping that feature.

On launch, the app restores the windows, tabs and panes from last time (see "Windows and session"); on first run, or with no saved session, it opens in the last folder you used. Each new tab opens in the active tab's folder.

Tabs run your shell: on macOS and Linux `$SHELL` as a login shell (`-l`), launched directly rather than through `/usr/bin/login`, so there's no "Last login: …" line; on Windows PowerShell (PowerShell 7 when it's installed). `"shell"` in the settings picks another one (`nu`, `fish`, `cmd.exe`, `wsl.exe`…).

Moth keeps its settings and state in one folder per platform, called the settings folder below:

| | Settings folder | Log |
| --- | --- | --- |
| macOS | `~/Library/Application Support/moth` | `~/Library/Logs/moth/moth.log` |
| Linux | `$XDG_CONFIG_HOME/moth` (`~/.config/moth`) | `$XDG_STATE_HOME/moth/moth.log` (`~/.local/state/moth`) |
| Windows | `%APPDATA%\moth` | `%LOCALAPPDATA%\moth\logs\moth.log` |

## Shortcuts

The shortcuts below are macOS's. On Linux and Windows, where Ctrl on its own belongs to the shell (Ctrl+C, Ctrl+W, Ctrl+R…), ⌘ becomes **Ctrl+Shift** (⌘T → Ctrl+Shift+T, ⌘K → Ctrl+Shift+K), and a shortcut that already had ⇧ or ⌥ takes Ctrl+Shift+Alt (⌘⇧T → Ctrl+Shift+Alt+T). The exceptions: tabs by number are Alt+1…9, zoom is Ctrl+= / Ctrl+- / Ctrl+0, the command palette is also Ctrl+Shift+P, and Ctrl+PageUp/PageDown, Shift+Insert and Ctrl+Insert work as in other terminals. ⌘[ / ⌘], ⌘{ / ⌘} and ⌘M have no equivalent there. Menus, the palette and tooltips show each platform's shortcut.

| Shortcut | Action |
| --- | --- |
| ⌘N | New window (in the active pane's folder) |
| ⌘T | New tab |
| ⌘M | Minimize the window |
| ⌘W | Close the pane (or the tab if it only has one) |
| Middle-click on a tab | Close the tab |
| ⌘D / ⌘⇧D | Split the pane right / down |
| ⌘⌥← ↑ → ↓ · ⌘[ / ⌘] | Go to the pane on that side · previous / next pane |
| ⌘⇧⏎ | Maximize or restore the pane |
| ⌘⇧T | Reopen the last closed tab in its folder |
| ⌘+ / ⌘− / ⌘0 | Increase / decrease / reset the text size |
| ⌘F | Find in the output and scrollback |
| ⌘↑ / ⌘↓ | Go to the previous / next command |
| ⌘⇧C | Copy the output of the selected command, or of the last one |
| ⌘1…⌘8, ⌘9 | Go to tab N / to the last tab |
| ⌘⇧] / ⌘⇧[ · ⌃Tab / ⌃⇧Tab | Next / previous tab |
| ⌘K · ⌘⇧P | Command palette |
| ⌘R | Search history (⏎ puts it on the prompt, ⌘⏎ runs it, Tab filters by folder or failures) |
| ⌘L | Clear the screen and scrollback |
| ⌘⇧R | Reconnect a dropped SSH session |
| ⌘V | Paste (honors bracketed paste; replaces the selection at the prompt) |
| ⌘C · ⌘X | Copy the selection (with no selection, the same output as ⌘⇧C) · cut the prompt selection |
| ⌘A | Select the command line (or the output when the prompt is empty) |
| ⌘Z / ⇧⌘Z | Undo / redo on the command line |
| Tab | Shell completion, as usual (`Doc` → `Documents/`) |
| ⌃Space | App suggestions (↑↓ choose, Tab complete, ⏎ run, esc close) |
| → / End · ⌥→ | Accept the gray suggestion (the fix for a failed command, or history) · only its next word |
| ⌘I | Ask the agent for a command |
| ⌘⇧I | Ask the agent to fix the last command |
| ⌘⇧A | Agent mode: the agent works in the current folder or active SSH session |
| ⌥← / ⌥→ · ⌥⌫ / ⌥⌦ | Previous / next word · delete the previous / next word (at the prompt) |
| ⌘← / ⌘→ · ⌘⌫ / ⌘⌦ | Start / end of line · delete to the start / end of the line (at the prompt) |
| ⇧← / ⇧→ · ⇧⌥← / ⇧⌥→ · ⇧⌘← / ⇧⌘→ | Select by character, word, or to the start / end of the command line |

## Panes

⌘D splits the active pane to the right and ⌘⇧D splits it down; the new pane opens in the same folder and gets focus. Splitting halves the pane; splitting several times in the same direction adds panes side by side instead of nesting them. Drag the divider between panes to resize them (no pane goes below 80 px), and when a pane is closed its space goes to its neighbor. Clicking a pane focuses it, and the others are dimmed. ⌘⌥ plus the arrow keys moves to the pane on that side, and ⌘[ / ⌘] cycle through panes in reading order. ⌘⇧⏎ maximizes the active pane within the tab and restores it.

⌘W closes the active pane (asking for confirmation if something is running) and focus moves to the previous one; with a single pane it closes the tab. The tab's × closes it along with all its panes. The tab title and the status bar reflect the active pane.

## Updates

Release builds look for a newer release 10 seconds after starting and every six hours, download it in the background and verify it: the archive is only kept if its SHA-256 and its minisign signature match the release's `latest.json`, and the signature must come from the key whose public half is built into the app ([`assets/update.pub`](assets/update.pub)). The status bar's right corner shows the running version (`v0.2.0`) or how far an update has got: `Checking for updates`, `New update available`, `Downloading update 42%`, then `Restart to update`. When it's ready, a notice above the tabs offers **Restart**: the new version replaces the installed one in place (`Moth.app`, `moth.exe` or `moth`) and Moth reopens with the same windows and tabs. If something is running in a tab (a command, an SSH session), it asks before ending it.

**Check for Updates…** (in the Moth menu and the command palette) looks right away and says what it found. `"check_updates": false` in the settings turns the automatic checks off. Development builds, and builds not made by the Release workflow, don't update themselves.

## Windows and session

⌘N opens another window, offset slightly from the current one and in the active pane's folder. ⌘Q asks for confirmation if anything is running in any window. Besides Shell, the menu bar has Edit (copy, paste, find, copy command output, clear) and Window (minimize, zoom, tabs and panes).

The app saves the windows (with their position), their tabs and the pane layout with each pane's folder to `session.json`, and reopens them the same way on relaunch. It doesn't restore processes, screen contents or SSH sessions. Quitting with ⌘Q keeps everything; closing a window by hand discards it, and if it was the last one, the next launch starts fresh. To never restore anything, set `"restore_session": false` in the settings.

## Keyboard

At the prompt, ⌥ and ⌘ edit like everywhere else in macOS (they send `ESC b`/`ESC f` and `⌃A`/`⌃E`/`⌃U`, which zsh, bash and readline understand). In full-screen programs (vim, less, htop) those keys send the standard xterm sequences.

By default ⌥+letter types the macOS character, because on layouts such as Spanish ⌥ is how you type `@`, `#` or `|`. "Use ⌥ as Meta" in the palette (⌘K) makes ⌥+key send `ESC` + key (⌥B, ⌥F, ⌥. in zsh); the choice persists across runs. On Linux and Windows Alt is Meta from the start, as in their terminals (AltGr still types characters).

## Closing tabs and quitting

If a tab has a running command or an SSH session, ⌘W, ⌘Q, the tab's close button or the window's close button ask for confirmation ("Close this tab?", "Close this pane?", "Quit Moth?") and list what would be interrupted (⏎ confirms, esc cancels; pressing the shortcut again also confirms). This needs the zsh integration to know what's running.

When the shell exits with `exit` or ⌃D, the tab closes. If it's killed by a signal or exits with an error right after starting (a broken `.zshrc`, for example), the tab stays open with the output and a banner: "Open New Shell" (⏎) starts a new shell in the same folder and "Close" (⌘W) closes the tab.

## Notifications, zoom and reopening tabs

When a command runs for at least 10 seconds and finishes in an inactive tab or while the window is in the background, the app flags the tab and shows a notice with the command, its result and duration. The notice is dismissed with its button. If the app is in the background, a desktop notification also appears with the result (✓ or ✕), the command and the duration (from the app itself on macOS, `notify-send` on Linux and a PowerShell toast on Windows); `"notifications": false` in the settings turns it off. On macOS the first one asks for permission, and Moth then has its own entry in System Settings → Notifications. A binary run outside `Moth.app`, as `cargo run` does, has no app identity and goes through `osascript`, so its notifications appear as Script Editor's. Requires the zsh integration.

Programs can call you too. When one rings the bell, sends a notification (OSC 9 or OSC 777) or reports its status with [OSC 7501](https://www.superlogical.com/rex/docs/build/program-status) (Claude Code does, with nothing to set up), Moth flags its tab if you're in another one, and with the app in the background it also shows a desktop notification: that the program needs your permission, has a question, finished or failed. A tab whose program is waiting for you stays flagged until it gets its answer. This works in any shell and over SSH, and each terminal can show at most 5 of these notifications every 30 seconds. `"notifications": false` turns off these desktop notifications as well.

Zoom changes the text in every tab, adjusts the cell size and persists across runs. The range is 8 to 32 points and ⌘0 resets it to 13.5 points.

⌘⇧T ("Reopen Closed Tab") brings back up to the last 20 folders of closed tabs, even after restarting the app. It opens a new shell: it doesn't restore processes or re-run SSH commands. Folders that no longer exist are skipped.

## Command blocks

With the zsh integration, the output is split into command blocks: a prompt, the command and what it printed.

- ⌘↑ and ⌘↓ ("Go to Previous Command") step through commands: the selected one is highlighted with an accent bar and scrolled to the top of the view. Past the last one, ⌘↓ returns to the bottom; typing anything clears the selection.
- ⌘⇧C copies the output of the selected command or, with nothing selected, of the last command ("Copy Last Command Output"). It copies only the output, without the prompt or the command. ⌘C does the same when no text is selected; where there are no blocks (no shell integration, or a full-screen program) it copies the visible screen, which is also "Copy Screen" in the palette.
- Right-clicking any row of a block highlights it, and Copy Output copies what that command printed. The menu also has Copy (the selected text), Paste and Select All.
- Commands that failed (including ⌃C) get a red bar in the left margin.

To delimit blocks, the PTY scanner inserts a few invisible zero-width characters after each end of prompt (`OSC 133;B`), which alacritty stores in the cell. That way blocks follow the text when scrolling, when the window is resized or when the scrollback drops old lines. These characters are stripped when copying and never drawn. The integration also reports how many rows the prompt takes up; with themes that build the prompt at runtime (p10k), that number can come up short and the block may include the first row of the next prompt.

## Find in output

⌘F ("Find in Output") opens a field above the terminal. It searches for literal text in the screen and scrollback, including wrapped lines; it highlights the match and scrolls the view to it. ⏎ finds the next match, ⇧⏎ the previous one and Esc closes the find bar. The ↑ and ↓ buttons also navigate, and the search wraps around at either end. Lowercase queries are case-insensitive; including an uppercase letter makes the search case-sensitive.

## Selection and mouse

Dragging selects, double-click selects a word, triple-click a line and Shift+click extends the selection; ⌘C copies it and typing clears it. Files dropped on a pane are typed as their paths, quoted for the shell. When a program requests the mouse (vim, htop, lazygit, Claude Code…), clicks, drags and the scroll wheel go to it in SGR or X10 format; hold Shift to select anyway.

## Completions

Tab at the prompt is the shell's completion, so navigating folders with `Doc` + Tab works like in any terminal. The app's suggestions are separate so they don't get in the way of that habit: the history suggestion appears in gray and is accepted with → or End (⌥→ takes only its next word, or the next folder of a path), and ⌃Space ("Show Suggestions") opens a popup with what can be typed at the cursor: commands (PATH, aliases, functions, builtins), subcommands and flags of common tools with their descriptions (nested ones too, as in `git stash pop` or `docker compose up`; flags already on the line aren't offered again), git branches (most recently committed first), files with changes for `git add`, `git restore` and `git diff`, `package.json` scripts, Makefile targets, hosts from `~/.ssh/config`, exported variables after a `$`, and paths; `cd` also offers the folders used lately, after the ones in the current folder. The rest of the selected candidate is shown in gray on the line, and a side panel shows its documentation (usage and flags). If there's only one candidate it's completed right away, and after completing a folder the popup reopens with its contents. With nothing to suggest, ⌃Space goes to the shell as usual. With `"tab_completion": "popup"` in the settings, Tab opens the popup as it used to. The specs live in [`assets/completions/specs.json`](assets/completions/specs.json) and can be extended.

## Fixes and the agent

When a command fails, Moth looks for a fix on the machine, without sending anything anywhere, and shows it in gray at the next prompt, with a note saying where it comes from. → or End accepts it, as with the history suggestion; it's typed on the prompt, not run. It finds:

- the command the tool itself printed (`git push` without an upstream → `git push --set-upstream origin main`);
- scripts piped into `sh`, `bash` or `zsh` that fail because standard input is not a terminal: suggests saving the script to a temporary file and rerunning it with input from `/dev/tty`. This supports simple `curl`, `wget` and `cat` pipelines, checks that the download or read succeeded before execution, and removes the temporary file afterward. Accepting and running the suggestion repeats the script, including any installation steps;
- the word the tool says you meant (`git stauts` → `git status`, `cargo biuld` → `cargo build`, `npm isntall` → `npm install`);
- a command name that's a typo of one on the PATH or an alias (`gti` → `git`), or a script in the current folder run without `./`;
- a folder or branch that's a typo of one that exists (`cd Documnets`, `git checkout mian`).

Commands interrupted with ⌃C (or another signal), and `grep`, `diff` and `test` returning 1 ("no match"), aren't treated as failures. This needs the zsh integration, which says what ran and how it ended.

For anything else there's the agent, any coding agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com) (ACP): Claude Code, Codex, Gemini CLI… With nothing fixed locally, the empty prompt after a failure shows ⌘⇧I ("Fix Last Command with Agent"), which sends the command, its exit code and the end of its output and asks for a corrected command. ⌘I ("Ask Agent for a Command…") opens a field to describe what you want in plain words ("find files over 100 MB modified this week"); whatever was typed at the prompt starts in it. The answer streams into a panel at the prompt: ⏎ puts the command on the prompt to review and ⌘⏎ runs it. Nothing runs on its own, and esc closes the panel.

The panel opens with an **AI** label, so it's clear from the start that what follows comes from a model, followed by the model answering and how. To answer in a second or two, each request runs on the agent's lightest model without reasoning: Haiku with thinking off for Claude; for Codex, whose models always reason a little, the Luna model at its lowest effort. Moth picks them from the options the agent announces (ACP session config options), by what their names and descriptions say, so new models are picked up without an update. An agent that announces none keeps its own model. `agent_options` in the settings chooses them instead:

```json
{ "agent_options": { "model": "sonnet", "reasoning": true, "effort": "medium" } }
```

- `model`: a model the agent offers, by its id or its name (`"sonnet"`, `"6 Luna"`), or `"auto"` (the default) for the lightest.
- `reasoning`: `false` (the default) answers without reasoning where the agent allows it (Claude) and at the lowest effort elsewhere; `true` lets the model reason.
- `effort`: a reasoning effort the model offers (`"low"`, `"medium"`, `"high"`…), or `"auto"` (the default) for the lowest.
- Any other option the agent announces, by its id, like Codex's `"fast-mode": "on"`. The permission mode can't be set: the agent stays without tools.

What the agent doesn't offer is left as it was, and the panel says why.

What the agent gets is kept to a minimum and checked for secrets first:

- Only the failed command, its exit code and its last 60 lines (6 KB) of output; for ⌘I, the request, the names of the files in the current folder (not their contents) and the previous command. Plus the folder (with your home folder as `~`), the git branch, the shell and the OS. Never history, environment variables or files.
- Secrets are replaced with `[REDACTED]` before sending: private keys, tokens with a known format (GitHub, GitLab, AWS, OpenAI, Anthropic, Stripe, Slack, Google, npm, JWTs…), values named like secrets (`DB_PASSWORD=…`, `"api_key": …`, `--token …`), passwords in URLs (`https://user:…@host`), `Authorization` and `Cookie` headers, `curl -u user:…`, `mysql -p…`, and long random-looking strings. The panel says how many were removed, and "What was sent" shows the context exactly as the agent received it.
- The output of commands that print secrets (`env`, `printenv`, `cat .env`, key files, `~/.aws` and `~/.ssh`, `gh auth token`, `kubectl get secret`, password managers…) isn't sent at all, only the command.
- On production hosts (see SSH sessions) the agent is off.
- The agent gets no file system or terminal from Moth, every permission it asks for (to run a tool, edit a file) is refused, and its sessions run in an empty folder (`agent` in the settings folder). Each request is a new session, so nothing from one carries over to the next. ([Agent mode](#agent-mode) is the exception: there the agent works in your folder.)

The agent is launched when first needed and stopped after 10 minutes without requests. To choose it, set `agent` in the settings:

```json
{ "agent": "claude" }
```

- `"claude"` and `"codex"` run the agent's ACP adapter ([claude-agent-acp](https://github.com/agentclientprotocol/claude-agent-acp), [codex-acp](https://github.com/agentclientprotocol/codex-acp)) with `npx`, at a version Moth pins: there's nothing to install but Node.js. The first request downloads it, which takes a few seconds; npm keeps it for the next ones.
- `"gemini"` runs Gemini CLI (`gemini --acp`), which speaks ACP itself.
- An object runs any other agent: `{ "command": "my-agent", "args": ["--acp"], "env": {} }`.
- `false` turns it off.

Without `agent`, Moth uses an adapter installed by hand (`claude-agent-acp`, `claude-code-acp`, `codex-acp`) if there's one on the shell's PATH, or else the agent of the first of `claude`, `codex` and `gemini` it finds there.

The agent signs in its own way, with the login of its CLI (`claude`, `codex login`, `gemini`), so Moth never sees API keys. If it isn't logged in, the panel says which command to run.

## Agent mode

⌘⇧A ("Agent Mode") opens a conversation with the agent in a panel beside the terminal, as in Warp. Describe a task ("find why the tests fail and fix it") and the agent works on it in the tab's current folder: it reads files, runs commands and edits, and each step shows in the panel with its output (the last lines; "Show all" for the rest) or, for an edit, the lines added and removed. Follow-up messages continue the same conversation; ⏎ sends, esc stops the agent while it works or goes back to the terminal, ⌘⇧A moves between the two and × ends the conversation.

Commands that only read run on their own; anything else waits for you:

- **Runs on its own**: commands that only read and print, like `ls`, `cat`, `grep`, `rg`, `find`, `wc`, `head`, `diff`, `jq`, `git status`, `git log`, `git diff`, `git branch` (listing), `cmd --version`, and pipes and `&&` chains made only of them. Reading files inside the folder doesn't ask either.
- **Asks** (⏎ runs it, esc turns it down): everything else, like `cargo build`, `npm install`, `mkdir`, `git commit`, edits, and anything Moth can't follow: `$(…)`, a redirection into a file, a subshell, a program given by path, variables set before the command, or options that run other programs (`find -exec`, `rg --pre`, `git -c`). Commands that print secrets (`cat .env`, `printenv`) and files outside the folder ask too.
- **Asks with a warning**: what can't be undone, like `rm`, `sudo`, `chmod`, `kill`, `git push --force`, `git reset --hard`, `git clean`, `find -delete`, `docker … prune`, `kubectl delete`, `… publish`, or a download piped into a shell (`curl … | sh`).

When a command asks, ⌘⏎ ("Always allow") runs it and lets commands that start the same way (`cargo test`, `npm run`) run on their own for the rest of the conversation; for an edit it allows the next edits inside the folder. It's never offered for what comes with a warning. To allow or warn about commands for good, list how they start in the settings:

```json
{ "agent_mode": { "allow": ["cargo test", "cargo build", "make"], "deny": ["git push"] } }
```

`allow` runs them without asking, except what comes with a warning; `deny` always asks, with a warning, even if they only read.

The agent is the one from the `agent` setting, and agent mode starts it in its most careful mode (Codex's read-only sandbox, Claude's "Manual"), so anything beyond reading comes to Moth first; the panel shows the mode in use. Each conversation runs its own agent process, with the agent's own model and settings (`agent_options` is for ⌘I), so ⌘I stays quick meanwhile. Unlike ⌘I, the agent sees the files it reads and the output of the commands it runs; what you type (and command output from SSH sessions) is still checked for secrets before it's sent. In SSH sessions, Moth attaches a built-in MCP bridge (`moth_ssh`) so the agent runs commands directly inside the active SSH terminal with the same approval rules (and on production hosts, every command asks before running).

## Links

URLs in the output (`http`, `https`, `ftp`, `file`, `mailto`), including ones wrapped across two rows, and OSC 8 hyperlinks (`ls --hyperlink`, compilers) are underlined on hover and open in the default browser with a click. They open when the button is released over the same link, and a click that only activates the window opens nothing. On the line you're typing, a click still moves the cursor. For safety, other schemes are never opened, even when they arrive via OSC 8.

File paths are links too, with their line and column if the output includes them: `src/main.rs:12:5` (rustc, grep, go, pytest), `src/app.ts(12,5)` (tsc) and `File "app.py", line 7` (Python). They're resolved against the tab's current folder (also `~/…`, absolute paths and the `a/…` and `b/…` paths from `git diff`), and are only underlined if the file exists. A click opens them in the editor:

- the one set as `editor` in the settings, or the first one found among Zed, Cursor, VS Code, Windsurf and Sublime Text (on the shell's PATH or inside the app in `/Applications`);
- if none is found, the system's default app for the file, without jumping to the line. Programs and scripts (an executable file, `.app`, `.command`, `.exe`, `.bat`…) are shown in the file manager instead, so a link in the output never runs anything.

Right-clicking a link adds its own entries to the menu: for a file, Open, Show in Finder (Show in File Explorer on Windows, Show in File Manager on Linux), Open Folder in New Tab, Copy Path and, when the output gives a line, Copy Path and Line; for a folder, Show in Finder, Open in New Tab and Copy Path; for a URL, Open Link and Copy Link. In a program that uses the mouse (vim, htop), right-click goes to the program unless Shift is held.

Terminal editors (vim, nvim, helix, nano, micro, kak) open in a new tab. In an SSH session paths aren't links, since they're files on the server. Local `file://` hyperlinks also go to the editor; one that leads to a folder or an app bundle is shown in the file manager, and `file://` links are never handed to the system as URLs.

## Settings

"Open Settings (font, editor, scrollback)" in the palette (⌘K) creates and opens `config.json` in the settings folder. Everything is optional:

```json
{
  "font_family": "JetBrainsMono Nerd Font",
  "editor": "zed",
  "scrollback": 10000,
  "restore_session": true,
  "notifications": true,
  "tab_completion": "shell"
}
```

- `font_family`: the terminal font. With Geist Mono (the default), starship or p10k icons come from "Symbols Nerd Font" if you have it installed.
- `editor`: `zed`, `code`, `cursor`, `windsurf`, `subl`, `idea`, `nvim`, `hx`… or a template with `{file}`, `{line}` and `{column}`, such as `"myeditor --goto {file}:{line}"`.
- `scrollback`: lines kept by each new tab (up to 100,000).
- `restore_session`: reopen the previous session's windows, tabs and panes (on by default).
- `shell`: the shell each new tab runs, as a command line (`zsh`, `nu`, `cmd.exe`, `wsl.exe`…); unset, `$SHELL` on macOS and Linux and PowerShell on Windows.
- `notifications`: a desktop notification when a long command finishes, or a program needs you, while the app is in the background (on by default).
- `tab_completion`: `"shell"` (default) leaves Tab to zsh's completion; `"popup"` makes Tab open the app's suggestions.
- `check_updates`: look for new releases automatically (on by default; see [Updates](#updates)).
- `agent`: the ACP agent for ⌘I and ⌘⇧I: `"claude"`, `"codex"`, `"gemini"`, `{"command": …, "args": […], "env": {…}}` for another one, or `false` to turn it off; unset, the first one found on the PATH (see [Fixes and the agent](#fixes-and-the-agent)).
- `agent_options`: the agent's model, `reasoning` (`false` by default), `effort` and any other option it announces; unset, the lightest model without reasoning (see [Fixes and the agent](#fixes-and-the-agent)).
- `agent_mode`: `allow` and `deny`, lists of how commands start (`"cargo test"`): what agent mode runs without asking, and what always asks with a warning (see [Agent mode](#agent-mode)).

The file is reloaded when the window regains focus. A misspelled key or an invalid value shows a notice at startup or on reload, and only that setting falls back to its default; the others still apply. A file that isn't valid JSON shows a notice too: at startup the defaults are used, and on reload the settings in use are kept. If the `shell` can't start, the tab opens with the default shell instead.

## Command palette and history

⌘K opens the command palette: actions (with their shortcuts), open tabs and recent folders, which open in a new tab. ⌘R ("Search History") opens the zsh history search: it starts with whatever was already typed at the prompt, filters with fuzzy matching and highlights the matching characters. ⏎ puts the command on the prompt for editing and ⌘⏎ runs it. Commands run in Moth show the folder of their last run and, if that run failed, its exit code; Tab (or a click on the chips under the field) switches between all of the history, the commands run in the current folder ("This folder") and the ones that failed last time ("Failed"). Clicking the branch in the status bar (or "Switch Branch…" in the palette) opens the same picker with the local branches.

## SSH sessions

When you run `ssh` (with the zsh integration), the app recognizes the destination (`user@host`, `-p`, `-J`, `-l`, `ssh://…`) and resolves it with `ssh -G`, which applies your `~/.ssh/config` without connecting. For the duration of the session:

- the tab shows the host with a ⇄ icon, its chip (`PROD`, `STG`…) and the top line in the host's color;
- the status bar switches to `user@host`, `hostname:port`, the remote folder (if the server puts it in the title, as Debian and Ubuntu do) and the time connected;
- if the host is production, a banner appears below the tabs, a border surrounds the terminal, and pasting multiple lines asks for confirmation (esc cancels, ⌘⏎ is "Paste Anyway").

If `ssh` exits with code 255 (the connection dropped), the tab is struck through and gets a button to reconnect (also ⌘⇧R or "Reconnect" in the palette). "Connect to…" in ⌘K lists dropped sessions, hosts from `~/.ssh/config` (following its `Include`s) and `ssh` commands from history; ⏎ opens a new tab and ⌘⏎ connects in the current one.

Each host's identity is defined in `hosts.json` in the settings folder. Each rule is matched (glob with `*` and `?`) against the alias and against the real hostname; the first match wins:

```json
{
  "hosts": [
    { "match": "prod-*", "label": "PROD", "color": "red", "production": true },
    { "match": "*.staging.internal", "label": "STG", "color": "cyan" }
  ]
}
```

`color` accepts ANSI colors from the theme (`red`, `green`, `yellow`, `blue`, `magenta`, `cyan`) or a hex value. Without that file, built-in rules are used: `*prod*`, `*production*` and `*live*` as production, and `*staging*` and `*stg*` as STG. If you create the file, it replaces those rules. Hosts without a rule get a stable color based on their name.

## Themes

Colors come from tokens (the ones on the design's "Tokens and components" sheet): UI, status, command-line syntax and the 16 ANSI colors. Two themes ship with the app, **Graphite** (dark) and **Graphite Light**. "Change Theme…" in the palette (⌘K) opens the picker: ↑↓ shows a live preview, ⏎ saves it and esc goes back to the previous one. Switching also recolors the output already on screen and the prompt, since they use ANSI colors resolved against the active theme.

To create a theme, add a `.json` file to the `themes` folder inside the settings folder. It inherits from `base` (Graphite if omitted), so only the colors that change are needed; the picker re-reads the folder every time it opens:

```json
{
  "name": "Graphite Orange",
  "base": "Graphite",
  "ui": { "accent": "#FF9F43" },
  "syntax": { "command": "#FF9F43" }
}
```

The available keys are in [`assets/themes/graphite.json`](assets/themes/graphite.json). An invalid color or a misspelled key invalidates the theme, and the error goes to the app log.

## Logging and security

App errors (an invalid theme or `hosts.json`, a tab that failed to open) are written to the log (see the table at the top), in addition to standard output. So are the errors gpui and other libraries report (the renderer, the windowing system); `MOTH_LOG=info` (or `debug`, `trace`) shows more of what they say on standard error, which helps when the window stays blank or doesn't open.

The app used to be called terminalapp (macOS only). The first time Moth starts, if `~/Library/Application Support/terminalapp` exists and there's no `moth` folder yet, it's moved over wholesale, so settings, themes, hosts and the session are kept.

Programs can copy to the clipboard with OSC 52 (handy for copying from vim or tmux on a remote server), but can't read it: that way an SSH server or a file full of escape sequences can't grab what you copied.

## zsh integration

When a tab opens with zsh, the app installs `assets/shell/zsh/` into `shell/zsh` inside the settings folder and starts zsh with `ZDOTDIR` pointing there. That `.zshenv` restores your `ZDOTDIR`, sources your `.zshenv` and then the integration; `.zprofile` and `.zshrc` are still your own.

The integration emits OSC 133 (prompt and command start/end, with exit code; the end of prompt also carries the prompt's row count and whether the previous command failed), OSC 7 (current directory) and a custom OSC 7777: the line being edited on every keystroke, the command run, `HISTFILE`, `PATH`, the names of aliases, functions and builtins, and the names (not the values) of the exported variables. Each one is wrapped as `OSC 7777;<token>;…`, with a random token the app hands the integration in `MOTH_TOKEN` (the script unsets it, so programs don't inherit it). The app ignores sequences without the token, so a file or a server that prints them can't pose as the shell (to put a command on the "Reconnect" button, say). The app picks these up from the PTY output before handing it to alacritty, and uses them to:

- highlight the line you're typing (command, subcommand, flags, strings, paths, operators, variables; unknown commands get a red squiggle);
- suggest in gray the rest of a history command that starts the same way; → or End accepts it and ⌥→ takes its next word. Recent commands come first, but one run before in the current folder, or run often, beats a newer one; one that failed last time falls behind, and one the shell didn't find (a typo) is only suggested when nothing else matches. For this Moth keeps a log of the commands run in it, with the folder and exit code of each (`runs.jsonl` in the settings folder, at most 20,000 lines; on macOS and Linux only you can read it); like zsh with `HIST_IGNORE_SPACE`, a line typed with a space in front isn't logged;
- move the cursor where you click on the line you're typing, like in an editor (including wrapped lines and wide characters);
- show the running command or the folder in the tab, and the path plus the last command's result and duration in the status bar;
- show the git status on every prompt (branch, `↓`/`↑` relative to upstream, `+` staged, `~` modified, `?` untracked, `!` conflicted). Picking a branch in the picker types and runs `git switch` in the shell, so the result or any error stays visible. Switching only works with the shell at the prompt, not while a command is running.

If you use macOS's default zsh prompt, the integration replaces it with one in the app's style: a dim header with the folder (the last three if the path is long), the branch, the previous command's result and duration, and the time; below it, `❯` in green, or red if the command failed, with a blank line between blocks. If you have your own prompt (starship, p10k…) it's left alone; to disable it anyway, set `MOTH_PROMPT=0` in your `.zshrc`.

If a tab's folder disappears, most likely because its volume was unmounted (an external disk unplugged, a network share dropped), a card in the corner of the tab says so; the app checks every two seconds, off the main thread. A shell left in a folder like that can't use it even once the volume is back (`ls` fails until you `cd` again), so with the zsh integration the tab goes back into the folder by itself: the app sends the shell `SIGUSR1` when the folder reappears and the shell is at the prompt, and every prompt checks it too (after a command that was running when it came back). If your `.zshrc` already handles `USR1`, only the prompt check applies. In other shells the card says so, and you `cd` back yourself.

On macOS, if the app gets no locale (when launched from Finder), it passes the shell a UTF-8 `LANG` based on the macOS language, so accented and other non-ASCII characters work.

The integration works wherever zsh runs: macOS, Linux, and zsh inside WSL or MSYS2 on Windows when it's set as the `shell`. The scanner that reads its sequences runs on every platform, so any other shell that emits plain OSC 133 marks gets command blocks too (in tabs without the zsh integration, the standard OSC 133 and OSC 7 are taken as they come, and OSC 7777 never).

Other shells work the same, just without these features.

## Building and releasing

To build the macOS app bundle locally:

```bash
cargo build --release
.github/scripts/bundle-macos.sh target/release/moth "$(cargo pkgid | sed 's/.*[#@]//')" dist
codesign --force --deep --sign - dist/Moth.app
open dist/Moth.app
```

`bundle-macos.sh` wraps the binary in `Moth.app` with the icon, the license and an `Info.plist` carrying the Cargo.toml version. The ad-hoc signature is enough to run it on your own Mac.

Three GitHub Actions workflows cover the rest:

- **CI** runs on every push to `main` and every pull request, on macOS, Linux and Windows: `cargo fmt --check`, `clippy -D warnings` and the tests on each; a debug build of the bundle on macOS; and on Linux the debug build opened for 30 seconds on X11 and on Wayland (`.github/scripts/launch-linux.sh`, with Mesa's software Vulkan).
- **Release PR** is run by hand from `main`. [release-plz](https://release-plz.dev) opens (or updates) a pull request that raises the version in Cargo.toml from the [conventional commits](https://www.conventionalcommits.org) since the last `v*` tag and adds them to `CHANGELOG.md`: `feat:` raises the minor version, `fix:` the patch. Configuration in `release-plz.toml`.
- **Release** runs when that pull request is merged: it tags `v<version>` and builds every download described in [Download](#download):
  - macOS: Apple Silicon and Intel builds merged into one universal app with `lipo`, as a `.dmg` (with the usual link to Applications) and a `.zip`;
  - Linux: built on Ubuntu 22.04, so it runs with glibc 2.35 or newer, as a `.tar.gz` with `packaging/linux/` (desktop entry, `install.sh`, README) and the icon;
  - Windows: `moth.exe` with the C runtime linked in (`.cargo/config.toml`, checked on every release) and the icon embedded (`build.rs`), as a `.zip`.

  The Linux and Windows downloads are unpacked and opened for 30 seconds before they're published. Then `SHA256SUMS` and the files go up as a GitHub release. Pushing a `v*` tag by hand does the same; running it by hand from a branch only builds and keeps the files as workflow artifacts.

Releases aren't notarized: without Apple's secrets the macOS app gets an ad-hoc signature (Apple Silicon refuses to run unsigned binaries) and users allow it once in Privacy & Security, as described in [Download](#download). If a Developer ID is set up later, these repository secrets make the workflow sign, notarize and staple the app and the disk image, with no other change:

| Secret | Contents |
| --- | --- |
| `MACOS_CERTIFICATE` | The Developer ID Application certificate exported as `.p12`, base64-encoded |
| `MACOS_CERTIFICATE_PASSWORD` | The `.p12` password |
| `APPLE_API_KEY` | An App Store Connect API key (`.p8`), base64-encoded |
| `APPLE_API_KEY_ID` | That key's ID |
| `APPLE_API_ISSUER_ID` | The issuer ID from App Store Connect |

Each release also publishes `latest.json`, which the in-app updater reads from the latest release, and a minisign signature (`.minisig`) for every archive it installs (`.github/scripts/update-manifest.sh`). The workflow builds the app with `MOTH_REPOSITORY` set to the repository, which is where it then looks for updates. The app only installs archives signed by the key whose public half is `assets/update.pub`, and the workflow checks its signatures against that file. The secret half is the **`UPDATE_SIGNING_KEY`** repository secret (the passwordless minisign secret key file's contents); a release fails without it. Keep a backup of it: without it, no update can be signed for the copies already installed. To replace the key, generate a passwordless pair (`minisign -G -W`), put the public key in `assets/update.pub` and the secret in the repository secret; copies installed before the change will need one manual download.

The icon artwork is `assets/branding/moth-terminal-transparent.png`. The macOS script `assets/branding/icon.swift` resizes it into every platform format; after changing the artwork, regenerate every format (`moth.icns`, `moth.ico`, `moth.png`, `moth-256.png`) with `swift assets/branding/icon.swift assets/branding/moth.icns`.

## Project structure

- `src/workspace.rs`: the window, its tabs and panes (creating, splitting, focusing, closing), session snapshots and terminal events. Its submodules in `src/workspace/`: `actions.rs` (key bindings and actions), `palette.rs` (command palette and the history, branch, theme and host pickers), `chrome.rs` (tab bar, status bar, remote status bar and production strip), `close.rs` (what closing would kill, and the confirmation) and `pane_view.rs` (drawing the pane tree and its dividers).
- `src/panes.rs`: a tab's pane tree (split, close, resize, neighbor in each direction).
- `src/session.rs`: saves and restores windows, tabs and panes.
- `src/notify.rs`: desktop notifications (gpui's on macOS, or `osascript` outside the bundle; `notify-send`; a PowerShell toast).
- `src/update/`: the updater with no UI: release manifest, verified downloads and in-place installs.
- `src/updates.rs`: the app's side of updates: the schedule, the status bar, the notice and the restart.
- `src/process.rs`: finding programs on the PATH and starting them in the background, per platform.
- `src/signals.rs`: what programs tell the terminal: notifications (OSC 9, OSC 777) and their status (OSC 7501).
- `src/shortcuts.rs`: shortcuts written the macOS way and translated for Linux and Windows.
- `src/terminal.rs`: PTY + `alacritty_terminal`, events to gpui.
- `src/terminal_view.rs`: a session's view: keys, copy, zoom, command navigation and the render that puts it together. Its submodules in `src/terminal_view/`: `grid_layout.rs` (the grid painted with gpui's text system: runs, backgrounds, cursor, selection, block decorations), `pointer.rs` (mouse, selection, wheel, mouse reporting), `link_hover.rs` (links under the mouse), `context_menu.rs` (the right-click menu, with a link's entries), `edit_line.rs` (where the line being typed sits, for clicks and highlighting), `completion_menu.rs` (the suggestions popup), `output_search.rs` (⌘F), `overlays.rs` (paste guard, exit banner, fix hint, agent panel) and `input_handler.rs` (IME).
- `src/shell.rs`: zsh script installation, OSC detection in the PTY, history.
- `src/ssh.rs`: recognizes the `ssh` command, resolves it with `ssh -G` and reads `~/.ssh/config`.
- `src/hosts.rs`: `hosts.json` rules (label, color, production).
- `src/git.rs`: repo status (`git status --porcelain=v2`), branch list, switch command.
- `src/highlight.rs`: command-line lexer for highlighting.
- `src/picker.rs`: overlay picker (virtualized list, sections, keyboard) used by the palette, history and branches.
- `src/text_input.rs`: single-line text field with IME (the `ui` crate doesn't ship one).
- `src/fuzzy.rs`: fuzzy matching with scoring and positions for highlighting.
- `src/state.rs`: last folder, recent folders, theme, zoom and ⌥ as Meta.
- `src/log.rs`: errors to stderr and to the log file.
- `src/glyphs.rs`: block elements (`▀▄█▐▛▜`…) and box-drawing lines (`─│╭╮`…) drawn as cell-filling rectangles, so logos like Claude Code's and TUI borders don't show gaps.
- `src/blocks.rs`: command blocks: invisible marks in the grid, each command's output and result.
- `src/completions.rs`: completion engine (parses the line, picks the source, ranks and applies).
- `src/fixes.rs`: fixes for a failed command found on the machine (the tool's own suggestion, typos of commands, folders and branches).
- `src/agent.rs`: the ACP client: finds and launches the agent, builds the prompts, reads the answer.
- `src/agent_panel.rs`: the agent's panel at the prompt (⌘I, ⌘⇧I).
- `src/agent_mode.rs`: agent mode (⌘⇧A): the conversation with the agent, its tool calls and permission requests. In `src/agent_mode/`: `policy.rs` (which commands run without asking), `ssh_bridge.rs` (MCP stdio bridge and live SSH PTY command execution) and `panel.rs` (the panel beside the terminal).
- `src/redact.rs`: takes secrets out of what's sent to the agent.
- `src/mouse.rs`: mouse reporting to programs that request it (SGR and X10).
- `src/links.rs`: URLs and paths with line and column in the output, allowed schemes.
- `src/editor.rs`: opens files in the editor (detection, per-editor position arguments, terminal editors).
- `src/config.rs`: `config.json` (font, editor, scrollback), reloaded when the window regains focus.
- `src/keys.rs`: special keys → escape sequences.
- `src/tokens.rs`: design tokens, JSON theme loading with inheritance, spacing and radius metrics.
- `src/theme.rs`: applies the active theme to the app and to Zed's theme system (for the `ui` components), with live switching.
- `src/components.rs`: design components: `TabItem`, `Kbd`, `KindBadge`, `StatusDot`, `BlockStatus`.
- `src/palette.rs`: grid colors (ANSI, 256, truecolor) resolved through the tokens.
- `assets/branding/`: the app icon in every format, and the script that draws it.
- `packaging/`: what goes next to the executable in the Linux and Windows downloads.
- `build.rs`, `moth.rc`: embed the icon in `moth.exe`.
- `.github/`: the CI, Release PR and Release workflows, and the scripts that bundle and notarize the app.

## Licenses

Zed's `ui` crate is GPL-3.0-or-later, so this project is too. The Geist fonts (`assets/fonts`) are OFL; the icons in `assets/icons` come from the Zed repo.
