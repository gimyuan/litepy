use eframe::egui::{
    self, Align2, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, PersistedConfig};
use crate::dap::{
    detect_workspace_python, format_code_with_tool, split_run_args, DebugController, RunEvent,
    ScriptRunner,
};
use crate::editor::{normalize_path, DocumentTab, EditorState, SyntaxHighlighter};
use crate::git::{set_git_executable, GitTaskResult, GitWorker};
use crate::intel::{CodeIntel, SyntaxChecker};
use crate::terminal::{EmbeddedTerminal, TerminalEvent};
use crate::types::{
    current_process_memory_mb, AppSettings, DebugEvent, DebugState, DefinitionLocation, Diagnostic,
    DiagnosticSeverity, GitBlameInfo, GitRepoSnapshot, GutterDiffKind, LineEnding,
    OpenFolderBehavior,
};
use crate::ui::code_view::{self, CodeViewAction, CodeViewState, DiffView};
use crate::ui::debug_panel::{
    self, DebugPanelAction, DebugPanelState, DebugPanelTab, WatchEntry,
};
use crate::ui::git_panel::GitPanelAction;
use crate::ui::icons::{self, Icon, MascotMood};
use crate::ui::quick_open::{
    self, CommandPaletteState, GoToLineState, PaletteCommand, QuickOpenState, SymbolOutlineState,
};
use crate::ui::settings_modal::{self, SettingsModalState};
use crate::ui::sidebar::{self, SidebarAction, SidebarState, SidebarTab};
use crate::ui::status_bar::{self, StatusBarAction, StatusBarInfo};
use crate::ui::theme::{self, ThemeKind, ThemePalette};
use crate::workspace::{SearchOptions, SearchWorker, Workspace};

#[derive(Debug, Clone)]
enum FileOpDialog {
    CreateFile { parent_dir: PathBuf, input: String },
    CreateFolder { parent_dir: PathBuf, input: String },
    Rename { path: PathBuf, input: String },
    Delete { path: PathBuf, is_dir: bool },
}

#[derive(Debug, Clone)]
enum PendingCloseAction {
    Tab(usize),
    OtherTabs(usize),
    TabsToRight(usize),
    AllTabs,
    Window,
}

#[derive(Debug, Clone)]
struct ConditionalBpEditor {
    file: PathBuf,
    line: usize,
    pos: Pos2,
    input: String,
    focus_next: bool,
    just_opened: bool,
}

#[derive(Debug, Clone)]
struct RenameSymbolDialog {
    old_name: String,
    input: String,
    focus_next: bool,
    just_opened: bool,
}

pub struct LitePyApp {
    settings: AppSettings,
    reopen_last_folder: bool,
    open_folder_behavior: OpenFolderBehavior,
    last_folder: Option<PathBuf>,
    recent_folders: Vec<PathBuf>,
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
    quick_open: QuickOpenState,
    goto_line: GoToLineState,
    command_palette: CommandPaletteState,
    symbol_outline: SymbolOutlineState,
    syntax_checker: SyntaxChecker,
    diagnostics_by_file: HashMap<PathBuf, Vec<Diagnostic>>,
    pending_diag_check: Option<(PathBuf, Instant)>,
    gutter_diffs: HashMap<PathBuf, BTreeMap<usize, GutterDiffKind>>,
    blame_cache: HashMap<(PathBuf, usize), Option<GitBlameInfo>>,
    last_blame_cursor: Option<(PathBuf, usize)>,
    pending_blame_check: Option<(PathBuf, usize, Instant)>,
    search_worker: SearchWorker,
    rename_symbol_dialog: Option<RenameSymbolDialog>,
    file_op_dialog: Option<FileOpDialog>,
    file_op_focus_next: bool,
    file_op_just_opened: bool,
    pending_close: Option<PendingCloseAction>,
    pending_close_just_opened: bool,
    allow_window_close: bool,
    cond_bp_editor: Option<ConditionalBpEditor>,
    word_wrap: bool,
    sidebar_width: f32,
    window_width: f32,
    window_height: f32,
    layout_dirty_since: Option<Instant>,
    last_external_check: Instant,
    was_window_focused: bool,
    dismissed_external_mtimes: HashMap<PathBuf, SystemTime>,

    memory_mb: f64,
    last_mem_refresh: Instant,
    status_toast: Option<(String, Instant)>,
}

impl LitePyApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_dir: Option<PathBuf>) -> Self {
        crate::fonts::configure_fonts(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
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
            font_size: cfg.font_size.clamp(10.0, 28.0),
            tab_size: match cfg.tab_size {
                2 | 4 | 8 => cfg.tab_size,
                _ => 4,
            },
            run_args: cfg.run_args,
            load_dotenv: cfg.load_dotenv,
            trim_trailing_whitespace: cfg.trim_trailing_whitespace,
            show_indent_guides: cfg.show_indent_guides,
            show_git_blame: cfg.show_git_blame,
        };

        set_git_executable(&settings.git_path);

        let settings_modal = SettingsModalState {
            selected_syntax_theme: Some(syntax_name),
            ..Default::default()
        };

        let saved_last_folder = cfg.last_folder.clone();
        let saved_recent_folders = cfg.recent_folders.clone();
        let saved_open_tabs = cfg.last_open_tabs.clone();
        let saved_active_tab = cfg.last_active_tab.clone();
        let reopen_last = cfg.reopen_last_folder;
        let saved_word_wrap = cfg.word_wrap;
        let saved_sidebar_width = cfg.sidebar_width.clamp(190.0, 480.0);
        let saved_window_width = cfg.window_width.clamp(900.0, 3840.0);
        let saved_window_height = cfg.window_height.clamp(600.0, 2160.0);
        let saved_bottom_panel_visible = cfg.bottom_panel_visible;

        let mut intel = CodeIntel::new();
        intel.set_python_path(&settings.python_path);

        let debug_panel = DebugPanelState {
            visible: saved_bottom_panel_visible,
            ..Default::default()
        };

