//! Agent mode's panel, beside the terminal: the conversation, each command and edit the agent
//! makes with its output, and the requests waiting for the user (⏎ allows, ⌘⏎ allows that kind
//! of command for the rest of the conversation, esc turns it down).

use std::{
    borrow::Cow,
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use agent_client_protocol::schema::v1::{
    PermissionOption, PermissionOptionId, PermissionOptionKind, ToolCallStatus, ToolKind,
};
use alacritty_terminal::event_loop::{EventLoopSender, Msg};
use futures::{
    StreamExt as _,
    channel::oneshot,
    future::{self, Either},
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    ScrollHandle, Subscription, Task, Window, div, prelude::*, px, relative,
};
use ui::{
    Button, ButtonCommon, ButtonSize, ButtonStyle, Clickable, Color, Icon, IconButton, IconName,
    IconSize, Label, LabelCommon, LabelSize, h_flex, v_flex,
};

use super::{
    Conversation, Event, FileDiff, Permission, SelectOption, SessionOptions, ToolUpdate,
    TurnHandle,
    policy::{self, Rules, Verdict},
    ssh_bridge::{self, CaptureParser, CaptureStep, SshExecRequest, SshExecResponse},
};
use crate::{
    agent::{self, AgentCommand, Resolution},
    agent_panel::ai_badge,
    components::{HostChip, Kbd},
    hosts::HostColor,
    shortcuts,
    state::AgentModelSelection,
    terminal::{RemoteSession, Terminal},
    terminal_view::ToggleAgentMode,
    text_input::{Changed, TextInput},
    theme::MONO_FONT_FAMILY,
    tokens::{TokensExt, metrics, tint},
};

/// Output kept for each tool call, from its end.
const OUTPUT_BYTES: usize = 64 * 1024;
/// Output lines shown until the user asks for all of them.
const SHOWN_LINES: usize = 8;
const ALL_LINES: usize = 400;

pub enum AgentModeEvent {
    /// The × button: end the conversation.
    Close,
    /// Give the keyboard back to the terminal.
    FocusTerminal,
}

enum Entry {
    User(String),
    Agent(String),
    Tool(ToolEntry),
    Notice { text: String, error: bool },
}

struct ToolEntry {
    id: String,
    kind: ToolKind,
    title: String,
    status: ToolCallStatus,
    command: Option<String>,
    paths: Vec<PathBuf>,
    output: String,
    exit_code: Option<i32>,
    diffs: Vec<FileDiff>,
    approval: Approval,
}

enum Approval {
    None,
    /// Ran without asking.
    Auto,
    Waiting(Box<Ask>),
    Approved,
    Rejected,
}

struct Ask {
    verdict: Verdict,
    kind: AskKind,
    remember: Remember,
    /// True when the agent requested a local tool during an SSH session.
    local_in_ssh: bool,
}

enum AskKind {
    Acp {
        options: Vec<PermissionOption>,
        reply: oneshot::Sender<Option<PermissionOptionId>>,
        /// Approved SSH command ticket, consumed when the matching `ssh_run` MCP call arrives.
        remote_command: Option<String>,
    },
    RemoteExec {
        tool_id: Option<String>,
        command: String,
        timeout_secs: u64,
        reply: oneshot::Sender<SshExecResponse>,
    },
}

#[derive(Clone, PartialEq)]
struct RemoteContext {
    host: String,
    label: Option<String>,
    color: HostColor,
    production: bool,
}

impl RemoteContext {
    fn from_session(remote: &RemoteSession) -> Self {
        Self {
            host: remote.user_at_host(),
            label: remote.identity.label.clone(),
            color: remote.identity.color,
            production: remote.identity.production,
        }
    }
}

struct QueuedSshExec {
    tool_id: Option<String>,
    synthetic: bool,
    command: String,
    timeout_secs: u64,
    reply: oneshot::Sender<SshExecResponse>,
}

/// Sends Ctrl+C to the SSH PTY on drop if a remote command is actively running when cancelled.
struct CancelGuard {
    writer: EventLoopSender,
    interrupt: Arc<AtomicBool>,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.interrupt.load(Ordering::Acquire) {
            let _ = self.writer.send(Msg::Input(Cow::Borrowed(b"\x03")));
        }
    }
}

/// What "Always allow" covers for the rest of the conversation.
#[derive(Clone)]
enum Remember {
    /// Commands that start this way (`cargo test`).
    Commands(Vec<String>),
    /// Every edit inside the folder.
    Edits,
    Nothing,
}

#[derive(Clone, Copy)]
enum Answer {
    Allow,
    Always,
    Reject,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    Model,
    Effort,
}

#[derive(Clone, Copy)]
struct OptionMenu {
    kind: MenuKind,
    selected: usize,
}

pub struct AgentModePanel {
    terminal: Entity<Terminal>,
    focus_handle: FocusHandle,
    input: Entity<TextInput>,
    agent: Result<AgentCommand, String>,
    conversation: Option<Conversation>,
    /// Where the conversation works locally, fixed when it starts.
    cwd: Option<PathBuf>,
    /// The remote SSH session this conversation works on, when started in SSH.
    remote: Option<RemoteContext>,
    /// The agent's mode, as it names it ("Read-only", "Manual").
    mode: Option<String>,
    /// Selectable model and reasoning effort advertised by the active session.
    options: SessionOptions,
    /// User's chosen model and effort for this agent (persisted across sessions).
    selection: AgentModelSelection,
    /// True while waiting for the ACP session's initial `Ready` event.
    loading_options: bool,
    /// True while a live model/effort switch request is in flight.
    switching_option: bool,
    /// Whether the first turn's preface was already sent in the current session.
    prefaced: bool,
    /// Open model or reasoning effort selector popover.
    open_menu: Option<OptionMenu>,
    entries: Vec<Entry>,
    /// The turn in progress: dropping it cancels the turn.
    turn: Option<TurnHandle>,
    remembered: Vec<String>,
    allow_edits: bool,
    /// One-time approval tickets granted via ACP permission for `ssh_run` commands.
    approved_remote: VecDeque<String>,
    /// Queued SSH commands waiting for the single live SSH PTY.
    pending_ssh_execs: VecDeque<QueuedSshExec>,
    /// Currently running SSH PTY command task (dropping it interrupts and cancels).
    ssh_exec_running: Option<Task<()>>,
    next_ssh_id: usize,
    /// The user turned a request down in this turn: the turn ending early is expected.
    rejected: bool,
    expanded: HashSet<String>,
    scroll: ScrollHandle,
    _events: Option<Task<()>>,
    _input_changed: Subscription,
}

impl EventEmitter<AgentModeEvent> for AgentModePanel {}

impl AgentModePanel {
    pub fn new(terminal: Entity<Terminal>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_path = search_path(&terminal, cx);
        let agent = match agent::find(&search_path, cx) {
            Resolution::Found(command) => Ok(command),
            Resolution::Off => Err("The agent is off (\"agent\": false in the settings).".into()),
            Resolution::NotFound(why) => Err(format!(
                "{why}. Install an ACP adapter or set \"agent\" in the settings."
            )),
        };
        let input = cx.new(|cx| TextInput::new("Ask the agent to do something…", cx).multiline(6));
        let input_changed = cx.subscribe(&input, |_, _, _: &Changed, cx| cx.notify());
        input.focus_handle(cx).focus(window, cx);
        let selection = match &agent {
            Ok(cmd) => {
                let saved = crate::state::saved_agent_model(&cmd.name);
                let configured = &crate::config::get(cx).agent_mode;
                AgentModelSelection {
                    model: saved.model.or_else(|| configured.model.clone()),
                    effort: saved.effort.or_else(|| configured.effort.clone()),
                }
            }
            Err(_) => AgentModelSelection::default(),
        };
        let mut panel = Self {
            terminal,
            focus_handle: cx.focus_handle(),
            input,
            agent,
            conversation: None,
            cwd: None,
            remote: None,
            mode: None,
            options: SessionOptions::default(),
            selection,
            loading_options: false,
            switching_option: false,
            prefaced: false,
            open_menu: None,
            entries: Vec::new(),
            turn: None,
            remembered: Vec::new(),
            allow_edits: false,
            approved_remote: VecDeque::new(),
            pending_ssh_execs: VecDeque::new(),
            ssh_exec_running: None,
            next_ssh_id: 0,
            rejected: false,
            expanded: HashSet::new(),
            scroll: ScrollHandle::new(),
            _events: None,
            _input_changed: input_changed,
        };
        if panel.agent.is_ok() {
            panel.start(cx);
        }
        panel
    }

