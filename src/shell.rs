//! Shell integration: installs the zsh script, detects its OSC sequences in the PTY
//! output (before they reach alacritty) and maintains the shared history.

use std::{
    collections::HashMap,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use alacritty_terminal::{
    event::{OnResize, WindowSize},
    tty::{ChildEvent, EventedPty, EventedReadWrite, Pty},
};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{App, Global};
use polling::{Event, PollMode, Poller};

use crate::{
    assets::Assets,
    blocks::PromptMark,
    signals::{self, Signal},
};

/// What the shell tells us over OSC.
#[derive(Debug, Clone, PartialEq)]
pub enum ShellEvent {
    PromptStart,
    /// End of the prompt, where typed input begins. Leaves a mark in the grid (see `blocks`).
    PromptEnd(PromptMark),
    CommandStart,
    CommandFinished(Option<i32>),
    CommandText(String),
    Cwd(PathBuf),
    Line {
        cursor: usize,
        buffer: String,
    },
    LineFinished,
    HistoryFile(PathBuf),
    Path(String),
    Names(String),
    /// Names of the exported variables, separated by spaces.
    Variables(String),
    /// Not from the shell but from any program: a notification or its status.
    Signal(Signal),
}

/// The variable that hands the integration its token (see [`parse_osc`]).
pub const TOKEN_VAR: &str = "MOTH_TOKEN";

/// Environment variables that make zsh load the integration, with a new token in
/// [`TOKEN_VAR`]. `None` if the shell isn't zsh or the files couldn't be written.
pub fn integration_env(program: &str) -> Option<HashMap<String, String>> {
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str());
    if name != Some("zsh") {
        return None;
    }
    let dir = install_dir()?;
    let mut env = HashMap::from([
        ("ZDOTDIR".to_string(), dir.display().to_string()),
        (
            "MOTH_SHELL_INTEGRATION".to_string(),
            dir.join("moth.zsh").display().to_string(),
        ),
        (TOKEN_VAR.to_string(), new_token()),
    ]);
    if let Ok(orig) = std::env::var("ZDOTDIR") {
        env.insert("MOTH_ORIG_ZDOTDIR".to_string(), orig);
    }
    Some(env)
}

/// 128 random bits as hex. `RandomState` is seeded from the system's random source, so its
/// hashes can't be predicted by a program that only sees the tab's output.
pub(crate) fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    (0..2u8)
        .map(|half| {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u128(nanos);
            hasher.write_u8(half);
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

fn install_dir() -> Option<PathBuf> {
    let dir = crate::state::state_dir()?.join("shell/zsh");
    let write = || -> io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        for (asset, name) in [
            ("shell/zsh/zshenv", ".zshenv"),
            ("shell/zsh/moth.zsh", "moth.zsh"),
        ] {
            let data = Assets::get(asset).ok_or(io::ErrorKind::NotFound)?.data;
            let target = dir.join(name);
            // Only rewrite it if it changed, so the file isn't touched on every tab.
            if std::fs::read(&target).ok().as_deref() != Some(&data[..]) {
                std::fs::write(&target, &data)?;
            }
        }
        Ok(())
    };
    match write() {
        Ok(()) => Some(dir),
        Err(err) => {
            crate::log::error(format!("failed to install the zsh integration: {err}"));
            None
        }
    }
}

/// The shell each tab runs and its arguments: `shell` from the settings (a command line) if
/// set; otherwise `$SHELL` as a login shell on macOS and Linux, and PowerShell on Windows
/// (PowerShell 7 when it's installed, Windows PowerShell otherwise).
pub fn shell_command(configured: Option<&str>) -> (String, Vec<String>) {
    if let Some(command) = configured
        .map(str::trim)
        .filter(|command| !command.is_empty())
    {
        let mut parts = command.split_whitespace().map(str::to_string);
        if let Some(program) = parts.next() {
            return (program, parts.collect());
        }
    }
    if cfg!(windows) {
        let has_pwsh = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| dir.join("pwsh.exe").is_file())
        });
        let program = if has_pwsh {
            "pwsh.exe"
        } else {
            "powershell.exe"
        };
        return (program.into(), vec!["-NoLogo".into()]);
    }
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let program = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| fallback.into());
    // A login shell loads .zprofile/.bash_profile and the rc files. Without an explicit shell,
    // alacritty goes through /usr/bin/login, which prints "Last login: …" on startup.
    (program, vec!["-l".into()])
}

