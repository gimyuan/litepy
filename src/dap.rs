use crate::types::{
    Breakpoint, DebugEvent, DebugState, ScopeInfo, StackFrameInfo, VariableInfo,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_DAP_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Normalize a filesystem path for DAP (strips Windows verbatim `\\?\` prefixes).
pub fn normalize_dap_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return stripped.to_string();
        }
    }
    s.into_owned()
}

/// Build a deduplicated `PYTHONPATH` string prepending `cwd` (workspace root) and
/// `script.parent()` (if different) ahead of any existing `PYTHONPATH` environment variable.
pub fn build_pythonpath(cwd: &Path, script: &Path) -> String {
    build_pythonpath_with_existing(cwd, script, std::env::var("PYTHONPATH").ok().as_deref())
}

fn build_pythonpath_with_existing(cwd: &Path, script: &Path, existing: Option<&str>) -> String {
    #[cfg(windows)]
    let sep = ';';
    #[cfg(not(windows))]
    let sep = ':';

    let mut entries: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let cleaned = trimmed.trim_end_matches(['/', '\\']);
        let cleaned = if cleaned.is_empty() { trimmed } else { cleaned };
        #[cfg(windows)]
        let key = cleaned.replace('/', "\\").to_ascii_lowercase();
        #[cfg(not(windows))]
        let key = cleaned.to_string();

        if !seen.iter().any(|s| s == &key) {
            seen.push(key);
            entries.push(cleaned.to_string());
        }
    };

    let cwd_norm = normalize_dap_path(cwd);
    push_unique(&cwd_norm);

    if let Some(parent) = script.parent() {
        if !parent.as_os_str().is_empty() {
            let parent_norm = normalize_dap_path(parent);
            push_unique(&parent_norm);
        }
    }

    if let Some(existing_val) = existing {
        for part in existing_val.split(sep) {
            push_unique(part);
        }
    }

    entries.join(&sep.to_string())
}

/// Detect a project-local Python virtual environment interpreter inside `workspace_root`.
pub fn detect_workspace_python(workspace_root: &Path) -> Option<PathBuf> {
    let candidates = [
        workspace_root.join(".venv").join("Scripts").join("python.exe"),
        workspace_root.join("venv").join("Scripts").join("python.exe"),
        workspace_root.join("env").join("Scripts").join("python.exe"),
        workspace_root.join(".venv").join("bin").join("python"),
        workspace_root.join("venv").join("bin").join("python"),
        workspace_root.join("env").join("bin").join("python"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Split a raw CLI argument string into individual tokens, respecting single and double quotes
/// as well as backslash-escaped quotes inside double-quoted strings.
pub fn split_run_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
        } else if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    if next == '"' || next == '\\' {
                        chars.next();
                        current.push(next);
                    } else {
                        current.push(ch);
                    }
                } else {
                    current.push(ch);
                }
            } else {
                current.push(ch);
            }
        } else if ch.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else if ch == '\'' {
            in_single = true;
            has_token = true;
        } else if ch == '"' {
            in_double = true;
            has_token = true;
        } else {
            current.push(ch);
            has_token = true;
        }
    }

    if has_token {
        args.push(current);
    }
    args
}

/// Parse a `.env` file into `(KEY, VALUE)` pairs.
/// Supports `KEY=VALUE`, `export KEY=VALUE`, single/double quoted values, inline comments on
/// unquoted values, and skips blank lines & `#` comments. Returns empty `Vec` if file does not exist.
pub fn parse_dotenv_file(path: &Path) -> Vec<(String, String)> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    for raw_line in raw.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((key_raw, val_raw)) = line.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let val_trimmed = val_raw.trim();
        let value = if val_trimmed.len() >= 2
            && val_trimmed.starts_with('"')
            && val_trimmed.ends_with('"')
        {
            let inner = &val_trimmed[1..val_trimmed.len() - 1];
            inner
                .replace("\\n", "\n")
                .replace("\\r", "\r")
                .replace("\\t", "\t")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
        } else if val_trimmed.len() >= 2
            && val_trimmed.starts_with('\'')
            && val_trimmed.ends_with('\'')
        {
            val_trimmed[1..val_trimmed.len() - 1].to_string()
        } else {
            // Strip inline `# comment` when preceded by whitespace on unquoted values
            match val_trimmed.find(" #") {
                Some(idx) => val_trimmed[..idx].trim_end().to_string(),
                None => val_trimmed.to_string(),
            }
        };
        pairs.push((key.to_string(), value));
    }
    pairs
}

fn load_dotenv_for_run(cwd: &Path, script: &Path) -> Vec<(String, String)> {
    let cwd_env = cwd.join(".env");
    if cwd_env.is_file() {
        return parse_dotenv_file(&cwd_env);
    }
    if let Some(parent) = script.parent() {
        if parent != cwd {
            let script_env = parent.join(".env");
            if script_env.is_file() {
                return parse_dotenv_file(&script_env);
            }
        }
    }
    Vec::new()
}

/// Known code/config file extensions accepted for compact `path:line` link detection
/// even when the file cannot be stat'd directly.
const KNOWN_LINK_EXTENSIONS: &[&str] = &[
    ".py", ".rs", ".js", ".ts", ".jsx", ".tsx", ".toml", ".json", ".md", ".yaml", ".yml",
];

fn has_known_code_extension(path_str: &str) -> bool {
    let lower = path_str.to_ascii_lowercase();
    KNOWN_LINK_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn is_synthetic_python_filename(path_str: &str) -> bool {
    let trimmed = path_str.trim();
    trimmed.is_empty() || (trimmed.starts_with('<') && trimmed.ends_with('>'))
}

fn resolve_candidate_path(raw_path: &str, workspace_root: Option<&Path>) -> Option<PathBuf> {
    let cleaned = raw_path.trim();
    if is_synthetic_python_filename(cleaned) {
        return None;
    }
    let candidate = PathBuf::from(cleaned);
    if candidate.is_absolute() {
        return Some(candidate);
    }
    if let Some(root) = workspace_root {
        let joined = root.join(&candidate);
        if joined.exists() {
            return Some(joined);
        }
    }
    Some(candidate)
}

/// Parse a console/terminal output line for a clickable Python traceback frame or compact
/// `file:line[:col]` location.
///
/// Recognizes:
/// - Python traceback frames: `File "F:\path\to\script.py", line 42, in main`
///   (ignoring synthetic `<stdin>`, `<string>`, `<frozen ...>` names).
/// - Compact `path/to/file.py:42` or `F:\dir\file.py:42:5` patterns (common in `pytest`,
///   `ruff`, `mypy`, `rustc`, and stack logs) when the path exists on disk or ends with
///   a known code extension (`.py`, `.rs`, `.js`, `.ts`, `.toml`, `.json`, `.md`, ...).
///
/// Relative paths are resolved against `workspace_root` when that joined path exists.
pub fn parse_traceback_location(line: &str, workspace_root: Option<&Path>) -> Option<(PathBuf, usize)> {
    // 1. Standard Python traceback: `File "<path>", line <num>`
    if let Some(file_pos) = line.find("File \"") {
        let after_quote = &line[file_pos + "File \"".len()..];
        if let Some(end_quote) = after_quote.find('"') {
            let raw_path = &after_quote[..end_quote];
            let rest = &after_quote[end_quote + 1..];
            if let Some(line_kw) = rest.find("line ") {
                let num_start = &rest[line_kw + "line ".len()..];
                let digits_len = num_start
                    .bytes()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if digits_len > 0 {
                    if let Ok(line_num) = num_start[..digits_len].parse::<usize>() {
                        if line_num > 0 {
                            if let Some(resolved) = resolve_candidate_path(raw_path, workspace_root) {
                                return Some((resolved, line_num));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Compact `path:line` or `path:line:col` tokens
    for raw_token in line.split_whitespace() {
        let token = raw_token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\'' | ',' | ';'
            )
        });
        // Skip URLs like `https://example.com:8080`
        if token.contains("://") || token.is_empty() {
            continue;
        }
        // Strip trailing punctuation like `:` in `file.py:42:`
        let token = token.trim_end_matches(':');
        if let Some((path_str, line_num)) = split_compact_path_and_line(token) {
            if is_synthetic_python_filename(path_str) {
                continue;
            }
            let raw_pb = PathBuf::from(path_str);
            let exists_directly = raw_pb.is_file();
            let joined_exists = workspace_root
                .map(|root| !raw_pb.is_absolute() && root.join(&raw_pb).is_file())
                .unwrap_or(false);

            if exists_directly || joined_exists || has_known_code_extension(path_str) {
                let resolved = if joined_exists {
                    workspace_root.unwrap().join(&raw_pb)
                } else {
                    raw_pb
                };
                return Some((resolved, line_num));
            }
        }
    }

    None
}

/// Split `path:line` or `path:line:col` safely without mistaking a Windows drive prefix
/// (`C:\...`) for the `:line` separator.
fn split_compact_path_and_line(token: &str) -> Option<(&str, usize)> {
    let bytes = token.as_bytes();
    // Require at least `a:1`
    if bytes.len() < 3 {
        return None;
    }

    // Helper: check if colon at `idx` is a Windows drive separator (`X:\` or `X:/`)
    let is_drive_colon = |idx: usize| -> bool {
        idx == 1
            && bytes[0].is_ascii_alphabetic()
            && matches!(bytes.get(2), Some(b'\\') | Some(b'/'))
    };

    let last_colon = token.rfind(':')?;
    if is_drive_colon(last_colon) {
        return None;
    }
    let last_part = &token[last_colon + 1..];
    if last_part.is_empty() || !last_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let last_num = last_part.parse::<usize>().ok()?;

    // Check if preceded by another `:digits` (`path:line:col`)
    let before_last = &token[..last_colon];
    if let Some(prev_colon) = before_last.rfind(':') {
        if !is_drive_colon(prev_colon) {
            let mid_part = &before_last[prev_colon + 1..];
            if !mid_part.is_empty() && mid_part.bytes().all(|b| b.is_ascii_digit()) {
                let line_num = mid_part.parse::<usize>().ok()?;
                let path_part = &before_last[..prev_colon];
                if !path_part.is_empty() && line_num > 0 {
                    return Some((path_part, line_num));
                }
            }
        }
    }

    if !before_last.is_empty() && last_num > 0 {
        Some((before_last, last_num))
    } else {
        None
    }
}

/// Encode a JSON value into a DAP wire message (`Content-Length: N\r\n\r\n<json>`).
pub fn encode_dap_message(payload: &Value) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(payload)
        .map_err(|e| format!("Failed to serialize DAP message: {e}"))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Read one strictly framed DAP message (`Content-Length: N\r\n\r\n<json>`) from `reader`.
/// Returns `Ok(None)` on clean EOF before any header bytes are read.
pub fn read_dap_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    let mut saw_any_header = false;
    let mut line_buf = Vec::with_capacity(128);

    loop {
        line_buf.clear();
        let n = reader
            .read_until(b'\n', &mut line_buf)
            .map_err(|e| format!("DAP header read error: {e}"))?;

        if n == 0 {
            if !saw_any_header {
                return Ok(None);
            }
            return Err("Unexpected EOF while reading DAP headers".to_string());
        }

        // Trim trailing CR/LF
        while matches!(line_buf.last(), Some(b'\n' | b'\r')) {
            line_buf.pop();
        }

        if line_buf.is_empty() {
            if saw_any_header {
                break;
            }
            // Ignore stray leading blank lines
            continue;
        }

        saw_any_header = true;
        let line = std::str::from_utf8(&line_buf)
            .map_err(|e| format!("Invalid UTF-8 in DAP header: {e}"))?;
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let len = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|e| format!("Invalid Content-Length header '{value}': {e}"))?;
                if len > MAX_DAP_MESSAGE_BYTES {
                    return Err(format!(
                        "DAP Content-Length {len} exceeds maximum allowed size"
                    ));
                }
                content_length = Some(len);
            }
        }
    }

    let len = content_length.ok_or_else(|| "Missing Content-Length header in DAP message".to_string())?;
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .map_err(|e| format!("Failed to read {len}-byte DAP payload: {e}"))?;

    let val: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("Failed to parse DAP JSON payload: {e}"))?;
    Ok(Some(val))
}