    fn agent_name(&self) -> String {
        self.agent
            .as_ref()
            .map_or_else(|_| "the agent".to_string(), |agent| agent.name.clone())
    }

    fn working(&self) -> bool {
        self.turn.is_some()
    }

    fn waiting(&self) -> bool {
        self.entries.iter().any(|entry| {
            matches!(
                entry,
                Entry::Tool(ToolEntry {
                    approval: Approval::Waiting(_),
                    ..
                })
            )
        })
    }

    fn active_remote(&self, cx: &App) -> Option<RemoteContext> {
        self.terminal
            .read(cx)
            .shell()
            .remote
            .as_ref()
            .map(RemoteContext::from_session)
    }

    /// Why the conversation can't start here, if it can't.
    fn unavailable(&self) -> Option<String> {
        if let Err(why) = &self.agent {
            return Some(why.clone());
        }
        None
    }

    fn reset_conversation(&mut self) {
        self.turn = None;
        self.conversation = None;
        self._events = None;
        self.mode = None;
        self.cwd = None;
        self.remote = None;
        self.prefaced = false;
        self.loading_options = false;
        self.switching_option = false;
        self.open_menu = None;
        self.remembered.clear();
        self.allow_edits = false;
        self.approved_remote.clear();
        self.cancel_ssh_execs("Conversation restarted.");
        self.reject_waiting();
    }

    fn current_local_cwd(&self, cx: &App) -> PathBuf {
        self.terminal
            .read(cx)
            .shell()
            .cwd
            .clone()
            .filter(|cwd| cwd.is_dir())
            .or_else(crate::state::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    fn cancel_ssh_execs(&mut self, reason: &str) {
        self.ssh_exec_running = None;
        for queued in self.pending_ssh_execs.drain(..) {
            let _ = queued.reply.send(SshExecResponse::error(reason));
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.input.read(cx).text().trim().to_string();
        if request.is_empty() || self.working() {
            return;
        }
        if let Some(why) = self.unavailable() {
            self.notice(why, true);
            cx.notify();
            return;
        }
        let current_remote = self.active_remote(cx);
        if self.conversation.is_some() {
            let switched =
                current_remote.as_ref().map(|r| &r.host) != self.remote.as_ref().map(|r| &r.host);
            if switched {
                let had_chat = self.prefaced;
                self.reset_conversation();
                if had_chat {
                    let notice = match &current_remote {
                        Some(remote) => format!("Switched to SSH session on {}.", remote.host),
                        None => "SSH session ended; switched back to this computer.".to_string(),
                    };
                    self.notice(notice, false);
                }
            } else if !self.prefaced
                && current_remote.is_none()
                && self.cwd.as_ref() != Some(&self.current_local_cwd(cx))
            {
                // The tab changed folders before the first message: reopen in the new folder.
                self.reset_conversation();
            } else if let Some(remote) = current_remote {
                self.remote = Some(remote);
            }
        }
        if self.conversation.is_none() && !self.start(cx) {
            cx.notify();
            return;
        }
        self.open_menu = None;
        let first = !self.prefaced;
        let redacted = crate::redact::redact(&request);
        let mut text = redacted.text;
        if first {
            text = format!("{}\n\n{text}", self.preface(cx));
        }
        let Some(turn) = self.conversation.as_ref().and_then(|c| c.send(text)) else {
            self.notice("The agent stopped.".into(), true);
            self.conversation = None;
            self.prefaced = false;
            cx.notify();
            return;
        };
        self.prefaced = true;
        self.turn = Some(turn);
        self.rejected = false;
        self.entries.push(Entry::User(request));
        if redacted.count > 0 {
            let text = match redacted.count {
                1 => "1 secret removed before sending".to_string(),
                n => format!("{n} secrets removed before sending"),
            };
            self.notice(text, false);
        }
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.input.focus_handle(cx).focus(window, cx);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Starts the agent in the shell's folder, or bridged to the active SSH session.
    fn start(&mut self, cx: &mut Context<Self>) -> bool {
        let Ok(command) = self.agent.clone() else {
            return false;
        };
        let search_path = search_path(&self.terminal, cx);
        let remote = self.active_remote(cx);
        let initial = self.selection.clone();
        let (started, cwd, remote_ctx) = if let Some(remote) = remote {
            let scratch = agent::session_dir();
            let res =
                Conversation::start_ssh(&command, search_path, scratch, &remote.host, initial);
            (res, None, Some(remote))
        } else {
            let cwd = self.current_local_cwd(cx);
            let res = Conversation::start(&command, search_path, cwd.clone(), initial);
            (res, Some(cwd), None)
        };
        let (conversation, mut events) = match started {
            Ok(started) => started,
            Err(err) => {
                self.notice(format!("Couldn't start the agent: {err}"), true);
                return false;
            }
        };
        self.conversation = Some(conversation);
        self.cwd = cwd;
        self.remote = remote_ctx;
        self.prefaced = false;
        self.loading_options = true;
        self.switching_option = false;
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let alive = this.update(cx, |this, cx| this.handle(event, cx));
                if alive.is_err() {
                    return;
                }
            }
        }));
        true
    }

    /// What the agent is told before the first request.
    fn preface(&self, cx: &App) -> String {
        if let Some(remote) = &self.remote {
            let remote_cwd = self
                .terminal
                .read(cx)
                .shell()
                .remote
                .as_ref()
                .and_then(|r| r.remote_cwd.clone());
            let location = match remote_cwd {
                Some(cwd) => format!("{} (current folder: {cwd})", remote.host),
                None => remote.host.clone(),
            };
            let policy_note = if remote.production {
                "This is a production host, so every command waits for the user's approval first; \
                 before each step say in one sentence what it will do."
            } else {
                "Commands that only read run right away; anything that changes something waits \
                 for the user's approval, so before such a step say in one sentence what it will change."
            };
            return format!(
                "You're the agent in Moth, a terminal app. The user is in a live SSH session on {location}. \
                 To run commands or inspect/edit files on the remote host, ALWAYS use the `{tool}` tool from \
                 the `{server}` MCP server, which runs directly inside the user's active SSH terminal session \
                 and returns stdout/stderr and the exit code. Do NOT use local shell or local file tools \
                 for remote tasks. {policy_note} Keep your messages short.",
                tool = ssh_bridge::TOOL_NAME,
                server = ssh_bridge::MCP_SERVER_NAME,
            );
        }
        let configured = crate::config::get(cx).shell.clone();
        let (program, _) = crate::shell::shell_command(configured.as_deref());
        let shell = crate::process::command_name(Path::new(&program)).unwrap_or(program);
        let os = if cfg!(target_os = "macos") {
            "macOS"
        } else if cfg!(windows) {
            "Windows"
        } else {
            "Linux"
        };
        let cwd = self
            .cwd
            .as_deref()
            .map(agent::tilde)
            .unwrap_or_else(|| "~".into());
        format!(
            "You're the agent in Moth, a terminal app. The user works in {shell} on {os}, in {cwd}: work there. \
Commands that only read run right away; anything that changes something waits for the user's approval, \
so before such a step say in one sentence what it will change. Keep your messages short."
        )
    }