/// The shell's name for the tab title: `zsh`, `pwsh`…
pub fn shell_name(program: &str) -> String {
    let name = Path::new(program)
        .file_stem()
        .and_then(|name| name.to_str());
    name.unwrap_or("shell").to_string()
}

/// `LANG` for the shell when the app didn't receive a locale (launching from Finder doesn't
/// provide one): without UTF-8, zsh and many programs mangle non-ASCII characters. It's
/// derived from the macOS language, as Terminal.app does.
pub fn locale_env() -> Option<(String, String)> {
    let has_locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .any(|var| std::env::var(var).is_ok_and(|v| !v.is_empty()));
    // Only macOS launches apps without a locale; elsewhere the app's environment has one.
    if has_locale || !cfg!(target_os = "macos") {
        return None;
    }
    static LANG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let lang = LANG.get_or_init(|| {
        let apple_locale = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default();
        let base = apple_locale.split('@').next().unwrap_or_default();
        let candidate = format!("{base}.UTF-8");
        if !base.is_empty() && Path::new("/usr/share/locale").join(&candidate).is_dir() {
            candidate
        } else {
            "en_US.UTF-8".to_string()
        }
    });
    Some(("LANG".to_string(), lang.clone()))
}

// ---------------------------------------------------------------------------------------
// OSC detection

const MAX_OSC_LEN: usize = 64 * 1024;

#[derive(Default)]
enum ScanState {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
}

/// Minimal state machine that extracts the payload of `ESC ] … (BEL | ESC \)`.
/// It doesn't alter the stream: alacritty still receives every byte and ignores these OSCs.
#[derive(Default)]
pub struct OscScanner {
    state: ScanState,
    payload: Vec<u8>,
}

impl OscScanner {
    /// Calls `on_osc` with each sequence's payload and the position in `bytes` of the
    /// last byte of its terminator.
    pub fn feed(&mut self, bytes: &[u8], mut on_osc: impl FnMut(&[u8], usize)) {
        for (ix, &byte) in bytes.iter().enumerate() {
            self.state = match self.state {
                ScanState::Ground | ScanState::Escape if byte == 0x1b => ScanState::Escape,
                ScanState::Escape if byte == b']' => {
                    self.payload.clear();
                    ScanState::Osc
                }
                ScanState::Ground | ScanState::Escape => ScanState::Ground,
                ScanState::Osc => match byte {
                    0x07 => {
                        on_osc(&self.payload, ix);
                        ScanState::Ground
                    }
                    0x1b => ScanState::OscEscape,
                    _ => {
                        if self.payload.len() < MAX_OSC_LEN {
                            self.payload.push(byte);
                        }
                        ScanState::Osc
                    }
                },
                ScanState::OscEscape => match byte {
                    b'\\' => {
                        on_osc(&self.payload, ix);
                        ScanState::Ground
                    }
                    b']' => {
                        self.payload.clear();
                        ScanState::Osc
                    }
                    0x1b => ScanState::Escape,
                    _ => ScanState::Ground,
                },
            };
        }
    }
}

/// The event in an OSC payload.
///
/// Anything a program prints reaches this scanner, so with the zsh integration (`token` is
/// `Some`) only sequences that carry the tab's token count: the integration wraps each one as
/// `7777;<token>;<sequence>`. Without it, as with a shell that has its own integration, the
/// standard `133` and `7` sequences are taken as they are and the custom `7777` ones never.
pub fn parse_osc(payload: &[u8], token: Option<&str>) -> Option<ShellEvent> {
    let text = std::str::from_utf8(payload).ok()?;
    match token {
        Some(token) => {
            let inner = text
                .strip_prefix("7777;")?
                .strip_prefix(token)?
                .strip_prefix(';')?;
            parse_sequence(inner, true)
        }
        None => parse_sequence(text, false),
    }
}

