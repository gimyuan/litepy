use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CWD_SENTINEL: &str = "__LITEPY_CWD__";

/// Events emitted asynchronously by [`EmbeddedTerminal`].
#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output { is_stderr: bool, text: String },
    CwdChanged(PathBuf),
    Started { cwd: PathBuf },
    Exited(Option<i32>),
    Error(String),
}

struct ActiveShell {
    writer_tx: mpsc::Sender<Vec<u8>>,
    child: Arc<Mutex<Option<Child>>>,
    pid: u32,
    stopping: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    writer_handle: Option<JoinHandle<()>>,
    waiter_handle: Option<JoinHandle<()>>,
}

impl ActiveShell {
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
        // Detach writer_handle; it will exit as soon as writer_tx drops or pipe closes.
        let _ = self.writer_handle.take();
    }
}

/// Persistent embedded PowerShell (Windows) / POSIX shell terminal backend.
/// Uses pure `std::process` with zero extra crate dependencies and cleans up
/// its entire process tree on [`Self::stop`] and [`Drop`].
pub struct EmbeddedTerminal {
    active: Option<ActiveShell>,
    event_rx: Option<mpsc::Receiver<TerminalEvent>>,
    running: bool,
    cwd: PathBuf,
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
            cwd: initial_cwd,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Start (or cleanly restart) the persistent shell session in `cwd`.
    pub fn start(&mut self, cwd: &Path) -> Result<(), String> {
        self.stop();

        let effective_cwd = if cwd.is_dir() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };

