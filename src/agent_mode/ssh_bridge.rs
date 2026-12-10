//! Bridges agent mode's local ACP agent into the terminal's live SSH session.
//!
//! ACP agents (Codex, Claude, Gemini) run locally, so in an SSH tab Moth attaches an MCP
//! stdio server (`moth --ssh-mcp-bridge`) to the ACP session via `session/new`. When the
//! agent calls `ssh_run`, the bridge forwards the request over a per-session local socket
//! (authenticated with a random 128-bit token) to Moth, which checks `policy`, asks the user
//! when needed, executes the command directly inside the active SSH PTY using split random
//! sentinel markers, strips ANSI sequences, redacts secrets, and returns the output and exit
//! code to the agent.

use std::{
    io::{self, BufRead as _, BufReader, Write as _},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use agent_client_protocol::schema::v1::{EnvVariable, McpServer, McpServerStdio};
use futures::channel::{mpsc::UnboundedSender, oneshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Event;

pub const MCP_SERVER_NAME: &str = "moth_ssh";
pub const TOOL_NAME: &str = "ssh_run";
pub const DEFAULT_TIMEOUT_SECS: u64 = 120;
pub const MIN_TIMEOUT_SECS: u64 = 5;
pub const MAX_TIMEOUT_SECS: u64 = 300;
pub const START_TIMEOUT_SECS: u64 = 10;

const TOKEN_ENV: &str = "MOTH_SSH_BRIDGE_TOKEN";
const MAX_CAPTURE_BYTES: usize = 128 * 1024;
const EXIT_HEADER_PREFIX: &str = "exit_code: ";

/// A remote command the agent asked to run through `moth_ssh`'s `ssh_run` tool.
pub struct SshExecRequest {
    pub command: String,
    pub timeout_secs: u64,
    pub reply: oneshot::Sender<SshExecResponse>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SshExecResponse {
    pub output: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub error: Option<String>,
}

impl SshExecResponse {
    pub fn ok(output: String, exit_code: i32) -> Self {
        Self {
            output,
            exit_code: Some(exit_code),
            timed_out: false,
            error: None,
        }
    }

    pub fn timed_out(output: String, timeout_secs: u64) -> Self {
        Self {
            output,
            exit_code: None,
            timed_out: true,
            error: Some(format!("Command timed out after {timeout_secs}s.")),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            output: String::new(),
            exit_code: None,
            timed_out: false,
            error: Some(message.into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BridgeRequest {
    token: String,
    command: String,
    timeout_secs: u64,
}

// ---------------------------------------------------------------------------------------
// PTY command wrapping & output capture

fn posix_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Wraps `command` as a single POSIX shell line that prints split start/end sentinels
/// (so TTY echo never matches them), disables pagers for the duration of the command,
/// runs `command` in the current remote shell (so `cd` and env changes persist), and
/// reports its exit code.
pub fn wrap_remote_command(command: &str, token: &str) -> String {
    let mid = token.len() / 2;
    let (a, b) = token.split_at(mid);
    let normalized = command.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.trim_end_matches('\n');
    let eval_arg = if !normalized.contains('\n') {
        posix_single_quote(normalized)
    } else {
        let lines: Vec<String> = normalized.split('\n').map(posix_single_quote).collect();
        format!("\"$(printf -- '%s\\n' {})\"", lines.join(" "))
    };
    // `command eval` stops POSIX `dash` from aborting on a syntax error; zsh calls `eval` directly
    // because `command` skips builtins there. Leading Ctrl-U + space clears input and skips history.
    format!(
        "\x15 __moth_op=${{PAGER-}}; __moth_og=${{GIT_PAGER-}}; __moth_os=${{SYSTEMD_PAGER-}}; \
         export PAGER=cat GIT_PAGER=cat SYSTEMD_PAGER=cat; \
         __moth_run() {{ if [ -n \"${{ZSH_VERSION-}}\" ]; then eval \"$1\"; else command eval \"$1\"; fi; }}; \
         printf '\\n%s%s\\n' '__MOTH_B_{a}' '{b}__'; \
         if __moth_run {eval_arg}; then __moth_ec=0; else __moth_ec=$?; fi; \
         unset -f __moth_run; \
         [ -n \"$__moth_op\" ] && PAGER=\"$__moth_op\" || unset PAGER; \
         [ -n \"$__moth_og\" ] && GIT_PAGER=\"$__moth_og\" || unset GIT_PAGER; \
         [ -n \"$__moth_os\" ] && SYSTEMD_PAGER=\"$__moth_os\" || unset SYSTEMD_PAGER; \
         unset __moth_op __moth_og __moth_os; \
         printf '\\n%s%s:%d__\\n' '__MOTH_E_{a}' '{b}__' \"$__moth_ec\"\r"
    )
}

#[derive(Debug, PartialEq)]
pub enum CaptureStep {
    /// Still waiting for the start sentinel (e.g. reading echoed input).
    Waiting,
    /// Command started and produced new output.
    Progress,
    /// End sentinel received with exit code.
    Finished {
        output: String,
        exit_code: i32,
        truncated: bool,
    },
}

#[derive(Default)]
enum AnsiState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    String,
    EscInOsc,
    EscInString,
    Charset,
}

#[derive(Default)]
struct AnsiStripper {
    state: AnsiState,
    utf8: Vec<u8>,
}

impl AnsiStripper {
    fn feed(&mut self, bytes: &[u8]) -> String {
        let mut clean = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.state = match self.state {
                AnsiState::Ground => match byte {
                    0x1b => AnsiState::Escape,
                    b'\r' => AnsiState::Ground,
                    b'\n' | b'\t' | 0x20..=0x7e | 0x80..=0xff => {
                        clean.push(byte);
                        AnsiState::Ground
                    }
                    _ => AnsiState::Ground,
                },
                AnsiState::Escape => match byte {
                    b'[' => AnsiState::Csi,
                    b']' => AnsiState::Osc,
                    b'P' | b'_' | b'^' | b'X' => AnsiState::String,
                    b'(' | b')' | b'*' | b'+' => AnsiState::Charset,
                    _ => AnsiState::Ground,
                },
                AnsiState::Csi => match byte {
                    0x40..=0x7e => AnsiState::Ground,
                    _ => AnsiState::Csi,
                },
                AnsiState::Osc => match byte {
                    0x07 => AnsiState::Ground,
                    0x1b => AnsiState::EscInOsc,
                    _ => AnsiState::Osc,
                },
                AnsiState::EscInOsc => match byte {
                    b'\\' => AnsiState::Ground,
                    0x1b => AnsiState::EscInOsc,
                    _ => AnsiState::Osc,
                },
                AnsiState::String => match byte {
                    0x1b => AnsiState::EscInString,
                    _ => AnsiState::String,
                },
                AnsiState::EscInString => match byte {
                    b'\\' => AnsiState::Ground,
                    0x1b => AnsiState::EscInString,
                    _ => AnsiState::String,
                },
                AnsiState::Charset => AnsiState::Ground,
            };
        }
        self.utf8.extend_from_slice(&clean);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.utf8) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.utf8.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        out.push_str(
                            std::str::from_utf8(&self.utf8[..valid_up_to]).unwrap_or_default(),
                        );
                        self.utf8.drain(..valid_up_to);
                    }
                    match err.error_len() {
                        Some(bad_len) => {
                            out.push('\u{FFFD}');
                            self.utf8.drain(..bad_len);
                        }
                        None => {
                            // Incomplete UTF-8 sequence at the end of this chunk: keep for next.
                            break;
                        }
                    }
                }
            }
        }
        out
    }
}