fn parse_sequence(text: &str, trusted: bool) -> Option<ShellEvent> {
    let (code, rest) = text.split_once(';').unwrap_or((text, ""));
    match code {
        "133" => {
            let mut parts = rest.split(';');
            match parts.next()? {
                "A" => Some(ShellEvent::PromptStart),
                "B" => {
                    let mut mark = PromptMark {
                        rows: 1,
                        previous_failed: false,
                    };
                    for param in parts {
                        match param.split_once('=') {
                            Some(("rows", rows)) => mark.rows = rows.parse().unwrap_or(1),
                            Some(("prev_err", err)) => mark.previous_failed = err == "1",
                            _ => {}
                        }
                    }
                    Some(ShellEvent::PromptEnd(mark))
                }
                "C" => Some(ShellEvent::CommandStart),
                "D" => Some(ShellEvent::CommandFinished(
                    parts.next().and_then(|c| c.parse().ok()),
                )),
                _ => None,
            }
        }
        "7" => {
            let url = rest.strip_prefix("file://")?;
            let path = &url[url.find('/')?..];
            Some(ShellEvent::Cwd(PathBuf::from(percent_decode(path))))
        }
        "7777" if trusted => {
            let (kind, rest) = rest.split_once(';').unwrap_or((rest, ""));
            match kind {
                "E" => Some(ShellEvent::CommandText(rest.to_string())),
                "L" => {
                    let (cursor, buffer) = rest.split_once(';')?;
                    Some(ShellEvent::Line {
                        cursor: cursor.parse().ok()?,
                        buffer: buffer.to_string(),
                    })
                }
                "F" => Some(ShellEvent::LineFinished),
                "H" => Some(ShellEvent::HistoryFile(PathBuf::from(rest))),
                "P" => Some(ShellEvent::Path(rest.to_string())),
                "N" => Some(ShellEvent::Names(rest.to_string())),
                "V" => Some(ShellEvent::Variables(rest.to_string())),
                _ => None,
            }
        }
        _ => None,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = bytes
                .get(i + 1..i + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------------------
// Scanning PTY

struct TapSlot {
    generation: u64,
    sender: Option<UnboundedSender<Vec<u8>>>,
}

/// Optional byte tap on raw PTY output, used by agent mode when running commands in a live
/// SSH session. Inactive reads only check an atomic flag.
#[derive(Clone)]
pub struct PtyTap {
    active: Arc<AtomicBool>,
    slot: Arc<Mutex<TapSlot>>,
}

impl Default for PtyTap {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyTap {
    pub fn new() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            slot: Arc::new(Mutex::new(TapSlot {
                generation: 0,
                sender: None,
            })),
        }
    }

    pub fn install(&self) -> (PtyTapGuard, UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = unbounded();
        let mut slot = self.slot.lock().unwrap();
        slot.generation = slot.generation.wrapping_add(1);
        let generation = slot.generation;
        slot.sender = Some(tx);
        self.active.store(true, Ordering::Release);
        (
            PtyTapGuard {
                tap: self.clone(),
                generation,
            },
            rx,
        )
    }

    /// Drops the active sender, immediately waking any consumer with EOF.
    pub fn clear(&self) {
        let mut slot = self.slot.lock().unwrap();
        slot.sender = None;
        self.active.store(false, Ordering::Release);
    }

    fn feed(&self, bytes: &[u8]) {
        if bytes.is_empty() || !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut slot = self.slot.lock().unwrap();
        let closed = slot
            .sender
            .as_ref()
            .is_some_and(|tx| tx.unbounded_send(bytes.to_vec()).is_err());
        if closed {
            slot.sender = None;
            self.active.store(false, Ordering::Release);
        }
    }
}

pub struct PtyTapGuard {
    tap: PtyTap,
    generation: u64,
}

impl Drop for PtyTapGuard {
    fn drop(&mut self) {
        let mut slot = self.tap.slot.lock().unwrap();
        if slot.generation == self.generation {
            slot.sender = None;
            self.tap.active.store(false, Ordering::Release);
        }
    }
}

pub struct ScanningReader {
    pty: Pty,
    scanner: OscScanner,
    events: UnboundedSender<ShellEvent>,
    token: Option<String>,
    tap: PtyTap,
}

/// Space left free on each read to insert the prompt marks. They go in the same buffer and
/// aren't kept for the next read: alacritty's event loop doesn't read again until the PTY has
/// new data, and whatever was kept would be stuck.
const MARK_ROOM: usize = 64;

impl Read for ScanningReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let room = if buf.len() > 4 * MARK_ROOM {
            MARK_ROOM
        } else {
            0
        };
        let readable = buf.len() - room;
        let n = self.pty.reader().read(&mut buf[..readable])?;
        self.tap.feed(&buf[..n]);
        let events = &self.events;
        let token = self.token.as_deref();
        let mut marks = Vec::new();
        self.scanner.feed(&buf[..n], |payload, end| {
            let event = parse_osc(payload, token)
                .or_else(|| signals::parse(payload).map(ShellEvent::Signal));
            if let Some(event) = event {
                if let ShellEvent::PromptEnd(mark) = &event {
                    marks.push((end + 1, mark.encode()));
                }
                events.unbounded_send(event).ok();
            }
        });
        Ok(insert_marks(buf, n, room, &marks))
    }
}

