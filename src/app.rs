use eframe::egui::{
    self, Align2, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::{self, PersistedConfig};
use crate::dap::{detect_workspace_python, DebugController, RunEvent, ScriptRunner};
use crate::editor::{EditorState, SyntaxHighlighter};
use crate::git::{set_git_executable, GitTaskResult, GitWorker};
use crate::intel::CodeIntel;
use crate::terminal::{EmbeddedTerminal, TerminalEvent};
use crate::types::{
    current_process_memory_mb, AppSettings, DebugEvent, DebugState, DefinitionLocation,
    GitRepoSnapshot, OpenFolderBehavior,
};
use crate::ui::code_view::{self, CodeViewAction, CodeViewState, DiffView};
use crate::ui::debug_panel::{self, DebugPanelAction, DebugPanelState, DebugPanelTab};
use crate::ui::git_panel::GitPanelAction;
use crate::ui::icons::{self, Icon, MascotMood};
use crate::ui::settings_modal::{self, SettingsModalState};
use crate::ui::sidebar::{self, SidebarAction, SidebarState, SidebarTab};
use crate::ui::status_bar::{self, StatusBarAction, StatusBarInfo};
use crate::ui::theme::{self, ThemeKind, ThemePalette};
use crate::workspace::Workspace;

pub struct LitePyApp {
    settings: AppSettings,
    reopen_last_folder: bool,
    open_folder_behavior: OpenFolderBehavior,
    last_folder: Option<PathBuf>,
    pending_open_folder: Option<PathBuf>,
    pending_open_just_shown: bool,
    folder_menu_open: bool,
    folder_btn_rect: Option<Rect>,
    theme_kind: ThemeKind,
    palette: ThemePalette,
    settings_modal: SettingsModalState,
    theme_menu_open: bool,
    theme_btn_rect: Option<Rect>,
    workspace: Option<Workspace>,
    detected_venv: Option<PathBuf>,
    editor: EditorState,
    highlighter: SyntaxHighlighter,
    intel: CodeIntel,
    nav_back: Vec<DefinitionLocation>,
    nav_forward: Vec<DefinitionLocation>,
    git_worker: GitWorker,
    git_snapshot: GitRepoSnapshot,
    debug: DebugController,
    runner: ScriptRunner,
    terminal: EmbeddedTerminal,
    stop_on_entry: bool,
    had_recent_error: bool,

    sidebar: SidebarState,
    code_view: CodeViewState,
    debug_panel: DebugPanelState,

    memory_mb: f64,
    last_mem_refresh: Instant,
    status_toast: Option<(String, Instant)>,
}

impl LitePyApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_dir: Option<PathBuf>) -> Self {
        crate::fonts::configure_fonts(&cc.egui_ctx);
        let cfg = config::load_config();
        let theme_kind = ThemeKind::from_key(&cfg.ui_theme).unwrap_or(ThemeKind::StrawberryMilk);
        let palette = theme_kind.palette();
        theme::apply_theme(&cc.egui_ctx, &palette);

        let mut highlighter = SyntaxHighlighter::new();
        let syntax_name = if highlighter.set_theme(&cfg.syntax_theme) {
            cfg.syntax_theme.clone()
        } else {
            let fallback = theme_kind.syntax_theme_name().to_string();
            highlighter.set_theme(&fallback);
            fallback
        };

        let settings = AppSettings {
            python_path: cfg.python_path,
            git_path: cfg.git_path,
            font_size: cfg.font_size.clamp(11.0, 24.0),
            tab_size: match cfg.tab_size {
                2 | 4 | 8 => cfg.tab_size,
                _ => 4,
            },
        };

        set_git_executable(&settings.git_path);

        let settings_modal = SettingsModalState {
            selected_syntax_theme: Some(syntax_name),
            ..Default::default()
        };

        let saved_last_folder = cfg.last_folder.clone();
        let reopen_last = cfg.reopen_last_folder;

        let mut intel = CodeIntel::new();
        intel.set_python_path(&settings.python_path);

        let mut app = Self {
            settings,
            reopen_last_folder: reopen_last,
            open_folder_behavior: cfg.open_folder_behavior,
            last_folder: saved_last_folder.clone(),
            pending_open_folder: None,
            pending_open_just_shown: false,
            folder_menu_open: false,
            folder_btn_rect: None,
            theme_kind,
            palette,
            settings_modal,
            theme_menu_open: false,
            theme_btn_rect: None,
            workspace: None,
            detected_venv: None,
            editor: EditorState::new(),
            highlighter,
            intel,
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            git_worker: GitWorker::new(),
            git_snapshot: GitRepoSnapshot::default(),
            debug: DebugController::new(),
            runner: ScriptRunner::new(),
            terminal: EmbeddedTerminal::new(),
            stop_on_entry: false,
            had_recent_error: false,
            sidebar: SidebarState::default(),
            code_view: CodeViewState::default(),
            debug_panel: DebugPanelState::default(),
            memory_mb: current_process_memory_mb(),
            last_mem_refresh: Instant::now(),
            status_toast: None,
        };

        let force_empty = std::env::args().any(|a| a == "--empty");
        if let Some(path) = initial_dir {
            if path.is_dir() {
                app.open_workspace(path);
            } else if path.is_file() {
                if let Some(parent) = path.parent() {
                    app.open_workspace(parent.to_path_buf());
                }
                if let Err(err) = app.editor.open_file(path) {
                    app.set_toast(err);
                } else if let Some(doc) = app.editor.active_doc() {
                    if let Some(p) = &doc.path {
                        app.intel.update_buffer(p, &doc.content);
                    }
                }
            }
        } else if !force_empty && reopen_last {
            if let Some(dir) = saved_last_folder {
                if dir.is_dir() {
                    app.open_workspace(dir);
                }
            }
        }