/// Streaming parser that extracts a single command's output and exit code from raw PTY bytes.
pub struct CaptureParser {
    stripper: AnsiStripper,
    begin_marker: String,
    end_prefix: String,
    started: bool,
    waiting_tail: String,
    output: String,
    truncated: bool,
}

impl CaptureParser {
    pub fn new(token: &str) -> Self {
        Self {
            stripper: AnsiStripper::default(),
            begin_marker: format!("__MOTH_B_{token}__\n"),
            end_prefix: format!("__MOTH_E_{token}__:"),
            started: false,
            waiting_tail: String::new(),
            output: String::new(),
            truncated: false,
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn feed(&mut self, bytes: &[u8]) -> CaptureStep {
        let text = self.stripper.feed(bytes);
        if text.is_empty() {
            return if self.started {
                CaptureStep::Progress
            } else {
                CaptureStep::Waiting
            };
        }
        if !self.started {
            self.waiting_tail.push_str(&text);
            if let Some(pos) = self.waiting_tail.find(&self.begin_marker) {
                let rest = self.waiting_tail[pos + self.begin_marker.len()..].to_string();
                self.waiting_tail.clear();
                self.started = true;
                self.output.push_str(&rest);
            } else {
                let keep = self.begin_marker.len() + 8;
                if self.waiting_tail.len() > keep {
                    let cut =
                        ceil_char_boundary(&self.waiting_tail, self.waiting_tail.len() - keep);
                    self.waiting_tail.drain(..cut);
                }
                return CaptureStep::Waiting;
            }
        } else {
            self.output.push_str(&text);
        }

        if let Some((end_pos, exit_code)) = self.find_end() {
            let mut body = self.output[..end_pos].to_string();
            // Strip the single leading newline emitted by our closing `printf '\n...'`.
            if body.ends_with('\n') {
                body.pop();
            }
            return CaptureStep::Finished {
                output: body,
                exit_code,
                truncated: self.truncated,
            };
        }

        if self.output.len() > MAX_CAPTURE_BYTES {
            let cut = ceil_char_boundary(&self.output, self.output.len() - MAX_CAPTURE_BYTES);
            self.output.drain(..cut);
            self.truncated = true;
        }
        CaptureStep::Progress
    }

    /// Clean output captured so far, hiding any trailing partial end sentinel.
    pub fn live_output(&self) -> &str {
        if !self.started {
            return "";
        }
        let guard = self.end_prefix.len() + 16;
        let search_from =
            floor_char_boundary(&self.output, self.output.len().saturating_sub(guard));
        let tail = &self.output[search_from..];
        if let Some(rel) = tail.find("__MOTH_E_") {
            let mut cut = search_from + rel;
            if cut > 0 && self.output.as_bytes()[cut - 1] == b'\n' {
                cut -= 1;
            }
            return &self.output[..cut];
        }
        &self.output
    }

    pub fn partial_output(&self) -> (String, bool) {
        (self.live_output().to_string(), self.truncated)
    }

    fn find_end(&self) -> Option<(usize, i32)> {
        let pos = self.output.find(&self.end_prefix)?;
        let after = &self.output[pos + self.end_prefix.len()..];
        let close = after.find("__")?;
        let code = after[..close].trim().parse::<i32>().ok()?;
        Some((pos, code))
    }
}

fn ceil_char_boundary(s: &str, mut index: usize) -> usize {
    index = index.min(s.len());
    while index < s.len() && !s.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    index = index.min(s.len());
    while index > 0 && !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Formats `SshExecResponse` into MCP tool text + `isError`.
pub fn format_tool_result(response: &SshExecResponse) -> (String, bool) {
    if let Some(err) = &response.error {
        if response.timed_out && !response.output.is_empty() {
            return (format!("{err}\nPartial output:\n{}", response.output), true);
        }
        return (err.clone(), true);
    }
    let code = response.exit_code.unwrap_or(0);
    if response.output.is_empty() {
        (format!("{EXIT_HEADER_PREFIX}{code}"), false)
    } else {
        (
            format!("{EXIT_HEADER_PREFIX}{code}\n{}", response.output),
            false,
        )
    }
}

/// Strips the `exit_code: N` header that `format_tool_result` prepends, so the UI shows
/// clean command output alongside its exit badge.
pub fn parse_tool_output(text: &str) -> (Option<i32>, String) {
    let Some(rest) = text.strip_prefix(EXIT_HEADER_PREFIX) else {
        return (None, text.to_string());
    };
    let (first, body) = rest.split_once('\n').unwrap_or((rest, ""));
    match first.trim().parse::<i32>() {
        Ok(code) => (Some(code), body.to_string()),
        Err(_) => (None, text.to_string()),
    }
}

// ---------------------------------------------------------------------------------------
// Local IPC server (inside Moth)

#[cfg(unix)]
type Endpoint = std::path::PathBuf;
#[cfg(not(unix))]
type Endpoint = std::net::SocketAddr;

pub struct SshBridgeServer {
    endpoint: Endpoint,
    token: String,
    shutdown: Arc<AtomicBool>,
}

#[cfg(unix)]
fn unix_socket_path(token: &str) -> std::path::PathBuf {
    let name = format!("moth-{}-{}.sock", std::process::id(), &token[..8]);
    let candidate = std::env::temp_dir().join(&name);
    // macOS/BSD `sun_path` limit is 104 bytes; fall back to `/tmp` when `$TMPDIR` is long.
    if candidate.as_os_str().len() < 96 {
        candidate
    } else {
        std::path::PathBuf::from("/tmp").join(name)
    }
}

impl SshBridgeServer {
    pub fn start(events: UnboundedSender<Event>) -> io::Result<Self> {
        let token = crate::shell::new_token();
        let shutdown = Arc::new(AtomicBool::new(false));

        #[cfg(unix)]
        let endpoint = {
            use std::os::unix::{fs::PermissionsExt as _, net::UnixListener};
            let path = unix_socket_path(&token);
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            let expected = token.clone();
            let flag = shutdown.clone();
            thread::Builder::new()
                .name("ssh-mcp-bridge".into())
                .spawn(move || {
                    for incoming in listener.incoming() {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = incoming else { continue };
                        let expected = expected.clone();
                        let events = events.clone();
                        thread::spawn(move || {
                            handle_ipc_connection(stream, &expected, &events);
                        });
                    }
                })?;
            path
        };

        #[cfg(not(unix))]
        let endpoint = {
            use std::net::TcpListener;
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?;
            let expected = token.clone();
            let flag = shutdown.clone();
            thread::Builder::new()
                .name("ssh-mcp-bridge".into())
                .spawn(move || {
                    for incoming in listener.incoming() {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = incoming else { continue };
                        let expected = expected.clone();
                        let events = events.clone();
                        thread::spawn(move || {
                            handle_ipc_connection(stream, &expected, &events);
                        });
                    }
                })?;
            addr
        };

        Ok(Self {
            endpoint,
            token,
            shutdown,
        })
    }

    pub fn addr(&self) -> String {
        #[cfg(unix)]
        {
            self.endpoint.display().to_string()
        }
        #[cfg(not(unix))]
        {
            self.endpoint.to_string()
        }
    }

    pub fn mcp_server(&self, host: &str) -> io::Result<McpServer> {
        let exe = std::env::current_exe()?;
        Ok(McpServer::Stdio(
            McpServerStdio::new(MCP_SERVER_NAME, exe)
                .args(vec![
                    "--ssh-mcp-bridge".to_string(),
                    "--addr".to_string(),
                    self.addr(),
                    "--host".to_string(),
                    host.to_string(),
                ])
                .env(vec![EnvVariable::new(TOKEN_ENV, self.token.clone())]),
        ))
    }
}

impl Drop for SshBridgeServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            let _ = std::os::unix::net::UnixStream::connect(&self.endpoint);
            let _ = std::fs::remove_file(&self.endpoint);
        }
        #[cfg(not(unix))]
        {
            let _ = std::net::TcpStream::connect(self.endpoint);
        }
    }
}