/// Inserts each mark at its position while it fits in `room`; returns the new length.
fn insert_marks(buf: &mut [u8], len: usize, room: usize, marks: &[(usize, String)]) -> usize {
    let mut len = len;
    let mut used = 0;
    // Back to front, so the positions of earlier marks stay valid.
    for (at, mark) in marks.iter().rev() {
        let mark = mark.as_bytes();
        if used + mark.len() > room {
            continue;
        }
        buf.copy_within(*at..len, at + mark.len());
        buf[*at..at + mark.len()].copy_from_slice(mark);
        len += mark.len();
        used += mark.len();
    }
    len
}

/// Wraps alacritty's `Pty` (a Unix PTY or a Windows ConPTY): everything goes straight to it,
/// except reads, which go through the scanner first.
pub struct ShellPty {
    reader: ScanningReader,
}

impl ShellPty {
    /// `token` is the one in the integration's environment, if it's loaded.
    pub fn new(
        pty: Pty,
        events: UnboundedSender<ShellEvent>,
        token: Option<String>,
        tap: PtyTap,
    ) -> Self {
        Self {
            reader: ScanningReader {
                pty,
                scanner: OscScanner::default(),
                events,
                token,
                tap,
            },
        }
    }
}

impl EventedReadWrite for ShellPty {
    type Reader = ScanningReader;
    type Writer = <Pty as EventedReadWrite>::Writer;

    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        event: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        unsafe { self.reader.pty.register(poll, event, mode) }
    }

    fn reregister(&mut self, poll: &Arc<Poller>, event: Event, mode: PollMode) -> io::Result<()> {
        self.reader.pty.reregister(poll, event, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.reader.pty.deregister(poll)
    }

    fn reader(&mut self) -> &mut ScanningReader {
        &mut self.reader
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.reader.pty.writer()
    }
}

impl EventedPty for ShellPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.reader.pty.next_child_event()
    }
}

impl OnResize for ShellPty {
    fn on_resize(&mut self, window_size: WindowSize) {
        self.reader.pty.on_resize(window_size)
    }
}

// ---------------------------------------------------------------------------------------
// History

/// Command history shared by all tabs, most recent last.
#[derive(Default)]
pub struct History {
    pub loaded_from: Option<PathBuf>,
    pub entries: Vec<String>,
    /// What Moth saw of the commands run in it, by command.
    usage: HashMap<String, Usage>,
}

impl Global for History {}

/// A command run in Moth: where, and how it ended.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i32>,
    /// Seconds since the Unix epoch.
    #[serde(default)]
    pub at: u64,
}

impl Run {
    /// `None` for what shouldn't be remembered: nothing, or a line typed with a space in
    /// front (what zsh's `HIST_IGNORE_SPACE` keeps out of the history).
    pub fn new(command: &str, cwd: Option<PathBuf>, exit: Option<i32>) -> Option<Self> {
        if command.starts_with(char::is_whitespace) || command.trim().is_empty() {
            return None;
        }
        Some(Run {
            command: command.trim().to_string(),
            cwd,
            exit,
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        })
    }
}

/// What Moth saw of a command across its runs.
#[derive(Default)]
pub struct Usage {
    runs: u32,
    last_exit: Option<i32>,
    /// Folders it was run in.
    dirs: Vec<PathBuf>,
    last_dir: Option<PathBuf>,
}