#[derive(Debug, Clone)]
enum PendingRequest {
    Initialize,
    Launch,
    SetBreakpoints,
    ConfigurationDone,
    StackTrace {
        thread_id: i64,
        reason: String,
        auto_fetch_scopes: bool,
    },
    Scopes {
        frame_id: i64,
        auto_fetch_vars: bool,
    },
    Variables {
        reference: i64,
    },
    Evaluate {
        expression: String,
    },
    StepOrContinue {
        command: String,
    },
    Pause,
    Disconnect,
}

#[derive(Debug, Clone)]
struct LaunchConfig {
    python_path: String,
    script_path: String,
    cwd: String,
    pythonpath: String,
    stop_on_entry: bool,
    args: Vec<String>,
    dotenv_vars: Vec<(String, String)>,
}

/// Shared state between `DebugSession` (caller thread) and the background DAP reader thread.
struct SessionCore {
    seq: AtomicI64,
    writer_tx: mpsc::Sender<Vec<u8>>,
    pending: Mutex<HashMap<i64, PendingRequest>>,
    event_tx: mpsc::Sender<DebugEvent>,
    active_thread_id: AtomicI64,
    active_frame_id: AtomicI64,
    debuggee_pid: AtomicU32,
    initialized_received: AtomicBool,
    stopping: AtomicBool,
    terminated: AtomicBool,
    initial_breakpoints: Mutex<BTreeMap<String, Vec<Breakpoint>>>,
}

impl SessionCore {
    fn send_request(&self, command: &str, arguments: Option<Value>, kind: PendingRequest) -> Result<i64, String> {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({
            "seq": seq,
            "type": "request",
            "command": command,
        });
        if let Some(args) = arguments {
            msg["arguments"] = args;
        }
        let wire = encode_dap_message(&msg)?;
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "Pending request map lock poisoned".to_string())?;
            map.insert(seq, kind);
        }
        if let Err(e) = self.writer_tx.send(wire) {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&seq);
            }
            return Err(format!("DAP writer channel closed: {e}"));
        }
        Ok(seq)
    }

    fn send_reverse_response(&self, request_seq: i64, command: &str, success: bool, message: Option<&str>) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": success,
            "command": command,
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m.to_string());
        }
        if let Ok(wire) = encode_dap_message(&msg) {
            let _ = self.writer_tx.send(wire);
        }
    }

    fn send_breakpoints_for_file(&self, file_path: &str, breakpoints: &[Breakpoint]) {
        let bp_json: Vec<Value> = breakpoints
            .iter()
            .filter(|bp| bp.enabled && bp.line > 0)
            .map(|bp| {
                let mut obj = json!({ "line": bp.line });
                if let Some(cond) = &bp.condition {
                    let trimmed = cond.trim();
                    if !trimmed.is_empty() {
                        obj["condition"] = Value::String(trimmed.to_string());
                    }
                }
                obj
            })
            .collect();

        let _ = self.send_request(
            "setBreakpoints",
            Some(json!({
                "source": { "path": file_path },
                "breakpoints": bp_json,
            })),
            PendingRequest::SetBreakpoints,
        );
    }

    fn emit(&self, event: DebugEvent) {
        let _ = self.event_tx.send(event);
    }

    fn current_thread_id(&self) -> i64 {
        let tid = self.active_thread_id.load(Ordering::SeqCst);
        if tid > 0 { tid } else { 1 }
    }
}

/// Active Python DAP debugging session backed by `python -m debugpy.adapter`.
pub struct DebugSession {
    core: Arc<SessionCore>,
    child: Mutex<Option<Child>>,
    writer_handle: Mutex<Option<JoinHandle<()>>>,
    reader_handle: Mutex<Option<JoinHandle<()>>>,
    stderr_handle: Mutex<Option<JoinHandle<()>>>,
}

impl DebugSession {
    /// Start a new `debugpy.adapter` session and return both the session handle and event receiver.
    pub fn start_python(
        python_path: &str,
        script: &Path,
        cwd: &Path,
        breakpoints: &[Breakpoint],
        stop_on_entry: bool,
        args: &[String],
        load_dotenv: bool,
    ) -> Result<(Self, mpsc::Receiver<DebugEvent>), String> {
        let python_bin = if python_path.trim().is_empty() {
            "python"
        } else {
            python_path.trim()
        };

        let mut cmd = Command::new(python_bin);
        cmd.args(["-m", "debugpy.adapter"])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn '{python_bin} -m debugpy.adapter': {e}. Ensure Python and debugpy are installed."
            )
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to open debugpy.adapter stdin pipe".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to open debugpy.adapter stdout pipe".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Failed to open debugpy.adapter stderr pipe".to_string())?;

        let (writer_tx, writer_rx) = mpsc::channel::<Vec<u8>>();
        let (event_tx, event_rx) = mpsc::channel::<DebugEvent>();

        let mut grouped_bps: BTreeMap<String, Vec<Breakpoint>> = BTreeMap::new();
        for bp in breakpoints {
            if bp.enabled && bp.line > 0 {
                let key = normalize_dap_path(&bp.file);
                grouped_bps.entry(key).or_default().push(bp.clone());
            }
        }

        let core = Arc::new(SessionCore {
            seq: AtomicI64::new(1),
            writer_tx,
            pending: Mutex::new(HashMap::new()),
            event_tx,
            active_thread_id: AtomicI64::new(1),
            active_frame_id: AtomicI64::new(0),
            debuggee_pid: AtomicU32::new(0),
            initialized_received: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            terminated: AtomicBool::new(false),
            initial_breakpoints: Mutex::new(grouped_bps),
        });

        let dotenv_vars = if load_dotenv {
            load_dotenv_for_run(cwd, script)
        } else {
            Vec::new()
        };

        let launch_cfg = LaunchConfig {
            python_path: python_bin.to_string(),
            script_path: normalize_dap_path(script),
            cwd: normalize_dap_path(cwd),
            pythonpath: build_pythonpath(cwd, script),
            stop_on_entry,
            args: args.to_vec(),
            dotenv_vars,
        };

        // Dedicated writer thread so request senders never block on pipe writes.
        let writer_handle = thread::Builder::new()
            .name("litepy-dap-writer".to_string())
            .spawn(move || {
                dap_writer_loop(stdin, writer_rx);
            })
            .map_err(|e| format!("Failed to spawn DAP writer thread: {e}"))?;

