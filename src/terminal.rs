use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CWD_SENTINEL: &str = "__LITEPY_CWD__";
const DEFAULT_PTY_COLS: u16 = 120;
const DEFAULT_PTY_ROWS: u16 = 28;

/// A styled text run produced by [`parse_ansi_spans`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiSpan {
    pub text: String,
    pub fg: Option<[u8; 3]>,
    pub bold: bool,
}

/// Events emitted asynchronously by [`EmbeddedTerminal`].
#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output {
        is_stderr: bool,
        text: String,
        spans: Vec<AnsiSpan>,
        replace_last: bool,
    },
    CwdChanged(PathBuf),
    Started {
        cwd: PathBuf,
        is_pty: bool,
    },
    Exited(Option<i32>),
    Error(String),
}

/// Standard 16-color ANSI palette (crisp, readable in both dark and light terminal themes).
fn ansi_basic_color(idx: u8) -> [u8; 3] {
    match idx {
        0 => [46, 52, 64],    // Black
        1 => [224, 92, 108],  // Red
        2 => [76, 187, 122],  // Green
        3 => [229, 179, 77],  // Yellow
        4 => [86, 156, 240],  // Blue
        5 => [188, 122, 232], // Magenta
        6 => [64, 188, 198],  // Cyan
        7 => [216, 222, 233], // White
        8 => [108, 118, 138], // Bright Black (Gray)
        9 => [242, 112, 130], // Bright Red
        10 => [102, 214, 146], // Bright Green
        11 => [248, 206, 104], // Bright Yellow
        12 => [120, 182, 255], // Bright Blue
        13 => [214, 150, 252], // Bright Magenta
        14 => [96, 218, 228],  // Bright Cyan
        _ => [245, 247, 252],  // Bright White
    }
}

/// Convert an xterm 256-color index (`0..=255`) into an RGB triple.
fn ansi_256_color(code: u8) -> [u8; 3] {
    if code < 16 {
        return ansi_basic_color(code);
    }
    if code < 232 {
        let c = code - 16;
        let r_idx = c / 36;
        let g_idx = (c % 36) / 6;
        let b_idx = c % 6;
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        return [level(r_idx), level(g_idx), level(b_idx)];
    }
    let gray = 8 + (code - 232) * 10;
    [gray, gray, gray]
}