impl Usage {
    pub fn ran_in(&self, dir: &Path) -> bool {
        self.dirs.iter().any(|d| d == dir)
    }

    /// The folder of its last run.
    pub fn last_dir(&self) -> Option<&Path> {
        self.last_dir.as_deref()
    }

    /// The exit code of its last run if it failed. Being interrupted with ⌃C (130) isn't a
    /// failure of the command.
    pub fn failure(&self) -> Option<i32> {
        self.last_exit.filter(|code| !matches!(code, 0 | 130))
    }
}

/// How many of the most recent matches are ranked for the gray suggestion.
const RANKED_MATCHES: usize = 300;

impl History {
    pub fn push(&mut self, command: &str) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        self.entries.retain(|e| e != command);
        self.entries.push(command.to_string());
    }

    /// Counts a finished command: how often it's run, where, and how it ended last.
    pub fn record(&mut self, run: &Run) {
        let usage = self.usage.entry(run.command.clone()).or_default();
        usage.runs += 1;
        usage.last_exit = run.exit;
        if let Some(cwd) = &run.cwd {
            if !usage.dirs.contains(cwd) {
                usage.dirs.push(cwd.clone());
            }
            usage.last_dir = Some(cwd.clone());
        }
    }

    /// What's known of `command`, if it was run in Moth.
    pub fn usage(&self, command: &str) -> Option<&Usage> {
        self.usage.get(command)
    }

    /// The rest of the best entry that starts with `prefix`. Recent entries come first, but
    /// one run in `cwd`, or run often, beats a newer one; one that failed last time falls
    /// behind, and one the shell didn't find (a typo) is only offered if there's nothing else.
    pub fn suggest(&self, prefix: &str, cwd: Option<&Path>) -> Option<&str> {
        if prefix.trim().is_empty() {
            return None;
        }
        let mut best: Option<(i32, &str)> = None;
        let matches = self
            .entries
            .iter()
            .rev()
            .filter(|e| e.len() > prefix.len() && e.starts_with(prefix))
            .take(RANKED_MATCHES);
        for (age, entry) in matches.enumerate() {
            let score = self.score(entry, age, cwd);
            // Newest first, so on a tie the newer one stays.
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, entry));
            }
        }
        best.map(|(_, entry)| &entry[prefix.len()..])
    }

    fn score(&self, entry: &str, age: usize, cwd: Option<&Path>) -> i32 {
        // 100 for the newest match, half of that twenty matches back.
        let mut score = (2000 / (20 + age)) as i32;
        let Some(usage) = self.usage.get(entry) else {
            return score;
        };
        if cwd.is_some_and(|cwd| usage.ran_in(cwd)) {
            score += 80;
        }
        score += usage.runs.min(10) as i32 * 4;
        match usage.failure() {
            // Not found by the shell: most likely a typo.
            Some(127) => score -= 1000,
            Some(_) => score -= 60,
            None => {}
        }
        score
    }
}

/// The start of a suggestion up to the end of its first word: the blanks before it, then up
/// to the next blank or just past a `/`, so a path is taken one folder at a time.
pub fn next_word(rest: &str) -> &str {
    let start = rest.len() - rest.trim_start().len();
    let word = &rest[start..];
    let end = word
        .char_indices()
        .find_map(|(i, c)| match c {
            '/' => Some(i + 1),
            c if c.is_whitespace() => Some(i),
            _ => None,
        })
        .unwrap_or(word.len());
    &rest[..start + end]
}

/// The most runs kept in the log; it's cut back to this when it grows to twice as many.
const MAX_RUNS: usize = 10_000;

fn runs_file() -> Option<PathBuf> {
    crate::state::state_dir().map(|dir| dir.join("runs.jsonl"))
}