        let mut cmd = build_shell_command(&effective_cwd);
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
            cwd: effective_cwd.clone(),
        });

        let stopping = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        let writer_handle = thread::Builder::new()
            .name("litepy-term-writer".to_string())
            .spawn(move || {
                shell_writer_loop(stdin, writer_rx);
            })
            .map_err(|e| format!("Failed to spawn terminal writer thread: {e}"))?;

        let out_tx = event_tx.clone();
        let stdout_handle = thread::Builder::new()
            .name("litepy-term-stdout".to_string())
            .spawn(move || {
                stream_stdout_with_sentinel(stdout, out_tx);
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

        // Configure UTF-8 I/O encodings immediately inside the persistent shell session.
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

        self.active = Some(ActiveShell {
            writer_tx,
            child: child_arc,
            pid,
            stopping,
            finished,
            writer_handle: Some(writer_handle),
            waiter_handle: Some(waiter_handle),
        });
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

        let payload = format_shell_command(trimmed);
        let Some(active) = &self.active else {
            return Err("Embedded terminal is not running".to_string());
        };

        active
            .writer_tx
            .send(payload.into_bytes())
            .map_err(|e| format!("Failed to send command to embedded terminal: {e}"))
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
                let cd_cmd = format_set_location_command(&dir_str);
                let _ = active.writer_tx.send(cd_cmd.into_bytes());
            }
        }
    }

    /// Stop the embedded shell and kill its entire child process tree cleanly.
    pub fn stop(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.terminate();
        }
        self.running = false;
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
                            TerminalEvent::Started { cwd } => {
                                self.cwd = cwd.clone();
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
                if let Some(handle) = active.waiter_handle.take() {
                    let _ = handle.join();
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

fn build_shell_command(cwd: &Path) -> Command {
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

/// Format a user command for the persistent shell.
/// On Windows PowerShell 5.1, non-ASCII commands are base64-decoded inside PowerShell
/// (`Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(...)))`)
/// because PowerShell 5.1 reads redirected `-Command -` stdin using the system OEM codepage
/// even after `[Console]::InputEncoding` is set to UTF-8.
fn format_shell_command(cmd: &str) -> String {
    #[cfg(windows)]
    {
        if cmd.is_ascii() {
            format!(
                "{cmd}\r\nWrite-Output \"{CWD_SENTINEL}$((Get-Location).Path)\"\r\n"
            )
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

fn format_set_location_command(dir: &str) -> String {
    #[cfg(windows)]
    {
        let escaped = dir.replace('\'', "''");
        let ps_cmd = format!("Set-Location -LiteralPath '{escaped}'");
        format_shell_command(&ps_cmd)
    }
    #[cfg(not(windows))]
    {
        let escaped = dir.replace('\'', "'\\''");
        format!("cd '{escaped}'\nprintf '%s%s\\n' '{CWD_SENTINEL}' \"$(pwd)\"\n")
    }
}

fn shell_writer_loop(stdin: ChildStdin, rx: mpsc::Receiver<Vec<u8>>) {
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

/// Stream stdout chunk-by-chunk (multi-byte UTF-8 safe), intercepting any line starting with
/// `CWD_SENTINEL` and converting it into `TerminalEvent::CwdChanged`.
fn stream_stdout_with_sentinel<R: Read>(mut reader: R, tx: mpsc::Sender<TerminalEvent>) {
    let mut buf = [0u8; 4096];
    let mut raw_pending: Vec<u8> = Vec::new();
    let mut line_buf = String::new();

    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if !raw_pending.is_empty() {
                    line_buf.push_str(&String::from_utf8_lossy(&raw_pending));
                    raw_pending.clear();
                }
                if !line_buf.is_empty() {
                    emit_stdout_line(&line_buf, false, &tx);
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

                // Flush all complete lines; strip hidden CWD sentinel lines cleanly.
                while let Some(nl_pos) = line_buf.find('\n') {
                    let line: String = line_buf.drain(..=nl_pos).collect();
                    if !emit_stdout_line(&line, true, &tx) {
                        return;
                    }
                }

                // If the partial buffer clearly cannot be the CWD sentinel, flush it immediately
                // so interactive prompts / progress bars stream live without waiting for '\n'.
                if !line_buf.is_empty() && !could_be_sentinel_prefix(&line_buf) {
                    let chunk = std::mem::take(&mut line_buf);
                    if tx
                        .send(TerminalEvent::Output {
                            is_stderr: false,
                            text: chunk,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
}

fn could_be_sentinel_prefix(s: &str) -> bool {
    let trimmed = s.trim_start_matches('\r');
    if trimmed.is_empty() {
        return true;
    }
    CWD_SENTINEL.starts_with(trimmed) || trimmed.starts_with(CWD_SENTINEL)
}

fn emit_stdout_line(line: &str, had_newline: bool, tx: &mpsc::Sender<TerminalEvent>) -> bool {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if let Some(path_str) = trimmed.strip_prefix(CWD_SENTINEL) {
        let p = path_str.trim();
        if !p.is_empty() {
            return tx.send(TerminalEvent::CwdChanged(PathBuf::from(p))).is_ok();
        }
        return true;
    }

    let text = if had_newline {
        // Normalize Windows CRLF to LF for clean egui rendering.
        format!("{trimmed}\n")
    } else {
        line.to_string()
    };

    tx.send(TerminalEvent::Output {
        is_stderr: false,
        text,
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
                    let text = String::from_utf8_lossy(&pending).replace("\r\n", "\n");
                    let _ = tx.send(TerminalEvent::Output {
                        is_stderr: true,
                        text,
                    });
                    pending.clear();
                }
                break;
            }
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                let text = drain_valid_utf8(&mut pending);
                if !text.is_empty() {
                    let normalized = text.replace("\r\n", "\n");
                    if tx
                        .send(TerminalEvent::Output {
                            is_stderr: true,
                            text: normalized,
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
    fn test_stdout_sentinel_stripping_and_utf8_chunks() {
        let data = "你好，世界\r\n__LITEPY_CWD__F:\\work\\sub\r\nDone!\r\n";
        let (tx, rx) = mpsc::channel();
        stream_stdout_with_sentinel(Cursor::new(data.as_bytes()), tx);

        let events: Vec<TerminalEvent> = rx.try_iter().collect();
        let mut output = String::new();
        let mut cwds = Vec::new();
        for ev in events {
            match ev {
                TerminalEvent::Output { is_stderr: false, text } => output.push_str(&text),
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
}