fn parse_ansi_spans_stateful(
    raw: &str,
    fg: &mut Option<[u8; 3]>,
    bold: &mut bool,
) -> Vec<AnsiSpan> {
    let mut spans: Vec<AnsiSpan> = Vec::new();
    let mut buf = String::new();

    let bytes = raw.as_bytes();
    let mut i = 0;

    let flush = |buf: &mut String, spans: &mut Vec<AnsiSpan>, fg: Option<[u8; 3]>, bold: bool| {
        if buf.is_empty() {
            return;
        }
        let text = std::mem::take(buf);
        if let Some(last) = spans.last_mut() {
            if last.fg == fg && last.bold == bold {
                last.text.push_str(&text);
                return;
            }
        }
        spans.push(AnsiSpan { text, fg, bold });
    };

    while i < bytes.len() {
        if bytes[i] == 0x1B {
            if i + 1 < bytes.len() {
                match bytes[i + 1] {
                    // CSI sequence: ESC [ ... <final byte 0x40..=0x7E>
                    b'[' => {
                        let start = i + 2;
                        let mut end = start;
                        while end < bytes.len() && !(0x40..=0x7E).contains(&bytes[end]) {
                            end += 1;
                        }
                        if end < bytes.len() {
                            let final_byte = bytes[end];
                            if final_byte == b'm' {
                                flush(&mut buf, &mut spans, *fg, *bold);
                                let params = &raw[start..end];
                                apply_sgr_params(params, fg, bold);
                            }
                            // Non-SGR CSI sequences (cursor motion, erase, mode set) are stripped.
                            i = end + 1;
                            continue;
                        } else {
                            // Truncated CSI at end of string: drop silently.
                            break;
                        }
                    }
                    // OSC sequence: ESC ] ... (BEL 0x07 or ST ESC \)
                    b']' => {
                        let mut end = i + 2;
                        while end < bytes.len() {
                            if bytes[end] == 0x07 {
                                end += 1;
                                break;
                            }
                            if bytes[end] == 0x1B && end + 1 < bytes.len() && bytes[end + 1] == b'\\'
                            {
                                end += 2;
                                break;
                            }
                            end += 1;
                        }
                        i = end;
                        continue;
                    }
                    // Character-set designation / two-byte escape sequences (e.g. ESC ( B, ESC =)
                    b'(' | b')' | b'*' | b'+' => {
                        i = (i + 3).min(bytes.len());
                        continue;
                    }
                    _ => {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                }
            } else {
                break;
            }
        }

        // Skip stray C0 control chars except newline & tab.
        let b = bytes[i];
        if b < 0x20 && b != b'\n' && b != b'\t' {
            i += 1;
            continue;
        }

        if let Some(ch) = raw[i..].chars().next() {
            buf.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    flush(&mut buf, &mut spans, *fg, *bold);
    spans
}

/// Parse ANSI escape sequences in `raw` into styled [`AnsiSpan`] runs.
///
/// Supports SGR foreground colors (`30-37`, `90-97`, `38;5;N`, `38;2;R;G;B`), bold (`1`),
/// reset (`0`, `22`, `39`), and strips OSC (`ESC ] ... BEL/ST`) and non-SGR CSI cursor/erase
/// sequences cleanly without leaving garbage escape characters in the text.
pub fn parse_ansi_spans(raw: &str) -> Vec<AnsiSpan> {
    let mut fg = None;
    let mut bold = false;
    parse_ansi_spans_stateful(raw, &mut fg, &mut bold)
}

fn apply_sgr_params(params: &str, fg: &mut Option<[u8; 3]>, bold: &mut bool) {
    if params.is_empty() {
        *fg = None;
        *bold = false;
        return;
    }

    let nums: Vec<u16> = params
        .split(';')
        .map(|part| {
            if part.is_empty() {
                0
            } else {
                part.parse::<u16>().unwrap_or(0)
            }
        })
        .collect();

    let mut idx = 0;
    while idx < nums.len() {
        match nums[idx] {
            0 => {
                *fg = None;
                *bold = false;
            }
            1 => {
                *bold = true;
            }
            22 => {
                *bold = false;
            }
            30..=37 => {
                *fg = Some(ansi_basic_color((nums[idx] - 30) as u8));
            }
            38 => {
                if idx + 2 < nums.len() && nums[idx + 1] == 5 {
                    *fg = Some(ansi_256_color((nums[idx + 2].min(255)) as u8));
                    idx += 2;
                } else if idx + 4 < nums.len() && nums[idx + 1] == 2 {
                    *fg = Some([
                        nums[idx + 2].min(255) as u8,
                        nums[idx + 3].min(255) as u8,
                        nums[idx + 4].min(255) as u8,
                    ]);
                    idx += 4;
                }
            }
            39 => {
                *fg = None;
            }
            90..=97 => {
                *fg = Some(ansi_basic_color((nums[idx] - 90 + 8) as u8));
            }
            // Background SGR extended sequences: skip their argument tokens cleanly.
            48 => {
                if idx + 2 < nums.len() && nums[idx + 1] == 5 {
                    idx += 2;
                } else if idx + 4 < nums.len() && nums[idx + 1] == 2 {
                    idx += 4;
                }
            }
            _ => {}
        }
        idx += 1;
    }
}

fn plain_text_from_spans(spans: &[AnsiSpan]) -> String {
    let total: usize = spans.iter().map(|s| s.text.len()).sum();
    let mut out = String::with_capacity(total);
    for sp in spans {
        out.push_str(&sp.text);
    }
    out
}

enum ShellBackend {
    Pty {
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        writer_tx: Option<mpsc::Sender<Vec<u8>>>,
        child: Arc<Mutex<Option<Box<dyn portable_pty::Child + Send + Sync>>>>,
        pid: Option<u32>,
        stopping: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        writer_handle: Option<JoinHandle<()>>,
        waiter_handle: Option<JoinHandle<()>>,
    },
    Pipe {
        writer_tx: mpsc::Sender<Vec<u8>>,
        child: Arc<Mutex<Option<Child>>>,
        pid: u32,
        stopping: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        writer_handle: Option<JoinHandle<()>>,
        waiter_handle: Option<JoinHandle<()>>,
    },
}

impl ShellBackend {
    fn is_pty(&self) -> bool {
        matches!(self, Self::Pty { .. })
    }

    fn send_bytes(&self, bytes: Vec<u8>) -> Result<(), String> {
        let tx = match self {
            Self::Pty { writer_tx, .. } => writer_tx
                .as_ref()
                .ok_or_else(|| "Embedded PTY terminal writer is closed".to_string())?,
            Self::Pipe { writer_tx, .. } => writer_tx,
        };
        tx.send(bytes)
            .map_err(|e| format!("Failed to write to embedded terminal: {e}"))
    }

    fn resize(&self, cols: u16, rows: u16) {
        if let Self::Pty { master, .. } = self {
            if let Ok(guard) = master.lock() {
                if let Some(m) = guard.as_ref() {
                    let _ = m.resize(PtySize {
                        rows: rows.max(4),
                        cols: cols.max(20),
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                }
            }
        }
    }

    fn terminate(&mut self) {
        match self {
            Self::Pty {
                master,
                writer_tx,
                child,
                pid,
                stopping,
                finished,
                writer_handle,
                waiter_handle,
            } => {
                stopping.store(true, Ordering::SeqCst);
                // Drop writer_tx first so pty_writer_loop exits and releases the ConPTY write handle.
                let _ = writer_tx.take();
                let already_finished = finished.load(Ordering::SeqCst);
                if !already_finished {
                    if let Ok(mut guard) = child.lock() {
                        if let Some(ch) = guard.as_mut() {
                            let _ = ch.kill();
                        }
                    }
                    if let Some(p) = *pid {
                        if p != 0 {
                            terminate_process_tree(p);
                        }
                    }
                }
                // Drop MasterPty (closing the ConPTY pseudo-console handle on Windows!) BEFORE
                // joining the waiter/reader thread, otherwise reader.read() blocks indefinitely.
                if let Ok(guard) = master.get_mut() {
                    let _ = guard.take();
                }
                if let Some(handle) = waiter_handle.take() {
                    let _ = handle.join();
                }
                if let Some(handle) = writer_handle.take() {
                    let _ = handle.join();
                }
            }
            Self::Pipe {
                child,
                pid,
                stopping,
                finished,
                writer_handle,
                waiter_handle,
                ..
            } => {
                stopping.store(true, Ordering::SeqCst);
                let already_finished = finished.load(Ordering::SeqCst);
                if !already_finished {
                    if let Ok(mut guard) = child.lock() {
                        if let Some(ch) = guard.as_mut() {
                            let _ = ch.kill();
                        }
                    }
                    if *pid != 0 {
                        terminate_process_tree(*pid);
                    }
                }
                if let Some(handle) = waiter_handle.take() {
                    let _ = handle.join();
                }
                let _ = writer_handle.take();
            }
        }
    }
}

/// Persistent embedded terminal backed primarily by real Windows ConPTY (`portable-pty`)
/// with automatic fallback to piped PowerShell if ConPTY is unavailable.
/// Streams ANSI-colored output, tracks working directory changes, supports `Ctrl+C` and resize,
/// and cleanly terminates its entire process tree on [`Self::stop`] and [`Drop`].
pub struct EmbeddedTerminal {
    active: Option<ShellBackend>,
    event_rx: Option<mpsc::Receiver<TerminalEvent>>,
    running: bool,
    is_pty: bool,
    cwd: PathBuf,
    cols: u16,
    rows: u16,
}

impl Default for EmbeddedTerminal {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbeddedTerminal {
    pub fn new() -> Self {
        let initial_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            active: None,
            event_rx: None,
            running: false,
            is_pty: false,
            cwd: initial_cwd,
            cols: DEFAULT_PTY_COLS,
            rows: DEFAULT_PTY_ROWS,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    #[allow(dead_code)]
    pub fn is_pty(&self) -> bool {
        self.is_pty
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Start (or cleanly restart) the persistent shell session in `cwd`.
    /// Tries real ConPTY (`portable-pty`) first, falling back to piped PowerShell cleanly.
    pub fn start(&mut self, cwd: &Path) -> Result<(), String> {
        self.stop();

        let effective_cwd = if cwd.is_dir() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };

        let (backend, event_rx) = match start_pty_backend(&effective_cwd, self.cols, self.rows) {
            Ok(pair) => pair,
            Err(_) => start_pipe_backend(&effective_cwd)?,
        };

        self.is_pty = backend.is_pty();
        self.active = Some(backend);
        self.event_rx = Some(event_rx);
        self.running = true;
        self.cwd = effective_cwd;
        Ok(())
    }

    /// Execute a command in the persistent shell (lazily starting it if needed)
    /// and emit a hidden CWD sentinel afterwards so directory changes persist in UI state.
    pub fn send_command(&mut self, cmd: &str) -> Result<(), String> {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        if !self.running || self.active.is_none() {
            let cwd = self.cwd.clone();
            self.start(&cwd)?;
        }

        let Some(active) = &self.active else {
            return Err("Embedded terminal is not running".to_string());
        };

        let payload = if active.is_pty() {
            format_pty_command(trimmed)
        } else {
            format_pipe_command(trimmed)
        };

        active.send_bytes(payload.into_bytes())
    }

    /// Send an interrupt signal (`Ctrl+C` / `0x03`) to the active terminal process.
    /// In ConPTY mode writes `\x03` directly to the PTY; in pipe fallback mode restarts cleanly.
    pub fn send_ctrl_c(&mut self) -> Result<(), String> {
        if !self.running {
            return Ok(());
        }
        if let Some(active) = &self.active {
            if active.is_pty() {
                return active.send_bytes(vec![0x03]);
            }
        }
        // Pipe fallback cannot deliver console CTRL_C_EVENT to a redirected stdin; restart cleanly.
        let cwd = self.cwd.clone();
        self.restart(&cwd)
    }

    /// Resize the PTY viewport (safe no-op in pipe fallback mode or when stopped).
    #[allow(dead_code)]
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols.max(20);
        self.rows = rows.max(4);
        if let Some(active) = &self.active {
            active.resize(self.cols, self.rows);
        }
    }

    /// Update the working directory. If the shell is already running, quietly executes
    /// `Set-Location` (or `cd` on Unix) and refreshes the tracked CWD via the sentinel.
    pub fn set_working_dir(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        self.cwd = dir.to_path_buf();
        if self.running {
            if let Some(active) = &self.active {
                let dir_str = normalize_shell_path(dir);
                let cd_cmd = if active.is_pty() {
                    format_pty_set_location(&dir_str)
                } else {
                    format_pipe_set_location(&dir_str)
                };
                let _ = active.send_bytes(cd_cmd.into_bytes());
            }
        }
    }

    /// Stop the embedded shell and kill its entire child process tree cleanly.
    pub fn stop(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.terminate();
        }
        self.running = false;
        self.is_pty = false;
    }

    /// Restart the embedded shell cleanly in `cwd`.
    pub fn restart(&mut self, cwd: &Path) -> Result<(), String> {
        self.stop();
        self.start(cwd)
    }

    /// Non-blocking drain of pending terminal events for `egui::App::update`.
    pub fn poll_events(&mut self) -> Vec<TerminalEvent> {
        let mut events = Vec::new();
        let mut disconnected = false;
        let mut saw_exited = false;

        if let Some(rx) = &self.event_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => {
                        match &ev {
                            TerminalEvent::CwdChanged(new_cwd) => {
                                self.cwd = new_cwd.clone();
                            }
                            TerminalEvent::Started { cwd, is_pty } => {
                                self.cwd = cwd.clone();
                                self.is_pty = *is_pty;
                                self.running = true;
                            }
                            TerminalEvent::Exited(_) => {
                                saw_exited = true;
                                self.running = false;
                            }
                            _ => {}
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
                match &mut active {
                    ShellBackend::Pty { waiter_handle, .. }
                    | ShellBackend::Pipe { waiter_handle, .. } => {
                        if let Some(handle) = waiter_handle.take() {
                            let _ = handle.join();
                        }
                    }
                }
            }
        }

        events
    }
}

impl Drop for EmbeddedTerminal {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start_pty_backend(
    cwd: &Path,
    cols: u16,
    rows: u16,
) -> Result<(ShellBackend, mpsc::Receiver<TerminalEvent>), String> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: rows.max(4),
            cols: cols.max(20),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("Failed to open PTY: {e}"))?;

    #[cfg(windows)]
    let mut cmd = {
        let mut c = CommandBuilder::new("powershell.exe");
        // Real interactive ConPTY PowerShell: custom `prompt` emits the hidden CWD sentinel
        // after every command automatically, and sets UTF-8 I/O encodings cleanly.
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NoExit",
            "-Command",
            concat!(
                "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); ",
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); ",
                "$OutputEncoding = [System.Text.UTF8Encoding]::new($false); ",
                "$env:PYTHONIOENCODING = 'utf-8'; ",
                "$env:PYTHONUTF8 = '1'; ",
                "function global:prompt { \"__LITEPY_CWD__$((Get-Location).Path)`n\" }"
            ),
        ]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = CommandBuilder::new("sh");

    cmd.cwd(cwd);
    cmd.env("PYTHONIOENCODING", "utf-8");
    cmd.env("PYTHONUTF8", "1");
    cmd.env("TERM", "xterm-256color");

    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("Failed to spawn shell in PTY: {e}"))?;
    drop(pair.slave);

    let pid = child.process_id();
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("Failed to clone PTY reader: {e}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("Failed to take PTY writer: {e}"))?;

    let (writer_tx, writer_rx) = mpsc::channel::<Vec<u8>>();
    let (event_tx, event_rx) = mpsc::channel::<TerminalEvent>();
    let _ = event_tx.send(TerminalEvent::Started {
        cwd: cwd.to_path_buf(),
        is_pty: true,
    });

    let stopping = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    // Gate the PTY writer until the shell prints its first `__LITEPY_CWD__` prompt so
    // early commands queued right after `start()` are NEVER swallowed or echoed into
    // PSReadLine before PowerShell finishes initializing its console input buffer.
    let prompt_ready = Arc::new((Mutex::new(false), Condvar::new()));
    let child_arc = Arc::new(Mutex::new(Some(child)));

    let writer_ready = Arc::clone(&prompt_ready);
    let writer_stopping = Arc::clone(&stopping);
    let writer_handle = thread::Builder::new()
        .name("litepy-pty-writer".to_string())
        .spawn(move || {
            pty_writer_loop(writer, writer_rx, writer_ready, writer_stopping);
        })
        .map_err(|e| format!("Failed to spawn PTY writer thread: {e}"))?;

    let out_tx = event_tx.clone();
    let reader_ready = Arc::clone(&prompt_ready);
    let reader_handle = thread::Builder::new()
        .name("litepy-pty-reader".to_string())
        .spawn(move || {
            stream_stdout_with_sentinel(reader, out_tx, true, Some(reader_ready));
        })
        .map_err(|e| format!("Failed to spawn PTY reader thread: {e}"))?;

    let waiter_child = Arc::clone(&child_arc);
    let waiter_stopping = Arc::clone(&stopping);
    let waiter_finished = Arc::clone(&finished);
    let waiter_handle = thread::Builder::new()
        .name("litepy-pty-waiter".to_string())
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
                        exit_code = Some(status.exit_code() as i32);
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
                                        exit_code = Some(st.exit_code() as i32);
                                    }
                                }
                            }
                            break;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(e) => {
                        wait_err = Some(format!("ConPTY terminal wait error: {e}"));
                        break;
                    }
                }
            }

            let _ = reader_handle.join();
            waiter_finished.store(true, Ordering::SeqCst);

            if let Some(err) = wait_err {
                let _ = event_tx.send(TerminalEvent::Error(err));
            }
            let _ = event_tx.send(TerminalEvent::Exited(exit_code));
        })
        .map_err(|e| format!("Failed to spawn PTY waiter thread: {e}"))?;

    // ConPTY initializes encodings & prompt via `-Command` startup argument above.
    Ok((
        ShellBackend::Pty {
            master: Mutex::new(Some(pair.master)),
            writer_tx: Some(writer_tx),
            child: child_arc,
            pid,
            stopping,
            finished,
            writer_handle: Some(writer_handle),
            waiter_handle: Some(waiter_handle),
        },
        event_rx,
    ))
}