fn handle_ipc_connection<S: io::Read + io::Write>(
    mut stream: S,
    expected_token: &str,
    events: &UnboundedSender<Event>,
) {
    let mut line = String::new();
    {
        let mut reader = BufReader::new(&mut stream);
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            return;
        }
    }
    let response = match serde_json::from_str::<BridgeRequest>(&line) {
        Ok(req) if req.token == expected_token => {
            let (reply, answer) = oneshot::channel();
            let timeout_secs = req.timeout_secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS);
            if events
                .unbounded_send(Event::SshExec(SshExecRequest {
                    command: req.command,
                    timeout_secs,
                    reply,
                }))
                .is_err()
            {
                SshExecResponse::error("Agent mode session is closed.")
            } else {
                futures::executor::block_on(answer)
                    .unwrap_or_else(|_| SshExecResponse::error("Command was cancelled."))
            }
        }
        Ok(_) => SshExecResponse::error("Unauthorized bridge request."),
        Err(err) => SshExecResponse::error(format!("Invalid bridge request: {err}")),
    };
    if let Ok(mut payload) = serde_json::to_string(&response) {
        payload.push('\n');
        let _ = stream.write_all(payload.as_bytes());
        let _ = stream.flush();
    }
}

fn call_ipc(addr: &str, token: &str, command: String, timeout_secs: u64) -> SshExecResponse {
    let req = BridgeRequest {
        token: token.to_string(),
        command,
        timeout_secs,
    };
    let Ok(mut payload) = serde_json::to_string(&req) else {
        return SshExecResponse::error("Failed to serialize command request.");
    };
    payload.push('\n');

    #[cfg(unix)]
    let stream = std::os::unix::net::UnixStream::connect(addr);
    #[cfg(not(unix))]
    let stream = std::net::TcpStream::connect(addr);

    let mut stream = match stream {
        Ok(stream) => stream,
        Err(err) => {
            return SshExecResponse::error(format!("Couldn't reach Moth's SSH session: {err}"));
        }
    };
    if let Err(err) = stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.flush())
    {
        return SshExecResponse::error(format!("Couldn't send command to Moth: {err}"));
    }
    let mut line = String::new();
    if let Err(err) = BufReader::new(&mut stream).read_line(&mut line) {
        return SshExecResponse::error(format!("Lost connection to Moth: {err}"));
    }
    serde_json::from_str::<SshExecResponse>(&line)
        .unwrap_or_else(|err| SshExecResponse::error(format!("Invalid response from Moth: {err}")))
}