        let mut app = Self {
            settings,
            reopen_last_folder: reopen_last,
            open_folder_behavior: cfg.open_folder_behavior,
            last_folder: saved_last_folder.clone(),
            recent_folders: saved_recent_folders,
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
            debug_panel,
            quick_open: QuickOpenState::default(),
            goto_line: GoToLineState::default(),
            command_palette: CommandPaletteState::default(),
            symbol_outline: SymbolOutlineState::default(),
            syntax_checker: SyntaxChecker::new(),
            diagnostics_by_file: HashMap::new(),
            pending_diag_check: None,
            gutter_diffs: HashMap::new(),
            blame_cache: HashMap::new(),
            last_blame_cursor: None,
            pending_blame_check: None,
            search_worker: SearchWorker::new(),
            rename_symbol_dialog: None,
            file_op_dialog: None,
            file_op_focus_next: false,
            file_op_just_opened: false,
            pending_close: None,
            pending_close_just_opened: false,
            allow_window_close: false,
            cond_bp_editor: None,
            word_wrap: saved_word_wrap,
            sidebar_width: saved_sidebar_width,
            window_width: saved_window_width,
            window_height: saved_window_height,
            layout_dirty_since: None,
            last_external_check: Instant::now(),
            was_window_focused: true,
            dismissed_external_mtimes: HashMap::new(),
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
                    if let Some(p) = doc.path.clone() {
                        let content = doc.content.clone();
                        app.intel.update_buffer(&p, &content);
                        app.trigger_syntax_check_now(&p, &content);
                        app.request_gutter_diff_for(&p);
                    }
                }
                app.save_persisted_config();
            }
        } else if !force_empty && reopen_last {
            if let Some(dir) = saved_last_folder {
                if dir.is_dir() {
                    app.open_workspace(dir);
                    // Restore previously open tabs from last session
                    for tab_path in saved_open_tabs {
                        if tab_path.is_file() && app.editor.open_file(tab_path).is_ok() {
                            if let Some(doc) = app.editor.active_doc() {
                                if let Some(p) = &doc.path {
                                    app.intel.update_buffer(p, &doc.content);
                                }
                            }
                        }
                    }
                    if let Some(active_p) = saved_active_tab {
                        if active_p.is_file() {
                            let _ = app.editor.open_file(active_p);
                        }
                    }
                    if let Some(doc) = app.editor.active_doc() {
                        if let Some(p) = doc.path.clone() {
                            let content = doc.content.clone();
                            app.trigger_syntax_check_now(&p, &content);
                            app.request_gutter_diff_for(&p);
                        }
                    }
                    app.save_persisted_config();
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
        let last_open_tabs: Vec<PathBuf> = self
            .editor
            .tabs
            .iter()
            .filter_map(|t| t.path.clone())
            .collect();
        let last_active_tab = self.editor.active_doc().and_then(|d| d.path.clone());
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
            run_args: self.settings.run_args.clone(),
            load_dotenv: self.settings.load_dotenv,
            trim_trailing_whitespace: self.settings.trim_trailing_whitespace,
            show_indent_guides: self.settings.show_indent_guides,
            show_git_blame: self.settings.show_git_blame,
            last_open_tabs,
            last_active_tab,
            recent_folders: self.recent_folders.clone(),
            word_wrap: self.word_wrap,
            window_width: self.window_width,
            window_height: self.window_height,
            sidebar_width: self.sidebar_width,
            bottom_panel_visible: self.debug_panel.visible,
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

    fn open_folder_with_behavior(
        &mut self,
        folder: PathBuf,
        override_behavior: Option<OpenFolderBehavior>,
    ) {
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

    fn pick_and_open_folder(&mut self, override_behavior: Option<OpenFolderBehavior>) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        self.open_folder_with_behavior(folder, override_behavior);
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

    fn is_python_file(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("py") || e.eq_ignore_ascii_case("pyi"))
    }

    fn trigger_syntax_check_now(&mut self, path: &Path, content: &str) {
        if Self::is_python_file(path) {
            let norm = normalize_path(path);
            self.syntax_checker.request_check(
                &self.settings.python_path,
                norm,
                content.to_string(),
            );
        }
    }

    fn schedule_syntax_check(&mut self, path: &Path) {
        if Self::is_python_file(path) {
            self.pending_diag_check = Some((normalize_path(path), Instant::now()));
        }
    }

    fn request_gutter_diff_for(&self, path: &Path) {
        if let Some(root) = self.git_repo_root() {
            self.git_worker
                .request_gutter_diff(root, normalize_path(path));
        }
    }

    fn request_gutter_diff_for_active(&self) {
        if let Some(path) = self.editor.active_doc().and_then(|d| d.path.as_deref()) {
            self.request_gutter_diff_for(path);
        }
    }

    fn evaluate_all_watches(&mut self) {
        if !matches!(self.debug.state(), DebugState::Paused { .. }) {
            return;
        }
        let frame_id = self
            .debug_panel
            .selected_frame_id
            .or_else(|| self.debug_panel.stack_frames.first().map(|f| f.id));
        let exprs: Vec<String> = self
            .debug_panel
            .watches
            .iter()
            .map(|w| w.expression.clone())
            .collect();
        for expr in exprs {
            self.debug.evaluate(&expr, frame_id);
        }
    }

    fn open_workspace(&mut self, dir: PathBuf) {
        match Workspace::open_folder(dir.clone()) {
            Ok(ws) => {
                let root = ws.root().to_path_buf();
                self.workspace = Some(ws);
                self.detected_venv = detect_workspace_python(&root);
                self.intel.start_background_index(root.clone());
                self.terminal.set_working_dir(&root);
                self.debug_panel.terminal_cwd_display = root.display().to_string();
                self.last_folder = Some(root.clone());
                config::record_recent_folder(&mut self.recent_folders, root.clone(), 8);
                self.save_persisted_config();
                self.blame_cache.clear();
                self.gutter_diffs.clear();
                self.sidebar.expanded_dirs.clear();
                self.sidebar.search_results.clear();
                self.sidebar.has_searched = false;
                self.sidebar.search_header_label = None;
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
                if let Some((p, content)) = self
                    .editor
                    .tabs
                    .get(idx)
                    .and_then(|t| t.path.clone().map(|p| (p, t.content.clone())))
                {
                    self.intel.update_buffer(&p, &content);
                    self.trigger_syntax_check_now(&p, &content);
                    self.request_gutter_diff_for(&p);
                }
                if let Some(l) = line {
                    let target = l.max(1);
                    let col = col_0based.unwrap_or(0);
                    let char_idx = self.editor.tabs[idx].char_index_for_line(target) + col;
                    self.code_view.pending_scroll_to_line = Some(target);
                    self.code_view.pending_cursor_char_idx = Some(char_idx);
                }
                self.save_persisted_config();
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
        let trim_ws = self.settings.trim_trailing_whitespace;
        let Some(doc) = self.editor.active_doc_mut() else {
            return;
        };
        if trim_ws {
            doc.trim_trailing_whitespace();
        }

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
                self.pending_diag_check = None;
                if let Some((p, content)) = self
                    .editor
                    .active_doc()
                    .and_then(|d| d.path.clone().map(|p| (p, d.content.clone())))
                {
                    let norm = normalize_path(&p);
                    self.dismissed_external_mtimes.remove(&p);
                    self.blame_cache.retain(|(bp, _), _| bp != &norm);
                    self.last_blame_cursor = None;
                    self.intel.update_buffer(&p, &content);
                    self.trigger_syntax_check_now(&p, &content);
                    self.request_gutter_diff_for(&p);
                }
                self.save_persisted_config();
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

        let parsed_args = split_run_args(&self.settings.run_args);
        if let Err(err) = self.runner.start_python(
            &self.settings.python_path,
            &script_path,
            &cwd,
            &parsed_args,
            self.settings.load_dotenv,
        ) {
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

        let parsed_args = split_run_args(&self.settings.run_args);
        if let Err(err) = self.debug.start_python(
            &self.settings.python_path,
            &script_path,
            &cwd,
            &breakpoints,
            self.stop_on_entry,
            &parsed_args,
            self.settings.load_dotenv,
        ) {
            self.had_recent_error = true;
            self.debug_panel.push_console("error", err.clone());
            self.set_toast(err);
        }
    }

    fn poll_background_events(&mut self) {
        self.intel.poll_background_index();

        if let Some(results) = self.search_worker.poll_results() {
            self.sidebar.search_results = results;
            self.sidebar.has_searched = true;
            self.sidebar.search_header_label = None;
        }
        self.sidebar.search_in_progress = self.search_worker.is_searching();

        if let Some((path, since)) = self.pending_diag_check.clone() {
            if since.elapsed() >= Duration::from_millis(450) {
                self.pending_diag_check = None;
                let content = self
                    .editor
                    .tabs
                    .iter()
                    .find(|t| t.path.as_deref().map(normalize_path) == Some(path.clone()))
                    .map(|t| t.content.clone());
                if let Some(c) = content {
                    self.trigger_syntax_check_now(&path, &c);
                }
            }
        }
        if let Some((file, diags)) = self.syntax_checker.poll_results() {
            let norm = normalize_path(&file);
            if diags.is_empty() {
                self.diagnostics_by_file.remove(&norm);
            } else {
                self.diagnostics_by_file.insert(norm, diags);
            }
        }

        if let Some((path, line, since)) = self.pending_blame_check.clone() {
            if since.elapsed() >= Duration::from_millis(250) {
                self.pending_blame_check = None;
                if self.settings.show_git_blame && self.git_snapshot.is_repo {
                    if let Some(root) = self.git_repo_root() {
                        self.git_worker.request_blame_line(root, path, line);
                    }
                }
            }
        }

        for res in self.git_worker.poll_results() {
            match res {
                GitTaskResult::Snapshot(snap) => {
                    self.git_snapshot = snap;
                    self.blame_cache.clear();
                    self.last_blame_cursor = None;
                    self.request_gutter_diff_for_active();
                }
                GitTaskResult::GutterDiff { path, marks } => {
                    let norm = normalize_path(&path);
                    if marks.is_empty() {
                        self.gutter_diffs.remove(&norm);
                    } else {
                        self.gutter_diffs.insert(norm, marks);
                    }
                }
                GitTaskResult::BlameLine { path, line, info } => {
                    let norm = normalize_path(&path);
                    if self.blame_cache.len() > 256 {
                        self.blame_cache.clear();
                    }
                    self.blame_cache.insert((norm, line), info);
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
                        "pull"
                            | "pull_keep_local"
                            | "stash_save"
                            | "stash_pop"
                            | "discard"
                            | "checkout_branch"
                            | "create_branch"
                            | "resolve_conflict"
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
                TerminalEvent::Started { cwd, is_pty } => {
                    self.debug_panel.terminal_cwd_display = cwd.display().to_string();
                    if is_pty {
                        self.debug_panel.push_terminal(
                            "system",
                            format!("[ConPTY 终端已就绪: {}]", cwd.display()),
                        );
                    }
                }
                TerminalEvent::CwdChanged(cwd) => {
                    self.debug_panel.terminal_cwd_display = cwd.display().to_string();
                }
                TerminalEvent::Output {
                    is_stderr,
                    text,
                    spans,
                    replace_last,
                } => {
                    self.debug_panel
                        .push_terminal_ansi(is_stderr, text, spans, replace_last);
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
                    self.evaluate_all_watches();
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
                    let mut matched_watch = false;
                    for w in &mut self.debug_panel.watches {
                        if w.expression == expression {
                            w.value = Some(result.clone());
                            w.is_error = is_error;
                            matched_watch = true;
                        }
                    }
                    if !matched_watch {
                        self.debug_panel
                            .push_console("eval", format!("> {}", expression));
                        self.debug_panel.push_console(
                            if is_error { "error" } else { "eval_result" },
                            result,
                        );
                    }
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
        let (
            ctrl_f5,
            f5,
            shift_f5,
            f10,
            f11,
            shift_f11,
            f12,
            shift_f12,
            f2,
            alt_left,
            alt_right,
            ctrl_backtick,
            ctrl_p,
            ctrl_shift_p,
            ctrl_shift_o,
            ctrl_shift_f,
            shift_alt_f,
            alt_enter,
            ctrl_tab,
            ctrl_shift_tab,
            ctrl_g,
            ctrl_w,
            alt_z,
            zoom_delta,
        ) = ctx.input(|i| {
            let cf5 = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F5);
            let f5 = !i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F5);
            let sf5 = i.key_pressed(egui::Key::F5) && i.modifiers.shift;
            let f10 = i.key_pressed(egui::Key::F10);
            let f11 = i.key_pressed(egui::Key::F11) && !i.modifiers.shift;
            let sf11 = i.key_pressed(egui::Key::F11) && i.modifiers.shift;
            let f12 = i.key_pressed(egui::Key::F12) && !i.modifiers.shift;
            let sf12 = i.key_pressed(egui::Key::F12) && i.modifiers.shift;
            let f2 = !i.modifiers.ctrl && !i.modifiers.alt && i.key_pressed(egui::Key::F2);
            let al = i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft);
            let ar = i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight);
            let cb = i.modifiers.ctrl && i.key_pressed(egui::Key::Backtick);
            let cp = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::P);
            let csp = i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::P);
            let cso = i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::O);
            let csf = i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F);
            let saf = i.modifiers.alt && i.modifiers.shift && !i.modifiers.ctrl && i.key_pressed(egui::Key::F);
            let a_ent = i.modifiers.alt && !i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Enter);
            let ctab = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Tab);
            let cstab = i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Tab);
            let cg = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::G);
            let cw = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::W);
            let az = i.modifiers.alt && !i.modifiers.ctrl && i.key_pressed(egui::Key::Z);
            let mut zd = 0.0_f32;
            let zoom_f = i.zoom_delta();
            if (zoom_f - 1.0).abs() > 0.01 {
                zd += if zoom_f > 1.0 { 1.0 } else { -1.0 };
            }
            if i.modifiers.ctrl {
                if i.key_pressed(egui::Key::Equals) || i.key_pressed(egui::Key::Plus) {
                    zd += 1.0;
                }
                if i.key_pressed(egui::Key::Minus) {
                    zd -= 1.0;
                }
                if zd.abs() < 0.1 && i.raw_scroll_delta.y.abs() > 1.0 {
                    zd += if i.raw_scroll_delta.y > 0.0 { 1.0 } else { -1.0 };
                }
            }
            (
                cf5, f5, sf5, f10, f11, sf11, f12, sf12, f2, al, ar, cb, cp, csp, cso, csf, saf,
                a_ent, ctab, cstab, cg, cw, az, zd,
            )
        });

        if zoom_delta.abs() > 0.1 {
            let new_size = (self.settings.font_size + zoom_delta).clamp(10.0, 28.0);
            if (new_size - self.settings.font_size).abs() > 0.01 {
                self.settings.font_size = new_size;
                self.save_persisted_config();
                self.set_toast(format!("代码字号: {} px", new_size as i32));
            }
        }

        let any_modal_open = self.settings_modal.open
            || self.pending_open_folder.is_some()
            || self.file_op_dialog.is_some()
            || self.rename_symbol_dialog.is_some()
            || self.pending_close.is_some()
            || self.cond_bp_editor.is_some();

        let is_paused = matches!(self.debug.state(), DebugState::Paused { .. });

        if ctrl_shift_p && !any_modal_open {
            self.command_palette.open = !self.command_palette.open;
            if self.command_palette.open {
                self.command_palette.just_opened = true;
                self.command_palette.query.clear();
                self.command_palette.selected_idx = 0;
                self.command_palette.focus_input_next_frame = true;
                self.quick_open.open = false;
                self.goto_line.open = false;
                self.symbol_outline.open = false;
            }
        } else if ctrl_shift_o && !any_modal_open {
            if self.editor.active_doc().is_some() {
                self.symbol_outline.open = !self.symbol_outline.open;
                if self.symbol_outline.open {
                    self.symbol_outline.just_opened = true;
                    self.symbol_outline.query.clear();
                    self.symbol_outline.selected_idx = 0;
                    self.symbol_outline.focus_input_next_frame = true;
                    self.quick_open.open = false;
                    self.goto_line.open = false;
                    self.command_palette.open = false;
                }
            }
        } else if ctrl_shift_f && !any_modal_open {
            self.open_global_search_with_selection();
        } else if shift_alt_f && !any_modal_open {
            self.format_active_document();
        } else if alt_enter && !any_modal_open {
            self.run_selected_python_snippet();
        } else if (ctrl_tab || ctrl_shift_tab) && !any_modal_open && self.editor.tabs.len() > 1 {
            ctx.input_mut(|i| {
                i.consume_key(
                    if ctrl_shift_tab {
                        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::CTRL
                    },
                    egui::Key::Tab,
                );
            });
            let len = self.editor.tabs.len();
            let cur = self.editor.active_tab.unwrap_or(0);
            let next = if ctrl_shift_tab {
                if cur == 0 { len - 1 } else { cur - 1 }
            } else {
                (cur + 1) % len
            };
            self.code_view.active_diff = None;
            self.editor.active_tab = Some(next);
            if let Some((p, content)) = self
                .editor
                .tabs
                .get(next)
                .and_then(|t| t.path.clone().map(|p| (p, t.content.clone())))
            {
                self.trigger_syntax_check_now(&p, &content);
                self.request_gutter_diff_for(&p);
            }
            self.save_persisted_config();
        } else if ctrl_p && !any_modal_open {
            self.quick_open.open = !self.quick_open.open;
            if self.quick_open.open {
                self.quick_open.just_opened = true;
                self.quick_open.query.clear();
                self.quick_open.selected_idx = 0;
                self.quick_open.focus_input_next_frame = true;
                self.goto_line.open = false;
                self.command_palette.open = false;
                self.symbol_outline.open = false;
            }
        } else if ctrl_g && !any_modal_open {
            if self.editor.active_doc().is_some() {
                self.goto_line.open = !self.goto_line.open;
                if self.goto_line.open {
                    self.goto_line.just_opened = true;
                    self.goto_line.input.clear();
                    self.goto_line.focus_input_next_frame = true;
                    self.quick_open.open = false;
                    self.command_palette.open = false;
                    self.symbol_outline.open = false;
                }
            }
        } else if ctrl_w
            && !any_modal_open
            && !self.quick_open.open
            && !self.goto_line.open
            && !self.command_palette.open
            && !self.symbol_outline.open
        {
            if let Some(idx) = self.editor.active_tab {
                self.request_close_action(ctx, PendingCloseAction::Tab(idx));
            }
        } else if alt_z && !any_modal_open {
            self.word_wrap = !self.word_wrap;
            self.save_persisted_config();
            self.set_toast(if self.word_wrap {
                "已开启自动换行 (Alt+Z)"
            } else {
                "已关闭自动换行 (Alt+Z)"
            });
        } else if ctrl_backtick && !any_modal_open {
            if self.debug_panel.visible && self.debug_panel.active_tab == DebugPanelTab::Terminal {
                self.debug_panel.visible = false;
            } else {
                self.debug_panel.visible = true;
                self.debug_panel.active_tab = DebugPanelTab::Terminal;
                self.debug_panel.focus_terminal_next_frame = true;
                self.ensure_terminal_started();
            }
            self.save_persisted_config();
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
        } else if shift_f12 && !any_modal_open {
            self.find_all_references_at_cursor();
        } else if f2 && !any_modal_open {
            self.open_rename_symbol_at_cursor();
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
                            self.save_persisted_config();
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
        let menu_w = 248.0;
        let x = anchor.left().clamp(8.0, (ctx.screen_rect().right() - menu_w - 8.0).max(8.0));
        let y = anchor.bottom() + 6.0;

        let mut picked_behavior: Option<OpenFolderBehavior> = None;
        let mut picked_recent: Option<PathBuf> = None;
        let recent_preview: Vec<PathBuf> = self.recent_folders.iter().take(5).cloned().collect();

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

                        if !recent_preview.is_empty() {
                            ui.add_space(3.0);
                            let (div_r, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 1.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);
                            ui.add_space(3.0);
                            ui.label(
                                RichText::new("最近打开")
                                    .size(10.5)
                                    .strong()
                                    .color(pal.text_muted),
                            );
                            for dir in &recent_preview {
                                let name = dir
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| dir.display().to_string());
                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 26.0),
                                    Sense::click(),
                                );
                                if r_resp.hovered() {
                                    ui.painter()
                                        .rect_filled(rr, Rounding::same(8.0), pal.bg_hover);
                                }
                                let ir = Rect::from_center_size(
                                    Pos2::new(rr.left() + 13.0, rr.center().y),
                                    Vec2::splat(12.0),
                                );
                                icons::paint_icon(ui.painter(), ir, Icon::FolderOpen, pal.folder);
                                let fg = if r_resp.hovered() {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                };
                                let g = ui.fonts(|f| {
                                    f.layout_no_wrap(name, FontId::proportional(11.5), fg)
                                });
                                let clip = Rect::from_min_max(
                                    Pos2::new(rr.left() + 24.0, rr.top()),
                                    Pos2::new(rr.right() - 6.0, rr.bottom()),
                                );
                                theme::paint_galley_left_centered(
                                    &ui.painter().with_clip_rect(clip),
                                    rr.left() + 24.0,
                                    rr.center().y,
                                    g,
                                    fg,
                                );
                                if r_resp
                                    .on_hover_text(dir.display().to_string())
                                    .clicked()
                                {
                                    picked_recent = Some(dir.clone());
                                }
                            }
                        }
                    });
            });

        if let Some(beh) = picked_behavior {
            self.folder_menu_open = false;
            self.pick_and_open_folder(Some(beh));
            return;
        }
        if let Some(dir) = picked_recent {
            self.folder_menu_open = false;
            if dir.is_dir() {
                self.open_folder_with_behavior(dir, None);
            } else {
                self.set_toast(format!("文件夹不存在: {}", dir.display()));
            }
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
                    self.intel.start_background_index(root);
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
            SidebarAction::RequestCreateFile { parent_dir } => {
                self.file_op_dialog = Some(FileOpDialog::CreateFile {
                    parent_dir,
                    input: String::new(),
                });
                self.file_op_focus_next = true;
                self.file_op_just_opened = true;
            }
            SidebarAction::RequestCreateFolder { parent_dir } => {
                self.file_op_dialog = Some(FileOpDialog::CreateFolder {
                    parent_dir,
                    input: String::new(),
                });
                self.file_op_focus_next = true;
                self.file_op_just_opened = true;
            }
            SidebarAction::RequestRename { path } => {
                let current_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                self.file_op_dialog = Some(FileOpDialog::Rename {
                    path,
                    input: current_name,
                });
                self.file_op_focus_next = true;
                self.file_op_just_opened = true;
            }
            SidebarAction::RequestDelete { path, is_dir } => {
                self.file_op_dialog = Some(FileOpDialog::Delete { path, is_dir });
                self.file_op_just_opened = true;
            }
            SidebarAction::RevealInExplorer { path, is_dir } => {
                #[cfg(windows)]
                {
                    let raw = path.display().to_string();
                    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
                    let mut cmd = std::process::Command::new("explorer.exe");
                    if is_dir {
                        cmd.arg(clean);
                    } else {
                        cmd.arg("/select,").arg(clean);
                    }
                    let _ = cmd.spawn();
                }
                #[cfg(not(windows))]
                {
                    let _ = (path, is_dir);
                }
            }
            SidebarAction::RunSearch {
                query,
                case_sensitive,
                whole_word,
                include_exts,
            } => {
                if let Some(ws) = &self.workspace {
                    let ignored: Vec<String> = ws.ignored_dirs.iter().cloned().collect();
                    let opts = SearchOptions {
                        query,
                        case_sensitive,
                        whole_word,
                        include_exts,
                        max_results: 400,
                    };
                    self.search_worker
                        .request_search(ws.root().to_path_buf(), ignored, opts);
                    self.sidebar.search_in_progress = true;
                }
            }
            SidebarAction::ReplaceInWorkspace {
                query,
                replacement,
                case_sensitive,
                whole_word,
                include_exts,
            } => {
                if let Some(ws) = &self.workspace {
                    let root = ws.root().to_path_buf();
                    let ignored: Vec<String> = ws.ignored_dirs.iter().cloned().collect();
                    let opts = SearchOptions {
                        query,
                        case_sensitive,
                        whole_word,
                        include_exts,
                        max_results: 1000,
                    };
                    match Workspace::replace_in_workspace(&root, &opts, &replacement) {
                        Ok((files_changed, total_reps)) => {
                            if files_changed > 0 {
                                self.reload_open_tabs_from_disk();
                                if let Some(groot) = self.git_repo_root() {
                                    self.git_worker.request_snapshot(groot);
                                }
                            }
                            self.set_toast(format!(
                                "已在 {} 个文件中替换 {} 处",
                                files_changed, total_reps
                            ));
                            self.search_worker.request_search(root, ignored, opts);
                            self.sidebar.search_in_progress = true;
                        }
                        Err(err) => self.set_toast(err),
                    }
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
            self.intel.start_background_index(root);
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
            GitPanelAction::CheckoutBranch(branch) => {
                let _ = self.editor.save_all();
                self.sidebar.git.busy_label = format!("切换分支 {}…", branch);
                self.git_worker.request_checkout_branch(root, branch);
            }
            GitPanelAction::CreateBranch(branch) => {
                let _ = self.editor.save_all();
                self.sidebar.git.busy_label = format!("创建分支 {}…", branch);
                self.git_worker.request_create_branch(root, branch);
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
            GitPanelAction::OpenCommitDiff(hash) => {
                self.sidebar.git.busy_label = format!("加载提交 {}…", hash);
                self.git_worker.request_commit_diff(root, hash);
            }
            GitPanelAction::ResolveConflict { path, use_ours } => {
                self.sidebar.git.busy_label = if use_ours {
                    "采用本地版本…".to_string()
                } else {
                    "采用远端版本…".to_string()
                };
                self.git_worker
                    .request_resolve_conflict(root, path, use_ours);
            }
        }
    }

    fn sync_live_breakpoints(&self, file: &Path) {
        if self.is_debug_active() {
            let detailed = self.editor.breakpoints_detailed_for_file(file);
            self.debug.set_breakpoints_detailed(file, &detailed);
        }
    }

    fn dirty_indices_for_close(&self, action: &PendingCloseAction) -> Vec<usize> {
        match *action {
            PendingCloseAction::Tab(idx) => self
                .editor
                .tabs
                .get(idx)
                .filter(|t| t.is_dirty)
                .map(|_| vec![idx])
                .unwrap_or_default(),
            PendingCloseAction::OtherTabs(keep) => self
                .editor
                .tabs
                .iter()
                .enumerate()
                .filter(|(i, t)| *i != keep && t.is_dirty)
                .map(|(i, _)| i)
                .collect(),
            PendingCloseAction::TabsToRight(idx) => self
                .editor
                .tabs
                .iter()
                .enumerate()
                .filter(|(i, t)| *i > idx && t.is_dirty)
                .map(|(i, _)| i)
                .collect(),
            PendingCloseAction::AllTabs | PendingCloseAction::Window => self
                .editor
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| t.is_dirty)
                .map(|(i, _)| i)
                .collect(),
        }
    }

    fn request_close_action(&mut self, ctx: &egui::Context, action: PendingCloseAction) {
        let dirty = self.dirty_indices_for_close(&action);
        if dirty.is_empty() {
            self.execute_close_action(ctx, action);
        } else {
            self.pending_close = Some(action);
            self.pending_close_just_opened = true;
        }
    }

    fn execute_close_action(&mut self, ctx: &egui::Context, action: PendingCloseAction) {
        match action {
            PendingCloseAction::Tab(idx) => {
                if let Some(p) = self
                    .editor
                    .tabs
                    .get(idx)
                    .and_then(|t| t.path.as_deref())
                    .map(normalize_path)
                {
                    self.diagnostics_by_file.remove(&p);
                    self.gutter_diffs.remove(&p);
                }
                self.editor.close_tab(idx);
                self.save_persisted_config();
            }
            PendingCloseAction::OtherTabs(idx) => {
                let keep = self
                    .editor
                    .tabs
                    .get(idx)
                    .and_then(|t| t.path.as_deref())
                    .map(normalize_path);
                self.diagnostics_by_file
                    .retain(|p, _| keep.as_ref() == Some(p));
                self.gutter_diffs.retain(|p, _| keep.as_ref() == Some(p));
                self.editor.close_other_tabs(idx);
                self.save_persisted_config();
                self.set_toast("已关闭其他标签页");
            }
            PendingCloseAction::TabsToRight(idx) => {
                for tab in self.editor.tabs.iter().skip(idx + 1) {
                    if let Some(p) = tab.path.as_deref().map(normalize_path) {
                        self.diagnostics_by_file.remove(&p);
                        self.gutter_diffs.remove(&p);
                    }
                }
                self.editor.close_tabs_to_right(idx);
                self.save_persisted_config();
                self.set_toast("已关闭右侧标签页");
            }
            PendingCloseAction::AllTabs => {
                self.diagnostics_by_file.clear();
                self.gutter_diffs.clear();
                self.editor.close_all_tabs();
                self.save_persisted_config();
                self.set_toast("已关闭全部标签页");
            }
            PendingCloseAction::Window => {
                self.save_persisted_config();
                self.allow_window_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn handle_code_view_action(&mut self, ctx: &egui::Context, action: CodeViewAction) {
        match action {
            CodeViewAction::SelectTab(idx) => {
                self.code_view.active_diff = None;
                if idx < self.editor.tabs.len() {
                    self.editor.active_tab = Some(idx);
                    if let Some((p, content)) = self
                        .editor
                        .tabs
                        .get(idx)
                        .and_then(|t| t.path.clone().map(|p| (p, t.content.clone())))
                    {
                        self.trigger_syntax_check_now(&p, &content);
                        self.request_gutter_diff_for(&p);
                    }
                    self.save_persisted_config();
                }
            }
            CodeViewAction::CloseTab(idx) => {
                self.request_close_action(ctx, PendingCloseAction::Tab(idx));
            }
            CodeViewAction::CloseOtherTabs(idx) => {
                self.request_close_action(ctx, PendingCloseAction::OtherTabs(idx));
            }
            CodeViewAction::CloseTabsToRight(idx) => {
                self.request_close_action(ctx, PendingCloseAction::TabsToRight(idx));
            }
            CodeViewAction::CloseAllTabs => {
                self.request_close_action(ctx, PendingCloseAction::AllTabs);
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
                self.sync_live_breakpoints(&file);
            }
            CodeViewAction::EditBreakpointCondition { file, line, pos } => {
                let existing = self
                    .editor
                    .breakpoint_condition(&file, line)
                    .unwrap_or("")
                    .to_string();
                self.cond_bp_editor = Some(ConditionalBpEditor {
                    file,
                    line,
                    pos,
                    input: existing,
                    focus_next: true,
                    just_opened: true,
                });
            }
            CodeViewAction::JumpToDefinition(loc) => {
                self.jump_to_definition(loc);
            }
            CodeViewAction::BufferEdited { file, tab_idx } => {
                if let Some(path) = file {
                    if let Some(tab) = self.editor.tabs.get(tab_idx) {
                        self.intel.update_buffer(&path, &tab.content);
                    }
                    self.schedule_syntax_check(&path);
                }
            }
            CodeViewAction::OpenSymbolOutline => {
                if self.editor.active_doc().is_some() {
                    self.symbol_outline.open = true;
                    self.symbol_outline.just_opened = true;
                    self.symbol_outline.query.clear();
                    self.symbol_outline.selected_idx = 0;
                    self.symbol_outline.focus_input_next_frame = true;
                }
            }
            CodeViewAction::ReloadExternalTab(idx) => {
                if let Some(tab) = self.editor.tabs.get_mut(idx) {
                    let title = tab.title.clone();
                    match tab.reload() {
                        Ok(()) => {
                            if let Some(p) = &tab.path {
                                self.dismissed_external_mtimes.remove(p);
                                self.intel.update_buffer(p, &tab.content);
                            }
                            self.set_toast(format!("已从磁盘重新加载: {}", title));
                        }
                        Err(err) => self.set_toast(err),
                    }
                }
            }
            CodeViewAction::KeepLocalExternalTab(idx) => {
                if let Some(tab) = self.editor.tabs.get_mut(idx) {
                    tab.external_change_detected = false;
                    if let Some(p) = &tab.path {
                        if let Ok(mtime) = std::fs::metadata(p).and_then(|m| m.modified()) {
                            self.dismissed_external_mtimes.insert(p.clone(), mtime);
                        }
                    }
                    self.set_toast("已保留本地修改");
                }
            }
            CodeViewAction::ShowToast(msg) => {
                self.set_toast(msg);
            }
            CodeViewAction::SaveActive => {
                self.save_active_document();
            }
            CodeViewAction::OpenFolder => {
                self.pick_and_open_folder(None);
            }
            CodeViewAction::OpenRecentFolder(dir) => {
                if dir.is_dir() {
                    self.open_folder_with_behavior(dir, None);
                } else {
                    self.set_toast(format!("文件夹不存在: {}", dir.display()));
                }
            }
            CodeViewAction::NewFile => {
                self.code_view.active_diff = None;
                self.editor.new_untitled();
            }
        }
    }

    fn handle_debug_panel_action(&mut self, ctx: &egui::Context, action: DebugPanelAction) {
        match action {
            DebugPanelAction::Evaluate(expr) => {
                let frame_id = self.debug_panel.selected_frame_id;
                self.debug.evaluate(&expr, frame_id);
            }
            DebugPanelAction::SelectFrame(frame_id) => {
                if !self.debug_panel.scopes_by_frame.contains_key(&frame_id) {
                    self.debug.request_scopes(frame_id);
                }
                self.evaluate_all_watches();
            }
            DebugPanelAction::RequestVariables(var_ref) => {
                self.debug.request_variables(var_ref);
            }
            DebugPanelAction::JumpToLocation { file, line } => {
                self.open_file_at(file, Some(line));
            }
            DebugPanelAction::RemoveBreakpoint { file, line } => {
                self.editor.remove_breakpoint(&file, line);
                self.sync_live_breakpoints(&file);
            }
            DebugPanelAction::EditBreakpointCondition { file, line, pos } => {
                let existing = self
                    .editor
                    .breakpoint_condition(&file, line)
                    .unwrap_or("")
                    .to_string();
                self.cond_bp_editor = Some(ConditionalBpEditor {
                    file,
                    line,
                    pos,
                    input: existing,
                    focus_next: true,
                    just_opened: true,
                });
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
            DebugPanelAction::TerminalCtrlC => {
                if self.terminal.is_running() {
                    if let Err(err) = self.terminal.send_ctrl_c() {
                        self.debug_panel.push_terminal("error", err);
                    } else {
                        self.debug_panel.push_terminal("system", "^C");
                    }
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
            DebugPanelAction::AddWatch(expr) => {
                if !self.debug_panel.watches.iter().any(|w| w.expression == expr) {
                    self.debug_panel.watches.push(WatchEntry {
                        expression: expr.clone(),
                        value: None,
                        is_error: false,
                    });
                }
                if matches!(self.debug.state(), DebugState::Paused { .. }) {
                    let frame_id = self
                        .debug_panel
                        .selected_frame_id
                        .or_else(|| self.debug_panel.stack_frames.first().map(|f| f.id));
                    self.debug.evaluate(&expr, frame_id);
                }
            }
            DebugPanelAction::RemoveWatch(idx) => {
                if idx < self.debug_panel.watches.len() {
                    self.debug_panel.watches.remove(idx);
                }
            }
            DebugPanelAction::CopyText { text, label } => {
                ctx.copy_text(text);
                self.set_toast(label);
            }
            DebugPanelAction::ClosePanel => {
                self.debug_panel.visible = false;
                self.save_persisted_config();
            }
        }
    }
    fn show_file_op_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.file_op_dialog.clone() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.file_op_dialog = None;
            return;
        }

        let pal = self.palette;
        let screen = ctx.screen_rect();
        let mut backdrop_pos: Option<Pos2> = None;

        egui::Area::new(Id::new("litepy_file_op_backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    r,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 100 } else { 70 }),
                );
                if resp.clicked() {
                    backdrop_pos = resp.interact_pointer_pos();
                }
            });

        let mut confirm = false;
        let mut cancel = false;
        let modal_w = 400.0_f32.min(screen.width() - 32.0);

        let area_resp = egui::Area::new(Id::new("litepy_file_op_modal"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let card = egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.border_strong))
                    .rounding(Rounding::same(16.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 12.0),
                        blur: 28.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 140 } else { 46 }),
                    })
                    .inner_margin(Margin::same(18.0))
                    .show(ui, |ui| {
                        ui.set_width(modal_w - 36.0);
                        ui.spacing_mut().item_spacing.y = 10.0;

                        let is_create_file = matches!(dlg, FileOpDialog::CreateFile { .. });
                        match &mut dlg {
                            FileOpDialog::CreateFile { parent_dir, input }
                            | FileOpDialog::CreateFolder { parent_dir, input } => {
                                let is_file = is_create_file;
                                ui.label(
                                    RichText::new(if is_file { "新建文件" } else { "新建文件夹" })
                                        .size(15.0)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                ui.label(
                                    RichText::new(format!("位置: {}", parent_dir.display()))
                                        .monospace()
                                        .size(11.0)
                                        .color(pal.text_muted),
                                );
                                let resp = egui::Frame::none()
                                    .fill(pal.bg_editor)
                                    .stroke(Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.55)))
                                    .rounding(Rounding::same(10.0))
                                    .inner_margin(Margin::symmetric(10.0, 6.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(input)
                                                .frame(false)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .hint_text(
                                                    RichText::new(if is_file {
                                                        "例如: helper.py"
                                                    } else {
                                                        "例如: utils"
                                                    })
                                                    .color(pal.text_muted),
                                                ),
                                        )
                                    })
                                    .inner;
                                if self.file_op_focus_next {
                                    resp.request_focus();
                                    self.file_op_focus_next = false;
                                }
                                if resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    && !input.trim().is_empty()
                                {
                                    confirm = true;
                                }
                            }
                            FileOpDialog::Rename { path, input } => {
                                ui.label(
                                    RichText::new("重命名")
                                        .size(15.0)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                ui.label(
                                    RichText::new(path.display().to_string())
                                        .monospace()
                                        .size(11.0)
                                        .color(pal.text_muted),
                                );
                                let resp = egui::Frame::none()
                                    .fill(pal.bg_editor)
                                    .stroke(Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.55)))
                                    .rounding(Rounding::same(10.0))
                                    .inner_margin(Margin::symmetric(10.0, 6.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(input)
                                                .frame(false)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY),
                                        )
                                    })
                                    .inner;
                                if self.file_op_focus_next {
                                    resp.request_focus();
                                    self.file_op_focus_next = false;
                                }
                                if resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    && !input.trim().is_empty()
                                {
                                    confirm = true;
                                }
                            }
                            FileOpDialog::Delete { path, is_dir } => {
                                ui.label(
                                    RichText::new(if *is_dir {
                                        "确认删除文件夹？"
                                    } else {
                                        "确认删除文件？"
                                    })
                                    .size(15.0)
                                    .strong()
                                    .color(pal.danger),
                                );
                                egui::Frame::none()
                                    .fill(pal.diff_del_bg)
                                    .rounding(Rounding::same(10.0))
                                    .inner_margin(Margin::symmetric(10.0, 8.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            RichText::new(path.display().to_string())
                                                .monospace()
                                                .size(11.5)
                                                .color(pal.danger),
                                        );
                                    });
                                ui.label(
                                    RichText::new("此操作将从磁盘永久删除，无法撤销。")
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                            }
                        }

                        let is_delete = matches!(dlg, FileOpDialog::Delete { .. });
                        let can_confirm = match &dlg {
                            FileOpDialog::CreateFile { input, .. }
                            | FileOpDialog::CreateFolder { input, .. }
                            | FileOpDialog::Rename { input, .. } => !input.trim().is_empty(),
                            FileOpDialog::Delete { .. } => true,
                        };

                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;

                                    let (cr, c_resp) = ui.allocate_exact_size(
                                        Vec2::new(72.0, 32.0),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        cr,
                                        Rounding::same(10.0),
                                        if c_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            pal.bg_surface
                                        },
                                    );
                                    ui.painter().rect_stroke(
                                        cr,
                                        Rounding::same(10.0),
                                        Stroke::new(1.0_f32, pal.border_strong),
                                    );
                                    let cg = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "取消".to_string(),
                                            FontId::proportional(12.0),
                                            pal.text_secondary,
                                        )
                                    });
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        cr.center(),
                                        cg,
                                        pal.text_secondary,
                                    );
                                    if c_resp.clicked() {
                                        cancel = true;
                                    }

                                    let ok_lbl = if is_delete { "确认删除" } else { "确定" };
                                    let ok_col = if is_delete { pal.danger } else { pal.accent };
                                    let (or, o_resp) = ui.allocate_exact_size(
                                        Vec2::new(88.0, 32.0),
                                        if can_confirm {
                                            Sense::click()
                                        } else {
                                            Sense::hover()
                                        },
                                    );
                                    let (obg, ofg) = if can_confirm {
                                        (
                                            if o_resp.hovered() {
                                                ok_col.gamma_multiply(0.92)
                                            } else {
                                                ok_col
                                            },
                                            Color32::WHITE,
                                        )
                                    } else {
                                        (pal.bg_hover, pal.text_muted)
                                    };
                                    ui.painter()
                                        .rect_filled(or, Rounding::same(10.0), obg);
                                    let og = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            ok_lbl.to_string(),
                                            FontId::proportional(12.0),
                                            ofg,
                                        )
                                    });
                                    theme::paint_galley_centered(ui.painter(), or.center(), og, ofg);
                                    if can_confirm && o_resp.clicked() {
                                        confirm = true;
                                    }
                                },
                            );
                        });
                    });

                let cr = card.response.rect;
                let ribbon = Rect::from_min_size(
                    Pos2::new(cr.left() + 24.0, cr.top() + 3.0),
                    Vec2::new((cr.width() - 48.0).max(20.0), 3.0),
                );
                theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, &pal);
            });

        if cancel {
            self.file_op_dialog = None;
            return;
        }

        if confirm {
            self.file_op_dialog = None;
            let mut ensure_dir: Option<PathBuf> = None;
            let op_res: Result<String, String> = match dlg {
                FileOpDialog::CreateFile { parent_dir, input } => {
                    Workspace::create_file(&parent_dir, &input).map(|created| {
                        self.sidebar.expanded_dirs.insert(parent_dir.clone());
                        ensure_dir = Some(parent_dir);
                        let name = created
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file")
                            .to_string();
                        self.open_file_at(created, None);
                        format!("已新建文件 {}", name)
                    })
                }
                FileOpDialog::CreateFolder { parent_dir, input } => {
                    Workspace::create_folder(&parent_dir, &input).map(|created| {
                        self.sidebar.expanded_dirs.insert(parent_dir.clone());
                        ensure_dir = Some(parent_dir);
                        let name = created
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("folder")
                            .to_string();
                        format!("已新建文件夹 {}", name)
                    })
                }
                FileOpDialog::Rename { path, input } => {
                    Workspace::rename_path(&path, &input).map(|new_path| {
                        if self.sidebar.expanded_dirs.remove(&path) {
                            self.sidebar.expanded_dirs.insert(new_path.clone());
                        }
                        self.editor.update_path_after_rename(&path, &new_path);
                        self.save_persisted_config();
                        let name = new_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_string();
                        format!("已重命名为 {}", name)
                    })
                }
                FileOpDialog::Delete { path, .. } => Workspace::delete_path(&path).map(|()| {
                    self.sidebar.expanded_dirs.remove(&path);
                    self.editor.close_tabs_under_path(&path);
                    self.save_persisted_config();
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    format!("已删除 {}", name)
                }),
            };
            match op_res {
                Ok(msg) => {
                    self.set_toast(msg);
                    if let Some(ws) = &mut self.workspace {
                        let _ = ws.refresh();
                        if let Some(dir) = ensure_dir {
                            let _ = ws.ensure_loaded(&dir);
                        }
                        let root = ws.root().to_path_buf();
                        self.intel.start_background_index(root);
                    }
                    if let Some(root) = self.git_repo_root() {
                        self.git_worker.request_snapshot(root);
                    }
                }
                Err(err) => self.set_toast(err),
            }
            return;
        }

        // Persist edits to dialog input
        self.file_op_dialog = Some(dlg);
        if self.file_op_just_opened {
            self.file_op_just_opened = false;
        } else if let Some(pos) = backdrop_pos {
            if !area_resp.response.rect.contains(pos) {
                self.file_op_dialog = None;
            }
        }
    }

    fn show_unsaved_guard_modal(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending_close.clone() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pending_close = None;
            return;
        }

        let dirty_indices = self.dirty_indices_for_close(&action);
        if dirty_indices.is_empty() {
            self.pending_close = None;
            self.execute_close_action(ctx, action);
            return;
        }

        let dirty_titles: Vec<String> = dirty_indices
            .iter()
            .filter_map(|&i| self.editor.tabs.get(i).map(|t| t.title.clone()))
            .collect();

        let pal = self.palette;
        let mood = self.current_mascot_mood();
        let screen = ctx.screen_rect();
        let mut backdrop_pos: Option<Pos2> = None;

        egui::Area::new(Id::new("litepy_unsaved_guard_backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    r,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 110 } else { 78 }),
                );
                if resp.clicked() {
                    backdrop_pos = resp.interact_pointer_pos();
                }
            });

        #[derive(Clone, Copy)]
        enum Choice {
            SaveAndClose,
            DiscardAndClose,
            Cancel,
        }
        let mut choice: Option<Choice> = None;
        let modal_w = 430.0_f32.min(screen.width() - 32.0);

        let area_resp = egui::Area::new(Id::new("litepy_unsaved_guard_modal"))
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
                        color: Color32::from_black_alpha(if pal.is_dark { 145 } else { 48 }),
                    })
                    .inner_margin(Margin::same(20.0))
                    .show(ui, |ui| {
                        ui.set_width(modal_w - 40.0);
                        ui.spacing_mut().item_spacing.y = 12.0;

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let (br, _) =
                                ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                            ui.painter()
                                .rect_filled(br, Rounding::same(11.0), pal.folder_soft);
                            icons::draw_chibi_mascot(ui.painter(), br.shrink(4.0), mood, &pal);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new("有未保存的更改")
                                        .size(15.5)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                ui.label(
                                    RichText::new("以下文件尚未保存，是否先保存再关闭？")
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                            });
                        });

                        egui::Frame::none()
                            .fill(pal.bg_rail)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for title in dirty_titles.iter().take(6) {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("•")
                                                .size(12.0)
                                                .color(pal.warning),
                                        );
                                        ui.label(
                                            RichText::new(title)
                                                .monospace()
                                                .size(12.0)
                                                .color(pal.text_primary),
                                        );
                                    });
                                }
                                if dirty_titles.len() > 6 {
                                    ui.label(
                                        RichText::new(format!(
                                            "… 另有 {} 个文件",
                                            dirty_titles.len() - 6
                                        ))
                                        .size(11.0)
                                        .color(pal.text_muted),
                                    );
                                }
                            });

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let avail = ui.available_width();
                            let cancel_w = 72.0;
                            let discard_w = 96.0;
                            let save_w = (avail - cancel_w - discard_w - 16.0).max(110.0);

                            // Primary: 保存并关闭
                            let (r1, resp1) =
                                ui.allocate_exact_size(Vec2::new(save_w, 34.0), Sense::click());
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
                                    "保存并关闭".to_string(),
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
                                choice = Some(Choice::SaveAndClose);
                            }

                            // Danger: 不保存
                            let (r2, resp2) =
                                ui.allocate_exact_size(Vec2::new(discard_w, 34.0), Sense::click());
                            ui.painter().rect_filled(
                                r2,
                                Rounding::same(11.0),
                                if resp2.hovered() {
                                    pal.danger
                                } else {
                                    pal.diff_del_bg
                                },
                            );
                            let fg2 = if resp2.hovered() {
                                Color32::WHITE
                            } else {
                                pal.danger
                            };
                            let g2 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "不保存".to_string(),
                                    FontId::proportional(12.0),
                                    fg2,
                                )
                            });
                            theme::paint_galley_centered(ui.painter(), r2.center(), g2, fg2);
                            if resp2.clicked() {
                                choice = Some(Choice::DiscardAndClose);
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
                                choice = Some(Choice::Cancel);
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

        if let Some(ch) = choice {
            self.pending_close = None;
            match ch {
                Choice::SaveAndClose => {
                    let mut all_saved = true;
                    for &idx in &dirty_indices {
                        if let Some(tab) = self.editor.tabs.get_mut(idx) {
                            let res = if tab.path.is_some() {
                                tab.save()
                            } else {
                                let mut dialog = rfd::FileDialog::new().set_file_name(&tab.title);
                                if let Some(ws) = &self.workspace {
                                    dialog = dialog.set_directory(ws.root());
                                }
                                if let Some(p) = dialog.save_file() {
                                    tab.save_as(p)
                                } else {
                                    all_saved = false;
                                    break;
                                }
                            };
                            match res {
                                Ok(()) => {
                                    if let Some(p) = &tab.path {
                                        self.intel.update_buffer(p, &tab.content);
                                    }
                                }
                                Err(err) => {
                                    self.set_toast(err);
                                    all_saved = false;
                                    break;
                                }
                            }
                        }
                    }
                    if all_saved {
                        self.execute_close_action(ctx, action);
                    }
                }
                Choice::DiscardAndClose => {
                    self.execute_close_action(ctx, action);
                }
                Choice::Cancel => {}
            }
            return;
        }

        if self.pending_close_just_opened {
            self.pending_close_just_opened = false;
        } else if let Some(pos) = backdrop_pos {
            if !area_resp.response.rect.contains(pos) {
                self.pending_close = None;
            }
        }
    }

    fn show_conditional_bp_popover(&mut self, ctx: &egui::Context) {
        let Some(mut ed) = self.cond_bp_editor.clone() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.cond_bp_editor = None;
            return;
        }

        let pal = self.palette;
        let screen = ctx.screen_rect();
        let pop_w = 320.0_f32.min(screen.width() - 24.0);
        let x = (ed.pos.x + 12.0).clamp(12.0, (screen.right() - pop_w - 12.0).max(12.0));
        let y = (ed.pos.y - 10.0).clamp(48.0, (screen.bottom() - 140.0).max(48.0));

        #[derive(Clone, Copy)]
        enum BpAction {
            Save,
            Clear,
            Cancel,
        }
        let mut act: Option<BpAction> = None;

        let area_resp = egui::Area::new(Id::new("litepy_cond_bp_popover"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.warning.gamma_multiply(0.65)))
                    .rounding(Rounding::same(14.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 8.0),
                        blur: 22.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 130 } else { 42 }),
                    })
                    .inner_margin(Margin::same(12.0))
                    .show(ui, |ui| {
                        ui.set_width(pop_w - 24.0);
                        ui.spacing_mut().item_spacing.y = 8.0;

                        ui.horizontal(|ui| {
                            let (gr, _) =
                                ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                            icons::paint_breakpoint_gem(
                                ui.painter(),
                                gr.center(),
                                4.5,
                                pal.breakpoint_red,
                            );
                            ui.painter().circle_stroke(
                                gr.center(),
                                6.2,
                                Stroke::new(1.5_f32, pal.warning),
                            );
                            ui.label(
                                RichText::new(format!("条件断点 (第 {} 行)", ed.line))
                                    .size(12.5)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                        });

                        let resp = egui::Frame::none()
                            .fill(pal.bg_editor)
                            .stroke(Stroke::new(1.2_f32, pal.border_strong))
                            .rounding(Rounding::same(9.0))
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut ed.input)
                                        .frame(false)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY)
                                        .hint_text(
                                            RichText::new("Python 布尔表达式，如 i == 4")
                                                .size(11.5)
                                                .color(pal.text_muted),
                                        ),
                                )
                            })
                            .inner;
                        if ed.focus_next {
                            resp.request_focus();
                            ed.focus_next = false;
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            act = Some(BpAction::Save);
                        }

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let avail = ui.available_width();
                            let cancel_w = 56.0;
                            let clear_w = 72.0;
                            let save_w = (avail - cancel_w - clear_w - 12.0).max(76.0);

                            let (r1, resp1) =
                                ui.allocate_exact_size(Vec2::new(save_w, 26.0), Sense::click());
                            ui.painter().rect_filled(
                                r1,
                                Rounding::same(8.0),
                                if resp1.hovered() {
                                    pal.accent.gamma_multiply(0.92)
                                } else {
                                    pal.accent
                                },
                            );
                            let g1 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "保存条件".to_string(),
                                    FontId::proportional(11.0),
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
                                act = Some(BpAction::Save);
                            }

                            let (r2, resp2) =
                                ui.allocate_exact_size(Vec2::new(clear_w, 26.0), Sense::click());
                            ui.painter().rect_filled(
                                r2,
                                Rounding::same(8.0),
                                if resp2.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.folder_soft
                                },
                            );
                            let g2 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "清除条件".to_string(),
                                    FontId::proportional(11.0),
                                    pal.warning,
                                )
                            });
                            theme::paint_galley_centered(ui.painter(), r2.center(), g2, pal.warning);
                            if resp2.clicked() {
                                act = Some(BpAction::Clear);
                            }

                            let (r3, resp3) =
                                ui.allocate_exact_size(Vec2::new(cancel_w, 26.0), Sense::click());
                            ui.painter().rect_filled(
                                r3,
                                Rounding::same(8.0),
                                if resp3.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            let g3 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "取消".to_string(),
                                    FontId::proportional(11.0),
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
                                act = Some(BpAction::Cancel);
                            }
                        });
                    });
            });

        if let Some(a) = act {
            self.cond_bp_editor = None;
            match a {
                BpAction::Save => {
                    let cond = {
                        let t = ed.input.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    };
                    self.editor
                        .set_breakpoint_condition(&ed.file, ed.line, cond.clone());
                    self.sync_live_breakpoints(&ed.file);
                    if let Some(c) = cond {
                        self.set_toast(format!("已设置条件断点 L{}: {}", ed.line, c));
                    } else {
                        self.set_toast(format!("已设置断点 L{}", ed.line));
                    }
                }
                BpAction::Clear => {
                    if self.editor.has_breakpoint(&ed.file, ed.line) {
                        self.editor.set_breakpoint_condition(&ed.file, ed.line, None);
                        self.sync_live_breakpoints(&ed.file);
                        self.set_toast(format!("已清除第 {} 行断点条件", ed.line));
                    } else {
                        self.set_toast(format!("第 {} 行暂无断点", ed.line));
                    }
                }
                BpAction::Cancel => {}
            }
            return;
        }

        if ed.just_opened {
            ed.just_opened = false;
            self.cond_bp_editor = Some(ed);
        } else {
            let mut close_outside = false;
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                    if !area_resp.response.rect.contains(pos) {
                        close_outside = true;
                    }
                }
            }
            if close_outside {
                self.cond_bp_editor = None;
            } else {
                self.cond_bp_editor = Some(ed);
            }
        }
    }

    fn check_external_file_changes(&mut self, ctx: &egui::Context) {
        let is_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let focus_gained = !self.was_window_focused && is_focused;
        self.was_window_focused = is_focused;

        if !focus_gained && self.last_external_check.elapsed() < Duration::from_millis(2500) {
            return;
        }
        self.last_external_check = Instant::now();

        let mut reloaded_titles: Vec<String> = Vec::new();
        for tab in &mut self.editor.tabs {
            let Some(p) = tab.path.clone() else {
                continue;
            };
            if tab.external_change_detected {
                continue;
            }
            if tab.check_external_change() {
                if !tab.is_dirty {
                    if tab.reload().is_ok() {
                        self.dismissed_external_mtimes.remove(&p);
                        self.intel.update_buffer(&p, &tab.content);
                        if Self::is_python_file(&p) {
                            self.pending_diag_check = Some((normalize_path(&p), Instant::now()));
                        }
                        reloaded_titles.push(tab.title.clone());
                    }
                } else {
                    let disk_mtime = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
                    if disk_mtime.is_some() && self.dismissed_external_mtimes.get(&p) == disk_mtime.as_ref()
                    {
                        continue;
                    }
                    tab.external_change_detected = true;
                }
            }
        }
        if let Some(last) = reloaded_titles.last() {
            self.request_gutter_diff_for_active();
            if reloaded_titles.len() == 1 {
                self.set_toast(format!("已自动重载外部更新: {}", last));
            } else {
                self.set_toast(format!("已自动重载 {} 个外部更新文件", reloaded_titles.len()));
            }
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            for f in dropped {
                if let Some(path) = f.path {
                    if path.is_dir() {
                        self.open_folder_with_behavior(path, None);
                    } else if path.is_file() {
                        self.open_file_at(path, None);
                    }
                }
            }
        }

        let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if is_hovering_files {
            let pal = self.palette;
            let screen = ctx.screen_rect();
            egui::Area::new(Id::new("litepy_drag_drop_overlay"))
                .order(Order::Foreground)
                .interactable(false)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let (bg_r, _) = ui.allocate_exact_size(screen.size(), Sense::hover());
                    ui.painter().rect_filled(
                        bg_r,
                        Rounding::ZERO,
                        Color32::from_rgba_unmultiplied(
                            0,
                            0,
                            0,
                            if pal.is_dark { 115 } else { 70 },
                        ),
                    );
                    let card_w = 340.0_f32.min(screen.width() - 48.0);
                    let card_h = 112.0;
                    let card_r = Rect::from_center_size(screen.center(), Vec2::new(card_w, card_h));
                    ui.painter()
                        .rect_filled(card_r, Rounding::same(18.0), pal.bg_panel);
                    ui.painter().rect_stroke(
                        card_r,
                        Rounding::same(18.0),
                        Stroke::new(2.0_f32, pal.accent),
                    );
                    let badge_c = Pos2::new(card_r.center().x, card_r.top() + 38.0);
                    ui.painter().circle_filled(badge_c, 19.0, pal.accent_soft);
                    let icon_r = Rect::from_center_size(badge_c, Vec2::splat(20.0));
                    icons::paint_icon(ui.painter(), icon_r, Icon::FolderOpen, pal.accent);
                    let label_g = ui.fonts(|f| {
                        f.layout_no_wrap(
                            "松开鼠标即可打开文件或文件夹".to_string(),
                            FontId::proportional(13.5),
                            pal.text_primary,
                        )
                    });
                    theme::paint_galley_centered(
                        ui.painter(),
                        Pos2::new(card_r.center().x, card_r.bottom() - 28.0),
                        label_g,
                        pal.text_primary,
                    );
                });
        }
    }
    fn open_global_search_with_selection(&mut self) {
        self.sidebar.visible = true;
        self.sidebar.active_tab = SidebarTab::Search;
        self.sidebar.focus_search_next_frame = true;
        self.sidebar.search_replace_confirm = false;

        let prefill = if !self.code_view.last_selected_text.trim().is_empty()
            && !self.code_view.last_selected_text.contains('\n')
        {
            Some(self.code_view.last_selected_text.trim().to_string())
        } else {
            self.editor.active_doc().and_then(|d| {
                let idx = d.char_index_for_line(d.cursor_line) + d.cursor_col.saturating_sub(1);
                DocumentTab::word_range_at(&d.content, idx).map(|(_, _, w)| w)
            })
        };

        if let Some(q) = prefill {
            if !q.is_empty() {
                self.sidebar.search_query = q.clone();
                if let Some(ws) = &self.workspace {
                    let ignored: Vec<String> = ws.ignored_dirs.iter().cloned().collect();
                    let opts = SearchOptions {
                        query: q,
                        case_sensitive: self.sidebar.search_case_sensitive,
                        whole_word: self.sidebar.search_whole_word,
                        include_exts: self.sidebar.search_include_exts.clone(),
                        max_results: 400,
                    };
                    self.search_worker
                        .request_search(ws.root().to_path_buf(), ignored, opts);
                    self.sidebar.search_in_progress = true;
                }
            }
        }
    }

    fn find_all_references_at_cursor(&mut self) {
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
        if let Some((sym_name, matches)) =
            self.intel
                .find_references(file.as_deref(), &content, line, col, 400)
        {
            let count = matches.len();
            self.sidebar.visible = true;
            self.sidebar.active_tab = SidebarTab::Search;
            self.sidebar.search_query = sym_name.clone();
            self.sidebar.search_results = matches;
            self.sidebar.has_searched = true;
            self.sidebar.search_in_progress = false;
            self.sidebar.search_header_label = Some(format!("引用: {}", sym_name));
            self.set_toast(format!("找到 {} 处引用: {}", count, sym_name));
        } else {
            self.set_toast("未找到光标处符号的引用");
        }
    }

    fn open_rename_symbol_at_cursor(&mut self) {
        let Some(token) = self.editor.active_doc().and_then(|d| {
            CodeIntel::token_at(
                &d.content,
                d.cursor_line.max(1),
                d.cursor_col.saturating_sub(1),
            )
        }) else {
            self.set_toast("请将光标放在标识符上再按 F2 重命名");
            return;
        };
        self.rename_symbol_dialog = Some(RenameSymbolDialog {
            old_name: token.name.clone(),
            input: token.name,
            focus_next: true,
            just_opened: true,
        });
    }

    fn format_active_document(&mut self) {
        let Some((file, content)) = self
            .editor
            .active_doc()
            .map(|d| (d.path.clone(), d.content.clone()))
        else {
            return;
        };
        match format_code_with_tool(
            &self.settings.python_path,
            file.as_deref(),
            &content,
            self.settings.tab_size,
        ) {
            Ok(res) => {
                if res.formatted == content {
                    self.set_toast("代码格式已规范");
                } else if let Some(doc) = self.editor.active_doc_mut() {
                    let prev = std::mem::replace(&mut doc.content, res.formatted);
                    doc.push_undo(prev);
                    if let Some(p) = doc.path.clone() {
                        let new_content = doc.content.clone();
                        self.intel.update_buffer(&p, &new_content);
                        self.schedule_syntax_check(&p);
                    }
                    self.set_toast(format!("已使用 {} 格式化代码", res.tool_name));
                }
            }
            Err(err) => self.set_toast(format!("格式化失败: {}", err)),
        }
    }

    fn run_selected_python_snippet(&mut self) {
        let snippet = self.code_view.last_selected_text.clone();
        if snippet.trim().is_empty() {
            self.set_toast("请先选中一段 Python 代码后再按 Alt+Enter 运行");
            return;
        }
        let is_py = self
            .editor
            .active_doc()
            .is_some_and(|d| d.path.is_none() || d.extension().eq_ignore_ascii_case("py"));
        if !is_py {
            self.set_toast("当前标签不是 Python 文件");
            return;
        }
        let cwd = self
            .workspace
            .as_ref()
            .map(|w| w.root().to_path_buf())
            .or_else(|| {
                self.editor
                    .active_doc()
                    .and_then(|d| d.path.as_ref())
                    .and_then(|p| p.parent())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| PathBuf::from("."));

        self.stop_active_execution();
        self.had_recent_error = false;
        self.debug_panel.visible = true;
        self.debug_panel.active_tab = DebugPanelTab::Console;
        let line_cnt = snippet.lines().count().max(1);
        self.debug_panel.push_console(
            "system",
            format!("[RUN] 运行选中代码片段 ({} 行)", line_cnt),
        );
        if let Err(err) = self.runner.start_python_snippet(
            &self.settings.python_path,
            &snippet,
            &cwd,
            self.settings.load_dotenv,
        ) {
            self.had_recent_error = true;
            self.debug_panel.push_console("error", err.clone());
            self.set_toast(err);
        }
    }

    fn show_rename_symbol_modal(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.rename_symbol_dialog.clone() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.rename_symbol_dialog = None;
            return;
        }

        let pal = self.palette;
        let screen = ctx.screen_rect();
        let mut backdrop_pos: Option<Pos2> = None;

        egui::Area::new(Id::new("litepy_rename_sym_backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    r,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 96 } else { 64 }),
                );
                if resp.clicked() {
                    backdrop_pos = resp.interact_pointer_pos();
                }
            });

        let mut confirm = false;
        let mut cancel = false;
        let modal_w = 380.0_f32.min(screen.width() - 32.0);

        let area_resp = egui::Area::new(Id::new("litepy_rename_sym_modal"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let card = egui::Frame::none()
                    .fill(pal.bg_panel)
                    .stroke(Stroke::new(1.5_f32, pal.border_strong))
                    .rounding(Rounding::same(16.0))
                    .shadow(egui::Shadow {
                        offset: egui::vec2(0.0, 12.0),
                        blur: 28.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(if pal.is_dark { 140 } else { 44 }),
                    })
                    .inner_margin(Margin::same(18.0))
                    .show(ui, |ui| {
                        ui.set_width(modal_w - 36.0);
                        ui.spacing_mut().item_spacing.y = 10.0;

                        ui.label(
                            RichText::new("重命名符号 (当前文件)")
                                .size(14.5)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.label(
                            RichText::new(format!("原标识符: {}", dlg.old_name))
                                .monospace()
                                .size(11.5)
                                .color(pal.text_muted),
                        );

                        let resp = egui::Frame::none()
                            .fill(pal.bg_editor)
                            .stroke(Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.6)))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut dlg.input)
                                        .frame(false)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY),
                                )
                            })
                            .inner;
                        if dlg.focus_next {
                            resp.request_focus();
                            dlg.focus_next = false;
                        }
                        let can_ok =
                            !dlg.input.trim().is_empty() && dlg.input.trim() != dlg.old_name;
                        if can_ok
                            && resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            confirm = true;
                        }

                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (cr, c_resp) = ui.allocate_exact_size(
                                        Vec2::new(68.0, 30.0),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        cr,
                                        Rounding::same(9.0),
                                        if c_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            pal.bg_surface
                                        },
                                    );
                                    ui.painter().rect_stroke(
                                        cr,
                                        Rounding::same(9.0),
                                        Stroke::new(1.0_f32, pal.border_strong),
                                    );
                                    let cg = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "取消".to_string(),
                                            FontId::proportional(12.0),
                                            pal.text_secondary,
                                        )
                                    });
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        cr.center(),
                                        cg,
                                        pal.text_secondary,
                                    );
                                    if c_resp.clicked() {
                                        cancel = true;
                                    }

                                    let (or, o_resp) = ui.allocate_exact_size(
                                        Vec2::new(82.0, 30.0),
                                        if can_ok { Sense::click() } else { Sense::hover() },
                                    );
                                    let (obg, ofg) = if can_ok {
                                        (
                                            if o_resp.hovered() {
                                                pal.accent.gamma_multiply(0.92)
                                            } else {
                                                pal.accent
                                            },
                                            Color32::WHITE,
                                        )
                                    } else {
                                        (pal.bg_hover, pal.text_muted)
                                    };
                                    ui.painter().rect_filled(or, Rounding::same(9.0), obg);
                                    let og = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "重命名".to_string(),
                                            FontId::proportional(12.0),
                                            ofg,
                                        )
                                    });
                                    theme::paint_galley_centered(ui.painter(), or.center(), og, ofg);
                                    if can_ok && o_resp.clicked() {
                                        confirm = true;
                                    }
                                },
                            );
                        });
                    });

                let cr = card.response.rect;
                let ribbon = Rect::from_min_size(
                    Pos2::new(cr.left() + 22.0, cr.top() + 3.0),
                    Vec2::new((cr.width() - 44.0).max(20.0), 3.0),
                );
                theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, &pal);
            });

        if cancel {
            self.rename_symbol_dialog = None;
            return;
        }
        if confirm {
            self.rename_symbol_dialog = None;
            let new_name = dlg.input.trim().to_string();
            if let Some(doc) = self.editor.active_doc_mut() {
                let ext = doc.extension().to_string();
                match CodeIntel::rename_in_buffer(&doc.content, &ext, &dlg.old_name, &new_name) {
                    Ok((updated, count)) => {
                        let prev = std::mem::replace(&mut doc.content, updated);
                        doc.push_undo(prev);
                        if let Some(p) = doc.path.clone() {
                            let c = doc.content.clone();
                            self.intel.update_buffer(&p, &c);
                            self.schedule_syntax_check(&p);
                        }
                        self.set_toast(format!(
                            "已重命名 {} 处 {} -> {}",
                            count, dlg.old_name, new_name
                        ));
                    }
                    Err(err) => self.set_toast(err),
                }
            }
            return;
        }

        if dlg.just_opened {
            dlg.just_opened = false;
            self.rename_symbol_dialog = Some(dlg);
        } else if let Some(pos) = backdrop_pos {
            if !area_resp.response.rect.contains(pos) {
                self.rename_symbol_dialog = None;
            } else {
                self.rename_symbol_dialog = Some(dlg);
            }
        } else {
            self.rename_symbol_dialog = Some(dlg);
        }
    }

    fn execute_palette_command(&mut self, ctx: &egui::Context, cmd: PaletteCommand) {
        match cmd {
            PaletteCommand::RunScript => self.run_active_python_file(),
            PaletteCommand::RunSelectedSnippet => self.run_selected_python_snippet(),
            PaletteCommand::StartDebug => {
                if matches!(self.debug.state(), DebugState::Paused { .. }) {
                    self.debug.continue_exec();
                } else if !self.is_debug_active() {
                    self.start_debugging_active_file();
                }
            }
            PaletteCommand::QuickOpen => {
                self.quick_open.open = true;
                self.quick_open.just_opened = true;
                self.quick_open.query.clear();
                self.quick_open.selected_idx = 0;
                self.quick_open.focus_input_next_frame = true;
            }
            PaletteCommand::GlobalSearch => self.open_global_search_with_selection(),
            PaletteCommand::SymbolOutline => {
                if self.editor.active_doc().is_some() {
                    self.symbol_outline.open = true;
                    self.symbol_outline.just_opened = true;
                    self.symbol_outline.query.clear();
                    self.symbol_outline.selected_idx = 0;
                    self.symbol_outline.focus_input_next_frame = true;
                }
            }
            PaletteCommand::FindReferences => self.find_all_references_at_cursor(),
            PaletteCommand::RenameSymbol => self.open_rename_symbol_at_cursor(),
            PaletteCommand::GoToLine => {
                if self.editor.active_doc().is_some() {
                    self.goto_line.open = true;
                    self.goto_line.just_opened = true;
                    self.goto_line.input.clear();
                    self.goto_line.focus_input_next_frame = true;
                }
            }
            PaletteCommand::FindReplace => {
                if self.editor.active_doc().is_some() {
                    self.code_view.active_diff = None;
                    self.code_view.find_open = true;
                    self.code_view.replace_open = true;
                    self.code_view.focus_find_next_frame = true;
                }
            }
            PaletteCommand::FormatCode => self.format_active_document(),
            PaletteCommand::ToggleWordWrap => {
                self.word_wrap = !self.word_wrap;
                self.save_persisted_config();
                self.set_toast(if self.word_wrap {
                    "已开启自动换行 (Alt+Z)"
                } else {
                    "已关闭自动换行 (Alt+Z)"
                });
            }
            PaletteCommand::ToggleIndentGuides => {
                self.settings.show_indent_guides = !self.settings.show_indent_guides;
                self.save_persisted_config();
                self.set_toast(if self.settings.show_indent_guides {
                    "已开启缩进参考线"
                } else {
                    "已关闭缩进参考线"
                });
            }
            PaletteCommand::ToggleGitBlame => {
                self.settings.show_git_blame = !self.settings.show_git_blame;
                self.last_blame_cursor = None;
                self.save_persisted_config();
                self.set_toast(if self.settings.show_git_blame {
                    "已开启行内 Git Blame"
                } else {
                    "已关闭行内 Git Blame"
                });
            }
            PaletteCommand::TrimTrailingWhitespace => {
                if let Some(doc) = self.editor.active_doc_mut() {
                    if doc.trim_trailing_whitespace() {
                        if let Some(p) = doc.path.clone() {
                            let content = doc.content.clone();
                            self.intel.update_buffer(&p, &content);
                        }
                        self.set_toast("已清理当前文件行尾空格");
                    } else {
                        self.set_toast("当前文件没有多余行尾空格");
                    }
                }
            }
            PaletteCommand::ToggleTerminal => {
                if self.debug_panel.visible
                    && self.debug_panel.active_tab == DebugPanelTab::Terminal
                {
                    self.debug_panel.visible = false;
                } else {
                    self.debug_panel.visible = true;
                    self.debug_panel.active_tab = DebugPanelTab::Terminal;
                    self.debug_panel.focus_terminal_next_frame = true;
                    self.ensure_terminal_started();
                }
                self.save_persisted_config();
            }
            PaletteCommand::GitPullKeepLocal => {
                self.handle_git_action(GitPanelAction::PullKeepLocal);
            }
            PaletteCommand::GitBranches => {
                self.sidebar.visible = true;
                self.sidebar.active_tab = SidebarTab::Git;
                self.sidebar.git.branch_menu_open = true;
                if let Some(root) = self.git_repo_root() {
                    self.git_worker.request_snapshot(root);
                }
            }
            PaletteCommand::SwitchTheme(kind) => {
                self.set_theme_kind(ctx, kind);
            }
            PaletteCommand::OpenSettings => {
                self.settings_modal.open = true;
                self.settings_modal.just_opened = true;
            }
            PaletteCommand::ToggleSidebar => {
                self.sidebar.visible = !self.sidebar.visible;
            }
            PaletteCommand::CloseOtherTabs => {
                if let Some(idx) = self.editor.active_tab {
                    self.request_close_action(ctx, PendingCloseAction::OtherTabs(idx));
                }
            }
            PaletteCommand::OpenFolder => self.pick_and_open_folder(None),
            PaletteCommand::NewFile => {
                self.code_view.active_diff = None;
                self.editor.new_untitled();
            }
            PaletteCommand::SaveFile => self.save_active_document(),
        }
    }
}