fn start_pipe_backend(
    cwd: &Path,
) -> Result<(ShellBackend, mpsc::Receiver<TerminalEvent>), String> {
    let mut cmd = build_pipe_shell_command(cwd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start embedded terminal shell: {e}"))?;

    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to open embedded terminal stdin pipe".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to open embedded terminal stdout pipe".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to open embedded terminal stderr pipe".to_string())?;

    let (writer_tx, writer_rx) = mpsc::channel::<Vec<u8>>();
    let (event_tx, event_rx) = mpsc::channel::<TerminalEvent>();

    let _ = event_tx.send(TerminalEvent::Started {
        cwd: cwd.to_path_buf(),
        is_pty: false,
    });

    let stopping = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let child_arc = Arc::new(Mutex::new(Some(child)));

    let writer_handle = thread::Builder::new()
        .name("litepy-term-writer".to_string())
        .spawn(move || {
            pipe_writer_loop(stdin, writer_rx);
        })
        .map_err(|e| format!("Failed to spawn terminal writer thread: {e}"))?;

    let out_tx = event_tx.clone();
    let stdout_handle = thread::Builder::new()
        .name("litepy-term-stdout".to_string())
        .spawn(move || {
            stream_stdout_with_sentinel(stdout, out_tx, false, None);
        })
        .map_err(|e| format!("Failed to spawn terminal stdout thread: {e}"))?;

    let err_tx = event_tx.clone();
    let stderr_handle = thread::Builder::new()
        .name("litepy-term-stderr".to_string())
        .spawn(move || {
            stream_stderr_utf8(stderr, err_tx);
        })
        .map_err(|e| format!("Failed to spawn terminal stderr thread: {e}"))?;

    let waiter_child = Arc::clone(&child_arc);
    let waiter_stopping = Arc::clone(&stopping);
    let waiter_finished = Arc::clone(&finished);
    let waiter_handle = thread::Builder::new()
        .name("litepy-term-waiter".to_string())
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
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(e) => {
                        wait_err = Some(format!("Embedded terminal wait error: {e}"));
                        break;
                    }
                }
            }

            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            waiter_finished.store(true, Ordering::SeqCst);

            if let Some(err) = wait_err {
                let _ = event_tx.send(TerminalEvent::Error(err));
            }
            let _ = event_tx.send(TerminalEvent::Exited(exit_code));
        })
        .map_err(|e| format!("Failed to spawn terminal waiter thread: {e}"))?;

    #[cfg(windows)]
    {
        let init_script = concat!(
            "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); ",
            "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); ",
            "$OutputEncoding = [System.Text.UTF8Encoding]::new($false); ",
            "$env:PYTHONIOENCODING = 'utf-8'; ",
            "$env:PYTHONUTF8 = '1'\r\n"
        );
        let _ = writer_tx.send(init_script.as_bytes().to_vec());
    }

    Ok((
        ShellBackend::Pipe {
            writer_tx,
            child: child_arc,
            pid,
            stopping,
            finished,
            writer_handle: Some(writer_handle),
            waiter_handle: Some(waiter_handle),
        },
        event_rx,
    ))
}