        // Dedicated stderr reader thread to surface adapter errors (e.g., missing debugpy).
        let stderr_core = Arc::clone(&core);
        let stderr_handle = thread::Builder::new()
            .name("litepy-dap-stderr".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if !line.trim().is_empty() && !stderr_core.stopping.load(Ordering::SeqCst) {
                                stderr_core.emit(DebugEvent::Output {
                                    category: "stderr".to_string(),
                                    text: line.clone(),
                                });
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn DAP stderr thread: {e}"))?;

        // Dedicated stdout DAP framing reader thread.
        let reader_core = Arc::clone(&core);
        let reader_handle = thread::Builder::new()
            .name("litepy-dap-reader".to_string())
            .spawn(move || {
                dap_reader_loop(stdout, reader_core, launch_cfg);
            })
            .map_err(|e| format!("Failed to spawn DAP reader thread: {e}"))?;

        // Kick off DAP handshake: step 1 = initialize.
        core.emit(DebugEvent::StateChanged(DebugState::Starting));
        core.send_request(
            "initialize",
            Some(json!({
                "clientID": "litepy",
                "clientName": "LitePy",
                "adapterID": "debugpy",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path",
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
            })),
            PendingRequest::Initialize,
        )?;

        Ok((
            Self {
                core,
                child: Mutex::new(Some(child)),
                writer_handle: Mutex::new(Some(writer_handle)),
                reader_handle: Mutex::new(Some(reader_handle)),
                stderr_handle: Mutex::new(Some(stderr_handle)),
            },
            event_rx,
        ))
    }

    #[allow(dead_code)]
    pub fn set_breakpoints(&self, file: &Path, lines: &[usize]) {
        let bps: Vec<Breakpoint> = lines
            .iter()
            .copied()
            .filter(|&line| line > 0)
            .map(|line| Breakpoint {
                file: file.to_path_buf(),
                line,
                enabled: true,
                condition: None,
            })
            .collect();
        self.set_breakpoints_detailed(file, &bps);
    }

    #[allow(dead_code)]
    pub fn set_breakpoints_detailed(&self, file: &Path, breakpoints: &[Breakpoint]) {
        let path_str = normalize_dap_path(file);
        if self.core.initialized_received.load(Ordering::SeqCst) {
            self.core.send_breakpoints_for_file(&path_str, breakpoints);
        } else if let Ok(mut initial) = self.core.initial_breakpoints.lock() {
            let enabled: Vec<Breakpoint> = breakpoints
                .iter()
                .filter(|bp| bp.enabled && bp.line > 0)
                .cloned()
                .collect();
            if enabled.is_empty() {
                initial.remove(&path_str);
            } else {
                initial.insert(path_str, enabled);
            }
        }
    }

    pub fn continue_exec(&self) {
        let tid = self.core.current_thread_id();
        let _ = self.core.send_request(
            "continue",
            Some(json!({ "threadId": tid })),
            PendingRequest::StepOrContinue {
                command: "continue".to_string(),
            },
        );
    }

    pub fn step_over(&self) {
        let tid = self.core.current_thread_id();
        let _ = self.core.send_request(
            "next",
            Some(json!({ "threadId": tid })),
            PendingRequest::StepOrContinue {
                command: "next".to_string(),
            },
        );
    }

    pub fn step_in(&self) {
        let tid = self.core.current_thread_id();
        let _ = self.core.send_request(
            "stepIn",
            Some(json!({ "threadId": tid })),
            PendingRequest::StepOrContinue {
                command: "stepIn".to_string(),
            },
        );
    }

    pub fn step_out(&self) {
        let tid = self.core.current_thread_id();
        let _ = self.core.send_request(
            "stepOut",
            Some(json!({ "threadId": tid })),
            PendingRequest::StepOrContinue {
                command: "stepOut".to_string(),
            },
        );
    }

    pub fn pause(&self) {
        let tid = self.core.current_thread_id();
        let _ = self.core.send_request(
            "pause",
            Some(json!({ "threadId": tid })),
            PendingRequest::Pause,
        );
    }

    pub fn request_scopes(&self, frame_id: i64) {
        self.core.active_frame_id.store(frame_id, Ordering::SeqCst);
        let _ = self.core.send_request(
            "scopes",
            Some(json!({ "frameId": frame_id })),
            PendingRequest::Scopes {
                frame_id,
                auto_fetch_vars: true,
            },
        );
    }

    pub fn request_variables(&self, variables_reference: i64) {
        if variables_reference <= 0 {
            return;
        }
        let _ = self.core.send_request(
            "variables",
            Some(json!({ "variablesReference": variables_reference })),
            PendingRequest::Variables {
                reference: variables_reference,
            },
        );
    }

    pub fn evaluate(&self, expression: &str, frame_id: Option<i64>) {
        let expr = expression.trim();
        if expr.is_empty() {
            return;
        }
        let resolved_frame = frame_id.or_else(|| {
            let id = self.core.active_frame_id.load(Ordering::SeqCst);
            if id > 0 { Some(id) } else { None }
        });

        let mut args = json!({
            "expression": expr,
            "context": "repl",
        });
        if let Some(fid) = resolved_frame {
            args["frameId"] = json!(fid);
        }

        let _ = self.core.send_request(
            "evaluate",
            Some(args),
            PendingRequest::Evaluate {
                expression: expr.to_string(),
            },
        );
    }

    /// Gracefully disconnect and terminate adapter + debuggee processes so no orphans remain.
    pub fn shutdown(&self) {
        if self.core.stopping.swap(true, Ordering::SeqCst) {
            return;
        }

        let terminated_naturally = self.core.terminated.load(Ordering::SeqCst);

        // Attempt graceful DAP disconnect first.
        let _ = self.core.send_request(
            "disconnect",
            Some(json!({
                "restart": false,
                "terminateDebuggee": true,
            })),
            PendingRequest::Disconnect,
        );

        let mut forced_kill = false;
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let deadline = Instant::now() + Duration::from_millis(300);
                let mut exited = false;
                while Instant::now() < deadline {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            exited = true;
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
                if !exited {
                    forced_kill = true;
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        // If the debuggee did not exit naturally and we had to force-kill the adapter,
        // ensure the spawned Python debuggee process is also terminated.
        let debuggee_pid = self.core.debuggee_pid.load(Ordering::SeqCst);
        if debuggee_pid != 0 && (!terminated_naturally || forced_kill) {
            terminate_process_tree(debuggee_pid);
        }

        // Join background threads briefly without risking deadlock (child pipes are closed now).
        if let Ok(mut h) = self.reader_handle.lock() {
            if let Some(handle) = h.take() {
                let _ = handle.join();
            }
        }
        if let Ok(mut h) = self.stderr_handle.lock() {
            if let Some(handle) = h.take() {
                let _ = handle.join();
            }
        }
        // writer_handle exits once all Sender clones drop (when SessionCore drops).
        if let Ok(mut h) = self.writer_handle.lock() {
            let _ = h.take();
        }
    }
}

impl Drop for DebugSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn terminate_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn dap_writer_loop(stdin: ChildStdin, rx: mpsc::Receiver<Vec<u8>>) {
    let mut writer = BufWriter::new(stdin);
    while let Ok(bytes) = rx.recv() {
        if writer.write_all(&bytes).is_err() {
            break;
        }
        if writer.flush().is_err() {
            break;
        }
    }
}

fn dap_reader_loop(
    stdout: std::process::ChildStdout,
    core: Arc<SessionCore>,
    launch_cfg: LaunchConfig,
) {
    let mut reader = BufReader::new(stdout);
    let mut running_reported = false;

    loop {
        match read_dap_message(&mut reader) {
            Ok(Some(msg)) => {
                handle_dap_message(&msg, &core, &launch_cfg, &mut running_reported);
            }
            Ok(None) => {
                // Clean EOF from adapter stdout
                break;
            }
            Err(err) => {
                if !core.stopping.load(Ordering::SeqCst) && !core.terminated.load(Ordering::SeqCst) {
                    core.emit(DebugEvent::Error(err));
                }
                break;
            }
        }
    }

    if !core.terminated.swap(true, Ordering::SeqCst) && !core.stopping.load(Ordering::SeqCst) {
        core.emit(DebugEvent::StateChanged(DebugState::Terminated));
    }
}

fn handle_dap_message(
    msg: &Value,
    core: &Arc<SessionCore>,
    launch_cfg: &LaunchConfig,
    running_reported: &mut bool,
) {
    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
    match msg_type {
        "response" => handle_dap_response(msg, core, launch_cfg, running_reported),
        "event" => handle_dap_event(msg, core, running_reported),
        "request" => {
            // Reverse request from adapter (e.g., runInTerminal). Respond cleanly so adapter never hangs.
            let req_seq = msg.get("seq").and_then(Value::as_i64).unwrap_or(0);
            let cmd = msg.get("command").and_then(Value::as_str).unwrap_or("");
            core.send_reverse_response(
                req_seq,
                cmd,
                false,
                Some("Reverse request not supported by LitePy internalConsole"),
            );
        }
        _ => {}
    }
}

fn handle_dap_response(
    msg: &Value,
    core: &Arc<SessionCore>,
    launch_cfg: &LaunchConfig,
    running_reported: &mut bool,
) {
    let req_seq = msg.get("request_seq").and_then(Value::as_i64).unwrap_or(0);
    let success = msg.get("success").and_then(Value::as_bool).unwrap_or(false);
    let command = msg.get("command").and_then(Value::as_str).unwrap_or("");
    let body = msg.get("body");

    let pending = core
        .pending
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&req_seq));

    let Some(kind) = pending else {
        if !success {
            let err_msg = extract_error_message(msg, command);
            core.emit(DebugEvent::Error(err_msg));
        }
        return;
    };

    match kind {
        PendingRequest::Initialize => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "initialize")));
                core.terminated.store(true, Ordering::SeqCst);
                core.emit(DebugEvent::StateChanged(DebugState::Terminated));
                return;
            }
            // Step 2: Send launch request. Note: debugpy emits `initialized` event BEFORE
            // responding to `launch`, so the reader loop handles both asynchronously.
            let mut env_map = serde_json::Map::new();
            for (k, v) in &launch_cfg.dotenv_vars {
                env_map.insert(k.clone(), Value::String(v.clone()));
            }
            // Always preserve PYTHONPATH, PYTHONIOENCODING, and PYTHONUNBUFFERED.
            env_map.insert(
                "PYTHONPATH".to_string(),
                Value::String(launch_cfg.pythonpath.clone()),
            );
            env_map.insert(
                "PYTHONIOENCODING".to_string(),
                Value::String("utf-8".to_string()),
            );
            env_map.insert(
                "PYTHONUNBUFFERED".to_string(),
                Value::String("1".to_string()),
            );

            let launch_args = json!({
                "name": "LitePy Debug",
                "type": "python",
                "request": "launch",
                "program": launch_cfg.script_path,
                "cwd": launch_cfg.cwd,
                "python": [launch_cfg.python_path],
                "args": launch_cfg.args,
                "console": "internalConsole",
                "justMyCode": true,
                "redirectOutput": true,
                "stopOnEntry": launch_cfg.stop_on_entry,
                "env": Value::Object(env_map),
            });
            if let Err(e) = core.send_request("launch", Some(launch_args), PendingRequest::Launch) {
                core.emit(DebugEvent::Error(e));
            }
        }
        PendingRequest::Launch => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "launch")));
                core.terminated.store(true, Ordering::SeqCst);
                core.emit(DebugEvent::StateChanged(DebugState::Terminated));
            } else if !*running_reported && !core.terminated.load(Ordering::SeqCst) {
                *running_reported = true;
                core.emit(DebugEvent::StateChanged(DebugState::Running));
            }
        }
        PendingRequest::SetBreakpoints => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(
                    msg,
                    "setBreakpoints",
                )));
            }
        }
        PendingRequest::ConfigurationDone => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(
                    msg,
                    "configurationDone",
                )));
            } else if !*running_reported && !core.terminated.load(Ordering::SeqCst) {
                *running_reported = true;
                core.emit(DebugEvent::StateChanged(DebugState::Running));
            }
        }
        PendingRequest::StackTrace {
            thread_id,
            reason,
            auto_fetch_scopes,
        } => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "stackTrace")));
                return;
            }
            let frames = parse_stack_frames(body);
            if let Some(top) = frames.first() {
                core.active_frame_id.store(top.id, Ordering::SeqCst);
                core.emit(DebugEvent::StateChanged(DebugState::Paused {
                    thread_id,
                    file: top.file.clone(),
                    line: top.line,
                    reason,
                }));
            }
            let top_frame_id = frames.first().map(|f| f.id);
            core.emit(DebugEvent::StackFrames(frames));

            if auto_fetch_scopes {
                if let Some(frame_id) = top_frame_id {
                    let _ = core.send_request(
                        "scopes",
                        Some(json!({ "frameId": frame_id })),
                        PendingRequest::Scopes {
                            frame_id,
                            auto_fetch_vars: true,
                        },
                    );
                }
            }
        }
        PendingRequest::Scopes {
            frame_id,
            auto_fetch_vars,
        } => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "scopes")));
                return;
            }
            let scopes = parse_scopes(body);
            let auto_var_ref = if auto_fetch_vars {
                // Prefer "Locals" (non-expensive), else first non-expensive scope with variablesReference > 0
                scopes
                    .iter()
                    .find(|s| !s.expensive && s.variables_reference > 0 && s.name.eq_ignore_ascii_case("locals"))
                    .or_else(|| scopes.iter().find(|s| !s.expensive && s.variables_reference > 0))
                    .map(|s| s.variables_reference)
            } else {
                None
            };

            core.emit(DebugEvent::Scopes { frame_id, scopes });

            if let Some(var_ref) = auto_var_ref {
                let _ = core.send_request(
                    "variables",
                    Some(json!({ "variablesReference": var_ref })),
                    PendingRequest::Variables { reference: var_ref },
                );
            }
        }
        PendingRequest::Variables { reference } => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "variables")));
                return;
            }
            let vars = parse_variables(body);
            core.emit(DebugEvent::Variables { reference, vars });
        }
        PendingRequest::Evaluate { expression } => {
            if success {
                let result = body
                    .and_then(|b| b.get("result"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                core.emit(DebugEvent::EvalResult {
                    expression,
                    result,
                    is_error: false,
                });
            } else {
                let err = extract_error_message(msg, "evaluate");
                core.emit(DebugEvent::EvalResult {
                    expression,
                    result: err,
                    is_error: true,
                });
            }
        }
        PendingRequest::StepOrContinue { command } => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, &command)));
            }
        }
        PendingRequest::Pause => {
            if !success {
                core.emit(DebugEvent::Error(extract_error_message(msg, "pause")));
            }
        }
        PendingRequest::Disconnect => {}
    }
}

