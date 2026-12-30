use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;

use egui::text::LayoutJob;
use egui::{Color32, FontId, Stroke, TextFormat};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, ScopeSelectors, Style, StyleModifier, Theme, ThemeItem,
    ThemeSet, ThemeSettings,
};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

use crate::types::Breakpoint;
use crate::workspace::{is_likely_binary, normalize_workspace_path};

/// Maximum number of undo snapshots retained per open document tab.
pub const MAX_UNDO_HISTORY: usize = 100;

/// Maximum file size (16 MiB) allowed to be opened in the text editor.
pub const MAX_OPEN_FILE_SIZE: u64 = 16 * 1024 * 1024;

/// Default vibrant syntect theme used for code highlighting.
pub const DEFAULT_SYNTAX_THEME: &str = "strawberry-milk";

/// Maximum cached `LayoutJob` entries kept in `SyntaxHighlighter`.
const HIGHLIGHT_CACHE_CAPACITY: usize = 8;

/// Warm amber background tint for the active debugger execution line (dark themes).
const ACTIVE_DEBUG_LINE_BG_DARK: Color32 = Color32::from_rgb(0x3D, 0x33, 0x1E);

/// Soft warm butter-yellow background tint for the active debugger execution line (light themes).
const ACTIVE_DEBUG_LINE_BG_LIGHT: Color32 = Color32::from_rgb(0xFE, 0xF0, 0xA8);

/// Normalizes a file path consistently across editor tabs, breakpoints, and DAP events.
pub fn normalize_path(path: &Path) -> PathBuf {
    normalize_workspace_path(path)
}

/// Represents an open document buffer in the editor tab bar.
#[derive(Debug, Clone)]
pub struct DocumentTab {
    pub path: Option<PathBuf>,
    pub title: String,
    pub content: String,
    pub is_dirty: bool,
    pub cursor_line: usize,
    pub cursor_col: usize,
    undo_stack: VecDeque<String>,
    redo_stack: Vec<String>,
    saved_content: String,
}

impl DocumentTab {
    /// Creates a new unsaved document tab with the given display title.
    pub fn new_untitled(title: impl Into<String>) -> Self {
        Self {
            path: None,
            title: title.into(),
            content: String::new(),
            is_dirty: false,
            cursor_line: 1,
            cursor_col: 1,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            saved_content: String::new(),
        }
    }

    /// Reads a text file from disk into a `DocumentTab`.
    /// Refuses files larger than `MAX_OPEN_FILE_SIZE` or containing binary NUL bytes.
    pub fn from_file(path: PathBuf) -> Result<Self, String> {
        let normalized = normalize_path(&path);
        let content = read_text_file(&normalized)?;
        let title = normalized
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| normalized.display().to_string());

        Ok(Self {
            path: Some(normalized),
            title,
            saved_content: content.clone(),
            content,
            is_dirty: false,
            cursor_line: 1,
            cursor_col: 1,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Returns the lowercase file extension (without leading dot), or `""` for untitled files.
    pub fn extension(&self) -> &str {
        self.path
            .as_deref()
            .and_then(Path::extension)
            .and_then(|e| e.to_str())
            .unwrap_or("")
    }

    /// Pushes a previous buffer snapshot onto the bounded undo history and clears redo history.
    pub fn push_undo(&mut self, previous_content: String) {
        if self.undo_stack.back().map(String::as_str) == Some(previous_content.as_str()) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(previous_content);
        self.redo_stack.clear();
        self.is_dirty = self.content != self.saved_content;
    }

    /// Snapshots the current buffer content onto the undo stack before an in-place edit.
    #[allow(dead_code)]
    pub fn record_snapshot(&mut self) {
        let snapshot = self.content.clone();
        self.push_undo(snapshot);
    }

    /// Replaces the document content while recording the prior state for undo.
    #[allow(dead_code)]
    pub fn set_content(&mut self, new_content: String) {
        if self.content == new_content {
            return;
        }
        let previous = std::mem::replace(&mut self.content, new_content);
        self.push_undo(previous);
    }

    /// Reverts the document to the most recent undo snapshot.
    /// Returns `true` if the buffer changed.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop_back() else {
            return false;
        };
        let current = std::mem::replace(&mut self.content, prev);
        self.redo_stack.push(current);
        self.is_dirty = self.content != self.saved_content;
        true
    }