impl eframe::App for LitePyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Track window inner size for debounced layout persistence
        let screen_sz = ctx.screen_rect().size();
        if screen_sz.x >= 400.0
            && screen_sz.y >= 300.0
            && ((screen_sz.x - self.window_width).abs() > 2.0
                || (screen_sz.y - self.window_height).abs() > 2.0)
        {
            self.window_width = screen_sz.x.clamp(900.0, 3840.0);
            self.window_height = screen_sz.y.clamp(600.0, 2160.0);
            self.layout_dirty_since = Some(Instant::now());
        }

        // Intercept OS window close when any tab has unsaved changes
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_window_close {
            let has_dirty = self.editor.tabs.iter().any(|t| t.is_dirty);
            if has_dirty {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_close = Some(PendingCloseAction::Window);
                self.pending_close_just_opened = true;
            } else {
                self.save_persisted_config();
            }
        }

        self.poll_background_events();
        self.check_external_file_changes(ctx);
        self.handle_global_shortcuts(ctx);

        if self
            .layout_dirty_since
            .is_some_and(|ts| ts.elapsed() >= Duration::from_millis(800))
        {
            self.layout_dirty_since = None;
            self.save_persisted_config();
        }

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
        let (cursor_line, cursor_col, active_line_ending) = self
            .editor
            .active_doc()
            .map(|d| (d.cursor_line, d.cursor_col, Some(d.line_ending)))
            .unwrap_or((1, 1, None));
        let status_msg = self.status_toast.as_ref().map(|(m, _)| m.as_str());
        let mut status_action = None;

        let (diag_errors, diag_warnings, all_diagnostics) = {
            let mut errs = 0usize;
            let mut warns = 0usize;
            let mut all: Vec<Diagnostic> = Vec::new();
            for list in self.diagnostics_by_file.values() {
                for d in list {
                    match d.severity {
                        DiagnosticSeverity::Error => errs += 1,
                        DiagnosticSeverity::Warning => warns += 1,
                    }
                    all.push(d.clone());
                }
            }
            all.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
            (errs, warns, all)
        };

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
                    diagnostic_errors: diag_errors,
                    diagnostic_warnings: diag_warnings,
                    cursor_line,
                    cursor_col,
                    active_file_encoding: "UTF-8",
                    line_ending: active_line_ending,
                    word_wrap: self.word_wrap,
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
                    self.save_persisted_config();
                }
                StatusBarAction::OpenProblemsTab => {
                    self.debug_panel.visible = true;
                    self.debug_panel.active_tab = DebugPanelTab::Problems;
                    self.save_persisted_config();
                }
                StatusBarAction::OpenSettings => {
                    self.settings_modal.open = true;
                    self.settings_modal.just_opened = true;
                    self.theme_menu_open = false;
                }
                StatusBarAction::ToggleWordWrap => {
                    self.word_wrap = !self.word_wrap;
                    self.save_persisted_config();
                    self.set_toast(if self.word_wrap {
                        "已开启自动换行 (Alt+Z)"
                    } else {
                        "已关闭自动换行 (Alt+Z)"
                    });
                }
                StatusBarAction::ToggleLineEnding => {
                    if let Some(doc) = self.editor.active_doc_mut() {
                        let next = match doc.line_ending {
                            LineEnding::Lf => LineEnding::Crlf,
                            LineEnding::Crlf => LineEnding::Lf,
                        };
                        doc.set_line_ending(next);
                        self.set_toast(format!("已切换行尾序列为 {} (保存生效)", next.label()));
                    }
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
            let side_resp = egui::SidePanel::left("left_sidebar")
                .default_width(self.sidebar_width)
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
            let measured_w = side_resp.response.rect.width().clamp(190.0, 480.0);
            if (measured_w - self.sidebar_width).abs() > 1.5 {
                self.sidebar_width = measured_w;
                self.layout_dirty_since = Some(Instant::now());
            }
        }
        if let Some(act) = sidebar_action {
            self.handle_sidebar_action(act);
        }

        // 5. Collapsible Debug Panel
        let workspace_root = self.workspace.as_ref().map(|w| w.root().to_path_buf());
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
                        &all_diagnostics,
                        workspace_root.as_deref(),
                        &pal,
                    );
                });
        }
        for act in debug_actions {
            self.handle_debug_panel_action(ctx, act);
        }

        // 6. Central Editor Area
        let dbg_state = self.debug.state().clone();
        let modals_blocking_hover = self.settings_modal.open
            || self.theme_menu_open
            || self.folder_menu_open
            || self.pending_open_folder.is_some()
            || self.quick_open.open
            || self.goto_line.open
            || self.command_palette.open
            || self.symbol_outline.open
            || self.file_op_dialog.is_some()
            || self.rename_symbol_dialog.is_some()
            || self.pending_close.is_some()
            || self.cond_bp_editor.is_some();
        let active_norm_path = self
            .editor
            .active_doc()
            .and_then(|d| d.path.as_deref())
            .map(normalize_path);
        let active_line = self
            .editor
            .active_doc()
            .map(|d| d.cursor_line.max(1))
            .unwrap_or(1);
        if self.settings.show_git_blame && self.git_snapshot.is_repo {
            if let Some(p) = &active_norm_path {
                let key = (p.clone(), active_line);
                if self.last_blame_cursor.as_ref() != Some(&key) {
                    self.last_blame_cursor = Some(key.clone());
                    if !self.blame_cache.contains_key(&key) {
                        self.pending_blame_check = Some((p.clone(), active_line, Instant::now()));
                    }
                }
            }
        }
        let active_blame: Option<GitBlameInfo> = if self.settings.show_git_blame {
            active_norm_path
                .as_ref()
                .and_then(|p| self.blame_cache.get(&(p.clone(), active_line)))
                .and_then(|opt| opt.clone())
        } else {
            None
        };
        let active_diags: Vec<Diagnostic> = active_norm_path
            .as_ref()
            .and_then(|p| self.diagnostics_by_file.get(p))
            .cloned()
            .unwrap_or_default();
        let active_gutter_diff: BTreeMap<usize, GutterDiffKind> = active_norm_path
            .as_ref()
            .and_then(|p| self.gutter_diffs.get(p))
            .cloned()
            .unwrap_or_default();
        let mut code_actions = Vec::new();
        egui::CentralPanel::default()
            .frame(theme::panel_frame(pal.bg_editor))
            .show(ctx, |ui| {
                code_actions = code_view::show(
                    ui,
                    &mut self.editor,
                    &self.highlighter,
                    &mut self.intel,
                    workspace_root.as_deref(),
                    &self.recent_folders,
                    &active_diags,
                    &active_gutter_diff,
                    active_blame.as_ref(),
                    &dbg_state,
                    self.settings.font_size,
                    self.settings.tab_size,
                    self.word_wrap,
                    self.settings.show_indent_guides,
                    modals_blocking_hover,
                    &mut self.code_view,
                    &pal,
                );
            });
        for act in code_actions {
            self.handle_code_view_action(ctx, act);
        }

        // 7. Floating Popups & Modals
        self.show_folder_context_menu(ctx);
        self.show_theme_dropdown(ctx);
        self.show_open_folder_choice_modal(ctx);
        self.show_conditional_bp_popover(ctx);
        self.show_file_op_dialog(ctx);
        self.show_rename_symbol_modal(ctx);
        self.show_unsaved_guard_modal(ctx);
        if let Some(cmd) =
            quick_open::show_command_palette(ctx, &mut self.command_palette, &pal)
        {
            self.execute_palette_command(ctx, cmd);
        }
        if self.symbol_outline.open {
            let symbols = self
                .editor
                .active_doc()
                .map(|d| self.intel.file_symbols(d.path.as_deref(), &d.content))
                .unwrap_or_default();
            if let Some((line, col)) =
                quick_open::show_symbol_outline(ctx, &mut self.symbol_outline, &symbols, &pal)
            {
                if let Some(idx) = self.editor.active_tab {
                    let char_idx = self.editor.tabs[idx].char_index_for_line(line) + col;
                    self.editor.tabs[idx].cursor_line = line;
                    self.editor.tabs[idx].cursor_col = col + 1;
                    self.code_view.pending_scroll_to_line = Some(line);
                    self.code_view.pending_cursor_char_idx = Some(char_idx);
                    self.code_view.pending_focus_editor = true;
                }
            }
        }
        if let Some(picked_file) =
            quick_open::show_quick_open(ctx, &mut self.quick_open, self.workspace.as_ref(), &pal)
        {
            self.open_file_at(picked_file, None);
        }
        let max_line = self
            .editor
            .active_doc()
            .map(|d| d.line_count())
            .unwrap_or(1);
        if let Some(target_line) =
            quick_open::show_goto_line(ctx, &mut self.goto_line, max_line, &pal)
        {
            if let Some(idx) = self.editor.active_tab {
                let char_idx = self.editor.tabs[idx].char_index_for_line(target_line);
                self.editor.tabs[idx].cursor_line = target_line;
                self.editor.tabs[idx].cursor_col = 1;
                self.code_view.pending_scroll_to_line = Some(target_line);
                self.code_view.pending_cursor_char_idx = Some(char_idx);
                self.code_view.pending_focus_editor = true;
            }
        }
        self.show_settings_window(ctx);
        self.handle_drag_and_drop(ctx);

        if self.runner.is_running()
            || (self.terminal.is_running()
                && self.debug_panel.visible
                && self.debug_panel.active_tab == DebugPanelTab::Terminal)
        {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if self.is_debug_active()
            || self.git_worker.is_busy()
            || self.intel.is_indexing()
            || self.search_worker.is_searching()
            || self.syntax_checker.is_checking()
            || self.pending_diag_check.is_some()
            || self.pending_blame_check.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.terminal.is_running() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }
}