        app
    }

    fn save_persisted_config(&self) {
        let syntax_theme = self
            .settings_modal
            .selected_syntax_theme
            .clone()
            .unwrap_or_else(|| self.theme_kind.syntax_theme_name().to_string());
        let cfg = PersistedConfig {
            last_folder: self.last_folder.clone(),
            reopen_last_folder: self.reopen_last_folder,
            open_folder_behavior: self.open_folder_behavior,
            ui_theme: self.theme_kind.key().to_string(),
            syntax_theme,
            python_path: self.settings.python_path.clone(),
            git_path: self.settings.git_path.clone(),
            font_size: self.settings.font_size,
            tab_size: self.settings.tab_size,
        };
        let _ = config::save_config(&cfg);
    }

    fn spawn_new_session(&mut self, folder: &Path) {
        self.last_folder = Some(folder.to_path_buf());
        self.save_persisted_config();
        let folder_label = folder
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| folder.display().to_string());
        match std::env::current_exe() {
            Ok(exe) => match std::process::Command::new(exe).arg(folder).spawn() {
                Ok(_) => self.set_toast(format!("已在新会话中打开: {}", folder_label)),
                Err(err) => self.set_toast(format!("启动新会话失败: {}", err)),
            },
            Err(err) => self.set_toast(format!("获取程序路径失败: {}", err)),
        }
    }

    fn pick_and_open_folder(&mut self, override_behavior: Option<OpenFolderBehavior>) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let behavior = override_behavior.unwrap_or(self.open_folder_behavior);
        match behavior {
            OpenFolderBehavior::CurrentWindow => self.open_workspace(folder),
            OpenFolderBehavior::NewWindow => {
                if self.workspace.is_some() || !self.editor.tabs.is_empty() {
                    self.spawn_new_session(&folder);
                } else {
                    self.open_workspace(folder);
                }
            }
            OpenFolderBehavior::Ask => {
                if self.workspace.is_some() || !self.editor.tabs.is_empty() {
                    self.pending_open_folder = Some(folder);
                    self.pending_open_just_shown = true;
                } else {
                    self.open_workspace(folder);
                }
            }
        }
    }

    fn current_mascot_mood(&self) -> MascotMood {
        if self.had_recent_error {
            return MascotMood::Error;
        }
        if self.runner.is_running() {
            return MascotMood::Running;
        }
        match self.debug.state() {
            DebugState::Starting | DebugState::Running => MascotMood::Running,
            DebugState::Paused { .. } => MascotMood::Paused,
            DebugState::Idle | DebugState::Terminated => MascotMood::Happy,
        }
    }

    fn set_theme_kind(&mut self, ctx: &egui::Context, kind: ThemeKind) {
        if self.theme_kind == kind {
            return;
        }
        self.theme_kind = kind;
        self.palette = kind.palette();
        theme::apply_theme(ctx, &self.palette);
        let syntax_name = kind.syntax_theme_name();
        self.highlighter.set_theme(syntax_name);
        self.settings_modal.selected_syntax_theme = Some(syntax_name.to_string());
        self.save_persisted_config();
        self.set_toast(format!("已切换主题: {}", kind.label()));
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn open_workspace(&mut self, dir: PathBuf) {
        match Workspace::open_folder(dir.clone()) {
            Ok(ws) => {
                let root = ws.root().to_path_buf();
                self.workspace = Some(ws);
                self.detected_venv = detect_workspace_python(&root);
                self.intel.index_workspace(&root);
                self.terminal.set_working_dir(&root);
                self.debug_panel.terminal_cwd_display = root.display().to_string();
                self.last_folder = Some(root.clone());
                self.save_persisted_config();
                self.sidebar.expanded_dirs.clear();
                self.sidebar.search_results.clear();
                self.sidebar.has_searched = false;
                self.sidebar.git.status_banner = None;
                self.sidebar.git.editing_remote = false;
                self.sidebar.git.busy_label = "刷新中…".to_string();
                self.git_worker.request_snapshot(root.clone());
                self.set_toast(format!("已打开 {}", root.display()));
            }
            Err(err) => {
                self.set_toast(err);
            }
        }
    }

    fn open_file_at(&mut self, path: PathBuf, line: Option<usize>) {
        self.open_file_at_col(path, line, None);
    }

    fn open_file_at_col(&mut self, path: PathBuf, line: Option<usize>, col_0based: Option<usize>) {
        self.code_view.active_diff = None;
        let res = match line {
            Some(l) => self.editor.open_file_at_line(path, l),
            None => self.editor.open_file(path),
        };
        match res {
            Ok(idx) => {
                if let Some(tab) = self.editor.tabs.get(idx) {
                    if let Some(p) = &tab.path {
                        self.intel.update_buffer(p, &tab.content);
                    }
                }
                if let Some(l) = line {
                    let target = l.max(1);
                    let col = col_0based.unwrap_or(0);
                    let char_idx = self.editor.tabs[idx].char_index_for_line(target) + col;
                    self.code_view.pending_scroll_to_line = Some(target);
                    self.code_view.pending_cursor_char_idx = Some(char_idx);
                }
            }
            Err(err) => self.set_toast(err),
        }
    }

    fn current_location(&self) -> Option<DefinitionLocation> {
        let doc = self.editor.active_doc()?;
        let file = doc.path.clone()?;
        Some(DefinitionLocation {
            file,
            line: doc.cursor_line.max(1),
            col: doc.cursor_col.saturating_sub(1),
            symbol_name: String::new(),
        })
    }

    fn jump_to_definition(&mut self, loc: DefinitionLocation) {
        if let Some(cur) = self.current_location() {
            if cur.file != loc.file || cur.line != loc.line {
                self.nav_back.push(cur);
                if self.nav_back.len() > 64 {
                    self.nav_back.remove(0);
                }
                self.nav_forward.clear();
            }
        }
        let name = if loc.symbol_name.is_empty() {
            loc.file
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("定义")
                .to_string()
        } else {
            loc.symbol_name.clone()
        };
        let target_line = loc.line.max(1);
        self.open_file_at_col(loc.file, Some(target_line), Some(loc.col));
        self.set_toast(format!("已跳转到 {} (L{})", name, target_line));
    }

    fn navigate_back(&mut self) {
        let Some(target) = self.nav_back.pop() else {
            return;
        };
        if let Some(cur) = self.current_location() {
            self.nav_forward.push(cur);
        }
        self.open_file_at_col(target.file, Some(target.line.max(1)), Some(target.col));
    }

    fn navigate_forward(&mut self) {
        let Some(target) = self.nav_forward.pop() else {
            return;
        };
        if let Some(cur) = self.current_location() {
            self.nav_back.push(cur);
        }
        self.open_file_at_col(target.file, Some(target.line.max(1)), Some(target.col));
    }

    fn goto_definition_at_cursor(&mut self) {
        let Some((file, content, line, col)) = self.editor.active_doc().map(|d| {
            (
                d.path.clone(),
                d.content.clone(),
                d.cursor_line.max(1),
                d.cursor_col.saturating_sub(1),
            )
        }) else {
            return;
        };
        if let Some(def) = self
            .intel
            .resolve_definition(file.as_deref(), &content, line, col)
        {
            self.jump_to_definition(def);
        } else {
            self.set_toast("未找到光标处符号的定义");
        }
    }

    fn save_active_document(&mut self) {
        let Some(doc) = self.editor.active_doc_mut() else {
            return;
        };

        let result = if doc.path.is_some() {
            doc.save()
        } else {
            let mut dialog = rfd::FileDialog::new().set_file_name(&doc.title);
            if let Some(ws) = &self.workspace {
                dialog = dialog.set_directory(ws.root());
            }
            if let Some(save_path) = dialog.save_file() {
                doc.save_as(save_path)
            } else {
                return;
            }
        };

        match result {
            Ok(()) => {
                self.had_recent_error = false;
                if let Some(doc) = self.editor.active_doc() {
                    if let Some(p) = &doc.path {
                        self.intel.update_buffer(p, &doc.content);
                    }
                }
                self.set_toast("已保存");
                if let Some(ws) = &mut self.workspace {
                    let _ = ws.refresh();
                }
                if let Some(root) = self.git_repo_root() {
                    self.git_worker.request_snapshot(root);
                }
            }
            Err(err) => self.set_toast(err),
        }
    }

    fn git_repo_root(&self) -> Option<PathBuf> {
        self.git_snapshot
            .root
            .clone()
            .or_else(|| self.workspace.as_ref().map(|w| w.root().to_path_buf()))
    }

    fn is_debug_active(&self) -> bool {
        matches!(
            self.debug.state(),
            DebugState::Starting | DebugState::Running | DebugState::Paused { .. }
        )
    }

    fn is_any_run_active(&self) -> bool {
        self.is_debug_active() || self.runner.is_running()
    }

    fn stop_active_execution(&mut self) {
        if self.runner.is_running() {
            self.runner.stop();
            self.debug_panel
                .push_console("system", "[STOP] 已停止运行进程。");
        }
        if self.is_debug_active() {
            self.debug.stop();
        }
    }

    fn run_active_python_file(&mut self) {
        if let Some(doc) = self.editor.active_doc() {
            if doc.is_dirty && doc.path.is_some() {
                let _ = self.editor.save_active();
            }
        }

        let Some(script_path) = self.editor.active_doc().and_then(|d| d.path.clone()) else {
            self.set_toast("请先打开或保存一个 Python (.py) 文件后再运行。");
            return;
        };

        if script_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("py"))
            .unwrap_or(true)
        {
            self.set_toast("当前活动文件不是 .py Python 脚本。");
            return;
        }

        let cwd = self
            .workspace
            .as_ref()
            .map(|w| w.root().to_path_buf())
            .or_else(|| script_path.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));

        self.stop_active_execution();
        self.had_recent_error = false;
        self.debug_panel.visible = true;
        self.debug_panel.active_tab = DebugPanelTab::Console;

        let script_name = script_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("script.py");
        self.debug_panel.push_console(
            "system",
            format!("[RUN] 运行 {} ({})", script_name, self.settings.python_path),
        );

        if let Err(err) = self
            .runner
            .start_python(&self.settings.python_path, &script_path, &cwd)
        {
            self.had_recent_error = true;
            self.debug_panel.push_console("error", err.clone());
            self.set_toast(err);
        }
    }

    fn start_debugging_active_file(&mut self) {
        if self.runner.is_running() {
            self.runner.stop();
        }
        if let Some(doc) = self.editor.active_doc() {
            if doc.is_dirty && doc.path.is_some() {
                let _ = self.editor.save_active();
            }
        }

        let Some(script_path) = self.editor.active_doc().and_then(|d| d.path.clone()) else {
            self.set_toast("请先打开或保存一个 Python (.py) 文件后再启动调试。");
            return;
        };

        if script_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("py"))
            .unwrap_or(true)
        {
            self.set_toast("当前活动文件不是 .py Python 脚本。");
            return;
        }

        let cwd = self
            .workspace
            .as_ref()
            .map(|w| w.root().to_path_buf())
            .or_else(|| script_path.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));

        let breakpoints = self.editor.all_breakpoints();
        self.had_recent_error = false;
        self.debug_panel.visible = true;
        self.debug_panel.clear_runtime_inspection();
        self.debug_panel.push_console(
            "system",
            format!(
                "正在启动调试: {} ({})",
                script_path.display(),
                self.settings.python_path
            ),
        );

        if let Err(err) = self.debug.start_python(
            &self.settings.python_path,
            &script_path,
            &cwd,
            &breakpoints,
            self.stop_on_entry,
        ) {
            self.had_recent_error = true;
            self.debug_panel.push_console("error", err.clone());
            self.set_toast(err);
        }
    }

    fn poll_background_events(&mut self) {
        for res in self.git_worker.poll_results() {
            match res {
                GitTaskResult::Snapshot(snap) => {
                    self.git_snapshot = snap;
                }
                GitTaskResult::Diff {
                    path,
                    staged,
                    result,
                } => match result {
                    Ok(diff_text) => {
                        self.code_view.active_diff = Some(DiffView {
                            path,
                            staged,
                            diff_text,
                        });
                    }
                    Err(err) => {
                        self.sidebar.git.status_banner = Some((err.clone(), true));
                        self.set_toast(err);
                    }
                },
                GitTaskResult::Action { action, result } => {
                    let should_reload_tabs = matches!(
                        action.as_str(),
                        "pull" | "pull_keep_local" | "stash_save" | "stash_pop" | "discard"
                    );
                    match result {
                        Ok(msg) => {
                            if action == "commit" {
                                self.sidebar.git.commit_message.clear();
                            }
                            if should_reload_tabs {
                                self.reload_open_tabs_from_disk();
                            }
                            self.sidebar.git.status_banner = Some((msg.clone(), false));
                            self.set_toast(msg);
                        }
                        Err(err) => {
                            // Even on conflict after pull_keep_local / stash_pop, reload files so
                            // conflict markers or restored state appear immediately in open tabs.
                            if should_reload_tabs {
                                self.reload_open_tabs_from_disk();
                            }
                            self.sidebar.git.status_banner = Some((err.clone(), true));
                            self.set_toast(err);
                        }
                    }
                }
            }
        }
        self.sidebar.git.busy = self.git_worker.is_busy();

        for ev in self.runner.poll_events() {
            match ev {
                RunEvent::Started { script } => {
                    self.had_recent_error = false;
                    let name = script
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("script.py");
                    self.set_toast(format!("正在运行 {}", name));
                }
                RunEvent::Output { is_stderr, text } => {
                    if is_stderr {
                        self.had_recent_error = true;
                    }
                    self.debug_panel
                        .push_console(if is_stderr { "stderr" } else { "stdout" }, text);
                }
                RunEvent::Exited { code, elapsed_ms } => {
                    let ok = code == Some(0);
                    if !ok {
                        self.had_recent_error = true;
                    }
                    let code_str = code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "terminated".to_string());
                    self.debug_panel.push_console(
                        if ok { "eval_result" } else { "error" },
                        format!(
                            "[{}] 进程退出 (code {}, {} ms)",
                            if ok { "OK" } else { "ERR" },
                            code_str,
                            elapsed_ms
                        ),
                    );
                }
                RunEvent::Error(err) => {
                    self.had_recent_error = true;
                    self.debug_panel.push_console("error", err.clone());
                    self.set_toast(err);
                }
            }
        }

        for ev in self.terminal.poll_events() {
            match ev {
                TerminalEvent::Started { cwd } => {
                    self.debug_panel.terminal_cwd_display = cwd.display().to_string();
                }
                TerminalEvent::CwdChanged(cwd) => {
                    self.debug_panel.terminal_cwd_display = cwd.display().to_string();
                }
                TerminalEvent::Output { is_stderr, text } => {
                    self.debug_panel.push_terminal(
                        if is_stderr { "stderr" } else { "stdout" },
                        text,
                    );
                }
                TerminalEvent::Exited(code) => {
                    let msg = match code {
                        Some(c) => format!("[终端已退出, code {}]", c),
                        None => "[终端已停止]".to_string(),
                    };
                    self.debug_panel.push_terminal("system", msg);
                }
                TerminalEvent::Error(err) => {
                    self.debug_panel.push_terminal("error", err);
                }
            }
        }

        for ev in self.debug.poll_events() {
            match ev {
                DebugEvent::StateChanged(new_state) => match new_state {
                    DebugState::Paused {
                        file, line, reason, ..
                    } => {
                        self.had_recent_error = false;
                        self.debug_panel.visible = true;
                        self.debug_panel.clear_runtime_inspection();
                        self.debug_panel.push_console(
                            "system",
                            format!("已暂停 ({}) 于第 {} 行", reason, line),
                        );
                        if let Some(path) = file {
                            self.open_file_at(path, Some(line));
                        }
                    }
                    DebugState::Running => {
                        self.had_recent_error = false;
                        self.debug_panel.clear_runtime_inspection();
                    }
                    DebugState::Terminated => {
                        self.debug_panel.clear_runtime_inspection();
                        self.debug_panel
                            .push_console("system", "调试会话已结束。");
                    }
                    _ => {}
                },
                DebugEvent::Output { category, text } => {
                    if category == "stderr" {
                        self.had_recent_error = true;
                    }
                    self.debug_panel.push_console(category, text);
                }
                DebugEvent::StackFrames(frames) => {
                    self.debug_panel.selected_frame_id = frames.first().map(|f| f.id);
                    self.debug_panel.stack_frames = frames;
                }
                DebugEvent::Scopes { frame_id, scopes } => {
                    self.debug_panel.scopes_by_frame.insert(frame_id, scopes);
                }
                DebugEvent::Variables { reference, vars } => {
                    self.debug_panel.vars_by_ref.insert(reference, vars);
                }
                DebugEvent::EvalResult {
                    expression,
                    result,
                    is_error,
                } => {
                    self.debug_panel
                        .push_console("eval", format!("> {}", expression));
                    self.debug_panel.push_console(
                        if is_error { "error" } else { "eval_result" },
                        result,
                    );
                }
                DebugEvent::Error(err) => {
                    self.had_recent_error = true;
                    self.debug_panel.push_console("error", err.clone());
                    self.set_toast(err);
                }
            }
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl_f5, f5, shift_f5, f10, f11, shift_f11, f12, alt_left, alt_right, ctrl_backtick) =
            ctx.input(|i| {
                let cf5 = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F5);
                let f5 = !i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F5);
                let sf5 = i.key_pressed(egui::Key::F5) && i.modifiers.shift;
                let f10 = i.key_pressed(egui::Key::F10);
                let f11 = i.key_pressed(egui::Key::F11) && !i.modifiers.shift;
                let sf11 = i.key_pressed(egui::Key::F11) && i.modifiers.shift;
                let f12 = i.key_pressed(egui::Key::F12);
                let al = i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft);
                let ar = i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight);
                let cb = i.modifiers.ctrl && i.key_pressed(egui::Key::Backtick);
                (cf5, f5, sf5, f10, f11, sf11, f12, al, ar, cb)
            });

        let is_paused = matches!(self.debug.state(), DebugState::Paused { .. });

        if ctrl_backtick {
            if self.debug_panel.visible && self.debug_panel.active_tab == DebugPanelTab::Terminal {
                self.debug_panel.visible = false;
            } else {
                self.debug_panel.visible = true;
                self.debug_panel.active_tab = DebugPanelTab::Terminal;
                self.debug_panel.focus_terminal_next_frame = true;
                self.ensure_terminal_started();
            }
        } else if ctrl_f5 {
            self.run_active_python_file();
        } else if f5 {
            if is_paused {
                self.debug.continue_exec();
            } else if !self.is_debug_active() {
                self.start_debugging_active_file();
            }
        } else if shift_f5 && self.is_any_run_active() {
            self.stop_active_execution();
        } else if f10 && is_paused {
            self.debug.step_over();
        } else if f11 && is_paused {
            self.debug.step_in();
        } else if shift_f11 && is_paused {
            self.debug.step_out();
        } else if f12 {
            self.goto_definition_at_cursor();
        } else if alt_left {
            self.navigate_back();
        } else if alt_right {
            self.navigate_forward();
        }
    }

    fn show_top_toolbar(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let mood = self.current_mascot_mood();
        let is_debug_active = self.is_debug_active();
        let is_script_running = self.runner.is_running();
        let is_any_active = is_debug_active || is_script_running;
        let dbg_state = self.debug.state().clone();
        let is_paused = matches!(dbg_state, DebugState::Paused { .. });
        let is_running = matches!(dbg_state, DebugState::Running);
        let has_doc = self.editor.active_doc().is_some();
        let is_dirty = self.editor.active_doc().map(|d| d.is_dirty).unwrap_or(false);
        let folder_name = self
            .workspace
            .as_ref()
            .map(|w| w.tree.name.clone())
            .unwrap_or_else(|| "打开文件夹".to_string());

        let mut pick_folder = false;
        let mut new_file = false;
        let mut save_doc = false;
        let mut run_script = false;
        let mut start_debug = false;
        let mut stop_exec = false;

        egui::TopBottomPanel::top("top_toolbar")
            .exact_height(44.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_rail)
                    .inner_margin(Margin::symmetric(12.0, 0.0)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let ribbon = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.5));
                theme::paint_accent_ribbon(ui.painter(), ribbon, &pal);

                ui.painter().line_segment(
                    [rect.left_bottom(), rect.right_bottom()],
                    Stroke::new(1.0_f32, pal.border),
                );

                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    // Left: Cute Q-style brand pill with 22x22 live chibi mascot!
                    let brand_g = ui.fonts(|f| {
                        f.layout_no_wrap("LitePy".to_string(), FontId::proportional(13.5), pal.accent)
                    });
                    let brand_w = (brand_g.size().x + 42.0).ceil();
                    let (b_rect, _) = ui.allocate_exact_size(Vec2::new(brand_w, 28.0), Sense::hover());
                    ui.painter()
                        .rect_filled(b_rect, Rounding::same(14.0), pal.bg_surface);
                    ui.painter().rect_stroke(
                        b_rect,
                        Rounding::same(14.0),
                        Stroke::new(1.5_f32, pal.border_strong),
                    );
                    let mascot_r = Rect::from_center_size(
                        Pos2::new(b_rect.left() + 17.0, b_rect.center().y),
                        Vec2::splat(21.0),
                    );
                    icons::draw_chibi_mascot(ui.painter(), mascot_r, mood, &pal);
                    theme::paint_galley_left_centered(
                        ui.painter(),
                        b_rect.left() + 31.0,
                        b_rect.center().y,
                        brand_g,
                        pal.accent,
                    );

                    // Warm butter-amber folder pill (direct allocate_exact_size for rock-solid click)
                    let folder_galley = ui.fonts(|f| {
                        f.layout_no_wrap(
                            folder_name.clone(),
                            FontId::proportional(12.0),
                            pal.text_primary,
                        )
                    });
                    let folder_w = (folder_galley.size().x + 38.0).clamp(96.0, 220.0);
                    let (f_rect, f_resp) =
                        ui.allocate_exact_size(Vec2::new(folder_w, 28.0), Sense::click());
                    ui.painter().rect_filled(
                        f_rect,
                        Rounding::same(12.0),
                        if f_resp.hovered() {
                            pal.bg_hover
                        } else {
                            pal.bg_surface
                        },
                    );
                    ui.painter().rect_stroke(
                        f_rect,
                        Rounding::same(12.0),
                        Stroke::new(1.2_f32, pal.border_strong),
                    );
                    let f_icon_r = Rect::from_center_size(
                        Pos2::new(f_rect.left() + 15.0, f_rect.center().y),
                        Vec2::splat(14.0),
                    );
                    icons::paint_icon(ui.painter(), f_icon_r, Icon::FolderOpen, pal.folder);
                    let f_clip = Rect::from_min_max(
                        Pos2::new(f_rect.left() + 26.0, f_rect.top()),
                        Pos2::new(f_rect.right() - 8.0, f_rect.bottom()),
                    );
                    theme::paint_galley_left_centered(
                        &ui.painter().with_clip_rect(f_clip),
                        f_rect.left() + 26.0,
                        f_rect.center().y,
                        folder_galley,
                        pal.text_primary,
                    );
                    self.folder_btn_rect = Some(f_rect);
                    let f_resp = f_resp.on_hover_text("左键打开文件夹 · 右键可选择新会话打开");
                    if f_resp.secondary_clicked() {
                        self.folder_menu_open = !self.folder_menu_open;
                        self.theme_menu_open = false;
                    } else if f_resp.clicked() {
                        self.folder_menu_open = false;
                        pick_folder = true;
                    }

                    // Flexible center spacer
                    let right_group_w = 248.0;
                    let debug_pill_w = 356.0;
                    let center_spacer =
                        ((ui.available_width() - debug_pill_w - right_group_w) * 0.5).max(8.0);
                    ui.add_space(center_spacer);

                    // Center: Plump candy-capsule Run + Debug Bar
                    egui::Frame::none()
                        .fill(pal.bg_surface)
                        .stroke(Stroke::new(1.5_f32, pal.border_strong))
                        .rounding(Rounding::same(16.0))
                        .inner_margin(Margin::symmetric(6.0, 3.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;

                                // Normal Run (`运行` Ctrl+F5) pill
                                let norm_galley = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "运行".to_string(),
                                        FontId::proportional(11.5),
                                        pal.accent,
                                    )
                                });
                                let norm_w = (norm_galley.size().x + 32.0).ceil();
                                let (nr, n_resp) = ui.allocate_exact_size(
                                    Vec2::new(norm_w, 24.0),
                                    Sense::click(),
                                );
                                ui.painter().rect_filled(
                                    nr,
                                    Rounding::same(11.0),
                                    if n_resp.hovered() {
                                        pal.bg_hover
                                    } else {
                                        pal.accent_soft
                                    },
                                );
                                ui.painter().rect_stroke(
                                    nr,
                                    Rounding::same(11.0),
                                    Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.55)),
                                );
                                let n_icon = Rect::from_center_size(
                                    Pos2::new(nr.left() + 13.0, nr.center().y),
                                    Vec2::splat(11.5),
                                );
                                icons::paint_icon(ui.painter(), n_icon, Icon::Play, pal.accent);
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    nr.left() + 23.0,
                                    nr.center().y,
                                    norm_galley,
                                    pal.accent,
                                );
                                if n_resp
                                    .on_hover_text("直接运行当前 Python 脚本 (Ctrl+F5)")
                                    .clicked()
                                {
                                    run_script = true;
                                }

                                if !is_debug_active {
                                    let run_galley = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "调试".to_string(),
                                            FontId::proportional(11.5),
                                            pal.success,
                                        )
                                    });
                                    let run_w = (run_galley.size().x + 32.0).ceil();
                                    let (rr, r_resp) = ui.allocate_exact_size(
                                        Vec2::new(run_w, 24.0),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(11.0),
                                        if r_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            pal.success_soft
                                        },
                                    );
                                    ui.painter().rect_stroke(
                                        rr,
                                        Rounding::same(11.0),
                                        Stroke::new(1.2_f32, pal.success.gamma_multiply(0.55)),
                                    );
                                    let pr = Rect::from_center_size(
                                        Pos2::new(rr.left() + 13.0, rr.center().y),
                                        Vec2::splat(11.5),
                                    );
                                    icons::paint_icon(ui.painter(), pr, Icon::Bug, pal.success);
                                    theme::paint_galley_left_centered(
                                        ui.painter(),
                                        rr.left() + 23.0,
                                        rr.center().y,
                                        run_galley,
                                        pal.success,
                                    );
                                    if r_resp
                                        .on_hover_text("使用 debugpy 调试当前 Python 文件 (F5)")
                                        .clicked()
                                    {
                                        start_debug = true;
                                    }
                                } else if is_paused {
                                    let cont_galley = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "继续".to_string(),
                                            FontId::proportional(11.5),
                                            pal.success,
                                        )
                                    });
                                    let cont_w = cont_galley.size().x + 34.0;
                                    let (cr, c_resp) = ui.allocate_exact_size(
                                        Vec2::new(cont_w, 24.0),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        cr,
                                        Rounding::same(11.0),
                                        pal.success_soft,
                                    );
                                    ui.painter().rect_stroke(
                                        cr,
                                        Rounding::same(11.0),
                                        Stroke::new(1.2_f32, pal.success.gamma_multiply(0.55)),
                                    );
                                    let pr = Rect::from_center_size(
                                        Pos2::new(cr.left() + 13.0, cr.center().y),
                                        Vec2::splat(11.5),
                                    );
                                    icons::paint_icon(ui.painter(), pr, Icon::Continue, pal.success);
                                    theme::paint_galley_left_centered(
                                        ui.painter(),
                                        cr.left() + 23.0,
                                        cr.center().y,
                                        cont_galley,
                                        pal.success,
                                    );
                                    if c_resp.on_hover_text("继续执行 (F5)").clicked() {
                                        self.debug.continue_exec();
                                    }
                                } else {
                                    egui::Frame::none()
                                        .fill(pal.success_soft)
                                        .rounding(Rounding::same(11.0))
                                        .inner_margin(Margin::symmetric(9.0, 3.0))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                let (br, _) = ui.allocate_exact_size(
                                                    Vec2::splat(12.0),
                                                    Sense::hover(),
                                                );
                                                icons::paint_icon(
                                                    ui.painter(),
                                                    br,
                                                    Icon::Bug,
                                                    pal.success,
                                                );
                                                ui.label(
                                                    RichText::new("运行中")
                                                        .size(11.5)
                                                        .strong()
                                                        .color(pal.success),
                                                );
                                            });
                                        });
                                }

                                if icons::icon_button_enabled(
                                    ui,
                                    is_paused,
                                    Vec2::splat(25.0),
                                    Icon::StepOver,
                                    "单步跳过 (F10)",
                                    false,
                                    pal.cyan,
                                    &pal,
                                )
                                .clicked()
                                {
                                    self.debug.step_over();
                                }

                                if icons::icon_button_enabled(
                                    ui,
                                    is_paused,
                                    Vec2::splat(25.0),
                                    Icon::StepInto,
                                    "单步步入 (F11)",
                                    false,
                                    pal.cyan,
                                    &pal,
                                )
                                .clicked()
                                {
                                    self.debug.step_in();
                                }

                                if icons::icon_button_enabled(
                                    ui,
                                    is_paused,
                                    Vec2::splat(25.0),
                                    Icon::StepOut,
                                    "单步跳出 (Shift+F11)",
                                    false,
                                    pal.cyan,
                                    &pal,
                                )
                                .clicked()
                                {
                                    self.debug.step_out();
                                }

                                if icons::icon_button_enabled(
                                    ui,
                                    is_running,
                                    Vec2::splat(25.0),
                                    Icon::Pause,
                                    "暂停执行",
                                    false,
                                    pal.warning,
                                    &pal,
                                )
                                .clicked()
                                {
                                    self.debug.pause();
                                }

                                if icons::icon_button_enabled(
                                    ui,
                                    is_any_active,
                                    Vec2::splat(25.0),
                                    Icon::Stop,
                                    "停止运行 / 调试 (Shift+F5)",
                                    false,
                                    pal.danger,
                                    &pal,
                                )
                                .clicked()
                                {
                                    stop_exec = true;
                                }

                                let (sep_r, _) =
                                    ui.allocate_exact_size(Vec2::new(4.0, 14.0), Sense::hover());
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(sep_r.center().x, sep_r.top()),
                                        Pos2::new(sep_r.center().x, sep_r.bottom()),
                                    ],
                                    Stroke::new(1.0_f32, pal.border_strong),
                                );

                                let entry_fg = if self.stop_on_entry {
                                    pal.secondary
                                } else {
                                    pal.text_muted
                                };
                                let entry_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "首行暂停".to_string(),
                                        FontId::proportional(11.0),
                                        entry_fg,
                                    )
                                });
                                let (er, e_resp) =
                                    ui.allocate_exact_size(Vec2::new(58.0, 24.0), Sense::click());
                                if self.stop_on_entry {
                                    ui.painter().rect_filled(
                                        er,
                                        Rounding::same(10.0),
                                        pal.secondary_soft,
                                    );
                                } else if e_resp.hovered() {
                                    ui.painter().rect_filled(
                                        er,
                                        Rounding::same(10.0),
                                        pal.bg_hover,
                                    );
                                }
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    er.center(),
                                    entry_g,
                                    entry_fg,
                                );
                                if e_resp
                                    .on_hover_text("启动调试时自动在入口首行暂停")
                                    .clicked()
                                {
                                    self.stop_on_entry = !self.stop_on_entry;
                                }
                            });
                        });

                    // Right: Theme Picker Dropdown Pill + Flat Icon Buttons
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        if icons::icon_button(
                            ui,
                            Vec2::splat(28.0),
                            Icon::Settings,
                            "设置 (主题 / Python / 字体)",
                            self.settings_modal.open,
                            if self.settings_modal.open {
                                pal.accent
                            } else {
                                pal.text_secondary
                            },
                            &pal,
                        )
                        .clicked()
                        {
                            self.settings_modal.open = !self.settings_modal.open;
                            if self.settings_modal.open {
                                self.settings_modal.just_opened = true;
                            }
                            self.theme_menu_open = false;
                        }

                        if icons::icon_button(
                            ui,
                            Vec2::splat(28.0),
                            Icon::PanelBottom,
                            "显示 / 隐藏底部调试面板",
                            self.debug_panel.visible,
                            if self.debug_panel.visible {
                                pal.accent
                            } else {
                                pal.text_secondary
                            },
                            &pal,
                        )
                        .clicked()
                        {
                            self.debug_panel.visible = !self.debug_panel.visible;
                        }

                        if icons::icon_button_enabled(
                            ui,
                            has_doc,
                            Vec2::splat(28.0),
                            Icon::Save,
                            "保存当前文件 (Ctrl+S)",
                            is_dirty,
                            if is_dirty {
                                pal.success
                            } else {
                                pal.text_secondary
                            },
                            &pal,
                        )
                        .clicked()
                        {
                            save_doc = true;
                        }

                        if icons::icon_button(
                            ui,
                            Vec2::splat(28.0),
                            Icon::FilePlus,
                            "新建文件",
                            false,
                            pal.text_secondary,
                            &pal,
                        )
                        .clicked()
                        {
                            new_file = true;
                        }

                        // Direct-painted LTR Selectable Theme Dropdown Pill: [● 当前主题名 ▾]
                        let (_, sw_accent, _) = self.theme_kind.swatches();
                        let theme_galley = ui.fonts(|f| {
                            f.layout_no_wrap(
                                self.theme_kind.label().to_string(),
                                FontId::proportional(11.5),
                                pal.text_primary,
                            )
                        });
                        let pill_w = theme_galley.size().x + 42.0;
                        let (pill_rect, pill_resp) =
                            ui.allocate_exact_size(Vec2::new(pill_w, 28.0), Sense::click());

                        let pill_fill = if self.theme_menu_open {
                            pal.accent_soft
                        } else if pill_resp.hovered() {
                            pal.bg_hover
                        } else {
                            pal.bg_surface
                        };
                        let pill_stroke = if self.theme_menu_open || pill_resp.hovered() {
                            pal.accent
                        } else {
                            pal.border_strong
                        };
                        ui.painter()
                            .rect_filled(pill_rect, Rounding::same(13.0), pill_fill);
                        ui.painter().rect_stroke(
                            pill_rect,
                            Rounding::same(13.0),
                            Stroke::new(1.5_f32, pill_stroke),
                        );

                        // Left: colored swatch dot
                        ui.painter().circle_filled(
                            Pos2::new(pill_rect.left() + 14.0, pill_rect.center().y),
                            4.5,
                            sw_accent,
                        );
                        // Middle: theme label (strictly left-to-right, optically centered!)
                        theme::paint_galley_left_centered(
                            ui.painter(),
                            pill_rect.left() + 24.0,
                            pill_rect.center().y,
                            theme_galley,
                            pal.text_primary,
                        );
                        // Right: chevron down indicator
                        let ch_rect = Rect::from_center_size(
                            Pos2::new(pill_rect.right() - 12.0, pill_rect.center().y),
                            Vec2::splat(10.0),
                        );
                        icons::paint_icon(
                            ui.painter(),
                            ch_rect,
                            Icon::ChevronDown,
                            if self.theme_menu_open {
                                pal.accent
                            } else {
                                pal.text_secondary
                            },
                        );

                        self.theme_btn_rect = Some(pill_rect);
                        if pill_resp.on_hover_text("点击选择任意主题").clicked() {
                            self.theme_menu_open = !self.theme_menu_open;
                        }
                    });
                });
            });

        if pick_folder {
            self.pick_and_open_folder(None);
        }
        if new_file {
            self.code_view.active_diff = None;
            self.editor.new_untitled();
        }
        if save_doc {
            self.save_active_document();
        }
        if run_script {
            self.run_active_python_file();
        }
        if start_debug {
            self.start_debugging_active_file();
        }
        if stop_exec {
            self.stop_active_execution();
        }
    }

    fn show_theme_dropdown(&mut self, ctx: &egui::Context) {
        if !self.theme_menu_open {
            return;
        }
        let Some(anchor) = self.theme_btn_rect else {
            self.theme_menu_open = false;
            return;
        };

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.theme_menu_open = false;
            return;
        }

        let pal = self.palette;
        let menu_w = 246.0;
        let screen = ctx.screen_rect();
        let x = (anchor.right() - menu_w).clamp(8.0, (screen.right() - menu_w - 8.0).max(8.0));
        let y = anchor.bottom() + 6.0;

        let mut picked: Option<ThemeKind> = None;

        let area_resp = egui::Area::new(Id::new("litepy_theme_dropdown_menu"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.border_strong))
                    .rounding(Rounding::same(14.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 8.0),
                        blur: 22.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 115 } else { 36 }),
                    })
                    .inner_margin(Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.set_width(menu_w - 20.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("选择喜欢的主题")
                                    .size(11.5)
                                    .strong()
                                    .color(pal.text_muted),
                            );
                        });
                        ui.add_space(6.0);

                        for kind in ThemeKind::ALL {
                            let selected = self.theme_kind == kind;
                            let (c_bg, c_acc, c_sec) = kind.swatches();
                            let row_w = ui.available_width();
                            let (row_r, row_resp) =
                                ui.allocate_exact_size(Vec2::new(row_w, 40.0), Sense::click());

                            if selected {
                                ui.painter().rect_filled(
                                    row_r,
                                    Rounding::same(10.0),
                                    pal.accent_soft,
                                );
                                ui.painter().rect_stroke(
                                    row_r,
                                    Rounding::same(10.0),
                                    Stroke::new(1.3_f32, pal.accent),
                                );
                            } else if row_resp.hovered() {
                                ui.painter().rect_filled(
                                    row_r,
                                    Rounding::same(10.0),
                                    pal.bg_hover,
                                );
                            }

                            // Cute 3-dot palette swatch (canvas + primary + secondary)
                            let sw_y = row_r.center().y;
                            let sx = row_r.left() + 14.0;
                            ui.painter().circle_filled(Pos2::new(sx, sw_y), 5.5, c_bg);
                            ui.painter().circle_stroke(
                                Pos2::new(sx, sw_y),
                                5.5,
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            ui.painter()
                                .circle_filled(Pos2::new(sx + 10.0, sw_y), 5.5, c_acc);
                            ui.painter()
                                .circle_filled(Pos2::new(sx + 20.0, sw_y), 5.5, c_sec);

                            // Theme name & mood subtitle
                            let text_x = row_r.left() + 48.0;
                            ui.painter().text(
                                Pos2::new(text_x, row_r.top() + 13.0),
                                Align2::LEFT_CENTER,
                                kind.label(),
                                FontId::proportional(12.5),
                                if selected {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                },
                            );
                            ui.painter().text(
                                Pos2::new(text_x, row_r.bottom() - 11.0),
                                Align2::LEFT_CENTER,
                                kind.subtitle(),
                                FontId::proportional(10.5),
                                pal.text_muted,
                            );

                            // Active checkmark badge
                            if selected {
                                let ck_center = Pos2::new(row_r.right() - 16.0, row_r.center().y);
                                ui.painter().circle_filled(ck_center, 8.0, pal.accent);
                                ui.painter().add(egui::Shape::line(
                                    vec![
                                        Pos2::new(ck_center.x - 3.5, ck_center.y),
                                        Pos2::new(ck_center.x - 1.0, ck_center.y + 2.8),
                                        Pos2::new(ck_center.x + 3.8, ck_center.y - 2.6),
                                    ],
                                    Stroke::new(1.8_f32, Color32::WHITE),
                                ));
                            }

                            if row_resp.clicked() {
                                picked = Some(kind);
                            }
                            ui.add_space(3.0);
                        }
                    });
            });

        if let Some(kind) = picked {
            self.set_theme_kind(ctx, kind);
            self.theme_menu_open = false;
            return;
        }

        // Click outside dropdown & trigger button closes it
        if ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                let inside_menu = area_resp.response.rect.contains(pos);
                let inside_btn = anchor.contains(pos);
                if !inside_menu && !inside_btn {
                    self.theme_menu_open = false;
                }
            }
        }
    }

    fn show_folder_context_menu(&mut self, ctx: &egui::Context) {
        if !self.folder_menu_open {
            return;
        }
        let Some(anchor) = self.folder_btn_rect else {
            self.folder_menu_open = false;
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.folder_menu_open = false;
            return;
        }

        let pal = self.palette;
        let menu_w = 198.0;
        let x = anchor.left().clamp(8.0, (ctx.screen_rect().right() - menu_w - 8.0).max(8.0));
        let y = anchor.bottom() + 6.0;

        let mut picked_behavior: Option<OpenFolderBehavior> = None;

        let area_resp = egui::Area::new(Id::new("litepy_folder_pill_menu"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.border_strong))
                    .rounding(Rounding::same(14.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 8.0),
                        blur: 22.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 120 } else { 36 }),
                    })
                    .inner_margin(Margin::same(6.0))
                    .show(ui, |ui| {
                        ui.set_width(menu_w - 12.0);
                        ui.spacing_mut().item_spacing.y = 2.0;

                        for (label, beh) in [
                            ("打开文件夹（当前会话）", OpenFolderBehavior::CurrentWindow),
                            ("在新会话中打开文件夹", OpenFolderBehavior::NewWindow),
                        ] {
                            let (rr, r_resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 28.0),
                                Sense::click(),
                            );
                            if r_resp.hovered() {
                                ui.painter()
                                    .rect_filled(rr, Rounding::same(8.0), pal.bg_hover);
                            }
                            let fg = if r_resp.hovered() {
                                pal.accent
                            } else {
                                pal.text_primary
                            };
                            let g = ui.fonts(|f| {
                                f.layout_no_wrap(label.to_string(), FontId::proportional(12.0), fg)
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                rr.left() + 10.0,
                                rr.center().y,
                                g,
                                fg,
                            );
                            if r_resp.clicked() {
                                picked_behavior = Some(beh);
                            }
                        }
                    });
            });

        if let Some(beh) = picked_behavior {
            self.folder_menu_open = false;
            self.pick_and_open_folder(Some(beh));
            return;
        }

        if ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                if !area_resp.response.rect.contains(pos) && !anchor.contains(pos) {
                    self.folder_menu_open = false;
                }
            }
        }
    }

    fn show_open_folder_choice_modal(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.pending_open_folder.clone() else {
            return;
        };

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pending_open_folder = None;
            return;
        }

        let pal = self.palette;
        let mood = self.current_mascot_mood();
        let screen = ctx.screen_rect();

        let mut backdrop_clicked_pos: Option<Pos2> = None;
        egui::Area::new(Id::new("litepy_open_folder_backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    bg_r,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 105 } else { 78 }),
                );
                if bg_resp.clicked() {
                    backdrop_clicked_pos = bg_resp.interact_pointer_pos();
                }
            });

        let mut choice: Option<Option<OpenFolderBehavior>> = None;
        let modal_w = 430.0_f32.min(screen.width() - 32.0).max(320.0);

        let area_resp = egui::Area::new(Id::new("litepy_open_folder_modal"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let card = egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.border_strong))
                    .rounding(Rounding::same(18.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 12.0),
                        blur: 30.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 140 } else { 48 }),
                    })
                    .inner_margin(Margin::same(20.0))
                    .show(ui, |ui| {
                        ui.set_width(modal_w - 40.0);
                        ui.spacing_mut().item_spacing.y = 12.0;

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let (br, _) =
                                ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                            ui.painter().rect_filled(
                                br,
                                Rounding::same(11.0),
                                pal.folder_soft,
                            );
                            icons::draw_chibi_mascot(ui.painter(), br.shrink(4.0), mood, &pal);

                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new("如何打开此文件夹？")
                                        .size(15.5)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                ui.label(
                                    RichText::new("可选择在当前窗口切换，或另开一个新会话窗口")
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                            });
                        });

                        // Folder path badge
                        egui::Frame::none()
                            .fill(pal.bg_rail)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (ir, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    icons::paint_icon(
                                        ui.painter(),
                                        ir,
                                        Icon::FolderOpen,
                                        pal.folder,
                                    );
                                    ui.label(
                                        RichText::new(folder.display().to_string())
                                            .monospace()
                                            .size(11.5)
                                            .color(pal.text_primary),
                                    );
                                });
                            });

                        // 3 crisp pill buttons
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let avail = ui.available_width();
                            let cancel_w = 72.0;
                            let btn_w = ((avail - cancel_w - 16.0) * 0.5).max(100.0);

                            // Primary: 当前会话打开
                            let (r1, resp1) =
                                ui.allocate_exact_size(Vec2::new(btn_w, 34.0), Sense::click());
                            ui.painter().rect_filled(
                                r1,
                                Rounding::same(11.0),
                                if resp1.hovered() {
                                    pal.accent.gamma_multiply(0.92)
                                } else {
                                    pal.accent
                                },
                            );
                            let g1 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "当前会话打开".to_string(),
                                    FontId::proportional(12.0),
                                    Color32::WHITE,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                r1.center(),
                                g1,
                                Color32::WHITE,
                            );
                            if resp1.clicked() {
                                choice = Some(Some(OpenFolderBehavior::CurrentWindow));
                            }

                            // Secondary: 新会话打开
                            let (r2, resp2) =
                                ui.allocate_exact_size(Vec2::new(btn_w, 34.0), Sense::click());
                            ui.painter().rect_filled(
                                r2,
                                Rounding::same(11.0),
                                if resp2.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.secondary_soft
                                },
                            );
                            ui.painter().rect_stroke(
                                r2,
                                Rounding::same(11.0),
                                Stroke::new(1.2_f32, pal.secondary.gamma_multiply(0.55)),
                            );
                            let g2 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "新会话打开".to_string(),
                                    FontId::proportional(12.0),
                                    pal.secondary,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                r2.center(),
                                g2,
                                pal.secondary,
                            );
                            if resp2.clicked() {
                                choice = Some(Some(OpenFolderBehavior::NewWindow));
                            }

                            // Cancel
                            let (r3, resp3) =
                                ui.allocate_exact_size(Vec2::new(cancel_w, 34.0), Sense::click());
                            ui.painter().rect_filled(
                                r3,
                                Rounding::same(11.0),
                                if resp3.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            ui.painter().rect_stroke(
                                r3,
                                Rounding::same(11.0),
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            let g3 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "取消".to_string(),
                                    FontId::proportional(12.0),
                                    pal.text_secondary,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                r3.center(),
                                g3,
                                pal.text_secondary,
                            );
                            if resp3.clicked() {
                                choice = Some(None);
                            }
                        });
                    });

                let cr = card.response.rect;
                let ribbon = Rect::from_min_size(
                    Pos2::new(cr.left() + 26.0, cr.top() + 3.0),
                    Vec2::new((cr.width() - 52.0).max(20.0), 3.5),
                );
                theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, &pal);
            });

        if let Some(decision) = choice {
            self.pending_open_folder = None;
            match decision {
                Some(OpenFolderBehavior::CurrentWindow) => self.open_workspace(folder),
                Some(OpenFolderBehavior::NewWindow) => self.spawn_new_session(&folder),
                _ => {}
            }
            return;
        }

        if self.pending_open_just_shown {
            self.pending_open_just_shown = false;
        } else if let Some(pos) = backdrop_clicked_pos {
            if !area_resp.response.rect.contains(pos) {
                self.pending_open_folder = None;
            }
        }
    }

    fn ensure_terminal_started(&mut self) {
        if self.terminal.is_running() {
            return;
        }
        let cwd = self
            .workspace
            .as_ref()
            .map(|w| w.root().to_path_buf())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        self.debug_panel.terminal_cwd_display = cwd.display().to_string();
        if let Err(err) = self.terminal.start(&cwd) {
            self.debug_panel.push_terminal("error", err.clone());
            self.set_toast(err);
        }
    }

    fn show_settings_window(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let mood = self.current_mascot_mood();
        let prev_python = self.settings.python_path.clone();
        let prev_git = self.settings.git_path.clone();
        let outcome = settings_modal::show(
            ctx,
            &mut self.settings_modal,
            &mut self.settings,
            &mut self.reopen_last_folder,
            &mut self.open_folder_behavior,
            self.detected_venv.as_deref(),
            self.theme_kind,
            &pal,
            mood,
        );
        if let Some(next_theme) = outcome.next_theme {
            self.set_theme_kind(ctx, next_theme);
        }
        if let Some(next_syntax) = outcome.next_syntax_theme {
            self.highlighter.set_theme(&next_syntax);
            self.save_persisted_config();
        }
        if self.settings.python_path != prev_python {
            self.intel.set_python_path(&self.settings.python_path);
        }
        if self.settings.git_path != prev_git {
            set_git_executable(&self.settings.git_path);
            if let Some(root) = self.git_repo_root() {
                self.git_worker.request_snapshot(root);
            }
        }
        if outcome.config_changed {
            self.save_persisted_config();
        }
    }

    fn handle_sidebar_action(&mut self, action: SidebarAction) {
        match action {
            SidebarAction::OpenFolder => {
                self.pick_and_open_folder(None);
            }
            SidebarAction::RefreshTree => {
                let mut refreshed_root = None;
                let mut refresh_err = None;
                if let Some(ws) = &mut self.workspace {
                    if let Err(err) = ws.refresh() {
                        refresh_err = Some(err);
                    }
                    refreshed_root = Some(ws.root().to_path_buf());
                }
                if let Some(err) = refresh_err {
                    self.set_toast(err);
                }
                if let Some(root) = refreshed_root {
                    self.detected_venv = detect_workspace_python(&root);
                    self.intel.index_workspace(&root);
                }
                if let Some(root) = self.git_repo_root() {
                    self.git_worker.request_snapshot(root);
                }
            }
            SidebarAction::ExpandDir(dir) => {
                if let Some(ws) = &mut self.workspace {
                    if let Err(err) = ws.ensure_loaded(&dir) {
                        self.set_toast(err);
                    }
                }
            }
            SidebarAction::OpenFile(path) => {
                self.open_file_at(path, None);
            }
            SidebarAction::OpenFileAtLine { path, line } => {
                self.open_file_at(path, Some(line));
            }
            SidebarAction::RunSearch {
                query,
                case_sensitive,
            } => {
                if let Some(ws) = &self.workspace {
                    self.sidebar.search_results = ws.search_text(&query, case_sensitive, 300);
                    self.sidebar.has_searched = true;
                }
            }
            SidebarAction::Git(git_action) => self.handle_git_action(git_action),
        }
    }

    fn reload_open_tabs_from_disk(&mut self) {
        for tab in &mut self.editor.tabs {
            if let Some(path) = tab.path.clone() {
                if path.is_file() && tab.reload().is_ok() {
                    self.intel.update_buffer(&path, &tab.content);
                }
            }
        }
        if let Some(ws) = &mut self.workspace {
            let _ = ws.refresh();
            let root = ws.root().to_path_buf();
            self.intel.index_workspace(&root);
        }
    }

    fn handle_git_action(&mut self, action: GitPanelAction) {
        let Some(root) = self.git_repo_root() else {
            return;
        };
        match action {
            GitPanelAction::Refresh => {
                self.sidebar.git.busy_label = "刷新中…".to_string();
                self.git_worker.request_snapshot(root);
            }
            GitPanelAction::PullKeepLocal => {
                let _ = self.editor.save_all();
                self.sidebar.git.busy_label = "安全拉取中…".to_string();
                self.git_worker.request_pull_keep_local(root);
            }
            GitPanelAction::Push => {
                self.sidebar.git.busy_label = "推送中…".to_string();
                self.git_worker.request_push(root);
            }
            GitPanelAction::StashSave => {
                let _ = self.editor.save_all();
                self.sidebar.git.busy_label = "储藏中…".to_string();
                self.git_worker.request_stash_save(root, None);
            }
            GitPanelAction::StashPop(stash_ref) => {
                self.sidebar.git.busy_label = "恢复储藏中…".to_string();
                self.git_worker.request_stash_pop(root, stash_ref);
            }
            GitPanelAction::StashDrop(stash_ref) => {
                self.sidebar.git.busy_label = "删除储藏中…".to_string();
                self.git_worker.request_stash_drop(root, stash_ref);
            }
            GitPanelAction::SetRemoteUrl { remote_name, url } => {
                self.sidebar.git.busy_label = "更新远端地址…".to_string();
                self.git_worker
                    .request_set_remote_url(root, remote_name, url);
            }
            GitPanelAction::Commit(msg) => {
                self.sidebar.git.busy_label = "提交中…".to_string();
                self.git_worker.request_commit(root, msg);
            }
            GitPanelAction::StageAll => {
                self.sidebar.git.busy_label = "暂存中…".to_string();
                self.git_worker.request_stage_all(root);
            }
            GitPanelAction::StageFile(path) => {
                self.sidebar.git.busy_label = "暂存中…".to_string();
                self.git_worker.request_stage_file(root, path);
            }
            GitPanelAction::UnstageFile(path) => {
                self.sidebar.git.busy_label = "取消暂存…".to_string();
                self.git_worker.request_unstage_file(root, path);
            }
            GitPanelAction::DiscardFile(path) => {
                self.sidebar.git.busy_label = "还原中…".to_string();
                self.git_worker.request_discard_file(root, path);
            }
            GitPanelAction::OpenDiff { path, staged } => {
                self.sidebar.git.busy_label = "加载差异…".to_string();
                self.git_worker.request_diff(root, path, staged);
            }
        }
    }

    fn handle_code_view_action(&mut self, ctx: &egui::Context, action: CodeViewAction) {
        match action {
            CodeViewAction::SelectTab(idx) => {
                self.code_view.active_diff = None;
                if idx < self.editor.tabs.len() {
                    self.editor.active_tab = Some(idx);
                }
            }
            CodeViewAction::CloseTab(idx) => {
                self.editor.close_tab(idx);
            }
            CodeViewAction::CloseOtherTabs(idx) => {
                self.editor.close_other_tabs(idx);
                self.set_toast("已关闭其他标签页");
            }
            CodeViewAction::CloseTabsToRight(idx) => {
                self.editor.close_tabs_to_right(idx);
                self.set_toast("已关闭右侧标签页");
            }
            CodeViewAction::CloseAllTabs => {
                self.editor.close_all_tabs();
                self.set_toast("已关闭全部标签页");
            }
            CodeViewAction::CopyTabPath(idx) => {
                if let Some(path) = self.editor.tabs.get(idx).and_then(|t| t.path.as_ref()) {
                    ctx.copy_text(path.to_string_lossy().into_owned());
                    self.set_toast("已复制文件路径");
                }
            }
            CodeViewAction::CloseDiff => {
                self.code_view.active_diff = None;
            }
            CodeViewAction::ToggleBreakpoint { file, line } => {
                self.editor.toggle_breakpoint(&file, line);
                if self.is_debug_active() {
                    let lines = self.editor.breakpoints_for_file(&file);
                    self.debug.set_breakpoints(&file, &lines);
                }
            }
            CodeViewAction::JumpToDefinition(loc) => {
                self.jump_to_definition(loc);
            }
            CodeViewAction::BufferEdited { file, tab_idx } => {
                if let Some(path) = file {
                    if let Some(tab) = self.editor.tabs.get(tab_idx) {
                        self.intel.update_buffer(&path, &tab.content);
                    }
                }
            }
            CodeViewAction::SaveActive => {
                self.save_active_document();
            }
            CodeViewAction::OpenFolder => {
                self.pick_and_open_folder(None);
            }
            CodeViewAction::NewFile => {
                self.code_view.active_diff = None;
                self.editor.new_untitled();
            }
        }
    }

    fn handle_debug_panel_action(&mut self, action: DebugPanelAction) {
        match action {
            DebugPanelAction::Evaluate(expr) => {
                let frame_id = self.debug_panel.selected_frame_id;
                self.debug.evaluate(&expr, frame_id);
            }
            DebugPanelAction::SelectFrame(frame_id) => {
                if !self.debug_panel.scopes_by_frame.contains_key(&frame_id) {
                    self.debug.request_scopes(frame_id);
                }
            }
            DebugPanelAction::RequestVariables(var_ref) => {
                self.debug.request_variables(var_ref);
            }
            DebugPanelAction::JumpToLocation { file, line } => {
                self.open_file_at(file, Some(line));
            }
            DebugPanelAction::RemoveBreakpoint { file, line } => {
                self.editor.remove_breakpoint(&file, line);
                if self.is_debug_active() {
                    let lines = self.editor.breakpoints_for_file(&file);
                    self.debug.set_breakpoints(&file, &lines);
                }
            }
            DebugPanelAction::ClearConsole => {
                self.debug_panel.console_lines.clear();
            }
            DebugPanelAction::SwitchToTerminal => {
                self.ensure_terminal_started();
            }
            DebugPanelAction::RunTerminalCommand(cmd) => {
                self.ensure_terminal_started();
                let cwd_tag = self
                    .terminal
                    .cwd()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| self.terminal.cwd().display().to_string());
                self.debug_panel
                    .push_terminal("prompt", format!("PS {}> {}", cwd_tag, cmd));
                if let Err(err) = self.terminal.send_command(&cmd) {
                    self.debug_panel.push_terminal("error", err);
                }
            }
            DebugPanelAction::ClearTerminal => {
                self.debug_panel.terminal_lines.clear();
            }
            DebugPanelAction::RestartTerminal => {
                let cwd = self
                    .workspace
                    .as_ref()
                    .map(|w| w.root().to_path_buf())
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_else(|| PathBuf::from("."));
                self.debug_panel.terminal_lines.clear();
                match self.terminal.restart(&cwd) {
                    Ok(()) => {
                        self.debug_panel.terminal_cwd_display = cwd.display().to_string();
                        self.debug_panel
                            .push_terminal("system", format!("[已重启终端: {}]", cwd.display()));
                    }
                    Err(err) => {
                        self.debug_panel.push_terminal("error", err);
                    }
                }
            }
            DebugPanelAction::ClosePanel => {
                self.debug_panel.visible = false;
            }
        }
    }
}