fn handle_dap_event(msg: &Value, core: &Arc<SessionCore>, running_reported: &mut bool) {
    let event = msg.get("event").and_then(Value::as_str).unwrap_or("");
    let body = msg.get("body");

    match event {
        "initialized" => {
            // Step 3: Send setBreakpoints for every file that has breakpoints, then configurationDone.
            if !core.initialized_received.swap(true, Ordering::SeqCst) {
                let snapshot: Vec<(String, Vec<Breakpoint>)> = core
                    .initial_breakpoints
                    .lock()
                    .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();

                for (file_path, bps) in snapshot {
                    core.send_breakpoints_for_file(&file_path, &bps);
                }
                let _ = core.send_request(
                    "configurationDone",
                    Some(json!({})),
                    PendingRequest::ConfigurationDone,
                );
            }
        }
        "process" => {
            if let Some(pid) = body
                .and_then(|b| b.get("systemProcessId"))
                .and_then(Value::as_u64)
            {
                core.debuggee_pid.store(pid as u32, Ordering::SeqCst);
            }
        }
        "thread" => {
            let reason = body
                .and_then(|b| b.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if reason == "started" {
                if let Some(tid) = body.and_then(|b| b.get("threadId")).and_then(Value::as_i64) {
                    core.active_thread_id.store(tid, Ordering::SeqCst);
                }
            }
        }
        "stopped" => {
            // Step 4: Mark paused, auto-request stackTrace -> scopes -> Locals variables.
            *running_reported = true;
            let thread_id = body
                .and_then(|b| b.get("threadId"))
                .and_then(Value::as_i64)
                .unwrap_or_else(|| core.current_thread_id());
            let reason = body
                .and_then(|b| b.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("stopped")
                .to_string();

            core.active_thread_id.store(thread_id, Ordering::SeqCst);
            core.emit(DebugEvent::StateChanged(DebugState::Paused {
                thread_id,
                file: None,
                line: 0,
                reason: reason.clone(),
            }));

            let _ = core.send_request(
                "stackTrace",
                Some(json!({
                    "threadId": thread_id,
                    "startFrame": 0,
                    "levels": 50,
                })),
                PendingRequest::StackTrace {
                    thread_id,
                    reason,
                    auto_fetch_scopes: true,
                },
            );
        }
        "continued" => {
            *running_reported = true;
            core.emit(DebugEvent::StateChanged(DebugState::Running));
        }
        "output" => {
            if let Some(ev) = parse_output_event(body) {
                core.emit(ev);
            }
        }
        "exited" => {
            let code = body
                .and_then(|b| b.get("exitCode"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            core.emit(DebugEvent::Output {
                category: "console".to_string(),
                text: format!("[Process exited with code {code}]\n"),
            });
        }
        "terminated" => {
            if !core.terminated.swap(true, Ordering::SeqCst) {
                core.emit(DebugEvent::StateChanged(DebugState::Terminated));
            }
            // Ask adapter to exit cleanly so reader reaches EOF promptly.
            let _ = core.send_request(
                "disconnect",
                Some(json!({
                    "restart": false,
                    "terminateDebuggee": true,
                })),
                PendingRequest::Disconnect,
            );
        }
        _ => {}
    }
}

fn extract_error_message(msg: &Value, command: &str) -> String {
    if let Some(m) = msg.get("message").and_then(Value::as_str) {
        if !m.trim().is_empty() {
            return format!("DAP '{command}' failed: {m}");
        }
    }
    if let Some(fmt) = msg
        .get("body")
        .and_then(|b| b.get("error"))
        .and_then(|e| e.get("format"))
        .and_then(Value::as_str)
    {
        if !fmt.trim().is_empty() {
            return format!("DAP '{command}' failed: {fmt}");
        }
    }
    format!("DAP '{command}' request failed")
}

/// Parse a DAP `output` event body into a `DebugEvent::Output` (filtering `telemetry`).
pub fn parse_output_event(body: Option<&Value>) -> Option<DebugEvent> {
    let body = body?;
    let category = body
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("console");
    if category.eq_ignore_ascii_case("telemetry") {
        return None;
    }
    let text = body.get("output").and_then(Value::as_str).unwrap_or("");
    if text.is_empty() {
        return None;
    }
    Some(DebugEvent::Output {
        category: category.to_string(),
        text: text.to_string(),
    })
}

/// Parse a DAP `stackTrace` response body into `Vec<StackFrameInfo>`.
pub fn parse_stack_frames(body: Option<&Value>) -> Vec<StackFrameInfo> {
    let Some(arr) = body
        .and_then(|b| b.get("stackFrames"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    arr.iter()
        .map(|f| {
            let id = f.get("id").and_then(Value::as_i64).unwrap_or(0);
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>")
                .to_string();
            let file = f
                .get("source")
                .and_then(|s| s.get("path"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let line = f.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
            let column = f.get("column").and_then(Value::as_u64).unwrap_or(0) as usize;
            StackFrameInfo {
                id,
                name,
                file,
                line,
                column,
            }
        })
        .collect()
}

/// Parse a DAP `scopes` response body into `Vec<ScopeInfo>`.
pub fn parse_scopes(body: Option<&Value>) -> Vec<ScopeInfo> {
    let Some(arr) = body.and_then(|b| b.get("scopes")).and_then(Value::as_array) else {
        return Vec::new();
    };

    arr.iter()
        .map(|s| ScopeInfo {
            name: s
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Scope")
                .to_string(),
            variables_reference: s
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            expensive: s
                .get("expensive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
        .collect()
}

/// Parse a DAP `variables` response body into `Vec<VariableInfo>`.
pub fn parse_variables(body: Option<&Value>) -> Vec<VariableInfo> {
    let Some(arr) = body
        .and_then(|b| b.get("variables"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    arr.iter()
        .map(|v| VariableInfo {
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            value: v
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            type_name: v
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            variables_reference: v
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
        .collect()
}

/// High-level non-blocking controller used by `egui::App` to manage a Python DAP session.
pub struct DebugController {
    session: Option<DebugSession>,
    event_rx: Option<mpsc::Receiver<DebugEvent>>,
    state: DebugState,
}

impl Default for DebugController {
    fn default() -> Self {
        Self::new()
    }
}

impl DebugController {
    pub fn new() -> Self {
        Self {
            session: None,
            event_rx: None,
            state: DebugState::Idle,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_python(
        &mut self,
        python_path: &str,
        script: &Path,
        cwd: &Path,
        breakpoints: &[Breakpoint],
        stop_on_entry: bool,
        args: &[String],
        load_dotenv: bool,
    ) -> Result<(), String> {
        self.stop();
        let (session, rx) = DebugSession::start_python(
            python_path,
            script,
            cwd,
            breakpoints,
            stop_on_entry,
            args,
            load_dotenv,
        )?;
        self.session = Some(session);
        self.event_rx = Some(rx);
        self.state = DebugState::Starting;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_breakpoints(&self, file: &Path, lines: &[usize]) {
        if let Some(session) = &self.session {
            session.set_breakpoints(file, lines);
        }
    }

    #[allow(dead_code)]
    pub fn set_breakpoints_detailed(&self, file: &Path, breakpoints: &[Breakpoint]) {
        if let Some(session) = &self.session {
            session.set_breakpoints_detailed(file, breakpoints);
        }
    }

    pub fn continue_exec(&self) {
        if let Some(session) = &self.session {
            session.continue_exec();
        }
    }

    pub fn step_over(&self) {
        if let Some(session) = &self.session {
            session.step_over();
        }
    }

    pub fn step_in(&self) {
        if let Some(session) = &self.session {
            session.step_in();
        }
    }

    pub fn step_out(&self) {
        if let Some(session) = &self.session {
            session.step_out();
        }
    }

    pub fn pause(&self) {
        if let Some(session) = &self.session {
            session.pause();
        }
    }

    pub fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown();
            drop(session);
            if !matches!(self.state, DebugState::Idle) {
                self.state = DebugState::Terminated;
            }
        }
        self.event_rx = None;
    }

    pub fn request_scopes(&self, frame_id: i64) {
        if let Some(session) = &self.session {
            session.request_scopes(frame_id);
        }
    }

    pub fn request_variables(&self, variables_reference: i64) {
        if let Some(session) = &self.session {
            session.request_variables(variables_reference);
        }
    }

    pub fn evaluate(&self, expression: &str, frame_id: Option<i64>) {
        if let Some(session) = &self.session {
            session.evaluate(expression, frame_id);
        }
    }

    /// Non-blocking event drain suitable for calling every frame in `egui::App::update`.
    pub fn poll_events(&mut self) -> Vec<DebugEvent> {
        let mut events = Vec::new();
        let mut disconnected = false;

        if let Some(rx) = &self.event_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => {
                        if let DebugEvent::StateChanged(ref st) = ev {
                            self.state = st.clone();
                        }
                        events.push(ev);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        if disconnected {
            self.event_rx = None;
            if matches!(
                self.state,
                DebugState::Starting | DebugState::Running | DebugState::Paused { .. }
            ) {
                self.state = DebugState::Terminated;
                events.push(DebugEvent::StateChanged(DebugState::Terminated));
            }
            if let Some(session) = self.session.take() {
                session.shutdown();
            }
        }

        events
    }

    pub fn state(&self) -> &DebugState {
        &self.state
    }
}

impl Drop for DebugController {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Events emitted by [`ScriptRunner`] during direct (non-debugged) Python execution.
#[derive(Debug, Clone)]
pub enum RunEvent {
    Started { script: PathBuf },
    Output { is_stderr: bool, text: String },
    Exited { code: Option<i32>, elapsed_ms: u128 },
    Error(String),
}

struct ActiveRun {
    child: Arc<Mutex<Option<Child>>>,
    pid: u32,
    stopping: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    waiter_handle: Option<JoinHandle<()>>,
}

impl ActiveRun {
    fn terminate(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let already_finished = self.finished.load(Ordering::SeqCst);
        if !already_finished {
            if let Ok(mut guard) = self.child.lock() {
                if let Some(child) = guard.as_mut() {
                    let _ = child.kill();
                }
            }
            if self.pid != 0 {
                terminate_process_tree(self.pid);
            }
        }
        if let Some(handle) = self.waiter_handle.take() {
            let _ = handle.join();
        }
    }
}

/// Direct Python script runner without debugger overhead (`python -u <script>`).
/// Streams UTF-8 stdout/stderr asynchronously and kills active child processes on `stop()`/`Drop`.
pub struct ScriptRunner {
    active: Option<ActiveRun>,
    event_rx: Option<mpsc::Receiver<RunEvent>>,
    running: bool,
}

impl Default for ScriptRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptRunner {
    pub fn new() -> Self {
        Self {
            active: None,
            event_rx: None,
            running: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn start_python(
        &mut self,
        python_path: &str,
        script: &Path,
        cwd: &Path,
        args: &[String],
        load_dotenv: bool,
    ) -> Result<(), String> {
        self.stop();

        let python_bin = if python_path.trim().is_empty() {
            "python"
        } else {
            python_path.trim()
        };

        let pythonpath = build_pythonpath(cwd, script);
        let dotenv_vars = if load_dotenv {
            load_dotenv_for_run(cwd, script)
        } else {
            Vec::new()
        };

        let mut cmd = Command::new(python_bin);
        cmd.arg("-u")
            .arg(script)
            .args(args)
            .current_dir(cwd);

        for (k, v) in &dotenv_vars {
            cmd.env(k, v);
        }

        cmd.env("PYTHONPATH", &pythonpath)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn '{python_bin} -u {}': {e}",
                script.display()
            )
        })?;

        self.attach_child(child, script.to_path_buf())
    }

    /// Run a selected Python code snippet directly via `python -u -c <snippet>`.
    /// Preserves `PYTHONPATH`, UTF-8 I/O, optional `.env` loading, and streams output
    /// identically to [`Self::start_python`].
    pub fn start_python_snippet(
        &mut self,
        python_path: &str,
        snippet: &str,
        cwd: &Path,
        load_dotenv: bool,
    ) -> Result<(), String> {
        self.stop();

        if snippet.trim().is_empty() {
            return Err("选中的代码片段为空。".to_string());
        }

        let python_bin = if python_path.trim().is_empty() {
            "python"
        } else {
            python_path.trim()
        };

        let dedented = dedent_python_snippet(snippet);
        let pythonpath = build_pythonpath(cwd, cwd);
        let dotenv_vars = if load_dotenv {
            let env_path = cwd.join(".env");
            if env_path.is_file() {
                parse_dotenv_file(&env_path)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let mut cmd = Command::new(python_bin);
        cmd.arg("-u")
            .arg("-c")
            .arg(&dedented)
            .current_dir(cwd);

        for (k, v) in &dotenv_vars {
            cmd.env(k, v);
        }

        cmd.env("PYTHONPATH", &pythonpath)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn '{python_bin} -u -c <snippet>': {e}"))?;

        self.attach_child(child, PathBuf::from("<snippet>"))
    }

    fn attach_child(&mut self, mut child: Child, script_label: PathBuf) -> Result<(), String> {
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to open Python process stdout pipe".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Failed to open Python process stderr pipe".to_string())?;

        let (tx, rx) = mpsc::channel::<RunEvent>();
        let _ = tx.send(RunEvent::Started {
            script: script_label,
        });

        let started_at = Instant::now();
        let stopping = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        let out_tx = tx.clone();
        let stdout_handle = thread::Builder::new()
            .name("litepy-run-stdout".to_string())
            .spawn(move || {
                stream_pipe_utf8(stdout, false, out_tx);
            })
            .map_err(|e| format!("Failed to spawn stdout reader thread: {e}"))?;

        let err_tx = tx.clone();
        let stderr_handle = thread::Builder::new()
            .name("litepy-run-stderr".to_string())
            .spawn(move || {
                stream_pipe_utf8(stderr, true, err_tx);
            })
            .map_err(|e| format!("Failed to spawn stderr reader thread: {e}"))?;

        let waiter_child = Arc::clone(&child_arc);
        let waiter_stopping = Arc::clone(&stopping);
        let waiter_finished = Arc::clone(&finished);
        let waiter_handle = thread::Builder::new()
            .name("litepy-run-waiter".to_string())
            .spawn(move || {
                let mut exit_code: Option<i32> = None;
                let mut wait_err: Option<String> = None;

                loop {
                    let poll_res = {
                        let Ok(mut guard) = waiter_child.lock() else {
                            break;
                        };
                        match guard.as_mut() {
                            Some(ch) => ch.try_wait(),
                            None => break,
                        }
                    };

                    match poll_res {
                        Ok(Some(status)) => {
                            exit_code = status.code();
                            if let Ok(mut guard) = waiter_child.lock() {
                                let _ = guard.take();
                            }
                            break;
                        }
                        Ok(None) => {
                            if waiter_stopping.load(Ordering::SeqCst) {
                                if let Ok(mut guard) = waiter_child.lock() {
                                    if let Some(mut ch) = guard.take() {
                                        let _ = ch.kill();
                                        if let Ok(st) = ch.wait() {
                                            exit_code = st.code();
                                        }
                                    }
                                }
                                break;
                            }
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(e) => {
                            wait_err = Some(format!("Failed while waiting for Python process: {e}"));
                            break;
                        }
                    }
                }

                // Wait for stdout/stderr readers to drain all trailing output before emitting Exited.
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();

                waiter_finished.store(true, Ordering::SeqCst);

                if let Some(err) = wait_err {
                    let _ = tx.send(RunEvent::Error(err));
                }
                let _ = tx.send(RunEvent::Exited {
                    code: exit_code,
                    elapsed_ms: started_at.elapsed().as_millis(),
                });
            })
            .map_err(|e| format!("Failed to spawn process waiter thread: {e}"))?;

        self.active = Some(ActiveRun {
            child: child_arc,
            pid,
            stopping,
            finished,
            waiter_handle: Some(waiter_handle),
        });
        self.event_rx = Some(rx);
        self.running = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.terminate();
        }
        self.running = false;
    }

    /// Non-blocking event drain suitable for calling every frame in `egui::App::update`.
    pub fn poll_events(&mut self) -> Vec<RunEvent> {
        let mut events = Vec::new();
        let mut disconnected = false;
        let mut saw_exited = false;

        if let Some(rx) = &self.event_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => {
                        if matches!(ev, RunEvent::Exited { .. }) {
                            saw_exited = true;
                            self.running = false;
                        }
                        events.push(ev);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        if saw_exited || disconnected {
            self.running = false;
            if disconnected {
                self.event_rx = None;
            }
            if let Some(mut active) = self.active.take() {
                if let Some(handle) = active.waiter_handle.take() {
                    let _ = handle.join();
                }
            }
        }

        events
    }
}

impl Drop for ScriptRunner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Remove common leading indentation from a selected Python snippet (similar to `textwrap.dedent`)
/// so users can highlight indented lines inside a function or block and run them cleanly.
fn dedent_python_snippet(snippet: &str) -> String {
    let normalized = snippet.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let min_indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
        .min()
        .unwrap_or(0);

    if min_indent == 0 {
        return normalized;
    }

    lines
        .into_iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                &l[min_indent.min(l.len())..]
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Result returned by [`format_code_with_tool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatResult {
    pub formatted: String,
    pub tool_name: String,
}

/// Run an external stdin->stdout formatter command with a bounded timeout (4s) and
/// `CREATE_NO_WINDOW` on Windows. Returns `Some(stdout)` only if the tool exits 0.
fn run_stdin_formatter(program: &str, args: &[&str], input: &str) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let pid = child.id();

    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    // Read stdout on a helper thread while writing stdin to prevent pipe buffer deadlock on large files.
    let reader_handle = thread::spawn(move || -> Option<String> {
        let mut out = Vec::new();
        let mut r = stdout;
        r.read_to_end(&mut out).ok()?;
        String::from_utf8(out).ok()
    });

    if stdin.write_all(input.as_bytes()).is_err() {
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader_handle.join();
        return None;
    }
    drop(stdin);

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut success = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                success = status.success();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    terminate_process_tree(pid);
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }

    let output = reader_handle.join().ok().flatten();
    if success {
        output
    } else {
        None
    }
}

/// Format source code using an installed external formatter (`ruff` -> `black` for Python;
/// `rustfmt` for Rust), falling back cleanly to `DocumentTab::basic_format_code`.
pub fn format_code_with_tool(
    python_path: &str,
    file: Option<&Path>,
    content: &str,
    tab_size: usize,
) -> Result<FormatResult, String> {
    let ext = file
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let python_bin = if python_path.trim().is_empty() {
        "python"
    } else {
        python_path.trim()
    };

    if ext == "py" || ext == "pyw" {
        let filename = file
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("stdin.py");

        if let Some(formatted) =
            run_stdin_formatter("ruff", &["format", "--stdin-filename", filename, "-"], content)
        {
            return Ok(FormatResult {
                formatted,
                tool_name: "ruff".to_string(),
            });
        }

        if let Some(formatted) = run_stdin_formatter(python_bin, &["-m", "black", "-q", "-"], content)
        {
            return Ok(FormatResult {
                formatted,
                tool_name: "black".to_string(),
            });
        }

        return Ok(FormatResult {
            formatted: crate::editor::DocumentTab::basic_format_code(content, true, tab_size),
            tool_name: "内置格式化".to_string(),
        });
    }

    if ext == "rs" {
        if let Some(formatted) = run_stdin_formatter("rustfmt", &["--edition", "2021"], content) {
            return Ok(FormatResult {
                formatted,
                tool_name: "rustfmt".to_string(),
            });
        }

        return Ok(FormatResult {
            formatted: crate::editor::DocumentTab::basic_format_code(content, false, tab_size),
            tool_name: "内置格式化".to_string(),
        });
    }

    Ok(FormatResult {
        formatted: crate::editor::DocumentTab::basic_format_code(content, false, tab_size),
        tool_name: "内置格式化".to_string(),
    })
}

fn stream_pipe_utf8<R: Read>(mut reader: R, is_stderr: bool, tx: mpsc::Sender<RunEvent>) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();

    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if !pending.is_empty() {
                    let text = String::from_utf8_lossy(&pending).into_owned();
                    let _ = tx.send(RunEvent::Output { is_stderr, text });
                    pending.clear();
                }
                break;
            }
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                let text = drain_valid_utf8(&mut pending);
                if !text.is_empty() && tx.send(RunEvent::Output { is_stderr, text }).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Extract the longest valid UTF-8 prefix from `buf`, leaving any incomplete trailing
/// multi-byte UTF-8 sequence in `buf` for the next read chunk.
fn drain_valid_utf8(buf: &mut Vec<u8>) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(buf) {
            Ok(s) => {
                out.push_str(s);
                buf.clear();
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    if let Ok(valid) = std::str::from_utf8(&buf[..valid_up_to]) {
                        out.push_str(valid);
                    }
                    buf.drain(..valid_up_to);
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push(char::REPLACEMENT_CHARACTER);
                        buf.drain(..bad_len);
                    }
                    None => {
                        // Incomplete multi-byte sequence at end of chunk; keep for next read.
                        break;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_dap_framing_encode_decode_single_and_utf8() {
        let payload = json!({
            "seq": 1,
            "type": "event",
            "event": "output",
            "body": {
                "category": "stdout",
                "output": "你好，世界!\n"
            }
        });
        let encoded = encode_dap_message(&payload).expect("encode failed");
        let expected_body_len = serde_json::to_vec(&payload).unwrap().len();
        let header_prefix = format!("Content-Length: {expected_body_len}\r\n\r\n");
        assert!(encoded.starts_with(header_prefix.as_bytes()));

        let mut cursor = Cursor::new(encoded);
        let decoded = read_dap_message(&mut cursor)
            .expect("decode failed")
            .expect("expected Some message");
        assert_eq!(decoded, payload);
        assert_eq!(read_dap_message(&mut cursor).unwrap(), None);
    }

    #[test]
    fn test_dap_framing_multiple_back_to_back_and_extra_headers() {
        let m1 = json!({"seq": 1, "type": "response", "command": "initialize", "success": true});
        let m2 = json!({"seq": 2, "type": "event", "event": "initialized"});
        let b1 = serde_json::to_vec_pretty(&m1).unwrap(); // multi-line JSON!
        let b2 = serde_json::to_vec(&m2).unwrap();

        let mut wire = Vec::new();
        wire.extend_from_slice(
            format!(
                "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n",
                b1.len()
            )
            .as_bytes(),
        );
        wire.extend_from_slice(&b1);
        wire.extend_from_slice(format!("Content-Length: {}\n\n", b2.len()).as_bytes());
        wire.extend_from_slice(&b2);

        let mut cursor = Cursor::new(wire);
        let d1 = read_dap_message(&mut cursor).unwrap().unwrap();
        let d2 = read_dap_message(&mut cursor).unwrap().unwrap();
        let eof = read_dap_message(&mut cursor).unwrap();
        assert_eq!(d1, m1);
        assert_eq!(d2, m2);
        assert_eq!(eof, None);
    }

    #[test]
    fn test_dap_framing_rejects_missing_length_or_truncated_body() {
        let mut bad_hdr = Cursor::new(b"Content-Type: text/plain\r\n\r\n{}".to_vec());
        assert!(read_dap_message(&mut bad_hdr).is_err());

        let mut truncated = Cursor::new(b"Content-Length: 50\r\n\r\n{\"a\":1}".to_vec());
        assert!(read_dap_message(&mut truncated).is_err());
    }

    #[test]
    fn test_json_event_and_body_parsers() {
        // Output parser skips telemetry and preserves stdout
        let telemetry = json!({"category": "telemetry", "output": "debugpy"});
        assert_eq!(parse_output_event(Some(&telemetry)), None);

        let stdout = json!({"category": "stdout", "output": "hello 30\n"});
        assert_eq!(
            parse_output_event(Some(&stdout)),
            Some(DebugEvent::Output {
                category: "stdout".to_string(),
                text: "hello 30\n".to_string(),
            })
        );

        // Stack frames
        let st_body = json!({
            "stackFrames": [
                {
                    "id": 2,
                    "name": "<module>",
                    "source": { "path": "F:\\test\\demo.py" },
                    "line": 4,
                    "column": 1
                }
            ]
        });
        let frames = parse_stack_frames(Some(&st_body));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id, 2);
        assert_eq!(frames[0].name, "<module>");
        assert_eq!(frames[0].file, Some(PathBuf::from(r"F:\test\demo.py")));
        assert_eq!(frames[0].line, 4);

        // Scopes
        let sc_body = json!({
            "scopes": [
                {"name": "Locals", "variablesReference": 3, "expensive": false},
                {"name": "Globals", "variablesReference": 4, "expensive": true}
            ]
        });
        let scopes = parse_scopes(Some(&sc_body));
        assert_eq!(scopes.len(), 2);
        assert_eq!(scopes[0].name, "Locals");
        assert_eq!(scopes[0].variables_reference, 3);
        assert!(!scopes[0].expensive);
        assert!(scopes[1].expensive);

        // Variables
        let var_body = json!({
            "variables": [
                {"name": "c", "value": "30", "type": "int", "variablesReference": 0},
                {"name": "items", "value": "[1, 2]", "type": "list", "variablesReference": 9}
            ]
        });
        let vars = parse_variables(Some(&var_body));
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].name, "c");
        assert_eq!(vars[0].value, "30");
        assert_eq!(vars[0].type_name, "int");
        assert_eq!(vars[1].variables_reference, 9);
    }

    fn find_debugpy_python() -> Option<String> {
        let candidates = [r"D:\python3.9.10\python.exe", "python"];
        for cand in candidates {
            let mut cmd = Command::new(cand);
            cmd.args(["-c", "import debugpy"]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            if let Ok(status) = cmd.status() {
                if status.success() {
                    return Some(cand.to_string());
                }
            }
        }
        None
    }

    #[test]
    fn test_debugpy_breakpoint_and_step() {
        let python = find_debugpy_python()
            .expect("Python with debugpy must be installed for DAP integration test");

        let unique = format!(
            "litepy_dap_test_{}_{}.py",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let script_path = std::env::temp_dir().join(unique);
        let script_src = "\
a = 10
b = 20
c = a + b
print('before_step', c)
d = c * 2
print('after_step', d)
";
        std::fs::write(&script_path, script_src).expect("failed to write temp python script");

        let cwd = script_path.parent().unwrap().to_path_buf();
        let bp = Breakpoint {
            file: script_path.clone(),
            line: 4,
            enabled: true,
            condition: None,
        };

        let mut controller = DebugController::new();
        controller
            .start_python(&python, &script_path, &cwd, &[bp], false, &[], false)
            .expect("start_python failed");

        let mut paused_line4 = false;
        let mut saw_local_c_30 = false;
        let mut eval_ok = false;
        let mut stepped_to_line5 = false;
        let mut finished = false;
        let mut stdout_buf = String::new();
        let mut sent_eval = false;
        let mut sent_step = false;
        let mut sent_continue = false;

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !finished {
            for ev in controller.poll_events() {
                match ev {
                    DebugEvent::StateChanged(DebugState::Paused { line: 4, .. }) => {
                        paused_line4 = true;
                    }
                    DebugEvent::StateChanged(DebugState::Paused { line: 5, .. }) => {
                        stepped_to_line5 = true;
                        if !sent_continue {
                            sent_continue = true;
                            controller.continue_exec();
                        }
                    }
                    DebugEvent::StateChanged(DebugState::Terminated) => {
                        finished = true;
                    }
                    DebugEvent::Variables { vars, .. } => {
                        if vars.iter().any(|v| v.name == "c" && v.value == "30") {
                            saw_local_c_30 = true;
                            if paused_line4 && !sent_eval {
                                sent_eval = true;
                                controller.evaluate("a + b + c", None);
                            }
                        }
                    }
                    DebugEvent::EvalResult {
                        expression,
                        result,
                        is_error,
                    } => {
                        if expression == "a + b + c" && !is_error && result == "60" {
                            eval_ok = true;
                            if !sent_step {
                                sent_step = true;
                                controller.step_over();
                            }
                        }
                    }
                    DebugEvent::Output { category, text } if category == "stdout" => {
                        stdout_buf.push_str(&text);
                    }
                    DebugEvent::Error(e) => {
                        let _ = std::fs::remove_file(&script_path);
                        panic!("Unexpected DAP error: {e}");
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        controller.stop();
        let _ = std::fs::remove_file(&script_path);

        assert!(paused_line4, "Expected debugger to pause at line 4");
        assert!(
            saw_local_c_30,
            "Expected auto-fetched Locals to include c = 30"
        );
        assert!(eval_ok, "Expected evaluate('a + b + c') == '60'");
        assert!(stepped_to_line5, "Expected step_over to land on line 5");
        assert!(finished, "Expected debug session to terminate cleanly");
        assert!(
            stdout_buf.contains("before_step 30") && stdout_buf.contains("after_step 60"),
            "Expected captured stdout, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_build_pythonpath_dedup_and_order() {
        let cwd = PathBuf::from(r"F:\work\demo_proj");
        let script = cwd.join("scripts").join("run_demo.py");
        #[cfg(windows)]
        let existing = Some(r"F:\work\demo_proj\;F:\extra\libs;f:\WORK\demo_proj\scripts");
        #[cfg(not(windows))]
        let existing = Some("/work/demo_proj:/extra/libs");

        let joined = build_pythonpath_with_existing(&cwd, &script, existing);
        #[cfg(windows)]
        {
            let parts: Vec<&str> = joined.split(';').collect();
            assert_eq!(
                parts,
                vec![
                    r"F:\work\demo_proj",
                    r"F:\work\demo_proj\scripts",
                    r"F:\extra\libs",
                ]
            );
        }
        #[cfg(not(windows))]
        {
            assert!(joined.contains("scripts"));
        }
    }

    #[test]
    fn test_detect_workspace_python() {
        let unique = format!(
            "litepy_venv_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(detect_workspace_python(&root), None);

        let venv_py = root.join(".venv").join("Scripts").join("python.exe");
        std::fs::create_dir_all(venv_py.parent().unwrap()).unwrap();
        std::fs::write(&venv_py, b"").unwrap();
        assert_eq!(detect_workspace_python(&root), Some(venv_py));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn create_temp_pkg_project(prefix: &str) -> (PathBuf, PathBuf) {
        let unique = format!(
            "{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let pkg_dir = root.join("mypkg");
        let scripts_dir = root.join("scripts");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::create_dir_all(&scripts_dir).unwrap();

        std::fs::write(pkg_dir.join("__init__.py"), "# mypkg package\n").unwrap();
        std::fs::write(
            pkg_dir.join("calc.py"),
            "def multiply(x, y):\n    return x * y\n",
        )
        .unwrap();

        let script_path = scripts_dir.join("run_demo.py");
        let script_src = "\
import json
import pathlib
import debugpy
from mypkg.calc import multiply

val = multiply(6, 7)
payload = json.dumps({'name': pathlib.Path(__file__).name, 'debugpy': bool(debugpy.__version__)})
print(f'你好 LitePy {val}', payload)
";
        std::fs::write(&script_path, script_src).unwrap();
        (root, script_path)
    }

    #[test]
    fn test_script_runner_normal_and_package_imports() {
        let python = find_debugpy_python()
            .expect("Python with debugpy must be installed for ScriptRunner integration test");
        let (root, script_path) = create_temp_pkg_project("litepy_run_pkg");

        let mut runner = ScriptRunner::new();
        runner
            .start_python(&python, &script_path, &root, &[], false)
            .expect("ScriptRunner::start_python failed");
        assert!(runner.is_running());

        let mut saw_started = false;
        let mut stdout_buf = String::new();
        let mut stderr_buf = String::new();
        let mut exit_code: Option<Option<i32>> = None;

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && exit_code.is_none() {
            for ev in runner.poll_events() {
                match ev {
                    RunEvent::Started { script } => {
                        assert_eq!(script, script_path);
                        saw_started = true;
                    }
                    RunEvent::Output { is_stderr, text } => {
                        if is_stderr {
                            stderr_buf.push_str(&text);
                        } else {
                            stdout_buf.push_str(&text);
                        }
                    }
                    RunEvent::Exited { code, .. } => {
                        exit_code = Some(code);
                    }
                    RunEvent::Error(e) => {
                        let _ = std::fs::remove_dir_all(&root);
                        panic!("Unexpected ScriptRunner error: {e}");
                    }
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        runner.stop();
        let _ = std::fs::remove_dir_all(&root);

        assert!(saw_started, "Expected RunEvent::Started");
        assert!(!runner.is_running(), "Runner should no longer be running");
        assert_eq!(
            exit_code,
            Some(Some(0)),
            "Expected exit code 0; stderr was: {stderr_buf:?}"
        );
        assert!(
            stdout_buf.contains("你好 LitePy 42"),
            "Expected Chinese + local package calc output, got: {stdout_buf:?}"
        );
        assert!(
            stdout_buf.contains("\"debugpy\": true") && stdout_buf.contains("run_demo.py"),
            "Expected stdlib + third-party debugpy output, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_debugpy_nested_script_local_package_import() {
        let python = find_debugpy_python()
            .expect("Python with debugpy must be installed for nested debugpy integration test");
        let (root, script_path) = create_temp_pkg_project("litepy_dap_pkg");

        // Breakpoint on line 7: `payload = json.dumps(...)` (after `val = multiply(6, 7)` on line 6)
        let bp = Breakpoint {
            file: script_path.clone(),
            line: 7,
            enabled: true,
            condition: None,
        };

        let mut controller = DebugController::new();
        controller
            .start_python(&python, &script_path, &root, &[bp], false, &[], false)
            .expect("DebugController::start_python failed");

        let mut paused_line7 = false;
        let mut saw_val_42 = false;
        let mut sent_continue = false;
        let mut finished = false;
        let mut stdout_buf = String::new();

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !finished {
            for ev in controller.poll_events() {
                match ev {
                    DebugEvent::StateChanged(DebugState::Paused { line: 7, .. }) => {
                        paused_line7 = true;
                    }
                    DebugEvent::Variables { vars, .. } => {
                        if vars.iter().any(|v| v.name == "val" && v.value == "42") {
                            saw_val_42 = true;
                            if paused_line7 && !sent_continue {
                                sent_continue = true;
                                controller.continue_exec();
                            }
                        }
                    }
                    DebugEvent::Output { category, text } if category == "stdout" => {
                        stdout_buf.push_str(&text);
                    }
                    DebugEvent::StateChanged(DebugState::Terminated) => {
                        finished = true;
                    }
                    DebugEvent::Error(e) => {
                        let _ = std::fs::remove_dir_all(&root);
                        panic!("Unexpected DAP error in nested package test: {e}");
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        controller.stop();
        let _ = std::fs::remove_dir_all(&root);

        assert!(paused_line7, "Expected debugger to pause at line 7");
        assert!(
            saw_val_42,
            "Expected local variable val == 42 from imported mypkg.calc.multiply"
        );
        assert!(finished, "Expected debug session to finish cleanly");
        assert!(
            stdout_buf.contains("你好 LitePy 42"),
            "Expected UTF-8 stdout from debugged nested script, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_split_run_args_and_parse_dotenv() {
        assert_eq!(
            split_run_args("--msg \"hello world\" --port=8000 'single arg'"),
            vec![
                "--msg".to_string(),
                "hello world".to_string(),
                "--port=8000".to_string(),
                "single arg".to_string(),
            ]
        );
        assert_eq!(split_run_args("   "), Vec::<String>::new());
        assert_eq!(
            split_run_args("--quote \"say \\\"hi\\\"\""),
            vec!["--quote".to_string(), "say \"hi\"".to_string()]
        );

        let unique = format!(
            "litepy_dotenv_test_{}_{}.env",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let env_path = std::env::temp_dir().join(unique);
        let content = "\
# comment line
LITEPY_SECRET=hello_env
export API_KEY=\"quoted value\"
SINGLE='raw value'
UNQUOTED=abc # trailing comment
INVALID-KEY=ignored
";
        std::fs::write(&env_path, content).unwrap();
        let parsed = parse_dotenv_file(&env_path);
        let _ = std::fs::remove_file(&env_path);

        assert_eq!(
            parsed,
            vec![
                ("LITEPY_SECRET".to_string(), "hello_env".to_string()),
                ("API_KEY".to_string(), "quoted value".to_string()),
                ("SINGLE".to_string(), "raw value".to_string()),
                ("UNQUOTED".to_string(), "abc".to_string()),
            ]
        );
        assert!(parse_dotenv_file(&std::env::temp_dir().join("nonexistent_litepy.env")).is_empty());
    }

    #[test]
    fn test_script_runner_args_and_dotenv() {
        let python = find_debugpy_python()
            .expect("Python must be installed for ScriptRunner args + dotenv test");
        let unique = format!(
            "litepy_args_env_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&root).unwrap();

        std::fs::write(root.join(".env"), "LITEPY_SECRET=hello_env\n").unwrap();
        let script_path = root.join("args_demo.py");
        std::fs::write(
            &script_path,
            "\
import os, sys
print('ARGS:', ' | '.join(sys.argv[1:]))
print('ENV:', os.environ.get('LITEPY_SECRET', ''))
",
        )
        .unwrap();

        let args = split_run_args("--name \"LitePy V2\"");
        let mut runner = ScriptRunner::new();
        runner
            .start_python(&python, &script_path, &root, &args, true)
            .expect("start_python failed");

        let mut stdout_buf = String::new();
        let mut exit_code: Option<Option<i32>> = None;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && exit_code.is_none() {
            for ev in runner.poll_events() {
                match ev {
                    RunEvent::Output { is_stderr: false, text } => stdout_buf.push_str(&text),
                    RunEvent::Exited { code, .. } => exit_code = Some(code),
                    RunEvent::Error(e) => {
                        let _ = std::fs::remove_dir_all(&root);
                        panic!("Unexpected error: {e}");
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        runner.stop();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(exit_code, Some(Some(0)));
        assert!(
            stdout_buf.contains("--name | LitePy V2"),
            "Expected parsed args in stdout, got: {stdout_buf:?}"
        );
        assert!(
            stdout_buf.contains("ENV: hello_env"),
            "Expected .env value in stdout, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_debugpy_conditional_breakpoint() {
        let python = find_debugpy_python()
            .expect("Python with debugpy must be installed for conditional breakpoint test");
        let unique = format!(
            "litepy_cond_bp_{}_{}.py",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let script_path = std::env::temp_dir().join(unique);
        let script_src = "\
total = 0
for i in range(1, 6):
    total += i
print('TOTAL:', total)
";
        std::fs::write(&script_path, script_src).unwrap();
        let cwd = script_path.parent().unwrap().to_path_buf();

        // Conditional breakpoint on line 3 (`total += i`) only when `i == 4`
        let bp = Breakpoint {
            file: script_path.clone(),
            line: 3,
            enabled: true,
            condition: Some("i == 4".to_string()),
        };

        let mut controller = DebugController::new();
        controller
            .start_python(&python, &script_path, &cwd, &[bp], false, &[], false)
            .expect("start_python failed");

        let mut stopped_i_values: Vec<String> = Vec::new();
        let mut finished = false;
        let mut stdout_buf = String::new();

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !finished {
            for ev in controller.poll_events() {
                match ev {
                    DebugEvent::Variables { vars, .. } => {
                        if let Some(iv) = vars.iter().find(|v| v.name == "i") {
                            stopped_i_values.push(iv.value.clone());
                            controller.continue_exec();
                        }
                    }
                    DebugEvent::Output { category, text } if category == "stdout" => {
                        stdout_buf.push_str(&text);
                    }
                    DebugEvent::StateChanged(DebugState::Terminated) => {
                        finished = true;
                    }
                    DebugEvent::Error(e) => {
                        let _ = std::fs::remove_file(&script_path);
                        panic!("Unexpected DAP error: {e}");
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        controller.stop();
        let _ = std::fs::remove_file(&script_path);

        assert_eq!(
            stopped_i_values,
            vec!["4".to_string()],
            "Conditional breakpoint should stop ONLY when i == 4"
        );
        assert!(finished, "Expected debug session to finish cleanly");
        assert!(
            stdout_buf.contains("TOTAL: 15"),
            "Expected TOTAL: 15 in stdout, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_parse_traceback_location() {
        // 1. Windows drive-letter Python traceback
        let win_tb = r#"  File "F:\proj\a.py", line 17, in run"#;
        assert_eq!(
            parse_traceback_location(win_tb, None),
            Some((PathBuf::from(r"F:\proj\a.py"), 17))
        );

        // 2. Synthetic Python filenames must be ignored
        assert_eq!(
            parse_traceback_location(r#"  File "<string>", line 1, in <module>"#, None),
            None
        );
        assert_eq!(
            parse_traceback_location(r#"  File "<stdin>", line 3"#, None),
            None
        );
        assert_eq!(
            parse_traceback_location(r#"  File "<frozen importlib._bootstrap>", line 228"#, None),
            None
        );

        // 3. Relative path resolved against workspace_root when file exists
        let unique = format!(
            "litepy_tb_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let utils_dir = root.join("utils");
        std::fs::create_dir_all(&utils_dir).unwrap();
        let helper_path = utils_dir.join("helper.py");
        std::fs::write(&helper_path, "def ok():\n    return 1\n").unwrap();

        let rel_tb = r#"  File "utils/helper.py", line 10, in ok"#;
        assert_eq!(
            parse_traceback_location(rel_tb, Some(&root)),
            Some((root.join("utils/helper.py"), 10))
        );

        // Compact relative `utils/helper.py:2` resolved against workspace_root
        assert_eq!(
            parse_traceback_location("FAILED utils/helper.py:2 - AssertionError", Some(&root)),
            Some((root.join("utils/helper.py"), 2))
        );

        let _ = std::fs::remove_dir_all(&root);

        // 4. Compact `file.py:23`, `src/main.rs:10:5`, and Windows `F:\dir\file.py:42:5`
        assert_eq!(
            parse_traceback_location("error in file.py:23", None),
            Some((PathBuf::from("file.py"), 23))
        );
        assert_eq!(
            parse_traceback_location("   --> src/main.rs:10:5", None),
            Some((PathBuf::from("src/main.rs"), 10))
        );
        assert_eq!(
            parse_traceback_location(r"F:\dir\file.py:42:5: E501 line too long", None),
            Some((PathBuf::from(r"F:\dir\file.py"), 42))
        );

        // 5. URLs and plain text should not false-positive
        assert_eq!(
            parse_traceback_location("Listening on http://127.0.0.1:8000", None),
            None
        );
        assert_eq!(parse_traceback_location("total: 42", None), None);
    }

    #[test]
    fn test_script_runner_python_snippet_utf8_and_dotenv() {
        let python = find_debugpy_python()
            .expect("Python must be installed for ScriptRunner snippet integration test");

        let unique = format!(
            "litepy_snippet_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".env"), "SNIPPET_TOKEN=小派42\n").unwrap();

        // Indented 2-line snippet to also verify dedent works cleanly
        let snippet = "    import os\n    print('片段输出:', os.environ.get('SNIPPET_TOKEN'), 6 * 7)\n";

        let mut runner = ScriptRunner::new();
        runner
            .start_python_snippet(&python, snippet, &root, true)
            .expect("start_python_snippet failed");
        assert!(runner.is_running());

        let mut stdout_buf = String::new();
        let mut stderr_buf = String::new();
        let mut exit_code: Option<Option<i32>> = None;

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && exit_code.is_none() {
            for ev in runner.poll_events() {
                match ev {
                    RunEvent::Output { is_stderr, text } => {
                        if is_stderr {
                            stderr_buf.push_str(&text);
                        } else {
                            stdout_buf.push_str(&text);
                        }
                    }
                    RunEvent::Exited { code, .. } => {
                        exit_code = Some(code);
                    }
                    RunEvent::Error(e) => {
                        let _ = std::fs::remove_dir_all(&root);
                        panic!("Unexpected snippet runner error: {e}");
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        runner.stop();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            exit_code,
            Some(Some(0)),
            "Expected exit code 0; stderr was: {stderr_buf:?}"
        );
        assert!(
            stdout_buf.contains("片段输出: 小派42 42"),
            "Expected UTF-8 snippet + .env output, got: {stdout_buf:?}"
        );
    }

    #[test]
    fn test_format_code_with_tool_python_and_rust() {
        let python = find_debugpy_python().unwrap_or_else(|| "python".to_string());

        let messy_py = "def foo():\n\tx = 1   \n\n\n\n    return x  ";
        let py_res = format_code_with_tool(&python, Some(Path::new("demo.py")), messy_py, 4)
            .expect("python format_code_with_tool failed");
        assert!(
            !py_res.formatted.is_empty(),
            "Formatted Python must not be empty"
        );
        assert!(
            matches!(py_res.tool_name.as_str(), "ruff" | "black" | "内置格式化"),
            "Unexpected Python formatter tool_name: {}",
            py_res.tool_name
        );
        assert!(
            !py_res.formatted.contains("1   "),
            "Trailing whitespace should be stripped: {:?}",
            py_res.formatted
        );
        assert!(
            py_res.formatted.ends_with('\n'),
            "Formatted output should end with newline"
        );

        let messy_rs = "fn   main()  {  let x=1;   println!(\"{}\", x);  }\n";
        let rs_res = format_code_with_tool(&python, Some(Path::new("demo.rs")), messy_rs, 4)
            .expect("rust format_code_with_tool failed");
        assert!(!rs_res.formatted.is_empty());
        assert!(
            matches!(rs_res.tool_name.as_str(), "rustfmt" | "内置格式化"),
            "Unexpected Rust formatter tool_name: {}",
            rs_res.tool_name
        );
    }
}