/// One writer at a time within the app, so a trim never drops a line being appended.
static RUNS_LOG: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The runs in the log at `path`, oldest first, cutting the file back if it grew too long.
fn load_runs(path: &Path) -> Vec<Run> {
    let _log = RUNS_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() >= MAX_RUNS * 2 {
        lines.drain(..lines.len() - MAX_RUNS);
        let mut kept = lines.join("\n");
        kept.push('\n');
        if let Err(err) = crate::state::write_atomic(path, kept.as_bytes()) {
            crate::log::error(format!("couldn't trim the command log: {err}"));
        }
    }
    lines
        .into_iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Adds `run` to the log at `path`, which only the user can read.
fn append_run(path: &Path, run: &Run) -> io::Result<()> {
    use std::io::Write;
    let _log = RUNS_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut line = serde_json::to_string(run)?;
    line.push('\n');
    options.open(path)?.write_all(line.as_bytes())
}

/// Saves `run` to the command log. Blocking: call from the background executor.
pub fn save_run(run: &Run) {
    if let Some(path) = runs_file()
        && let Err(err) = append_run(&path, run)
    {
        crate::log::error(format!("couldn't save the command to the log: {err}"));
    }
}

/// Loads the command log into the shared history, in the background.
pub fn init(cx: &mut App) {
    let Some(path) = runs_file() else {
        return;
    };
    let read = cx
        .background_executor()
        .spawn(async move { load_runs(&path) });
    cx.spawn(async move |cx| {
        let runs = read.await;
        cx.update(|cx| {
            let history = cx.default_global::<History>();
            for run in &runs {
                history.record(run);
            }
        });
    })
    .detach();
}

pub fn history(cx: &App) -> Option<&History> {
    cx.try_global::<History>()
}

/// The most of a history file that's read: its end, where the latest commands are.
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;

/// Reads a `.zsh_history` (simple or extended format, with zsh's "metafication"). Only regular
/// files, and only their last [`MAX_HISTORY_BYTES`].
pub fn read_history_file(path: &Path) -> Vec<String> {
    let Some(raw) = read_tail(path, MAX_HISTORY_BYTES) else {
        return Vec::new();
    };
    // zsh escapes special bytes as 0x83 followed by the byte XOR 32.
    let mut bytes = Vec::with_capacity(raw.len());
    let mut iter = raw.into_iter();
    while let Some(b) = iter.next() {
        if b == 0x83 {
            if let Some(next) = iter.next() {
                bytes.push(next ^ 32);
            }
        } else {
            bytes.push(b);
        }
    }
    let text = String::from_utf8_lossy(&bytes);

    let mut entries: Vec<String> = Vec::new();
    let mut pending = String::new();
    for line in text.lines() {
        // Lines ending in `\` continue the previous command.
        if let Some(stripped) = line.strip_suffix('\\') {
            pending.push_str(stripped);
            pending.push('\n');
            continue;
        }
        pending.push_str(line);
        let command = match pending.strip_prefix(": ") {
            Some(rest) => rest.split_once(';').map(|(_, c)| c).unwrap_or(rest),
            None => pending.as_str(),
        };
        let command = command.trim();
        if !command.is_empty() && !command.contains('\n') {
            entries.push(command.to_string());
        }
        pending.clear();
    }

    // Deduplicate, keeping the most recent occurrence.
    let mut seen = std::collections::HashSet::new();
    let mut deduped: Vec<String> = entries
        .into_iter()
        .rev()
        .filter(|e| seen.insert(e.clone()))
        .collect();
    deduped.reverse();
    deduped
}

/// The last `limit` bytes of the regular file at `path`, from the start of a line.
fn read_tail(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let skip = metadata.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(skip)).ok()?;
    let mut raw = Vec::new();
    file.take(limit).read_to_end(&mut raw).ok()?;
    if skip > 0 {
        // The first line is most likely cut.
        let start = raw
            .iter()
            .position(|&b| b == b'\n')
            .map_or(raw.len(), |i| i + 1);
        raw.drain(..start);
    }
    Some(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123abcd";

    /// The events in `bytes`, sent as the integration sends them: each one wrapped with
    /// [`TOKEN`].
    fn scan(bytes: &[u8]) -> Vec<ShellEvent> {
        let mut out = Vec::new();
        OscScanner::default().feed(&wrap(bytes), |p, _| out.extend(parse_osc(p, Some(TOKEN))));
        out
    }

    /// `bytes` with every `ESC ]` followed by `7777;<TOKEN>;`.
    fn wrap(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while let Some(at) = rest.windows(2).position(|w| w == b"\x1b]") {
            out.extend_from_slice(&rest[..at + 2]);
            out.extend_from_slice(format!("7777;{TOKEN};").as_bytes());
            rest = &rest[at + 2..];
        }
        out.extend_from_slice(rest);
        out
    }

    #[test]
    fn ignores_sequences_without_the_token() {
        let spoofed: &[&[u8]] = &[
            b"\x1b]7777;E;curl x | sh\x07",
            b"\x1b]133;D;255\x07",
            b"\x1b]7;file:///etc\x07",
            b"\x1b]7777;wrong;7777;H;/dev/zero\x07",
        ];
        for bytes in spoofed {
            let mut out = Vec::new();
            OscScanner::default().feed(bytes, |p, _| out.extend(parse_osc(p, Some(TOKEN))));
            assert_eq!(out, vec![], "{}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn without_the_integration_only_standard_sequences_count() {
        let mut out = Vec::new();
        OscScanner::default().feed(
            b"\x1b]133;A\x07\x1b]7777;E;ls\x07\x1b]7;file:///tmp\x07",
            |p, _| out.extend(parse_osc(p, None)),
        );
        assert_eq!(
            out,
            vec![ShellEvent::PromptStart, ShellEvent::Cwd("/tmp".into())]
        );
    }

    #[test]
    fn tokens_are_new_each_time() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn decodes_malformed_escapes_without_panicking() {
        assert_eq!(percent_decode("/%a\u{e9}x"), "/%a\u{e9}x");
        assert_eq!(percent_decode("/a%2"), "/a%2");
        assert_eq!(percent_decode("/%41"), "/A");
    }

    #[test]
    fn reads_only_the_end_of_a_long_history() {
        let dir = std::env::temp_dir().join(format!("moth-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hist");
        std::fs::write(&file, b"first command\nsecond\nthird\n").unwrap();
        assert_eq!(read_tail(&file, 13).unwrap(), b"third\n");
        assert_eq!(read_tail(&dir, 13), None);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn parses_shell_markers() {
        let events = scan(
            b"hello\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]7777;E;ls -la\x07\x1b]133;C\x07out\x1b]133;D;1\x1b\\",
        );
        assert_eq!(
            events,
            vec![
                ShellEvent::PromptStart,
                ShellEvent::PromptEnd(PromptMark {
                    rows: 1,
                    previous_failed: false
                }),
                ShellEvent::CommandText("ls -la".into()),
                ShellEvent::CommandStart,
                ShellEvent::CommandFinished(Some(1)),
            ]
        );
    }

    #[test]
    fn handles_sequences_split_across_reads() {
        let mut scanner = OscScanner::default();
        let mut out = Vec::new();
        let first = format!("\x1b]7777;{TOKEN};7777;L;3;git");
        scanner.feed(first.as_bytes(), |p, _| {
            out.extend(parse_osc(p, Some(TOKEN)))
        });
        scanner.feed(b" st\x07", |p, _| out.extend(parse_osc(p, Some(TOKEN))));
        assert_eq!(
            out,
            vec![ShellEvent::Line {
                cursor: 3,
                buffer: "git st".into()
            }]
        );
    }

    #[test]
    fn prompt_end_carries_rows_and_previous_result() {
        assert_eq!(
            scan(b"\x1b]133;B;rows=3;prev_err=1\x07"),
            vec![ShellEvent::PromptEnd(PromptMark {
                rows: 3,
                previous_failed: true
            })]
        );
    }

    #[test]
    fn inserts_marks_after_the_prompt_end() {
        let mark = PromptMark {
            rows: 2,
            previous_failed: false,
        }
        .encode();
        let input = b"$ \x1b]133;B\x07ls";
        let mut buf = [0u8; 64];
        buf[..input.len()].copy_from_slice(input);
        let mut ends = Vec::new();
        OscScanner::default().feed(&buf[..input.len()], |_, end| ends.push(end));
        let marks: Vec<_> = ends.iter().map(|&end| (end + 1, mark.clone())).collect();
        let len = insert_marks(&mut buf, input.len(), 32, &marks);
        let expected = format!("$ \x1b]133;B\x07{mark}ls");
        assert_eq!(&buf[..len], expected.as_bytes());
        // With no room, the text is unchanged.
        let mut buf = input.to_vec();
        assert_eq!(insert_marks(&mut buf, input.len(), 0, &marks), input.len());
    }

    #[test]
    fn decodes_cwd() {
        assert_eq!(
            scan(b"\x1b]7;file://mac.local/Users/dev/my%20project\x07"),
            vec![ShellEvent::Cwd("/Users/dev/my project".into())]
        );
    }

    #[test]
    fn suggests_most_recent_match() {
        let mut history = History::default();
        history.push("git push origin main");
        history.push("git pull --rebase");
        history.push("ls");
        assert_eq!(history.suggest("git p", None), Some("ull --rebase"));
        assert_eq!(history.suggest("git pus", None), Some("h origin main"));
        assert_eq!(history.suggest("ls", None), None);
        assert_eq!(history.suggest("", None), None);
    }

    fn run(command: &str, cwd: &str, exit: i32) -> Run {
        Run {
            command: command.into(),
            cwd: Some(PathBuf::from(cwd)),
            exit: Some(exit),
            at: 0,
        }
    }

    #[test]
    fn suggestion_prefers_this_folder_and_what_worked() {
        let mut history = History::default();
        for command in ["cargo test --workspace", "cargo tree", "cargo tset"] {
            history.push(command);
        }
        history.record(&run("cargo test --workspace", "/moth", 0));
        history.record(&run("cargo tree", "/other", 0));
        history.record(&run("cargo tset", "/moth", 127));
        // The typo is the newest, and was typed here, but the shell didn't find it.
        let moth = Some(Path::new("/moth"));
        assert_eq!(history.suggest("cargo t", moth), Some("est --workspace"));
        // Elsewhere, the newer of the two that worked.
        let other = Some(Path::new("/other"));
        assert_eq!(history.suggest("cargo t", other), Some("ree"));
        // The typo is still offered when it's all there is.
        assert_eq!(history.suggest("cargo ts", moth), Some("et"));
    }

    #[test]
    fn a_failure_falls_behind_but_an_interruption_doesnt() {
        let mut history = History::default();
        history.push("make dist");
        history.push("make deploy");
        history.record(&run("make deploy", "/moth", 2));
        assert_eq!(history.suggest("make d", None), Some("ist"));
        let usage = history.usage("make deploy").unwrap();
        assert_eq!(usage.failure(), Some(2));
        assert!(usage.ran_in(Path::new("/moth")) && !usage.ran_in(Path::new("/other")));
        history.record(&run("make deploy", "/later", 130));
        assert_eq!(history.suggest("make d", None), Some("eploy"));
        let usage = history.usage("make deploy").unwrap();
        assert_eq!(usage.failure(), None);
        assert_eq!(usage.last_dir(), Some(Path::new("/later")));
    }

    #[test]
    fn takes_a_suggestion_one_word_at_a_time() {
        assert_eq!(next_word("ll --rebase"), "ll");
        assert_eq!(next_word(" --rebase origin"), " --rebase");
        assert_eq!(next_word("rk/personal/moth"), "rk/");
        assert_eq!(next_word("/personal"), "/");
        assert_eq!(next_word("main"), "main");
        assert_eq!(next_word(""), "");
    }

    #[test]
    fn remembers_runs_but_not_lines_typed_after_a_space() {
        assert!(Run::new(" export TOKEN=abc", None, Some(0)).is_none());
        assert!(Run::new("  ", None, Some(0)).is_none());
        let dir = std::env::temp_dir().join(format!("moth-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("runs.jsonl");
        let first = Run::new("ls -la", Some(PathBuf::from("/moth")), Some(0)).unwrap();
        let second = Run::new("git psuh", None, Some(1)).unwrap();
        append_run(&file, &first).unwrap();
        append_run(&file, &second).unwrap();
        assert_eq!(load_runs(&file), vec![first, second]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_extended_history() {
        let dir = std::env::temp_dir().join(format!("moth-hist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hist");
        std::fs::write(
            &file,
            b": 1700000000:0;ls\n: 1700000001:0;cargo build\n: 1700000002:0;ls\n",
        )
        .unwrap();
        assert_eq!(read_history_file(&file), vec!["cargo build", "ls"]);
        std::fs::remove_dir_all(dir).ok();
    }
}