    /// Re-applies the most recently undone snapshot.
    /// Returns `true` if the buffer changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.content, next);
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(current);
        self.is_dirty = self.content != self.saved_content;
        true
    }

    /// Returns whether an undo operation is currently available.
    #[allow(dead_code)]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns whether a redo operation is currently available.
    #[allow(dead_code)]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Writes the document content to its associated file path.
    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = self.path.as_ref() else {
            return Err("Document has no file path; use save_as first".to_string());
        };
        fs::write(path, &self.content)
            .map_err(|e| format!("Failed to save {}: {}", path.display(), e))?;
        self.saved_content = self.content.clone();
        self.is_dirty = false;
        Ok(())
    }

    /// Writes the document content to `path`, updating the tab's path and title.
    pub fn save_as(&mut self, path: PathBuf) -> Result<(), String> {
        fs::write(&path, &self.content)
            .map_err(|e| format!("Failed to save {}: {}", path.display(), e))?;
        let normalized = normalize_path(&path);
        self.title = normalized
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| normalized.display().to_string());
        self.path = Some(normalized);
        self.saved_content = self.content.clone();
        self.is_dirty = false;
        Ok(())
    }

    /// Reloads the document from disk.
    pub fn reload(&mut self) -> Result<(), String> {
        let Some(path) = self.path.as_ref() else {
            return Err("Cannot reload an untitled document".to_string());
        };
        let disk_content = read_text_file(path)?;
        if self.content != disk_content {
            let previous = std::mem::replace(&mut self.content, disk_content.clone());
            self.push_undo(previous);
        }
        self.saved_content = disk_content;
        self.is_dirty = false;
        Ok(())
    }

    /// Returns the number of lines in the document (always >= 1).
    pub fn line_count(&self) -> usize {
        self.content.bytes().filter(|&b| b == b'\n').count() + 1
    }

    /// Finds all occurrences of `query` in this document.
    /// Returns `(line, column)` pairs where both `line` and `column` are 1-based (char column).
    pub fn find_matches(&self, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
        if query.is_empty() {
            return Vec::new();
        }
        let needle = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };

        let mut matches = Vec::new();
        for (line_idx, raw_line) in self.content.split('\n').enumerate() {
            let line_clean = raw_line.trim_end_matches('\r');
            let haystack = if case_sensitive {
                std::borrow::Cow::Borrowed(line_clean)
            } else {
                std::borrow::Cow::Owned(line_clean.to_lowercase())
            };

            let mut search_from = 0usize;
            while search_from <= haystack.len() {
                let Some(rel_pos) = haystack[search_from..].find(&needle) else {
                    break;
                };
                let match_byte_pos = search_from + rel_pos;
                let col = haystack[..match_byte_pos].chars().count() + 1;
                matches.push((line_idx + 1, col));

                let step = needle.len().max(1);
                search_from = match_byte_pos + step;
            }
        }
        matches
    }

    /// Updates `cursor_line` and `cursor_col` (1-based) from an `egui` char cursor index.
    pub fn update_cursor_from_char_index(&mut self, char_index: usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for (i, ch) in self.content.chars().enumerate() {
            if i >= char_index {
                break;
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        self.cursor_line = line;
        self.cursor_col = col;
    }

    /// Returns the char index (compatible with `egui::text::CCursor`) at the start of a 1-based line.
    pub fn char_index_for_line(&self, line_1_based: usize) -> usize {
        if line_1_based <= 1 {
            return 0;
        }
        let mut current_line = 1usize;
        for (idx, ch) in self.content.chars().enumerate() {
            if ch == '\n' {
                current_line += 1;
                if current_line == line_1_based {
                    return idx + 1;
                }
            }
        }
        self.content.chars().count()
    }
}

/// Manages all open editor tabs, active tab selection, and source breakpoints.
#[derive(Debug, Default)]
pub struct EditorState {
    pub tabs: Vec<DocumentTab>,
    pub active_tab: Option<usize>,
    pub breakpoints: BTreeMap<PathBuf, BTreeSet<usize>>,
    untitled_counter: usize,
}

impl EditorState {
    /// Creates an empty editor state with no open tabs.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a file in a tab, or focuses its existing tab if already open.
    /// Returns the tab index.
    pub fn open_file(&mut self, path: PathBuf) -> Result<usize, String> {
        let normalized = normalize_path(&path);
        if let Some(existing_idx) = self
            .tabs
            .iter()
            .position(|tab| tab.path.as_deref() == Some(normalized.as_path()))
        {
            self.active_tab = Some(existing_idx);
            return Ok(existing_idx);
        }

        let tab = DocumentTab::from_file(normalized)?;
        self.tabs.push(tab);
        let idx = self.tabs.len() - 1;
        self.active_tab = Some(idx);
        Ok(idx)
    }

    /// Opens a file and positions the tab's cursor at `line` (1-based).
    pub fn open_file_at_line(&mut self, path: PathBuf, line: usize) -> Result<usize, String> {
        let idx = self.open_file(path)?;
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.cursor_line = line.max(1);
            tab.cursor_col = 1;
        }
        Ok(idx)
    }

    /// Creates and activates a new untitled tab, returning its index.
    pub fn new_untitled(&mut self) -> usize {
        self.untitled_counter += 1;
        let title = format!("Untitled-{}", self.untitled_counter);
        self.tabs.push(DocumentTab::new_untitled(title));
        let idx = self.tabs.len() - 1;
        self.active_tab = Some(idx);
        idx
    }

    /// Closes the tab at `idx` and keeps `active_tab` pointing to a valid neighbor if possible.
    pub fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.active_tab = None;
            return;
        }
        match self.active_tab {
            Some(active) if active == idx => {
                self.active_tab = Some(idx.min(self.tabs.len() - 1));
            }
            Some(active) if active > idx => {
                self.active_tab = Some(active - 1);
            }
            None => {
                self.active_tab = Some(0);
            }
            _ => {}
        }
    }

    /// Closes all tabs except the one at `keep_idx`, leaving only it open and active.
    /// Does nothing if `keep_idx` is out of bounds.
    #[allow(dead_code)]
    pub fn close_other_tabs(&mut self, keep_idx: usize) {
        if keep_idx >= self.tabs.len() {
            return;
        }
        let kept = self.tabs.swap_remove(keep_idx);
        self.tabs.clear();
        self.tabs.push(kept);
        self.active_tab = Some(0);
    }

    /// Closes all tabs strictly to the right of `idx` (`idx + 1..`).
    /// Clamps `active_tab` to `Some(idx)` if the previously active tab was closed.
    /// Does nothing if `idx` is out of bounds.
    #[allow(dead_code)]
    pub fn close_tabs_to_right(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.truncate(idx + 1);
        if let Some(active) = self.active_tab {
            if active > idx {
                self.active_tab = Some(idx);
            }
        }
    }

    /// Closes all open tabs and clears `active_tab`.
    #[allow(dead_code)]
    pub fn close_all_tabs(&mut self) {
        self.tabs.clear();
        self.active_tab = None;
    }

    /// Returns an immutable reference to the active document tab, if any.
    pub fn active_doc(&self) -> Option<&DocumentTab> {
        self.active_tab.and_then(|idx| self.tabs.get(idx))
    }

    /// Returns a mutable reference to the active document tab, if any.
    pub fn active_doc_mut(&mut self) -> Option<&mut DocumentTab> {
        self.active_tab.and_then(|idx| self.tabs.get_mut(idx))
    }

    /// Saves the currently active document tab.
    pub fn save_active(&mut self) -> Result<(), String> {
        let Some(doc) = self.active_doc_mut() else {
            return Err("No active document to save".to_string());
        };
        doc.save()
    }

    /// Saves all dirty tabs that already have a backing file path.
    #[allow(dead_code)]
    pub fn save_all(&mut self) -> Result<(), String> {
        for tab in &mut self.tabs {
            if tab.is_dirty && tab.path.is_some() {
                tab.save()?;
            }
        }
        Ok(())
    }

    /// Toggles a breakpoint at 1-based `line` for `file`.
    /// Returns `true` if the breakpoint was added, or `false` if removed (or if `line == 0`).
    pub fn toggle_breakpoint(&mut self, file: &Path, line: usize) -> bool {
        if line == 0 {
            return false;
        }
        let normalized = normalize_path(file);
        let lines = self.breakpoints.entry(normalized.clone()).or_default();
        let added = if lines.contains(&line) {
            lines.remove(&line);
            false
        } else {
            lines.insert(line);
            true
        };
        if lines.is_empty() {
            self.breakpoints.remove(&normalized);
        }
        added
    }

    /// Removes a specific breakpoint if present. Returns `true` if it existed.
    pub fn remove_breakpoint(&mut self, file: &Path, line: usize) -> bool {
        let normalized = normalize_path(file);
        if let Some(lines) = self.breakpoints.get_mut(&normalized) {
            let existed = lines.remove(&line);
            if lines.is_empty() {
                self.breakpoints.remove(&normalized);
            }
            existed
        } else {
            false
        }
    }

    /// Clears all breakpoints across all files.
    #[allow(dead_code)]
    pub fn clear_breakpoints(&mut self) {
        self.breakpoints.clear();
    }

    /// Returns whether a breakpoint is set on `file` at 1-based `line`.
    #[allow(dead_code)]
    pub fn has_breakpoint(&self, file: &Path, line: usize) -> bool {
        let normalized = normalize_path(file);
        self.breakpoints
            .get(&normalized)
            .map(|lines| lines.contains(&line))
            .unwrap_or(false)
    }

    /// Returns sorted 1-based breakpoint line numbers for `file`.
    pub fn breakpoints_for_file(&self, file: &Path) -> Vec<usize> {
        let normalized = normalize_path(file);
        self.breakpoints
            .get(&normalized)
            .map(|lines| lines.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Returns all breakpoints across all files as `crate::types::Breakpoint` entries.
    pub fn all_breakpoints(&self) -> Vec<Breakpoint> {
        let mut out = Vec::new();
        for (file, lines) in &self.breakpoints {
            for &line in lines {
                out.push(Breakpoint {
                    file: file.clone(),
                    line,
                    enabled: true,
                    condition: None,
                });
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HighlightCacheKey {
    extension: String,
    content_hash: u64,
    content_len: usize,
    font_size_bits: u32,
    active_debug_line: Option<usize>,
    theme_name: String,
}

/// Syntax highlighter backed by `syntect` (`default-fancy`) with an internal `LayoutJob` cache
/// so 60fps `egui` repaints do not re-tokenize unchanged buffers.
pub struct SyntaxHighlighter {
    syntax_set: SyntaxSet,
    theme_set: ThemeSet,
    theme_name: String,
    cache: Mutex<Vec<(HighlightCacheKey, LayoutJob)>>,
}

impl Default for SyntaxHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxHighlighter {
    /// Initializes default syntect syntaxes (with newlines), built-in fallback themes,
    /// and 6 programmatic themes (`strawberry-milk`, `matcha-pudding`, `aurora-dark`,
    /// `vibrant-light`, `dracula-neon`, `emerald-forest`).
    pub fn new() -> Self {
        let syntax_set = SyntaxSet::load_defaults_newlines();
        let mut theme_set = ThemeSet::load_defaults();
        for (name, theme) in build_vibrant_themes() {
            theme_set.themes.insert(name, theme);
        }

        let theme_name = if theme_set.themes.contains_key(DEFAULT_SYNTAX_THEME) {
            DEFAULT_SYNTAX_THEME.to_string()
        } else {
            theme_set
                .themes
                .keys()
                .next()
                .cloned()
                .unwrap_or_default()
        };

        Self {
            syntax_set,
            theme_set,
            theme_name,
            cache: Mutex::new(Vec::with_capacity(HIGHLIGHT_CACHE_CAPACITY)),
        }
    }

    /// Switches the active highlighting theme if present in `ThemeSet`.
    pub fn set_theme(&mut self, theme_name: &str) -> bool {
        if self.theme_set.themes.contains_key(theme_name) {
            if self.theme_name != theme_name {
                self.theme_name = theme_name.to_string();
                self.clear_cache();
            }
            true
        } else {
            false
        }
    }

    /// Returns the list of available syntect theme names.
    #[allow(dead_code)]
    pub fn available_themes(&self) -> Vec<String> {
        let mut names: Vec<String> = self.theme_set.themes.keys().cloned().collect();
        names.sort();
        names
    }

    /// Clears the cached `LayoutJob` entries.
    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    fn active_debug_bg(&self) -> Color32 {
        if matches!(
            self.theme_name.as_str(),
            "vibrant-light" | "strawberry-milk" | "matcha-pudding"
        ) || self.theme_name.contains("light")
        {
            ACTIVE_DEBUG_LINE_BG_LIGHT
        } else {
            ACTIVE_DEBUG_LINE_BG_DARK
        }
    }

    /// Highlights `code` for `extension` into an `egui::text::LayoutJob`.
    /// Uses a lightweight cache keyed by `(extension, content_hash, content_len, font_size, active_debug_line, theme)`.
    pub fn highlight_to_layout_job(
        &self,
        code: &str,
        extension: &str,
        font_size: f32,
        active_debug_line: Option<usize>,
    ) -> LayoutJob {
        let clean_ext = extension.trim_start_matches('.').to_ascii_lowercase();
        let key = HighlightCacheKey {
            extension: clean_ext.clone(),
            content_hash: hash_str(code),
            content_len: code.len(),
            font_size_bits: font_size.to_bits(),
            active_debug_line,
            theme_name: self.theme_name.clone(),
        };

        if let Ok(mut cache) = self.cache.lock() {
            if let Some(pos) = cache.iter().position(|(k, _)| *k == key) {
                let entry = cache.remove(pos);
                let job = entry.1.clone();
                cache.push(entry);
                return job;
            }
        }

        let job = self.build_layout_job(code, &clean_ext, font_size, active_debug_line);

        if let Ok(mut cache) = self.cache.lock() {
            if cache.len() >= HIGHLIGHT_CACHE_CAPACITY {
                cache.remove(0);
            }
            cache.push((key, job.clone()));
        }

        job
    }

    fn build_layout_job(
        &self,
        code: &str,
        clean_ext: &str,
        font_size: f32,
        active_debug_line: Option<usize>,
    ) -> LayoutJob {
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;

        if code.is_empty() {
            return job;
        }

        let syntax = self
            .syntax_set
            .find_syntax_by_extension(clean_ext)
            .or_else(|| self.syntax_set.find_syntax_by_token(clean_ext))
            .unwrap_or_else(|| self.syntax_set.find_syntax_plain_text());

        let Some(theme) = self
            .theme_set
            .themes
            .get(&self.theme_name)
            .or_else(|| self.theme_set.themes.values().next())
        else {
            job.append(
                code,
                0.0,
                TextFormat {
                    font_id: FontId::monospace(font_size),
                    color: Color32::from_rgb(212, 217, 226),
                    ..Default::default()
                },
            );
            return job;
        };

        let mut highlighter = HighlightLines::new(syntax, theme);
        let font_id = FontId::monospace(font_size);
        let debug_bg = self.active_debug_bg();

        for (idx, line) in LinesWithEndings::from(code).enumerate() {
            let line_no = idx + 1;
            let is_debug_line = active_debug_line == Some(line_no);
            let bg = if is_debug_line {
                debug_bg
            } else {
                Color32::TRANSPARENT
            };

            let ranges = highlighter
                .highlight_line(line, &self.syntax_set)
                .unwrap_or_else(|_| vec![(Style::default(), line)]);

            for (style, text) in ranges {
                let fg = Color32::from_rgba_unmultiplied(
                    style.foreground.r,
                    style.foreground.g,
                    style.foreground.b,
                    style.foreground.a,
                );
                let underline = if style.font_style.contains(FontStyle::UNDERLINE) {
                    Stroke::new(1.0_f32, fg)
                } else {
                    Stroke::NONE
                };
                let format = TextFormat {
                    font_id: font_id.clone(),
                    color: fg,
                    background: bg,
                    italics: style.font_style.contains(FontStyle::ITALIC),
                    underline,
                    ..Default::default()
                };
                job.append(text, 0.0, format);
            }
        }

        job
    }

    #[cfg(test)]
    fn cache_len(&self) -> usize {
        self.cache.lock().map(|c| c.len()).unwrap_or(0)
    }
}

struct PaletteSpec {
    name: &'static str,
    bg: SyntectColor,
    fg: SyntectColor,
    comment: SyntectColor,
    keyword: SyntectColor,
    function: SyntectColor,
    string: SyntectColor,
    number: SyntectColor,
    type_name: SyntectColor,
    operator: SyntectColor,
    parameter: SyntectColor,
    parameter_italic: bool,
    attribute: SyntectColor,
    invalid: SyntectColor,
}

const fn rgb(r: u8, g: u8, b: u8) -> SyntectColor {
    SyntectColor { r, g, b, a: 0xFF }
}

fn scope_item(selector: &str, color: SyntectColor, font_style: Option<FontStyle>) -> ThemeItem {
    ThemeItem {
        scope: ScopeSelectors::from_str(selector).expect("valid syntect scope selector"),
        style: StyleModifier {
            foreground: Some(color),
            background: None,
            font_style,
        },
    }
}

fn build_theme_from_spec(spec: PaletteSpec) -> Theme {
    let param_style = if spec.parameter_italic {
        Some(FontStyle::ITALIC)
    } else {
        None
    };

    Theme {
        name: Some(spec.name.to_string()),
        author: Some("LitePy".to_string()),
        settings: ThemeSettings {
            foreground: Some(spec.fg),
            background: Some(spec.bg),
            caret: Some(spec.fg),
            ..ThemeSettings::default()
        },
        scopes: vec![
            scope_item(
                "comment, punctuation.definition.comment",
                spec.comment,
                Some(FontStyle::ITALIC),
            ),
            scope_item(
                "keyword, storage, storage.type, storage.modifier, keyword.control, keyword.other",
                spec.keyword,
                None,
            ),
            scope_item(
                "keyword.operator, punctuation.separator, punctuation.accessor, entity.name.tag, meta.tag, punctuation.definition.tag",
                spec.operator,
                None,
            ),
            scope_item(
                "entity.name.function, support.function, meta.function-call, variable.function",
                spec.function,
                None,
            ),
            scope_item(
                "string, string.quoted, punctuation.definition.string",
                spec.string,
                None,
            ),
            scope_item(
                "constant.numeric, constant.language, constant.character, constant.other, support.constant",
                spec.number,
                None,
            ),
            scope_item(
                "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, entity.other.inherited-class, support.type, support.class",
                spec.type_name,
                None,
            ),
            scope_item(
                "variable.parameter, variable.language, meta.decorator, entity.name.decorator, punctuation.definition.decorator",
                spec.parameter,
                param_style,
            ),
            scope_item(
                "variable.other.member, meta.attribute, entity.other.attribute-name",
                spec.attribute,
                None,
            ),
            scope_item("invalid, invalid.illegal", spec.invalid, None),
        ],
    }
}

fn build_vibrant_themes() -> Vec<(String, Theme)> {
    let specs = [
        // 1. Strawberry Milk (甜美亮色 Q 版默认 — crisp berry ink on warm milk-cream)
        PaletteSpec {
            name: "strawberry-milk",
            bg: rgb(0xFF, 0xF9, 0xFB),
            fg: rgb(0x3A, 0x2C, 0x42),
            comment: rgb(0x9E, 0x82, 0xAA),
            keyword: rgb(0xE1, 0x3D, 0x82),
            function: rgb(0x3B, 0x82, 0xF6),
            string: rgb(0x16, 0xA0, 0x75),
            number: rgb(0xEA, 0x6A, 0x32),
            type_name: rgb(0xC4, 0x78, 0x18),
            operator: rgb(0x8B, 0x5C, 0xF6),
            parameter: rgb(0xDB, 0x27, 0x77),
            parameter_italic: true,
            attribute: rgb(0x63, 0x66, 0xF1),
            invalid: rgb(0xE1, 0x1D, 0x48),
        },
        // 2. Matcha Pudding (治愈浅绿 — deep pine ink on creamy matcha)
        PaletteSpec {
            name: "matcha-pudding",
            bg: rgb(0xF7, 0xFC, 0xF8),
            fg: rgb(0x26, 0x3A, 0x33),
            comment: rgb(0x7A, 0x99, 0x8C),
            keyword: rgb(0x15, 0x80, 0x3D),
            function: rgb(0x02, 0x84, 0xC7),
            string: rgb(0xC2, 0x78, 0x03),
            number: rgb(0xE1, 0x1D, 0x48),
            type_name: rgb(0x7C, 0x3A, 0xED),
            operator: rgb(0x0D, 0x94, 0x88),
            parameter: rgb(0xD9, 0x77, 0x06),
            parameter_italic: true,
            attribute: rgb(0x03, 0x69, 0xA1),
            invalid: rgb(0xDC, 0x26, 0x26),
        },
        // 3. Aurora Dark (Catppuccin Mocha / Tokyo Night inspired — vivid & luminous)
        PaletteSpec {
            name: "aurora-dark",
            bg: rgb(0x21, 0x25, 0x3B),
            fg: rgb(0xE6, 0xEC, 0xF8),
            comment: rgb(0x7C, 0x85, 0xA6),
            keyword: rgb(0xC7, 0x92, 0xEA),
            function: rgb(0x6C, 0xB6, 0xFF),
            string: rgb(0x8C, 0xE0, 0x9A),
            number: rgb(0xFF, 0xAD, 0x70),
            type_name: rgb(0xF7, 0xD0, 0x70),
            operator: rgb(0x67, 0xE8, 0xF9),
            parameter: rgb(0xFF, 0xAD, 0x70),
            parameter_italic: true,
            attribute: rgb(0x93, 0xC5, 0xFD),
            invalid: rgb(0xFB, 0x71, 0x85),
        },
        // 2. Vibrant Light (crisp airy light theme with rich saturated ink colors)
        PaletteSpec {
            name: "vibrant-light",
            bg: rgb(0xFF, 0xFF, 0xFF),
            fg: rgb(0x1E, 0x29, 0x3B),
            comment: rgb(0x64, 0x74, 0x8B),
            keyword: rgb(0x7C, 0x3A, 0xED),
            function: rgb(0x25, 0x63, 0xEB),
            string: rgb(0x05, 0x96, 0x69),
            number: rgb(0xEA, 0x58, 0x0C),
            type_name: rgb(0xB4, 0x53, 0x09),
            operator: rgb(0x08, 0x91, 0xB2),
            parameter: rgb(0xDB, 0x27, 0x77),
            parameter_italic: true,
            attribute: rgb(0x4F, 0x46, 0xE5),
            invalid: rgb(0xDC, 0x26, 0x26),
        },
        // 3. Dracula Neon (lively neon purple-charcoal)
        PaletteSpec {
            name: "dracula-neon",
            bg: rgb(0x28, 0x24, 0x3D),
            fg: rgb(0xF8, 0xF8, 0xF2),
            comment: rgb(0x8B, 0x93, 0xC0),
            keyword: rgb(0xFF, 0x79, 0xC6),
            function: rgb(0x50, 0xFA, 0x7B),
            string: rgb(0xF1, 0xFA, 0x8C),
            number: rgb(0xBD, 0x93, 0xF9),
            type_name: rgb(0x8B, 0xE9, 0xFD),
            operator: rgb(0xFF, 0x79, 0xC6),
            parameter: rgb(0xFF, 0xB8, 0x6C),
            parameter_italic: true,
            attribute: rgb(0x8B, 0xE9, 0xFD),
            invalid: rgb(0xFF, 0x55, 0x55),
        },
        // 4. Emerald Forest (fresh teal-pine dark)
        PaletteSpec {
            name: "emerald-forest",
            bg: rgb(0x1B, 0x2C, 0x30),
            fg: rgb(0xE2, 0xF1, 0xEE),
            comment: rgb(0x6E, 0x94, 0x90),
            keyword: rgb(0x34, 0xD3, 0x99),
            function: rgb(0x38, 0xBD, 0xF8),
            string: rgb(0xFC, 0xD3, 0x4D),
            number: rgb(0xFB, 0x92, 0x3C),
            type_name: rgb(0xC0, 0x84, 0xFC),
            operator: rgb(0x2D, 0xD4, 0xBF),
            parameter: rgb(0xF4, 0x72, 0xB6),
            parameter_italic: true,
            attribute: rgb(0x7D, 0xD3, 0xFC),
            invalid: rgb(0xFB, 0x71, 0x85),
        },
    ];

    specs
        .into_iter()
        .map(|spec| (spec.name.to_string(), build_theme_from_spec(spec)))
        .collect()
}

fn read_text_file(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path)
        .map_err(|e| format!("Failed to access {}: {}", path.display(), e))?;
    if !metadata.is_file() {
        return Err(format!("Path is not a file: {}", path.display()));
    }
    if metadata.len() > MAX_OPEN_FILE_SIZE {
        return Err(format!(
            "File is too large to open ({:.1} MB > {:.1} MB limit): {}",
            metadata.len() as f64 / (1024.0 * 1024.0),
            MAX_OPEN_FILE_SIZE as f64 / (1024.0 * 1024.0),
            path.display()
        ));
    }

    let bytes =
        fs::read(path).map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    if is_likely_binary(&bytes) {
        return Err(format!(
            "Refusing to open binary file: {}",
            path.display()
        ));
    }

    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(err) => Ok(String::from_utf8_lossy(err.as_bytes()).into_owned()),
    }
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "litepy_editor_test_{}_{}_{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn test_document_undo_redo_and_bound() {
        let mut doc = DocumentTab::new_untitled("Untitled-1");
        assert!(!doc.can_undo());
        assert!(!doc.can_redo());

        doc.set_content("line 1".to_string());
        doc.set_content("line 1\nline 2".to_string());
        assert!(doc.is_dirty);
        assert_eq!(doc.line_count(), 2);

        assert!(doc.undo());
        assert_eq!(doc.content, "line 1");
        assert!(doc.can_redo());

        assert!(doc.undo());
        assert_eq!(doc.content, "");
        assert!(!doc.is_dirty);

        assert!(doc.redo());
        assert_eq!(doc.content, "line 1");
        assert!(doc.is_dirty);

        // Verify bounded history size (MAX_UNDO_HISTORY = 100).
        let mut bounded = DocumentTab::new_untitled("Bound");
        for i in 1..=(MAX_UNDO_HISTORY + 25) {
            bounded.set_content(format!("state-{i}"));
        }
        let mut undo_steps = 0;
        while bounded.undo() {
            undo_steps += 1;
        }
        assert_eq!(undo_steps, MAX_UNDO_HISTORY);
    }

    #[test]
    fn test_document_save_reload_and_find_matches() {
        let dir = make_temp_dir("save_reload");
        let file = dir.join("sample.py");
        fs::write(&file, "alpha = 1\nbeta = alpha + Alpha\n").unwrap();

        let mut doc = DocumentTab::from_file(file.clone()).expect("load file");
        assert_eq!(doc.extension(), "py");
        assert!(!doc.is_dirty);
        assert_eq!(doc.line_count(), 3);

        let ci = doc.find_matches("alpha", false);
        assert_eq!(ci, vec![(1, 1), (2, 8), (2, 16)]);
        let cs = doc.find_matches("Alpha", true);
        assert_eq!(cs, vec![(2, 16)]);

        doc.set_content("modified = True\n".to_string());
        assert!(doc.is_dirty);
        doc.save().expect("save");
        assert!(!doc.is_dirty);
        assert_eq!(fs::read_to_string(&file).unwrap(), "modified = True\n");

        fs::write(&file, "external_change = 42\n").unwrap();
        doc.reload().expect("reload");
        assert_eq!(doc.content, "external_change = 42\n");
        assert!(!doc.is_dirty);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cursor_index_helpers() {
        let mut doc = DocumentTab::new_untitled("Cursor");
        doc.content = "abc\n你好\nxyz".to_string();

        assert_eq!(doc.char_index_for_line(1), 0);
        assert_eq!(doc.char_index_for_line(2), 4);
        assert_eq!(doc.char_index_for_line(3), 7);

        doc.update_cursor_from_char_index(5);
        assert_eq!((doc.cursor_line, doc.cursor_col), (2, 2));
    }

    #[test]
    fn test_editor_state_tabs_dedup_binary_and_breakpoints() {
        let dir = make_temp_dir("state");
        let py_file = dir.join("app.py");
        let bin_file = dir.join("blob.bin");
        let lossy_file = dir.join("latin1.txt");
        fs::write(&py_file, "x = 1\ny = 2\n").unwrap();
        fs::write(&bin_file, b"\x7fELF\0\0\0\0binary").unwrap();
        fs::write(&lossy_file, b"hello \xff world\n").unwrap();

        let mut state = EditorState::new();
        let idx1 = state.open_file(py_file.clone()).expect("open py");
        let idx2 = state.open_file(py_file.clone()).expect("dedup open py");
        assert_eq!(idx1, idx2);
        assert_eq!(state.tabs.len(), 1);

        // Refuses binary files cleanly.
        assert!(state.open_file(bin_file).is_err());

        // Handles non-UTF8 text with lossy fallback.
        let lossy_idx = state.open_file(lossy_file).expect("open lossy text");
        assert!(state.tabs[lossy_idx].content.contains('\u{FFFD}'));

        // Untitled and close tab behavior.
        let u_idx = state.new_untitled();
        assert_eq!(state.active_tab, Some(u_idx));
        state.close_tab(u_idx);
        assert_eq!(state.active_tab, Some(lossy_idx));

        // Breakpoints toggle, lookup, and conversion to crate::types::Breakpoint.
        assert!(!state.toggle_breakpoint(&py_file, 0));
        assert!(state.toggle_breakpoint(&py_file, 4));
        assert!(state.toggle_breakpoint(&py_file, 2));
        assert_eq!(state.breakpoints_for_file(&py_file), vec![2, 4]);
        assert!(state.has_breakpoint(&py_file, 2));

        let all = state.all_breakpoints();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].line, 2);
        assert_eq!(all[1].line, 4);
        assert!(all[0].enabled);

        assert!(!state.toggle_breakpoint(&py_file, 2));
        assert_eq!(state.breakpoints_for_file(&py_file), vec![4]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_syntax_highlighter_layout_job_and_cache() {
        let mut hl = SyntaxHighlighter::new();
        let code = "# greet\ndef add(a, b):\n    return \"hi\" + str(a + 42)\n";

        let job1 = hl.highlight_to_layout_job(code, "py", 14.0, None);
        assert_eq!(job1.text, code);
        assert!(!job1.sections.is_empty());
        assert_eq!(hl.cache_len(), 1);
        // Default theme is strawberry-milk: keyword `def` should use strawberry pink #E13D82.
        assert!(job1
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0xE1, 0x3D, 0x82)));

        // Cache hit on identical inputs should not grow cache.
        let job2 = hl.highlight_to_layout_job(code, ".py", 14.0, None);
        assert_eq!(job2.text, code);
        assert_eq!(hl.cache_len(), 1);

        // Default strawberry-milk active_debug_line uses soft butter-yellow #FEF0A8.
        let job_dbg_milk = hl.highlight_to_layout_job(code, "py", 14.0, Some(2));
        assert_eq!(hl.cache_len(), 2);
        assert!(job_dbg_milk
            .sections
            .iter()
            .any(|s| s.format.background == ACTIVE_DEBUG_LINE_BG_LIGHT));

        // Matcha pudding light theme.
        assert!(hl.set_theme("matcha-pudding"));
        let job_matcha = hl.highlight_to_layout_job(code, "py", 14.0, Some(2));
        assert!(job_matcha
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0x15, 0x80, 0x3D)));
        assert!(job_matcha
            .sections
            .iter()
            .any(|s| s.format.background == ACTIVE_DEBUG_LINE_BG_LIGHT));

        // Aurora dark uses lavender #C792EA and dark amber debug highlight.
        assert!(hl.set_theme("aurora-dark"));
        let job_aurora = hl.highlight_to_layout_job(code, "py", 14.0, Some(2));
        assert!(job_aurora
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0xC7, 0x92, 0xEA)));
        assert!(job_aurora
            .sections
            .iter()
            .any(|s| s.format.background == ACTIVE_DEBUG_LINE_BG_DARK));

        // Vibrant light theme.
        assert!(hl.set_theme("vibrant-light"));
        let job_light = hl.highlight_to_layout_job(code, "py", 14.0, Some(2));
        assert!(job_light
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0x7C, 0x3A, 0xED)));
        assert!(job_light
            .sections
            .iter()
            .any(|s| s.format.background == ACTIVE_DEBUG_LINE_BG_LIGHT));

        // Dracula neon & emerald forest themes.
        assert!(hl.set_theme("dracula-neon"));
        let job_dracula = hl.highlight_to_layout_job(code, "py", 14.0, None);
        assert!(job_dracula
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0xFF, 0x79, 0xC6)));

        assert!(hl.set_theme("emerald-forest"));
        let job_emerald = hl.highlight_to_layout_job(code, "py", 14.0, None);
        assert!(job_emerald
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0x34, 0xD3, 0x99)));

        // Built-in syntect fallback themes remain available.
        assert!(hl.set_theme("base16-ocean.dark"));
        assert!(!hl.set_theme("nonexistent-theme"));

        // Empty input produces empty LayoutJob cleanly.
        let empty = hl.highlight_to_layout_job("", "py", 14.0, None);
        assert!(empty.text.is_empty());
    }

    #[test]
    fn test_batch_tab_closing_methods() {
        // Out-of-bounds on empty state is a safe no-op.
        let mut empty = EditorState::new();
        empty.close_other_tabs(0);
        empty.close_tabs_to_right(0);
        empty.close_all_tabs();
        assert!(empty.tabs.is_empty());
        assert_eq!(empty.active_tab, None);

        // Single tab: close_other_tabs(0) and close_tabs_to_right(0) keep it active.
        let mut single = EditorState::new();
        single.new_untitled();
        single.close_other_tabs(0);
        assert_eq!(single.tabs.len(), 1);
        assert_eq!(single.tabs[0].title, "Untitled-1");
        assert_eq!(single.active_tab, Some(0));

        single.close_tabs_to_right(0);
        assert_eq!(single.tabs.len(), 1);
        assert_eq!(single.active_tab, Some(0));

        // Keeping middle tab closes all others and resets active_tab to Some(0).
        let mut state = EditorState::new();
        state.new_untitled(); // Untitled-1 (0)
        state.new_untitled(); // Untitled-2 (1)
        state.new_untitled(); // Untitled-3 (2)
        state.new_untitled(); // Untitled-4 (3)
        state.active_tab = Some(0);

        // Out-of-bounds keep_idx is a no-op.
        state.close_other_tabs(99);
        assert_eq!(state.tabs.len(), 4);
        assert_eq!(state.active_tab, Some(0));

        state.close_other_tabs(2);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.tabs[0].title, "Untitled-3");
        assert_eq!(state.active_tab, Some(0));

        // close_tabs_to_right adjusts active_tab only when active tab is closed.
        let mut right_state = EditorState::new();
        right_state.new_untitled(); // Untitled-1 (0)
        right_state.new_untitled(); // Untitled-2 (1)
        right_state.new_untitled(); // Untitled-3 (2)
        right_state.new_untitled(); // Untitled-4 (3)
        right_state.active_tab = Some(3);

        // Out-of-bounds is a no-op.
        right_state.close_tabs_to_right(10);
        assert_eq!(right_state.tabs.len(), 4);
        assert_eq!(right_state.active_tab, Some(3));

        // Truncate at idx 1 when active is 3 -> clamps active_tab to Some(1).
        right_state.close_tabs_to_right(1);
        let titles: Vec<&str> = right_state.tabs.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Untitled-1", "Untitled-2"]);
        assert_eq!(right_state.active_tab, Some(1));

        // Truncate at idx 1 again when active is 0 -> leaves active_tab at Some(0).
        right_state.active_tab = Some(0);
        right_state.close_tabs_to_right(1);
        assert_eq!(right_state.tabs.len(), 2);
        assert_eq!(right_state.active_tab, Some(0));

        // close_all_tabs empties tabs and sets active_tab = None.
        right_state.close_all_tabs();
        assert!(right_state.tabs.is_empty());
        assert_eq!(right_state.active_tab, None);
    }
}