fn build_pipe_shell_command(cwd: &Path) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", "-"])
            .current_dir(cwd)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.current_dir(cwd)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

fn normalize_shell_path(path: &Path) -> String {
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

fn format_pty_command(cmd: &str) -> String {
    #[cfg(windows)]
    {
        // In interactive ConPTY, our custom `prompt` function automatically prints
        // `__LITEPY_CWD__<path>\n` after every command completes!
        // Use Base64 Invoke-Expression for non-ASCII commands so PowerShell 5.1's
        // PSReadLine/console input never mangles UTF-8 Chinese characters.
        if cmd.is_ascii() {
            format!("{cmd}\r\n")
        } else {
            let b64 = base64_encode(cmd.as_bytes());
            format!(
                "Invoke-Expression ([System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{b64}')))\r\n"
            )
        }
    }
    #[cfg(not(windows))]
    {
        format_pipe_command(cmd)
    }
}

fn format_pty_set_location(dir: &str) -> String {
    #[cfg(windows)]
    {
        let escaped = dir.replace('\'', "''");
        let ps_cmd = format!("Set-Location -LiteralPath '{escaped}'");
        format_pty_command(&ps_cmd)
    }
    #[cfg(not(windows))]
    {
        format_pipe_set_location(dir)
    }
}

/// Format a user command for the persistent shell.
/// On Windows PowerShell 5.1, non-ASCII commands are base64-decoded inside PowerShell
/// (`Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(...)))`)
/// because PowerShell 5.1 reads `-Command -` stdin using the system OEM codepage.
fn format_pipe_command(cmd: &str) -> String {
    #[cfg(windows)]
    {
        if cmd.is_ascii() {
            format!("{cmd}\r\nWrite-Output \"{CWD_SENTINEL}$((Get-Location).Path)\"\r\n")
        } else {
            let b64 = base64_encode(cmd.as_bytes());
            format!(
                "Invoke-Expression ([System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{b64}')))\r\nWrite-Output \"{CWD_SENTINEL}$((Get-Location).Path)\"\r\n"
            )
        }
    }
    #[cfg(not(windows))]
    {
        format!("{cmd}\nprintf '%s%s\\n' '{CWD_SENTINEL}' \"$(pwd)\"\n")
    }
}

fn format_pipe_set_location(dir: &str) -> String {
    #[cfg(windows)]
    {
        let escaped = dir.replace('\'', "''");
        let ps_cmd = format!("Set-Location -LiteralPath '{escaped}'");
        format_pipe_command(&ps_cmd)
    }
    #[cfg(not(windows))]
    {
        let escaped = dir.replace('\'', "'\\''");
        format!("cd '{escaped}'\nprintf '%s%s\\n' '{CWD_SENTINEL}' \"$(pwd)\"\n")
    }
}

fn pty_writer_loop(
    mut writer: Box<dyn Write + Send>,
    rx: mpsc::Receiver<Vec<u8>>,
    prompt_ready: Arc<(Mutex<bool>, Condvar)>,
    stopping: Arc<AtomicBool>,
) {
    let mut waited_for_prompt = false;
    while let Ok(bytes) = rx.recv() {
        if !waited_for_prompt {
            // Wait up to 4s for PowerShell's initial prompt sentinel before feeding the first
            // command into ConPTY so early keystrokes are never dropped during shell startup.
            let (lock, cvar) = &*prompt_ready;
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            if let Ok(mut ready) = lock.lock() {
                while !*ready && !stopping.load(Ordering::SeqCst) {
                    let now = std::time::Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let wait_for = (deadline - now).min(Duration::from_millis(50));
                    match cvar.wait_timeout(ready, wait_for) {
                        Ok((guard, _)) => ready = guard,
                        Err(_) => break,
                    }
                }
            }
            waited_for_prompt = true;
            if stopping.load(Ordering::SeqCst) {
                break;
            }
        }
        if writer.write_all(&bytes).is_err() {
            break;
        }
        if writer.flush().is_err() {
            break;
        }
    }
}

fn pipe_writer_loop(stdin: ChildStdin, rx: mpsc::Receiver<Vec<u8>>) {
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

/// Stream stdout/PTY bytes chunk-by-chunk (multi-byte UTF-8 safe), parsing ANSI SGR color spans,
/// handling `\r` in-place progress bar updates (`replace_last: true`), and intercepting any line
/// containing `CWD_SENTINEL` into `TerminalEvent::CwdChanged`.
fn stream_stdout_with_sentinel<R: Read>(
    mut reader: R,
    tx: mpsc::Sender<TerminalEvent>,
    is_pty: bool,
    prompt_ready: Option<Arc<(Mutex<bool>, Condvar)>>,
) {
    let mut buf = [0u8; 4096];
    let mut raw_pending: Vec<u8> = Vec::new();
    let mut line_buf = String::new();
    let mut last_was_cr_update = false;
    let mut ansi_fg: Option<[u8; 3]> = None;
    let mut ansi_bold = false;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if !raw_pending.is_empty() {
                    line_buf.push_str(&String::from_utf8_lossy(&raw_pending));
                    raw_pending.clear();
                }
                if !line_buf.is_empty() {
                    emit_stdout_segment(
                        &line_buf,
                        false,
                        last_was_cr_update,
                        is_pty,
                        &mut ansi_fg,
                        &mut ansi_bold,
                        &tx,
                        prompt_ready.as_deref(),
                    );
                    line_buf.clear();
                }
                break;
            }
            Ok(n) => {
                raw_pending.extend_from_slice(&buf[..n]);
                let text = drain_valid_utf8(&mut raw_pending);
                if text.is_empty() {
                    continue;
                }
                line_buf.push_str(&text);

                // Drain complete lines delimited by `\n` (and standalone `\r` progress updates).
                loop {
                    if let Some(nl_pos) = line_buf.find('\n') {
                        let raw_line: String = line_buf.drain(..=nl_pos).collect();
                        // If a line contains internal standalone `\r` updates before `\n`,
                        // keep the final visual state (like `tqdm` finishing a bar).
                        let effective = collapse_inline_cr(&raw_line);
                        let replace = last_was_cr_update;
                        last_was_cr_update = false;
                        if !emit_stdout_segment(
                            &effective,
                            true,
                            replace,
                            is_pty,
                            &mut ansi_fg,
                            &mut ansi_bold,
                            &tx,
                            prompt_ready.as_deref(),
                        ) {
                            return;
                        }
                        continue;
                    }

                    // Check for standalone `\r` (not at the very end waiting for `\n` in `\r\n`).
                    if let Some(cr_pos) = line_buf.find('\r') {
                        if cr_pos + 1 < line_buf.len() {
                            // There are characters after `\r` (and none is `\n` since we checked above):
                            // emit everything up to `\r` (or overwrite with what follows on next flush).
                            let before: String = line_buf.drain(..cr_pos).collect();
                            // Drop the `\r` itself.
                            line_buf.drain(..1);
                            if !before.is_empty() {
                                let replace = last_was_cr_update;
                                if !emit_stdout_segment(
                                    &before,
                                    false,
                                    replace,
                                    is_pty,
                                    &mut ansi_fg,
                                    &mut ansi_bold,
                                    &tx,
                                    prompt_ready.as_deref(),
                                ) {
                                    return;
                                }
                                last_was_cr_update = true;
                            }
                            continue;
                        }
                    }
                    break;
                }

                // Flush partial output immediately when it cannot be the CWD sentinel,
                // is not mid-ANSI escape sequence, and doesn't end with `\r` (possible `\r\n`).
                if !line_buf.is_empty()
                    && !line_buf.ends_with('\r')
                    && !ends_with_incomplete_ansi(&line_buf)
                    && !could_be_sentinel_or_echo(&line_buf, is_pty)
                {
                    let chunk = std::mem::take(&mut line_buf);
                    let replace = last_was_cr_update;
                    last_was_cr_update = false;
                    if !emit_stdout_segment(
                        &chunk,
                        false,
                        replace,
                        is_pty,
                        &mut ansi_fg,
                        &mut ansi_bold,
                        &tx,
                        prompt_ready.as_deref(),
                    ) {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }

    // Wake writer if reader exited early so it never blocks waiting for prompt_ready.
    if let Some(ready_pair) = prompt_ready {
        let (lock, cvar) = &*ready_pair;
        if let Ok(mut ready) = lock.lock() {
            *ready = true;
            cvar.notify_all();
        }
    }
}

fn collapse_inline_cr(raw_line: &str) -> String {
    let without_nl = raw_line.trim_end_matches('\n');
    let without_crlf = without_nl.strip_suffix('\r').unwrap_or(without_nl);
    if let Some(last_cr) = without_crlf.rfind('\r') {
        let after = &without_crlf[last_cr + 1..];
        if !after.is_empty() {
            return after.to_string();
        }
        return without_crlf[..last_cr].to_string();
    }
    without_crlf.to_string()
}

fn ends_with_incomplete_ansi(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(esc_pos) = bytes.iter().rposition(|&b| b == 0x1B) else {
        return false;
    };
    let tail = &bytes[esc_pos..];
    if tail.len() == 1 {
        return true;
    }
    match tail[1] {
        b'[' => !tail[2..].iter().any(|&b| (0x40..=0x7E).contains(&b)),
        b']' => {
            let has_bel = tail[2..].contains(&0x07);
            let has_st = tail[2..].windows(2).any(|w| w == [0x1B, b'\\']);
            !has_bel && !has_st
        }
        _ => false,
    }
}

fn could_be_sentinel_or_echo(s: &str, is_pty: bool) -> bool {
    let spans = parse_ansi_spans(s);
    let plain = plain_text_from_spans(&spans);
    let trimmed = plain.trim_start_matches(['\r', ' ']);
    if trimmed.is_empty() {
        return true;
    }
    if CWD_SENTINEL.starts_with(trimmed) || trimmed.contains(CWD_SENTINEL) {
        return true;
    }
    if is_pty {
        // ConPTY may echo internal startup/sentinel commands line-by-line; wait for `\n`
        // so we can filter internal boilerplate cleanly without flashing it.
        if trimmed.starts_with("[Console]::InputEncoding")
            || trimmed.starts_with("Write-Output \"__LITEPY")
            || trimmed.starts_with("Invoke-Expression ([System.Text.Encoding]::UTF8")
            || trimmed.starts_with("Set-Location -LiteralPath")
        {
            return true;
        }
    }
    false
}

fn is_internal_pty_echo(trimmed_plain: &str) -> bool {
    trimmed_plain.contains("[Console]::InputEncoding = [System.Text.UTF8Encoding]")
        || trimmed_plain.contains("Write-Output \"__LITEPY_CWD__")
        || trimmed_plain
            .contains("Invoke-Expression ([System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String(")
}

#[allow(clippy::too_many_arguments)]
fn emit_stdout_segment(
    segment: &str,
    had_newline: bool,
    replace_last: bool,
    is_pty: bool,
    ansi_fg: &mut Option<[u8; 3]>,
    ansi_bold: &mut bool,
    tx: &mpsc::Sender<TerminalEvent>,
    prompt_ready: Option<&(Mutex<bool>, Condvar)>,
) -> bool {
    let cleaned_raw = segment.trim_end_matches(['\r', '\n']);
    let mut spans = parse_ansi_spans_stateful(cleaned_raw, ansi_fg, ansi_bold);
    let plain = plain_text_from_spans(&spans);
    let trimmed_plain = plain.trim();

    // Filter out ConPTY echoed internal setup/wrapper commands.
    if is_pty && is_internal_pty_echo(trimmed_plain) {
        return true;
    }

    // Intercept hidden CWD sentinel (exact line or trailing inside a line).
    if let Some(pos) = trimmed_plain.find(CWD_SENTINEL) {
        let after = trimmed_plain[pos + CWD_SENTINEL.len()..].trim();
        if !after.is_empty() && !after.starts_with('$') {
            if let Some((lock, cvar)) = prompt_ready {
                if let Ok(mut ready) = lock.lock() {
                    if !*ready {
                        *ready = true;
                        cvar.notify_all();
                    }
                }
            }
            return tx
                .send(TerminalEvent::CwdChanged(PathBuf::from(after)))
                .is_ok();
        }
        return true;
    }

    if is_pty && trimmed_plain.is_empty() && had_newline {
        // Skip empty ConPTY startup/control-only lines (e.g., pure title OSC / clear seqs)
        // when the raw input contained escape sequences and produced zero visible chars.
        if cleaned_raw.contains('\x1B') {
            return true;
        }
    }

    let text = if had_newline {
        if let Some(last) = spans.last_mut() {
            last.text.push('\n');
        } else {
            spans.push(AnsiSpan {
                text: "\n".to_string(),
                fg: None,
                bold: false,
            });
        }
        format!("{plain}\n")
    } else {
        plain
    };

    tx.send(TerminalEvent::Output {
        is_stderr: false,
        text,
        spans,
        replace_last,
    })
    .is_ok()
}

fn stream_stderr_utf8<R: Read>(mut reader: R, tx: mpsc::Sender<TerminalEvent>) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();

    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if !pending.is_empty() {
                    let raw = String::from_utf8_lossy(&pending).replace("\r\n", "\n");
                    let spans = parse_ansi_spans(&raw);
                    let text = plain_text_from_spans(&spans);
                    let _ = tx.send(TerminalEvent::Output {
                        is_stderr: true,
                        text,
                        spans,
                        replace_last: false,
                    });
                    pending.clear();
                }
                break;
            }
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                let raw = drain_valid_utf8(&mut pending);
                if !raw.is_empty() {
                    let normalized = raw.replace("\r\n", "\n");
                    let spans = parse_ansi_spans(&normalized);
                    let text = plain_text_from_spans(&spans);
                    if tx
                        .send(TerminalEvent::Output {
                            is_stderr: true,
                            text,
                            spans,
                            replace_last: false,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
}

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
                    None => break,
                }
            }
        }
    }
    out
}