    fn notice(&mut self, text: String, error: bool) {
        self.entries.push(Entry::Notice { text, error });
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Ready { mode, options } => {
                self.loading_options = false;
                self.switching_option = false;
                self.options = options;
                if mode.is_none() && self.remote.is_none() {
                    self.notice(
                        format!(
                            "{} has no mode that asks before changing things: it decides on its own what to run.",
                            self.agent_name()
                        ),
                        true,
                    );
                }
                self.mode = mode;
            }
            Event::Options(options) => {
                self.switching_option = false;
                self.options = options;
            }
            Event::OptionError(why) => {
                self.switching_option = false;
                self.notice(format!("Couldn't change option: {why}"), true);
            }
            Event::Text(text) => match self.entries.last_mut() {
                Some(Entry::Agent(reply)) => reply.push_str(&text),
                _ => self.entries.push(Entry::Agent(text)),
            },
            Event::Tool(update) => {
                self.merge(update, false);
            }
            Event::Permission(permission) => self.permission(permission, cx),
            Event::SshExec(request) => self.handle_ssh_exec(request, cx),
            Event::TurnEnded(result) => {
                self.turn = None;
                self.approved_remote.clear();
                self.cancel_ssh_execs("Turn ended.");
                self.reject_waiting();
                match result {
                    // Some agents (Codex) end the turn when a request is turned down.
                    Err(_) if self.rejected => self.notice(
                        "Turned down. Tell the agent what to do instead.".into(),
                        false,
                    ),
                    Err(why) => self.notice(why, true),
                    Ok(()) => {}
                }
            }
            Event::Stopped(why) => {
                let notify_stopped =
                    self.conversation.is_some() && (self.prefaced || self.loading_options);
                self.conversation = None;
                self.turn = None;
                self.mode = None;
                self.remote = None;
                self.prefaced = false;
                self.loading_options = false;
                self.switching_option = false;
                self.open_menu = None;
                self.approved_remote.clear();
                self.cancel_ssh_execs("The agent stopped.");
                self.reject_waiting();
                if notify_stopped {
                    self.notice(why, true);
                }
            }
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The entry for `update.id`, created if new, with what the update says. `fill` only sets
    /// what's still unknown: a permission request repeats the call with a vaguer title.
    fn merge(&mut self, update: ToolUpdate, fill: bool) -> &mut ToolEntry {
        let in_ssh = self.remote.is_some();
        let index = self
            .entries
            .iter()
            .position(|entry| matches!(entry, Entry::Tool(tool) if tool.id == update.id));
        let index = match index {
            Some(index) => index,
            None => {
                self.entries.push(Entry::Tool(ToolEntry {
                    id: update.id.clone(),
                    kind: ToolKind::Other,
                    title: String::new(),
                    status: ToolCallStatus::Pending,
                    command: None,
                    paths: Vec::new(),
                    output: String::new(),
                    exit_code: None,
                    diffs: Vec::new(),
                    approval: Approval::None,
                }));
                self.entries.len() - 1
            }
        };
        let Entry::Tool(tool) = &mut self.entries[index] else {
            unreachable!("the entry was just found or made as a tool call");
        };
        let new = tool.title.is_empty();
        if let Some(kind) = update.kind
            && (!fill || tool.kind == ToolKind::Other)
        {
            tool.kind = kind;
        }
        if let Some(title) = update.title
            && (!fill || new)
        {
            tool.title = title;
        }
        if let Some(status) = update.status
            && !fill
        {
            tool.status = status;
        }
        if let Some(command) = update.command
            && (!fill || tool.command.is_none())
        {
            tool.command = Some(command);
        }
        let ssh_tool = in_ssh && is_ssh_tool(&tool.title, tool.command.as_deref());
        if ssh_tool {
            tool.kind = ToolKind::Execute;
        }
        for path in update.paths {
            if !tool.paths.contains(&path) {
                tool.paths.push(path);
            }
        }
        if let Some(output) = update.output {
            let (parsed_code, body) = if ssh_tool {
                ssh_bridge::parse_tool_output(&output)
            } else {
                (None, output)
            };
            tool.output = body;
            if parsed_code.is_some() && tool.exit_code.is_none() {
                tool.exit_code = parsed_code;
            }
        }
        if let Some(delta) = update.output_delta {
            tool.output.push_str(&delta);
        }
        trim_output(&mut tool.output);
        if update.exit_code.is_some() {
            tool.exit_code = update.exit_code;
        }
        if !update.diffs.is_empty() {
            tool.diffs = update.diffs;
        }
        tool
    }

    fn judge_remote_command(&self, command: &str, cx: &App) -> (Verdict, Remember) {
        let settings = crate::config::get(cx).agent_mode.clone();
        let rules = Rules {
            allow: &settings.allow,
            deny: &settings.deny,
            remembered: &self.remembered,
        };
        let mut verdict = policy::judge(command, &rules);
        let production = self.remote.as_ref().is_some_and(|r| r.production);
        if production && verdict == Verdict::Run {
            verdict = Verdict::Ask;
        }
        let remember = if production || verdict == Verdict::Warn {
            Remember::Nothing
        } else {
            let prefixes = policy::prefixes(command, &rules);
            if prefixes.is_empty() {
                Remember::Nothing
            } else {
                Remember::Commands(prefixes)
            }
        };
        (verdict, remember)
    }

    fn permission(&mut self, permission: Permission, cx: &App) {
        let Permission {
            tool,
            options,
            reply,
        } = permission;
        let settings = crate::config::get(cx).agent_mode.clone();
        let cwd = self.cwd.clone();
        let remote = self.remote.clone();
        let remembered = self.remembered.clone();
        let allow_edits = self.allow_edits;
        let entry = self.merge(tool, true);
        let ssh_tool = remote.is_some() && is_ssh_tool(&entry.title, entry.command.as_deref());
        let rules = Rules {
            allow: &settings.allow,
            deny: &settings.deny,
            remembered: &remembered,
        };
        let inside = |paths: &[PathBuf]| {
            !paths.is_empty()
                && paths.iter().all(|path| {
                    cwd.as_ref().is_some_and(|cwd| path.starts_with(cwd))
                        && !policy::secret_path(path)
                })
        };

        let (verdict, remember, local_in_ssh) = if ssh_tool {
            let (mut verdict, remember) = match entry.command.as_deref() {
                Some(command) => {
                    let verdict = policy::judge(command, &rules);
                    let prefixes = policy::prefixes(command, &rules);
                    let remember = if prefixes.is_empty() {
                        Remember::Nothing
                    } else {
                        Remember::Commands(prefixes)
                    };
                    (verdict, remember)
                }
                None => (Verdict::Ask, Remember::Nothing),
            };
            let production = remote.as_ref().is_some_and(|r| r.production);
            if production && verdict == Verdict::Run {
                verdict = Verdict::Ask;
            }
            let remember = if production || verdict == Verdict::Warn {
                Remember::Nothing
            } else {
                remember
            };
            (verdict, remember, false)
        } else if remote.is_some() {
            // In an SSH session, never auto-run the agent's local tools (except Think).
            let verdict = match entry.kind {
                ToolKind::Think => Verdict::Run,
                ToolKind::Delete => Verdict::Warn,
                _ => Verdict::Ask,
            };
            (verdict, Remember::Nothing, entry.kind != ToolKind::Think)
        } else {
            let verdict = match entry.kind {
                ToolKind::Execute => entry
                    .command
                    .as_deref()
                    .map_or(Verdict::Ask, |command| policy::judge(command, &rules)),
                ToolKind::Read | ToolKind::Search if inside(&entry.paths) => Verdict::Run,
                ToolKind::Think => Verdict::Run,
                ToolKind::Edit if allow_edits && inside(&entry.paths) => Verdict::Run,
                ToolKind::Delete => Verdict::Warn,
                _ => Verdict::Ask,
            };
            let remember = match (entry.kind, verdict) {
                (_, Verdict::Warn) => Remember::Nothing,
                (ToolKind::Execute, _) => {
                    let prefixes = entry
                        .command
                        .as_deref()
                        .map(|command| policy::prefixes(command, &rules))
                        .unwrap_or_default();
                    if prefixes.is_empty() {
                        Remember::Nothing
                    } else {
                        Remember::Commands(prefixes)
                    }
                }
                (ToolKind::Edit, _) if inside(&entry.paths) => Remember::Edits,
                _ => Remember::Nothing,
            };
            (verdict, remember, false)
        };

        let allow_once = option(&options, &[PermissionOptionKind::AllowOnce]);
        if verdict == Verdict::Run
            && let Some(id) = allow_once
        {
            let ticket = ssh_tool.then(|| entry.command.clone()).flatten();
            reply.send(Some(id)).ok();
            entry.approval = Approval::Auto;
            if let Some(command) = ticket {
                self.approved_remote.push_back(command);
            }
            return;
        }
        let remote_command = ssh_tool.then(|| entry.command.clone()).flatten();
        entry.approval = Approval::Waiting(Box::new(Ask {
            verdict,
            kind: AskKind::Acp {
                options,
                reply,
                remote_command,
            },
            remember,
            local_in_ssh,
        }));
    }

    fn handle_ssh_exec(&mut self, request: SshExecRequest, cx: &mut Context<Self>) {
        if self.terminal.read(cx).shell().remote.is_none() {
            let _ = request.reply.send(SshExecResponse::error(
                "The SSH session is no longer active. Reconnect to SSH or start a new conversation.",
            ));
            return;
        }
        let command = request.command;
        let timeout_secs = request.timeout_secs;
        let reply = request.reply;

        // Match an existing in-progress tool card, or create one if the adapter skipped ToolCall.
        let (tool_id, synthetic) = match self.find_ssh_tool_id(&command) {
            Some(id) => (id, false),
            None => {
                self.next_ssh_id += 1;
                let id = format!("moth-ssh-exec-{}", self.next_ssh_id);
                self.entries.push(Entry::Tool(ToolEntry {
                    id: id.clone(),
                    kind: ToolKind::Execute,
                    title: ssh_bridge::TOOL_NAME.into(),
                    status: ToolCallStatus::InProgress,
                    command: Some(command.clone()),
                    paths: Vec::new(),
                    output: String::new(),
                    exit_code: None,
                    diffs: Vec::new(),
                    approval: Approval::None,
                }));
                (id, true)
            }
        };

        // Already approved via ACP permission? Run immediately with no second prompt.
        if self.take_approved_remote(&command) {
            self.enqueue_ssh_exec(
                QueuedSshExec {
                    tool_id: Some(tool_id),
                    synthetic,
                    command,
                    timeout_secs,
                    reply,
                },
                cx,
            );
            return;
        }

        // Otherwise enforce policy directly (handles adapters that invoke MCP without ACP permission).
        let (verdict, remember) = self.judge_remote_command(&command, cx);
        if verdict == Verdict::Run {
            if let Some(tool) = self.tool_mut(&tool_id)
                && matches!(tool.approval, Approval::None)
            {
                tool.approval = Approval::Auto;
            }
            self.enqueue_ssh_exec(
                QueuedSshExec {
                    tool_id: Some(tool_id),
                    synthetic,
                    command,
                    timeout_secs,
                    reply,
                },
                cx,
            );
            return;
        }

        if let Some(tool) = self.tool_mut(&tool_id) {
            tool.approval = Approval::Waiting(Box::new(Ask {
                verdict,
                kind: AskKind::RemoteExec {
                    tool_id: Some(tool_id.clone()),
                    command,
                    timeout_secs,
                    reply,
                },
                remember,
                local_in_ssh: false,
            }));
        } else {
            let _ = reply.send(SshExecResponse::error("Couldn't prompt for approval."));
        }
    }

    fn find_ssh_tool_id(&self, command: &str) -> Option<String> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Tool(tool)
                if tool.command.as_deref() == Some(command)
                    && !matches!(
                        tool.status,
                        ToolCallStatus::Completed | ToolCallStatus::Failed
                    ) =>
            {
                Some(tool.id.clone())
            }
            _ => None,
        })
    }

    fn tool_mut(&mut self, id: &str) -> Option<&mut ToolEntry> {
        self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Tool(tool) if tool.id == id => Some(tool),
            _ => None,
        })
    }

    fn take_approved_remote(&mut self, command: &str) -> bool {
        if let Some(pos) = self.approved_remote.iter().position(|c| c == command) {
            self.approved_remote.remove(pos);
            true
        } else {
            false
        }
    }

    fn enqueue_ssh_exec(&mut self, exec: QueuedSshExec, cx: &mut Context<Self>) {
        self.pending_ssh_execs.push_back(exec);
        if self.ssh_exec_running.is_none() {
            self.start_next_ssh_exec(cx);
        }
    }

    fn start_next_ssh_exec(&mut self, cx: &mut Context<Self>) {
        let Some(exec) = self.pending_ssh_execs.pop_front() else {
            return;
        };
        let QueuedSshExec {
            tool_id,
            synthetic,
            command,
            timeout_secs,
            reply,
        } = exec;
        if self.terminal.read(cx).shell().remote.is_none() {
            let _ = reply.send(SshExecResponse::error(
                "The SSH session is no longer active.",
            ));
            if synthetic
                && let Some(id) = &tool_id
                && let Some(tool) = self.tool_mut(id)
            {
                tool.status = ToolCallStatus::Failed;
            }
            self.start_next_ssh_exec(cx);
            return;
        }
        let token: String = crate::shell::new_token().chars().take(16).collect();
        let (tap_guard, mut pty_rx, writer) = self.terminal.update(cx, |t, cx| {
            let (guard, rx) = t.tap_pty();
            let writer = t.pty_writer();
            let wrapped = ssh_bridge::wrap_remote_command(&command, &token);
            t.input(wrapped.into_bytes(), cx);
            (guard, rx, writer)
        });
        let interrupt = Arc::new(AtomicBool::new(false));
        let cancel_guard = CancelGuard {
            writer,
            interrupt: interrupt.clone(),
        };
        let task = cx.spawn(async move |this, cx| {
            let _tap_guard = tap_guard;
            let _cancel_guard = cancel_guard;
            let mut parser = CaptureParser::new(&token);
            let mut reply = Some(reply);
            let mut deadline = Instant::now() + Duration::from_secs(ssh_bridge::START_TIMEOUT_SECS);
            let exec_timeout = Duration::from_secs(timeout_secs);

            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    if !parser.started() {
                        interrupt.store(false, Ordering::Release);
                        if let Some(tx) = reply.take() {
                            let _ = tx.send(SshExecResponse::error(
                                "Timed out waiting for the remote shell to start the command. \
                                 Make sure the SSH terminal is at an idle POSIX shell prompt.",
                            ));
                        }
                    } else {
                        let (partial, truncated) = parser.partial_output();
                        let redacted = redact_ssh_output(&partial, truncated);
                        if let Some(tx) = reply.take() {
                            let _ = tx.send(SshExecResponse::timed_out(redacted, timeout_secs));
                        }
                    }
                    if synthetic && let Some(id) = &tool_id {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(tool) = this.tool_mut(id) {
                                tool.status = ToolCallStatus::Failed;
                            }
                            cx.notify();
                        });
                    }
                    break;
                }

                let next_chunk = pty_rx.next();
                let timer = cx.background_executor().timer(remaining);
                futures::pin_mut!(next_chunk);
                futures::pin_mut!(timer);

                match future::select(next_chunk, timer).await {
                    Either::Left((Some(bytes), _)) => {
                        let was_started = parser.started();
                        match parser.feed(&bytes) {
                            CaptureStep::Waiting => {}
                            CaptureStep::Progress => {
                                if !was_started && parser.started() {
                                    interrupt.store(true, Ordering::Release);
                                    deadline = Instant::now() + exec_timeout;
                                }
                                if let Some(id) = &tool_id {
                                    let live = crate::redact::redact(parser.live_output()).text;
                                    let _ = this.update(cx, |this, cx| {
                                        if let Some(tool) = this.tool_mut(id) {
                                            tool.output = live;
                                            trim_output(&mut tool.output);
                                        }
                                        this.scroll.scroll_to_bottom();
                                        cx.notify();
                                    });
                                }
                            }
                            CaptureStep::Finished {
                                output,
                                exit_code,
                                truncated,
                            } => {
                                interrupt.store(false, Ordering::Release);
                                let redacted = redact_ssh_output(&output, truncated);
                                if let Some(id) = &tool_id {
                                    let display = redacted.clone();
                                    let _ = this.update(cx, |this, cx| {
                                        if let Some(tool) = this.tool_mut(id) {
                                            tool.output = display;
                                            trim_output(&mut tool.output);
                                            tool.exit_code = Some(exit_code);
                                            if synthetic {
                                                tool.status = ToolCallStatus::Completed;
                                            }
                                        }
                                        this.scroll.scroll_to_bottom();
                                        cx.notify();
                                    });
                                }
                                if let Some(tx) = reply.take() {
                                    let _ = tx.send(SshExecResponse::ok(redacted, exit_code));
                                }
                                break;
                            }
                        }
                    }
                    Either::Left((None, _)) => {
                        interrupt.store(false, Ordering::Release);
                        if let Some(tx) = reply.take() {
                            let _ = tx.send(SshExecResponse::error(
                                "The SSH session ended while the command was running.",
                            ));
                        }
                        if synthetic && let Some(id) = &tool_id {
                            let _ = this.update(cx, |this, cx| {
                                if let Some(tool) = this.tool_mut(id) {
                                    tool.status = ToolCallStatus::Failed;
                                }
                                cx.notify();
                            });
                        }
                        break;
                    }
                    Either::Right(_) => {
                        // Next iteration hits `remaining.is_zero()` and handles timeout cleanly.
                    }
                }
            }

            let _ = this.update(cx, |this, cx| {
                this.ssh_exec_running = None;
                this.start_next_ssh_exec(cx);
                cx.notify();
            });
        });
        self.ssh_exec_running = Some(task);
    }

    fn answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tool) = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Tool(tool) if matches!(tool.approval, Approval::Waiting(_)) => Some(tool),
            _ => None,
        }) else {
            return;
        };
        let Approval::Waiting(ask) = std::mem::replace(&mut tool.approval, Approval::None) else {
            return;
        };
        let Ask { kind, remember, .. } = *ask;
        let approval = match answer {
            Answer::Allow | Answer::Always => Approval::Approved,
            Answer::Reject => Approval::Rejected,
        };
        tool.approval = approval;
        let mut to_enqueue = None;
        let mut ticket = None;
        match kind {
            AskKind::Acp {
                options,
                reply,
                remote_command,
            } => {
                let choice = match answer {
                    Answer::Allow | Answer::Always => {
                        ticket = remote_command;
                        option(
                            &options,
                            &[
                                PermissionOptionKind::AllowOnce,
                                PermissionOptionKind::AllowAlways,
                            ],
                        )
                    }
                    Answer::Reject => reject_option(&options),
                };
                reply.send(choice).ok();
            }
            AskKind::RemoteExec {
                tool_id,
                command,
                timeout_secs,
                reply,
            } => match answer {
                Answer::Allow | Answer::Always => {
                    let synthetic = tool_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("moth-ssh-exec-"));
                    to_enqueue = Some(QueuedSshExec {
                        tool_id,
                        synthetic,
                        command,
                        timeout_secs,
                        reply,
                    });
                }
                Answer::Reject => {
                    let _ =
                        reply.send(SshExecResponse::error("The user turned down this command."));
                }
            },
        }
        if let Some(command) = ticket {
            self.approved_remote.push_back(command);
        }
        if matches!(answer, Answer::Reject) {
            self.rejected = true;
        }
        if matches!(answer, Answer::Always) {
            match remember {
                Remember::Commands(prefixes) => {
                    for prefix in prefixes {
                        if !self.remembered.contains(&prefix) {
                            self.remembered.push(prefix);
                        }
                    }
                }
                Remember::Edits => self.allow_edits = true,
                Remember::Nothing => {}
            }
        }
        if let Some(exec) = to_enqueue {
            self.enqueue_ssh_exec(exec, cx);
        }
        self.input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Requests still waiting when the turn ends are turned down (their senders dropped).
    fn reject_waiting(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Tool(tool) = entry
                && matches!(tool.approval, Approval::Waiting(_))
            {
                tool.approval = Approval::Rejected;
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        // The handle's drop tells the agent to stop; the turn ends with the agent's answer.
        self.turn = None;
        self.approved_remote.clear();
        self.cancel_ssh_execs("Stopped by user.");
        self.reject_waiting();
        self.notice("Stopped.".into(), false);
        cx.notify();
    }

    fn option_for(&self, kind: MenuKind) -> Option<&SelectOption> {
        match kind {
            MenuKind::Model => self.options.model.as_ref(),
            MenuKind::Effort => self.options.effort.as_ref(),
        }
    }

    fn toggle_menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.working() || self.waiting() || self.loading_options || self.switching_option {
            return;
        }
        if self.open_menu.is_some_and(|menu| menu.kind == kind) {
            self.close_menu(window, cx);
            return;
        }
        let Some(select) = self.option_for(kind) else {
            return;
        };
        if select.items.is_empty() {
            return;
        }
        let selected = select
            .items
            .iter()
            .position(|item| item.value == select.current)
            .unwrap_or(0);
        self.open_menu = Some(OptionMenu { kind, selected });
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_menu.take().is_some() {
            self.input.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    fn choose_option(
        &mut self,
        kind: MenuKind,
        value_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu = None;
        self.input.focus_handle(cx).focus(window, cx);
        let Some((config_id, unchanged)) = self
            .option_for(kind)
            .map(|opt| (opt.id.clone(), opt.current == value_id))
        else {
            cx.notify();
            return;
        };
        match kind {
            MenuKind::Model => self.selection.model = Some(value_id.clone()),
            MenuKind::Effort => self.selection.effort = Some(value_id.clone()),
        }
        if let Ok(cmd) = &self.agent {
            crate::state::save_agent_model(&cmd.name, &self.selection);
        }
        if unchanged {
            cx.notify();
            return;
        }
        match kind {
            MenuKind::Model => {
                if let Some(opt) = &mut self.options.model {
                    opt.current = value_id.clone();
                }
            }
            MenuKind::Effort => {
                if let Some(opt) = &mut self.options.effort {
                    opt.current = value_id.clone();
                }
            }
        }
        if let Some(conversation) = &self.conversation
            && conversation.set_option(config_id, value_id)
        {
            self.switching_option = true;
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = &keystroke.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        if let Some(mut menu) = self.open_menu {
            let count = self.option_for(menu.kind).map_or(0, |opt| opt.items.len());
            match keystroke.key.as_str() {
                "up" if plain && count > 0 => {
                    menu.selected = step_menu_selection(menu.selected, count, -1);
                    self.open_menu = Some(menu);
                    cx.notify();
                }
                "down" if plain && count > 0 => {
                    menu.selected = step_menu_selection(menu.selected, count, 1);
                    self.open_menu = Some(menu);
                    cx.notify();
                }
                "enter" if plain => {
                    if let Some(value) = self
                        .option_for(menu.kind)
                        .and_then(|opt| opt.items.get(menu.selected))
                        .map(|item| item.value.clone())
                    {
                        self.choose_option(menu.kind, value, window, cx);
                    } else {
                        self.close_menu(window, cx);
                    }
                }
                "escape" => self.close_menu(window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        match keystroke.key.as_str() {
            "enter" if self.waiting() && m.secondary() => self.answer(Answer::Always, window, cx),
            "enter" if self.waiting() && plain => self.answer(Answer::Allow, window, cx),
            "escape" if self.waiting() => self.answer(Answer::Reject, window, cx),
            "escape" if self.working() => self.stop(cx),
            "escape" => cx.emit(AgentModeEvent::FocusTerminal),
            "enter" if plain => self.send(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn icon(&self) -> IconName {
        let name = self.agent_name().to_lowercase();
        if name.contains("claude") {
            IconName::AiClaude
        } else if name.contains("gemini") {
            IconName::AiGemini
        } else if name.contains("codex") {
            IconName::AiOpenAi
        } else {
            IconName::ToolTerminal
        }
    }
}

fn is_ssh_tool(title: &str, command: Option<&str>) -> bool {
    if command.is_none() {
        return false;
    }
    let lower = title.to_lowercase();
    lower.contains(ssh_bridge::TOOL_NAME)
        || lower.contains(ssh_bridge::MCP_SERVER_NAME)
        || lower.contains("run ssh command")
}

fn trim_output(output: &mut String) {
    if output.len() > OUTPUT_BYTES {
        let mut cut = output.len() - OUTPUT_BYTES;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output.drain(..cut);
    }
}

fn redact_ssh_output(output: &str, truncated: bool) -> String {
    let redacted = crate::redact::redact(output).text;
    if truncated {
        format!("[earlier output truncated]\n{redacted}")
    } else {
        redacted
    }
}

/// The first option of the kinds asked for, in that order.
fn option(
    options: &[PermissionOption],
    kinds: &[PermissionOptionKind],
) -> Option<PermissionOptionId> {
    kinds.iter().find_map(|kind| {
        options
            .iter()
            .find(|option| option.kind == *kind)
            .map(|option| option.option_id.clone())
    })
}

/// The option that turns a request down and lets the agent go on, if there's one that doesn't
/// end the turn ("cancel", "abort"); otherwise any that turns it down.
fn reject_option(options: &[PermissionOption]) -> Option<PermissionOptionId> {
    let rejects = || {
        options
            .iter()
            .filter(|option| option.kind == PermissionOptionKind::RejectOnce)
    };
    let ends_turn = |option: &&PermissionOption| {
        let id = option.option_id.0.to_lowercase();
        id.contains("cancel") || id.contains("abort")
    };
    rejects()
        .find(|option| !ends_turn(option))
        .or_else(|| rejects().next())
        .map(|option| option.option_id.clone())
}

fn search_path(terminal: &Entity<Terminal>, cx: &App) -> String {
    terminal
        .read(cx)
        .shell()
        .path_env
        .clone()
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default()
}

/// The keyboard stays in the input: the panel's keys (⏎, ⌘⏎, esc) reach it from there.
impl Focusable for AgentModePanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

/// The last `lines` lines of `text`, and how many there are in all.
fn tail(text: &str, lines: usize) -> (String, usize) {
    let all: Vec<&str> = text.trim_end().lines().collect();
    let start = all.len().saturating_sub(lines);
    (all[start..].join("\n"), all.len())
}

/// Prose and code blocks (between ``` fences), in order.
fn blocks(text: &str) -> Vec<(bool, String)> {
    let mut blocks = Vec::new();
    for (i, part) in text.split("```").enumerate() {
        let code = i % 2 == 1;
        let part = if code {
            // The language after the fence.
            part.split_once('\n').map_or(part, |(first, rest)| {
                if first
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    rest
                } else {
                    part
                }
            })
        } else {
            part
        };
        let part = part.trim_matches('\n');
        if !part.trim().is_empty() {
            blocks.push((code, part.to_string()));
        }
    }
    blocks
}

fn tool_icon(kind: ToolKind) -> IconName {
    match kind {
        ToolKind::Execute => IconName::ToolTerminal,
        ToolKind::Read | ToolKind::Search => IconName::ToolSearch,
        ToolKind::Edit | ToolKind::Move => IconName::ToolPencil,
        ToolKind::Delete => IconName::ToolDeleteFile,
        ToolKind::Fetch => IconName::ToolWeb,
        ToolKind::Think => IconName::ToolThink,
        _ => IconName::ToolHammer,
    }
}

impl AgentModePanel {
    fn render_entry(
        &self,
        index: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let tokens = cx.tokens();
        let ui = tokens.ui.clone();
        let error = tokens.terminal.ansi.red;
        let code_box = |text: String| {
            div()
                .w_full()
                .px(px(8.))
                .py(px(6.))
                .rounded(metrics::RADIUS_ROW)
                .bg(ui.background)
                .font_family(MONO_FONT_FAMILY)
                .text_size(px(11.5))
                .text_color(ui.text_muted)
                .child(text)
        };
        match entry {
            Entry::User(text) => h_flex()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.9))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(tint(ui.accent, 0.14))
                        .text_size(px(12.5))
                        .text_color(ui.text)
                        .child(text.clone()),
                )
                .into_any_element(),
            Entry::Agent(text) => v_flex()
                .w_full()
                .gap(px(6.))
                .children(blocks(text).into_iter().map(|(code, text)| {
                    if code {
                        code_box(text).into_any_element()
                    } else {
                        div()
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(ui.text)
                            .child(text)
                            .into_any_element()
                    }
                }))
                .into_any_element(),
            Entry::Notice { text, error: bad } => h_flex()
                .gap(px(6.))
                .child(
                    Icon::new(if *bad {
                        IconName::Warning
                    } else {
                        IconName::Info
                    })
                    .size(IconSize::XSmall)
                    .color(if *bad {
                        Color::Custom(error)
                    } else {
                        Color::Placeholder
                    }),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(text.clone())
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    ),
                )
                .into_any_element(),
            Entry::Tool(tool) => self.render_tool(index, tool, cx),
        }
    }

    fn render_tool(
        &self,
        index: usize,
        tool: &ToolEntry,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let tokens = cx.tokens();
        let ui = tokens.ui.clone();
        let error = tokens.terminal.ansi.red;
        let green = tokens.terminal.ansi.green;
        let waiting = match &tool.approval {
            Approval::Waiting(ask) => Some(ask),
            _ => None,
        };
        let title = match (&tool.command, tool.kind) {
            (Some(command), ToolKind::Execute) => command.clone(),
            _ if !tool.title.is_empty() => tool.title.clone(),
            _ => "Tool".to_string(),
        };
        let failed =
            tool.status == ToolCallStatus::Failed || tool.exit_code.is_some_and(|code| code != 0);
        let status = match (&tool.approval, tool.status) {
            (Approval::Rejected, _) => Some(("rejected".to_string(), Color::Muted)),
            (Approval::Waiting(_), _) => Some(("waiting for you".to_string(), Color::Warning)),
            (_, ToolCallStatus::Completed) if failed => Some((
                tool.exit_code
                    .map_or_else(|| "failed".to_string(), |code| format!("exit {code}")),
                Color::Custom(error),
            )),
            (_, ToolCallStatus::Failed) => Some(("failed".to_string(), Color::Custom(error))),
            (_, ToolCallStatus::Completed) => None,
            _ => Some(("running".to_string(), Color::Placeholder)),
        };
        let border = match waiting {
            Some(ask) if ask.verdict == Verdict::Warn => tint(error, 0.7),
            Some(_) => tint(ui.accent, 0.7),
            None => ui.border,
        };
        let header = h_flex()
            .w_full()
            .gap(px(6.))
            .child(
                Icon::new(tool_icon(tool.kind))
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(tool.kind == ToolKind::Execute, |el| {
                        el.font_family(MONO_FONT_FAMILY)
                    })
                    .text_size(px(12.))
                    .text_color(ui.text)
                    .child(title),
            )
            .when(matches!(tool.approval, Approval::Auto), |el| {
                el.child(
                    Label::new("auto")
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                )
            })
            .when_some(status, |el, (text, color)| {
                el.child(Label::new(text).size(LabelSize::XSmall).color(color))
            })
            .when(tool.status == ToolCallStatus::Completed && !failed, |el| {
                el.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::XSmall)
                        .color(Color::Custom(green)),
                )
            });

        let diffs = (!tool.diffs.is_empty()).then(|| {
            v_flex().gap(px(2.)).children(tool.diffs.iter().map(|diff| {
                h_flex()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(agent::tilde(&diff.path))
                                .size(LabelSize::XSmall)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    )
                    .child(
                        Label::new(format!("+{}", diff.added))
                            .size(LabelSize::XSmall)
                            .color(Color::Custom(green)),
                    )
                    .child(
                        Label::new(format!("−{}", diff.removed))
                            .size(LabelSize::XSmall)
                            .color(Color::Custom(error)),
                    )
            }))
        });
        let paths =
            (tool.diffs.is_empty() && tool.kind != ToolKind::Execute && !tool.paths.is_empty())
                .then(|| {
                    Label::new(
                        tool.paths
                            .iter()
                            .map(|path| agent::tilde(path))
                            .collect::<Vec<_>>()
                            .join(", "),
                    )
                    .size(LabelSize::XSmall)
                    .color(Color::Placeholder)
                    .truncate()
                });

        let output = (!tool.output.trim().is_empty()).then(|| {
            let expanded = self.expanded.contains(&tool.id);
            let (shown, total) = tail(&tool.output, if expanded { ALL_LINES } else { SHOWN_LINES });
            let id = tool.id.clone();
            v_flex()
                .gap(px(2.))
                .child(
                    div()
                        .id(("agent-mode-output", index))
                        .w_full()
                        .max_h(px(if expanded { 360. } else { 160. }))
                        .overflow_y_scroll()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(metrics::RADIUS_ROW)
                        .bg(ui.background)
                        .font_family(MONO_FONT_FAMILY)
                        .text_size(px(11.))
                        .text_color(ui.text_muted)
                        .child(shown),
                )
                .when(total > SHOWN_LINES, |el| {
                    el.child(
                        Button::new(
                            ("agent-mode-more", index),
                            if expanded {
                                "Show less".to_string()
                            } else {
                                format!("Show all {total} lines")
                            },
                        )
                        .style(ButtonStyle::Subtle)
                        .size(ButtonSize::Compact)
                        .label_size(LabelSize::XSmall)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.expanded.remove(&id) {
                                this.expanded.insert(id.clone());
                            }
                            cx.notify();
                        })),
                    )
                })
        });

        let ask = waiting.map(|ask| {
            let warn = ask.verdict == Verdict::Warn;
            let question = if ask.local_in_ssh {
                let host = self
                    .remote
                    .as_ref()
                    .map_or("the SSH host", |r| r.host.as_str());
                format!("This runs on your local machine, not on {host}. Allow it?")
            } else {
                match tool.kind {
                    ToolKind::Execute if warn => "This command can't be undone. Run it?".into(),
                    ToolKind::Execute => "Run this command?".into(),
                    ToolKind::Edit => "Make this edit?".into(),
                    ToolKind::Delete => "Delete this? It can't be undone.".into(),
                    ToolKind::Fetch => "Let the agent go online?".into(),
                    _ if warn => "This can't be undone. Allow it?".into(),
                    _ => "Allow this?".into(),
                }
            };
            let always = match &ask.remember {
                Remember::Commands(prefixes) => Some(format!(
                    "Always allow {}",
                    prefixes
                        .iter()
                        .map(|p| format!("`{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                Remember::Edits => Some("Allow all edits".to_string()),
                Remember::Nothing => None,
            };
            let run_label = if tool.kind == ToolKind::Execute {
                "Run"
            } else {
                "Allow"
            };
            v_flex()
                .gap(px(8.))
                .pt(px(4.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .when(warn, |el| {
                            el.child(
                                Icon::new(IconName::Warning)
                                    .size(IconSize::XSmall)
                                    .color(Color::Custom(error)),
                            )
                        })
                        .child(Label::new(question).size(LabelSize::Small).color(if warn {
                            Color::Custom(error)
                        } else {
                            Color::Default
                        })),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            Button::new(("agent-mode-allow", index), run_label)
                                .style(ButtonStyle::Filled)
                                .size(ButtonSize::Medium)
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.answer(Answer::Allow, window, cx)
                                })),
                        )
                        .child(Kbd::new("⏎"))
                        .when_some(always, |el, label| {
                            el.child(div().w(px(4.)))
                                .child(
                                    Button::new(("agent-mode-always", index), label)
                                        .style(ButtonStyle::Outlined)
                                        .size(ButtonSize::Medium)
                                        .label_size(LabelSize::Small)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.answer(Answer::Always, window, cx)
                                        })),
                                )
                                .child(Kbd::new(shortcuts::label("cmd-enter")))
                        })
                        .child(div().w(px(4.)))
                        .child(
                            Button::new(("agent-mode-reject", index), "Reject")
                                .style(ButtonStyle::Subtle)
                                .size(ButtonSize::Medium)
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.answer(Answer::Reject, window, cx)
                                })),
                        )
                        .child(Kbd::new("esc")),
                )
        });

        v_flex()
            .w_full()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(ui.surface)
            .child(header)
            .children(paths)
            .children(diffs)
            .children(output)
            .children(ask)
            .into_any_element()
    }

    fn render_model_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let model = self.options.model.as_ref();
        let effort = self.options.effort.as_ref().filter(|e| e.items.len() > 1);
        if model.is_none() && effort.is_none() && !self.loading_options {
            return None;
        }
        let ui = cx.tokens().ui.clone();
        let busy =
            self.working() || self.waiting() || self.loading_options || self.switching_option;
        let model_open = self
            .open_menu
            .is_some_and(|menu| menu.kind == MenuKind::Model);
        let effort_open = self
            .open_menu
            .is_some_and(|menu| menu.kind == MenuKind::Effort);

        let model_pill = if let Some(model) = model {
            let can_pick = !busy && !model.items.is_empty();
            let label = model.current_name().to_string();
            Some(
                h_flex()
                    .id("agent-mode-model-selector")
                    .min_w_0()
                    .max_w(px(230.))
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(5.))
                    .rounded(metrics::RADIUS_ROW)
                    .bg(if model_open {
                        ui.element_selected
                    } else {
                        ui.background
                    })
                    .border_1()
                    .border_color(if model_open {
                        tint(ui.accent, 0.55)
                    } else {
                        ui.border
                    })
                    .when(can_pick, |el| {
                        el.cursor_pointer()
                            .hover(|style| style.bg(ui.element_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_menu(MenuKind::Model, window, cx)
                            }))
                    })
                    .when(!can_pick, |el| el.opacity(0.6))
                    .child(
                        Icon::new(self.icon())
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        div().min_w_0().child(
                            Label::new(label)
                                .size(LabelSize::XSmall)
                                .color(Color::Default)
                                .truncate(),
                        ),
                    )
                    .child(
                        Icon::new(if model_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(IconSize::XSmall)
                        .color(Color::Placeholder),
                    )
                    .into_any_element(),
            )
        } else if self.loading_options {
            Some(
                h_flex()
                    .id("agent-mode-model-loading")
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(5.))
                    .rounded(metrics::RADIUS_ROW)
                    .bg(ui.background)
                    .border_1()
                    .border_color(ui.border)
                    .opacity(0.65)
                    .child(
                        Icon::new(self.icon())
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new("Loading models…")
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let effort_pill = effort.map(|effort| {
            let can_pick = !busy;
            let label = effort.current_name().to_string();
            h_flex()
                .id("agent-mode-effort-selector")
                .flex_none()
                .h(px(22.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(metrics::RADIUS_ROW)
                .bg(if effort_open {
                    ui.element_selected
                } else {
                    ui.background
                })
                .border_1()
                .border_color(if effort_open {
                    tint(ui.accent, 0.55)
                } else {
                    ui.border
                })
                .when(can_pick, |el| {
                    el.cursor_pointer()
                        .hover(|style| style.bg(ui.element_hover))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_menu(MenuKind::Effort, window, cx)
                        }))
                })
                .when(!can_pick, |el| el.opacity(0.6))
                .child(
                    Icon::new(IconName::ToolThink)
                        .size(IconSize::XSmall)
                        .color(Color::Muted),
                )
                .child(
                    Label::new(label)
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
                .child(
                    Icon::new(if effort_open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size(IconSize::XSmall)
                    .color(Color::Placeholder),
                )
                .into_any_element()
        });

        Some(
            h_flex()
                .gap(px(6.))
                .items_center()
                .children(model_pill)
                .children(effort_pill)
                .into_any_element(),
        )
    }

    fn render_option_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.open_menu?;
        let select = self.option_for(menu.kind)?;
        let ui = cx.tokens().ui.clone();
        let accent = ui.accent;
        let title = match menu.kind {
            MenuKind::Model => "Model",
            MenuKind::Effort => "Reasoning effort",
        };
        let kind = menu.kind;

        let rows: Vec<_> = select
            .items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let is_highlighted = ix == menu.selected;
                let is_active = item.value == select.current;
                let value = item.value.clone();
                h_flex()
                    .id(("agent-mode-option", ix))
                    .w_full()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(metrics::RADIUS_ROW)
                    .cursor_pointer()
                    .when(is_highlighted, |el| el.bg(ui.element_selected))
                    .when(!is_highlighted, |el| {
                        el.hover(|style| style.bg(ui.element_hover))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_option(kind, value.clone(), window, cx)
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                Label::new(item.name.clone())
                                    .size(LabelSize::Small)
                                    .weight(if is_active {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .color(if is_active || is_highlighted {
                                        Color::Default
                                    } else {
                                        Color::Muted
                                    })
                                    .truncate(),
                            )
                            .when_some(item.description.clone(), |el, desc| {
                                el.child(
                                    Label::new(desc)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Placeholder)
                                        .truncate(),
                                )
                            }),
                    )
                    .when(is_active, |el| {
                        el.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::XSmall)
                                .color(Color::Custom(accent)),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let card = v_flex()
            .w_full()
            .bg(ui.surface)
            .border_1()
            .border_color(ui.border_strong)
            .rounded(px(10.))
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(ui.divider)
                    .child(
                        Label::new(title)
                            .size(LabelSize::Small)
                            .weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        Label::new(self.agent_name())
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                    )
                    .child(div().flex_1())
                    .child(Kbd::new("esc")),
            )
            .child(
                div()
                    .id("agent-mode-option-list")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .child(v_flex().p(px(4.)).gap(px(2.)).children(rows)),
            )
            .child(
                h_flex()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(ui.divider)
                    .child(
                        h_flex().gap(px(4.)).child(Kbd::new("↑↓")).child(
                            Label::new("choose")
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        ),
                    )
                    .child(
                        h_flex().gap(px(4.)).child(Kbd::new("⏎")).child(
                            Label::new("select")
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        ),
                    ),
            );

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_end()
                .justify_start()
                .pb(px(6.))
                .px(px(10.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_menu(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn step_menu_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (current as isize + delta).rem_euclid(len as isize) as usize
}

impl Render for AgentModePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let ui = tokens.ui.clone();
        let accent = ui.accent;
        let hint = |key: String, label: &'static str| {
            h_flex().gap(px(5.)).child(Kbd::new(key)).child(
                Label::new(label)
                    .size(LabelSize::XSmall)
                    .color(Color::Placeholder),
            )
        };

        let active_remote = self.remote.clone().or_else(|| self.active_remote(cx));
        let remote_chip = active_remote.as_ref().map(|remote| {
            let color = remote.color.resolve(&tokens.terminal);
            let label = remote.label.clone().unwrap_or_else(|| "SSH".to_string());
            (label, color)
        });
        let place = if let Some(remote) = &active_remote {
            let remote_cwd = self
                .terminal
                .read(cx)
                .shell()
                .remote
                .as_ref()
                .and_then(|r| r.remote_cwd.clone());
            Some(match remote_cwd {
                Some(cwd) => format!("{} · {cwd}", remote.host),
                None => remote.host.clone(),
            })
        } else {
            self.cwd
                .clone()
                .or_else(|| self.terminal.read(cx).shell().cwd.clone())
                .map(|cwd| agent::tilde(&cwd))
        };
        let header = v_flex()
            .gap(px(2.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(ui.divider)
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(ai_badge(accent))
                    .child(
                        Icon::new(self.icon())
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new("Agent Mode")
                            .size(LabelSize::Small)
                            .weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        div().min_w_0().child(
                            Label::new(self.agent_name())
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder)
                                .truncate(),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        IconButton::new("agent-mode-close", IconName::Close)
                            .icon_size(IconSize::Small)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(AgentModeEvent::Close))),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .when_some(remote_chip, |el, (label, color)| {
                        el.child(HostChip::new(label, color))
                    })
                    .when_some(place, |el, place| {
                        el.child(
                            div().min_w_0().child(
                                Label::new(place)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Placeholder)
                                    .truncate(),
                            ),
                        )
                    })
                    .when_some(self.mode.clone(), |el, mode| {
                        el.child(
                            Label::new(format!("· {mode} mode"))
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        )
                    }),
            );

        let empty = self.entries.is_empty().then(|| {
            let why = self.unavailable();
            let description = why.clone().unwrap_or_else(|| match &active_remote {
                Some(remote) if remote.production => format!(
                    "Describe a task on {}. This is a production host: the agent runs commands directly in this SSH session, and every command waits for your approval first.",
                    remote.host
                ),
                Some(remote) => format!(
                    "Describe a task on {}. The agent runs commands directly in this SSH session: commands that only read run on their own, and anything that changes something asks you first.",
                    remote.host
                ),
                None => "Describe a task, like “find why the tests fail and fix it”. The agent works in this folder: commands that only read run on their own, and anything that changes something asks you first.".into(),
            });
            v_flex()
                .gap(px(8.))
                .pt(px(4.))
                .child(
                    Label::new(description)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .when(why.is_none(), |el| {
                    el.child(
                        Label::new(
                            "Allow more in the settings with \"agent_mode\": { \"allow\": [\"cargo test\"] }.",
                        )
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                    )
                })
        });

        let entries: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| self.render_entry(index, entry, cx))
            .collect();

        let transcript = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-mode-transcript")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(10.))
                            .px(px(12.))
                            .py(px(10.))
                            .children(empty)
                            .children(entries)
                            .when(self.working() && !self.waiting(), |el| {
                                el.child(
                                    Label::new(format!("{} is working…", self.agent_name()))
                                        .size(LabelSize::XSmall)
                                        .color(Color::Placeholder),
                                )
                            }),
                    ),
            )
            .children(self.render_option_menu(cx));

        let working = self.working();
        let model_bar = self.render_model_bar(cx);
        let composer = v_flex()
            .gap(px(6.))
            .px(px(12.))
            .py(px(10.))
            .border_t_1()
            .border_color(ui.divider)
            .child(
                h_flex()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(metrics::RADIUS_ROW)
                    .bg(ui.background)
                    .border_1()
                    .border_color(ui.border)
                    .when(working, |el| el.opacity(0.6))
                    .child(div().flex_1().min_w_0().child(self.input.clone())),
            )
            .children(model_bar)
            .child(h_flex().gap(px(12.)).map(|el| {
                if self.waiting() {
                    el.child(
                        Label::new("The agent is waiting for your answer above.")
                            .size(LabelSize::XSmall)
                            .color(Color::Warning),
                    )
                } else if working {
                    el.child(hint("esc".into(), "stop")).child(
                        Button::new("agent-mode-stop", "Stop")
                            .style(ButtonStyle::Subtle)
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::XSmall)
                            .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    )
                } else {
                    el.child(hint("⏎".into(), "send"))
                        .child(hint("esc".into(), "back to the terminal"))
                }
            }));

        v_flex()
            .key_context("AgentMode")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(
                cx.listener(|_, _: &ToggleAgentMode, _, cx| cx.emit(AgentModeEvent::FocusTerminal)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .h_full()
            .w(relative(0.42))
            .min_w(px(300.))
            .max_w(px(460.))
            .flex_none()
            .bg(ui.surface)
            .border_l_1()
            .border_color(ui.border)
            .child(header)
            .child(transcript)
            .child(composer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_replies_into_prose_and_code() {
        assert_eq!(
            blocks("Run this:\n```sh\ncargo test\n```\nThen look."),
            [
                (false, "Run this:".to_string()),
                (true, "cargo test".to_string()),
                (false, "Then look.".to_string())
            ]
        );
        assert_eq!(blocks("plain"), [(false, "plain".to_string())]);
    }

    #[test]
    fn shows_the_end_of_long_output() {
        assert_eq!(tail("a\nb\nc\n", 2), ("b\nc".to_string(), 3));
        assert_eq!(tail("a", 8), ("a".to_string(), 1));
    }

    #[test]
    fn detects_ssh_bridge_tool_calls() {
        assert!(is_ssh_tool("moth_ssh/ssh_run", Some("ls -la")));
        assert!(is_ssh_tool("mcp__moth_ssh__ssh_run", Some("id deployer")));
        assert!(is_ssh_tool("Run SSH command", Some("pwd")));
        assert!(!is_ssh_tool("moth_ssh/ssh_run", None));
        assert!(!is_ssh_tool("Bash", Some("ls -la")));
    }

    #[test]
    fn steps_option_menu_selection_with_wraparound() {
        assert_eq!(step_menu_selection(0, 3, -1), 2);
        assert_eq!(step_menu_selection(2, 3, 1), 0);
        assert_eq!(step_menu_selection(1, 3, 1), 2);
        assert_eq!(step_menu_selection(0, 0, 1), 0);
    }
}