impl eframe::App for LitePyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background_events();
        self.handle_global_shortcuts(ctx);

        if self.last_mem_refresh.elapsed() >= Duration::from_secs(1) {
            self.memory_mb = current_process_memory_mb();
            self.last_mem_refresh = Instant::now();
        }

        if let Some((_, ts)) = &self.status_toast {
            if ts.elapsed() >= Duration::from_secs(4) {
                self.status_toast = None;
            }
        }

        let pal = self.palette;
        let mood = self.current_mascot_mood();

        // 1. Q-Style 44px Top Header Bar
        self.show_top_toolbar(ctx);

        // 2. Cute 28px Status Bar with live chibi mascot
        let (cursor_line, cursor_col) = self
            .editor
            .active_doc()
            .map(|d| (d.cursor_line, d.cursor_col))
            .unwrap_or((1, 1));
        let status_msg = self.status_toast.as_ref().map(|(m, _)| m.as_str());
        let mut status_action = None;

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(32.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_status_bar)
                    .inner_margin(Margin::symmetric(12.0, 0.0)),
            )
            .show(ctx, |ui| {
                let info = StatusBarInfo {
                    git_snapshot: &self.git_snapshot,
                    debug_state: self.debug.state(),
                    script_running: self.runner.is_running(),
                    mascot_mood: mood,
                    cursor_line,
                    cursor_col,
                    active_file_encoding: "UTF-8",
                    python_path: &self.settings.python_path,
                    memory_mb: self.memory_mb,
                    status_message: status_msg,
                };
                status_action = status_bar::show(ui, &info, &pal);
            });

        if let Some(act) = status_action {
            match act {
                StatusBarAction::OpenGitSidebar => {
                    self.sidebar.visible = true;
                    self.sidebar.active_tab = SidebarTab::Git;
                    if let Some(root) = self.git_repo_root() {
                        self.git_worker.request_snapshot(root);
                    }
                }
                StatusBarAction::ToggleDebugPanel => {
                    self.debug_panel.visible = !self.debug_panel.visible;
                }
                StatusBarAction::OpenSettings => {
                    self.settings_modal.open = true;
                    self.settings_modal.just_opened = true;
                    self.theme_menu_open = false;
                }
            }
        }

        // 3. 48px Q-Style Activity Rail
        let git_dirty_count = self.git_snapshot.entries.len();
        egui::SidePanel::left("activity_rail")
            .exact_width(48.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(theme::panel_frame(pal.bg_rail))
            .show(ctx, |ui| {
                sidebar::show_activity_rail(ui, &mut self.sidebar, git_dirty_count, &pal);
            });

        // 4. Resizable Sidebar
        let mut sidebar_action = None;
        if self.sidebar.visible {
            let active_file = self.editor.active_doc().and_then(|d| d.path.as_deref());
            egui::SidePanel::left("left_sidebar")
                .default_width(256.0)
                .min_width(190.0)
                .max_width(480.0)
                .resizable(true)
                .show_separator_line(false)
                .frame(theme::panel_frame(pal.bg_panel))
                .show(ctx, |ui| {
                    sidebar_action = sidebar::show_sidebar_content(
                        ui,
                        &mut self.sidebar,
                        self.workspace.as_ref(),
                        active_file,
                        &self.git_snapshot,
                        &pal,
                    );
                });
        }
        if let Some(act) = sidebar_action {
            self.handle_sidebar_action(act);
        }

        // 5. Collapsible Debug Panel
        let mut debug_actions = Vec::new();
        if self.debug_panel.visible {
            let breakpoints = self.editor.all_breakpoints();
            let dbg_state = self.debug.state().clone();
            egui::TopBottomPanel::bottom("debug_panel")
                .resizable(true)
                .default_height(210.0)
                .min_height(150.0)
                .max_height(460.0)
                .show_separator_line(false)
                .frame(theme::panel_frame(pal.bg_panel))
                .show(ctx, |ui| {
                    debug_actions = debug_panel::show(
                        ui,
                        &mut self.debug_panel,
                        &dbg_state,
                        &breakpoints,
                        &pal,
                    );
                });
        }
        for act in debug_actions {
            self.handle_debug_panel_action(act);
        }

        // 6. Central Editor Area
        let dbg_state = self.debug.state().clone();
        let modals_blocking_hover = self.settings_modal.open
            || self.theme_menu_open
            || self.folder_menu_open
            || self.pending_open_folder.is_some();
        let mut code_actions = Vec::new();
        egui::CentralPanel::default()
            .frame(theme::panel_frame(pal.bg_editor))
            .show(ctx, |ui| {
                code_actions = code_view::show(
                    ui,
                    &mut self.editor,
                    &self.highlighter,
                    &mut self.intel,
                    &dbg_state,
                    self.settings.font_size,
                    self.settings.tab_size,
                    modals_blocking_hover,
                    &mut self.code_view,
                    &pal,
                );
            });
        for act in code_actions {
            self.handle_code_view_action(ctx, act);
        }

        // 7. Floating Popups & Modals (Folder menu, Theme dropdown, Open Folder choice, Settings)
        self.show_folder_context_menu(ctx);
        self.show_theme_dropdown(ctx);
        self.show_open_folder_choice_modal(ctx);
        self.show_settings_window(ctx);

        if self.runner.is_running()
            || (self.terminal.is_running()
                && self.debug_panel.visible
                && self.debug_panel.active_tab == DebugPanelTab::Terminal)
        {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if self.is_debug_active() || self.git_worker.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.terminal.is_running() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}