#[cfg(windows)]
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::Instant;

    #[test]
    fn test_ansi_sgr_parser() {
        // 16-color, bold, bright, 256-color, truecolor, reset, and OSC/CSI stripping
        let raw = "\x1b]0;Window Title\x07\x1b[2Kplain \x1b[1;32mBoldGreen\x1b[0m \x1b[91mBrightRed\x1b[39m \x1b[38;5;196mC256\x1b[38;2;12;34;56mTrueRGB\x1b[0m end";
        let spans = parse_ansi_spans(raw);

        assert_eq!(spans[0], AnsiSpan { text: "plain ".into(), fg: None, bold: false });
        assert_eq!(
            spans[1],
            AnsiSpan {
                text: "BoldGreen".into(),
                fg: Some(ansi_basic_color(2)),
                bold: true
            }
        );
        assert_eq!(spans[2], AnsiSpan { text: " ".into(), fg: None, bold: false });
        assert_eq!(
            spans[3],
            AnsiSpan {
                text: "BrightRed".into(),
                fg: Some(ansi_basic_color(9)),
                bold: false
            }
        );
        assert_eq!(spans[4], AnsiSpan { text: " ".into(), fg: None, bold: false });
        assert_eq!(
            spans[5],
            AnsiSpan {
                text: "C256".into(),
                fg: Some(ansi_256_color(196)),
                bold: false
            }
        );
        assert_eq!(
            spans[6],
            AnsiSpan {
                text: "TrueRGB".into(),
                fg: Some([12, 34, 56]),
                bold: false
            }
        );
        assert_eq!(spans[7], AnsiSpan { text: " end".into(), fg: None, bold: false });

        // OSC with ST terminator (ESC \)
        let osc_st = "\x1b]9;9;C:\\foo\x1b\\hello";
        let spans2 = parse_ansi_spans(osc_st);
        assert_eq!(
            spans2,
            vec![AnsiSpan {
                text: "hello".into(),
                fg: None,
                bold: false
            }]
        );
    }

    #[test]
    fn test_stdout_sentinel_stripping_and_utf8_chunks() {
        let data = "你好，世界\r\n__LITEPY_CWD__F:\\work\\sub\r\nDone!\r\n";
        let (tx, rx) = mpsc::channel();
        stream_stdout_with_sentinel(Cursor::new(data.as_bytes()), tx, false, None);

        let events: Vec<TerminalEvent> = rx.try_iter().collect();
        let mut output = String::new();
        let mut cwds = Vec::new();
        for ev in events {
            match ev {
                TerminalEvent::Output {
                    is_stderr: false,
                    text,
                    ..
                } => output.push_str(&text),
                TerminalEvent::CwdChanged(p) => cwds.push(p),
                _ => {}
            }
        }

        assert_eq!(output, "你好，世界\nDone!\n");
        assert!(!output.contains(CWD_SENTINEL));
        assert_eq!(cwds, vec![PathBuf::from(r"F:\work\sub")]);
    }

    #[cfg(windows)]
    #[test]
    fn test_base64_encode_utf8() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(
            base64_encode("你好终端42".as_bytes()),
            "5L2g5aW957uI56uvNDI="
        );
    }

    #[test]
    fn test_embedded_terminal_utf8_and_persistent_cwd() {
        let unique = format!(
            "litepy_term_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).expect("failed to create temp dirs");

        let mut term = EmbeddedTerminal::new();
        term.start(&root).expect("failed to start EmbeddedTerminal");
        assert!(term.is_running());

        term.send_command("Write-Output \"你好终端42\"")
            .expect("send Write-Output failed");
        term.send_command("cd sub").expect("send cd sub failed");
        term.send_command("python --version")
            .expect("send python --version failed");

        let mut stdout_buf = String::new();
        let mut saw_sub_cwd = false;
        let mut saw_started = false;

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            for ev in term.poll_events() {
                match ev {
                    TerminalEvent::Started { .. } => {
                        saw_started = true;
                    }
                    TerminalEvent::Output { text, .. } => {
                        stdout_buf.push_str(&text);
                    }
                    TerminalEvent::CwdChanged(p) => {
                        if p.file_name().and_then(|n| n.to_str()) == Some("sub") {
                            saw_sub_cwd = true;
                        }
                    }
                    TerminalEvent::Error(e) => {
                        term.stop();
                        let _ = std::fs::remove_dir_all(&root);
                        panic!("Unexpected terminal error: {e}");
                    }
                    _ => {}
                }
            }

            if saw_sub_cwd
                && stdout_buf.contains("你好终端42")
                && stdout_buf.contains("Python ")
            {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }

        assert!(saw_started, "Expected TerminalEvent::Started");
        assert!(
            stdout_buf.contains("你好终端42"),
            "Expected UTF-8 Chinese output '你好终端42', got: {stdout_buf:?}"
        );
        assert!(
            !stdout_buf.contains(CWD_SENTINEL),
            "CWD sentinel must be stripped from visible output, got: {stdout_buf:?}"
        );
        assert!(
            saw_sub_cwd,
            "Expected CwdChanged to end with 'sub', current cwd: {:?}",
            term.cwd()
        );
        assert!(
            stdout_buf.contains("Python "),
            "Expected python --version output, got: {stdout_buf:?}"
        );

        term.stop();
        assert!(!term.is_running());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_conpty_ansi_colored_output() {
        let root = std::env::temp_dir();
        let mut term = EmbeddedTerminal::new();
        term.start(&root).expect("failed to start EmbeddedTerminal");

        term.send_command("Write-Host \"$([char]27)[32mLitePyGreen$([char]27)[0m\"")
            .expect("send ANSI Write-Host failed");

        let mut saw_green_span = false;
        let mut collected = String::new();
        let mut green_text = String::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !saw_green_span {
            for ev in term.poll_events() {
                if let TerminalEvent::Output { text, spans, .. } = ev {
                    collected.push_str(&text);
                    for sp in spans {
                        if let Some([r, g, b]) = sp.fg {
                            if g > r && g >= b {
                                green_text.push_str(&sp.text);
                                if green_text.contains("LitePyGreen") {
                                    saw_green_span = true;
                                }
                            }
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(25));
        }

        term.stop();
        assert!(
            saw_green_span,
            "Expected green AnsiSpan containing 'LitePyGreen', green_text={green_text:?}, collected={collected:?}"
        );
    }
}