// ---------------------------------------------------------------------------------------
// MCP stdio server (`moth --ssh-mcp-bridge`)

pub fn run_stdio_bridge() {
    let mut addr = String::new();
    let mut host = "the remote host".to_string();
    let mut args = std::env::args().skip(2);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--addr" => {
                if let Some(value) = args.next() {
                    addr = value;
                }
            }
            "--host" => {
                if let Some(value) = args.next() {
                    host = value;
                }
            }
            _ => {}
        }
    }
    let token = std::env::var(TOKEN_ENV).unwrap_or_default();
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_stdio(
        stdin.lock(),
        stdout.lock(),
        &host,
        |command, timeout_secs| call_ipc(&addr, &token, command, timeout_secs),
    );
}

fn serve_stdio(
    reader: impl io::BufRead,
    mut writer: impl io::Write,
    host: &str,
    exec: impl Fn(String, u64) -> SshExecResponse,
) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(reply) = handle_mcp_message(&message, host, |command, timeout_secs| {
            exec(command, timeout_secs)
        }) && let Ok(text) = serde_json::to_string(&reply)
        {
            let _ = writeln!(writer, "{text}");
            let _ = writer.flush();
        }
    }
}

fn handle_mcp_message(
    message: &Value,
    host: &str,
    exec: impl FnOnce(String, u64) -> SshExecResponse,
) -> Option<Value> {
    let id = message.get("id")?;
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params");

    let ok = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let err = |code: i64, msg: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } });

    match method {
        "initialize" => {
            let version = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            Some(ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION"),
                }
            })))
        }
        "ping" => Some(ok(json!({}))),
        "resources/list" => Some(ok(json!({ "resources": [] }))),
        "prompts/list" => Some(ok(json!({ "prompts": [] }))),
        "tools/list" => Some(ok(json!({
            "tools": [{
                "name": TOOL_NAME,
                "description": format!(
                    "Run a shell command directly in the active SSH terminal session on {host} \
                     and return its captured output and exit code. Use this tool for all \
                     inspection, file reading/editing, and command execution on {host} instead \
                     of local tools."
                ),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "POSIX shell command to execute in the remote SSH session."
                        },
                        "timeout_secs": {
                            "type": "integer",
                            "description": "Optional timeout in seconds (default 120, range 5-300)."
                        }
                    },
                    "required": ["command"]
                },
                "annotations": {
                    "title": "Run SSH command",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            }]
        }))),
        "tools/call" => {
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if name != TOOL_NAME {
                return Some(err(-32602, "Unknown tool"));
            }
            let arguments = params.and_then(|p| p.get("arguments"));
            let command = arguments
                .and_then(|a| a.get("command"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if command.is_empty() {
                return Some(ok(json!({
                    "content": [{ "type": "text", "text": "Missing required `command` argument." }],
                    "isError": true
                })));
            }
            let timeout_secs = arguments
                .and_then(|a| a.get("timeout_secs"))
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS);
            let response = exec(command.to_string(), timeout_secs);
            let (text, is_error) = format_tool_result(&response);
            Some(ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": is_error
            })))
        }
        _ => Some(err(-32601, "Method not found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_parser_ignores_echo_strips_ansi_and_handles_split_chunks() {
        let token = "8f3a91c0d4e27b51";
        let wrapped = wrap_remote_command("ls -la", token);
        // Echoed typed line must NOT trigger begin or end sentinels.
        let mut parser = CaptureParser::new(token);
        assert_eq!(
            parser.feed(format!("root@box:~# {wrapped}\r\n").as_bytes()),
            CaptureStep::Waiting
        );
        assert!(!parser.started());

        // Split UTF-8, ANSI CSI/OSC sequences, and sentinel markers across tiny chunks.
        let stream = format!(
            "\r\n__MOTH_B_{token}__\r\n\x1b[32mcontraseña\x1b[0m\x1b]0;root@box:~\x07\r\nline 2\r\n__MOTH_E_{token}__:0__\r\nroot@box:~# "
        );
        let bytes = stream.as_bytes();
        let mut finished = None;
        for chunk in bytes.chunks(3) {
            if let CaptureStep::Finished {
                output,
                exit_code,
                truncated,
            } = parser.feed(chunk)
            {
                finished = Some((output, exit_code, truncated));
                break;
            }
        }
        let (output, exit_code, truncated) = finished.expect("should finish");
        assert_eq!(output, "contraseña\nline 2");
        assert_eq!(exit_code, 0);
        assert!(!truncated);
    }

    #[test]
    fn live_output_hides_partial_end_sentinel() {
        let token = "0123456789abcdef";
        let mut parser = CaptureParser::new(token);
        assert_eq!(
            parser.feed(format!("__MOTH_B_{token}__\nhello\n__MOTH_E_0123").as_bytes()),
            CaptureStep::Progress
        );
        assert_eq!(parser.live_output(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn wrapped_commands_run_cleanly_in_posix_sh() {
        use std::{path::Path, process::Command};

        for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh", "/bin/ksh"] {
            if !Path::new(shell).exists() {
                continue;
            }
            for (cmd, want_out, want_code) in [
                ("echo 'hello world' # trailing comment", "hello world\n", 0),
                ("echo \"bang!\"", "bang!\n", 0),
                ("false", "", 1),
                ("printf 'no-newline'", "no-newline", 0),
                (
                    "cat <<'EOF'\nalpha $HOME\nbeta\nEOF",
                    "alpha $HOME\nbeta\n",
                    0,
                ),
                ("if then", "", 2), // syntax error still prints end sentinel!
            ] {
                let token = "aabbccdd11223344";
                let wrapped = wrap_remote_command(cmd, token);
                let script = wrapped.trim_start_matches('\x15').trim_end_matches('\r');
                let out = Command::new(shell)
                    .arg("-c")
                    .arg(script)
                    .output()
                    .unwrap_or_else(|e| panic!("run {shell}: {e}"));
                let mut combined = out.stdout;
                combined.extend_from_slice(&out.stderr);
                let mut parser = CaptureParser::new(token);
                let step = parser.feed(&combined);
                match step {
                    CaptureStep::Finished {
                        output, exit_code, ..
                    } => {
                        if cmd == "if then" {
                            assert_ne!(exit_code, 0, "shell: {shell}");
                        } else {
                            assert_eq!(output, want_out, "shell: {shell}, cmd: {cmd}");
                            assert_eq!(exit_code, want_code, "shell: {shell}, cmd: {cmd}");
                        }
                    }
                    other => panic!("expected Finished for `{cmd}` in {shell}, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn mcp_protocol_and_ipc_bridge_round_trip() {
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let server = SshBridgeServer::start(events_tx).expect("start bridge");
        let addr = server.addr();
        let token = server.token.clone();

        // Spawn a responder simulating AgentModePanel.
        let responder = thread::spawn(move || {
            let event = futures::executor::block_on(futures::StreamExt::next(&mut events_rx))
                .expect("receive event");
            match event {
                Event::SshExec(req) => {
                    assert_eq!(req.command, "uname -a");
                    assert_eq!(req.timeout_secs, 30);
                    req.reply
                        .send(SshExecResponse::ok("Linux box 6.1\n".into(), 0))
                        .ok();
                }
                _ => panic!("unexpected event"),
            }
        });

        // Initialize + tools/list + notification (no reply).
        let init = handle_mcp_message(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            "root@box",
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

        assert!(
            handle_mcp_message(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                "root@box",
                |_, _| unreachable!(),
            )
            .is_none()
        );

        let list = handle_mcp_message(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            "root@box",
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(list["result"]["tools"][0]["name"], TOOL_NAME);

        // Unauthorized token is rejected by IPC server.
        let bad = call_ipc(&addr, "wrong-token", "uname -a".into(), 30);
        assert_eq!(bad.error.as_deref(), Some("Unauthorized bridge request."));

        // Authorized tools/call round-trips through the IPC server.
        let call = handle_mcp_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": TOOL_NAME,
                    "arguments": { "command": "uname -a", "timeout_secs": 30 }
                }
            }),
            "root@box",
            |command, timeout_secs| call_ipc(&addr, &token, command, timeout_secs),
        )
        .unwrap();
        assert_eq!(
            call["result"]["isError"], false,
            "unexpected call result: {call}"
        );
        assert_eq!(
            call["result"]["content"][0]["text"],
            "exit_code: 0\nLinux box 6.1\n"
        );
        assert_eq!(
            parse_tool_output("exit_code: 0\nLinux box 6.1\n"),
            (Some(0), "Linux box 6.1\n".to_string())
        );

        responder.join().unwrap();
    }

    #[test]
    fn stdio_loop_handles_ndjson_mcp_session() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ssh_run","arguments":{"command":"id deployer"}}}"#,
            "\n",
        );
        let mut out = Vec::new();
        serve_stdio(io::Cursor::new(input), &mut out, "root@box", |cmd, _| {
            assert_eq!(cmd, "id deployer");
            SshExecResponse::ok("uid=1001(deployer)\n".into(), 0)
        });
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // Notification must produce no response: 3 responses for 4 messages.
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[2]["id"], 3);
        assert_eq!(lines[2]["result"]["isError"], false);
        assert_eq!(
            lines[2]["result"]["content"][0]["text"],
            "exit_code: 0\nuid=1001(deployer)\n"
        );
    }
}
