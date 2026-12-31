use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use egui::text::LayoutJob;
use egui::{Color32, FontId, Stroke, TextFormat};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, ScopeSelectors, Style, StyleModifier, Theme, ThemeItem,
    ThemeSettings,
};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

use crate::types::{Breakpoint, LineEnding};
use crate::workspace::{is_likely_binary, normalize_workspace_path};

/// Maximum number of undo snapshots retained per open document tab.
pub const MAX_UNDO_HISTORY: usize = 100;

/// Maximum total byte footprint (16 MiB) of undo snapshots per document tab.
pub const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;

/// Time window (450 ms) for coalescing continuous single-keystroke typing into one undo step.
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(450);

/// Maximum file size (32 MiB) allowed to be opened in the text editor.
pub const MAX_OPEN_FILE_SIZE: u64 = 32 * 1024 * 1024;

/// Line count threshold above which `SyntaxHighlighter` switches to the fast-path scanner.
const LARGE_FILE_LINE_THRESHOLD: usize = 2_500;

/// Byte size threshold above which `SyntaxHighlighter` switches to the fast-path scanner.
const LARGE_FILE_BYTE_THRESHOLD: usize = 250_000;

/// Default vibrant syntect theme used for code highlighting.
pub const DEFAULT_SYNTAX_THEME: &str = "strawberry-milk";

/// Fallback theme when an unknown theme name is requested.
const FALLBACK_SYNTAX_THEME: &str = "aurora-dark";

/// Maximum cached `LayoutJob` entries kept in `SyntaxHighlighter`.
const HIGHLIGHT_CACHE_CAPACITY: usize = 8;

/// Warm amber background tint for the active debugger execution line (dark themes).
const ACTIVE_DEBUG_LINE_BG_DARK: Color32 = Color32::from_rgb(0x3D, 0x33, 0x1E);

/// Soft warm butter-yellow background tint for the active debugger execution line (light themes).
const ACTIVE_DEBUG_LINE_BG_LIGHT: Color32 = Color32::from_rgb(0xFE, 0xF0, 0xA8);

/// Lazily initialized default `SyntaxSet` shared across `SyntaxHighlighter` instances.
static SHARED_SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();

fn shared_syntax_set() -> &'static SyntaxSet {
    SHARED_SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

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
    pub line_ending: LineEnding,
    pub external_change_detected: bool,
    undo_stack: VecDeque<String>,
    undo_total_bytes: usize,
    last_undo_time: Option<Instant>,
    redo_stack: Vec<String>,
    saved_content: String,
    saved_line_ending: LineEnding,
    last_disk_mtime: Option<SystemTime>,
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
            line_ending: LineEnding::Lf,
            external_change_detected: false,
            undo_stack: VecDeque::new(),
            undo_total_bytes: 0,
            last_undo_time: None,
            redo_stack: Vec::new(),
            saved_content: String::new(),
            saved_line_ending: LineEnding::Lf,
            last_disk_mtime: None,
        }
    }

    /// Reads a text file from disk into a `DocumentTab`.
    /// Detects CRLF vs LF, normalizes internal content to `\n`, records file mtime,
    /// and refuses files larger than `MAX_OPEN_FILE_SIZE` or containing binary NUL bytes.
    pub fn from_file(path: PathBuf) -> Result<Self, String> {
        let normalized = normalize_path(&path);
        let (raw_content, mtime) = read_text_file_with_mtime(&normalized)?;
        let (content, line_ending) = normalize_line_endings(raw_content);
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
            line_ending,
            external_change_detected: false,
            undo_stack: VecDeque::new(),
            undo_total_bytes: 0,
            last_undo_time: None,
            redo_stack: Vec::new(),
            saved_line_ending: line_ending,
            last_disk_mtime: mtime,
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

    fn update_dirty_flag(&mut self) {
        self.is_dirty =
            self.content != self.saved_content || self.line_ending != self.saved_line_ending;
    }

    fn push_undo_raw(&mut self, snapshot: String) {
        let snap_len = snapshot.len();
        while self.undo_stack.len() >= MAX_UNDO_HISTORY
            || (!self.undo_stack.is_empty() && self.undo_total_bytes + snap_len > MAX_UNDO_BYTES)
        {
            if let Some(evicted) = self.undo_stack.pop_front() {
                self.undo_total_bytes = self.undo_total_bytes.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
        self.undo_total_bytes = self.undo_total_bytes.saturating_add(snap_len);
        self.undo_stack.push_back(snapshot);
    }

    /// Pushes a previous buffer snapshot onto the bounded undo history and clears redo history.
    pub fn push_undo(&mut self, previous_content: String) {
        if self.undo_stack.back().map(String::as_str) == Some(previous_content.as_str()) {
            self.update_dirty_flag();
            return;
        }
        self.push_undo_raw(previous_content);
        self.redo_stack.clear();
        self.last_undo_time = Some(Instant::now());
        self.update_dirty_flag();
    }

    /// Coalescing undo push for continuous typing/backspacing: if the prior edit happened
    /// within 450ms and the character-length delta is `<= 2`, keeps the earlier snapshot
    /// instead of cloning the full buffer on every keystroke, while enforcing `MAX_UNDO_BYTES`.
    pub fn push_undo_coalesced(&mut self, previous_content: String) {
        let now = Instant::now();
        let char_delta = self
            .content
            .chars()
            .count()
            .abs_diff(previous_content.chars().count());
        let within_window = self
            .last_undo_time
            .map(|t| now.saturating_duration_since(t) < UNDO_COALESCE_WINDOW)
            .unwrap_or(false);

        if within_window && char_delta <= 2 && !self.undo_stack.is_empty() {
            self.redo_stack.clear();
            self.last_undo_time = Some(now);
            self.update_dirty_flag();
            return;
        }

        if self.undo_stack.back().map(String::as_str) != Some(previous_content.as_str()) {
            self.push_undo_raw(previous_content);
        }
        self.redo_stack.clear();
        self.last_undo_time = Some(now);
        self.update_dirty_flag();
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
        self.undo_total_bytes = self.undo_total_bytes.saturating_sub(prev.len());
        let current = std::mem::replace(&mut self.content, prev);
        self.redo_stack.push(current);
        self.last_undo_time = None;
        self.update_dirty_flag();
        true
    }

    /// Re-applies the most recently undone snapshot.
    /// Returns `true` if the buffer changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.content, next);
        self.push_undo_raw(current);
        self.last_undo_time = None;
        self.update_dirty_flag();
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

    /// Changes the line ending style (`LF` / `CRLF`) and marks the document dirty if changed.
    pub fn set_line_ending(&mut self, le: LineEnding) {
        if self.line_ending != le {
            self.line_ending = le;
            self.is_dirty = true;
        }
    }

    /// Checks whether the backing file on disk has been modified since last load/save.
    pub fn check_external_change(&self) -> bool {
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        let Ok(disk_mtime) = meta.modified() else {
            return false;
        };
        match self.last_disk_mtime {
            Some(recorded) => disk_mtime != recorded,
            None => false,
        }
    }

    /// Serializes internal `\n`-normalized content using `self.line_ending`.
    fn serialized_content(&self) -> std::borrow::Cow<'_, str> {
        match self.line_ending {
            LineEnding::Lf => std::borrow::Cow::Borrowed(&self.content),
            LineEnding::Crlf => std::borrow::Cow::Owned(self.content.replace('\n', "\r\n")),
        }
    }

    /// Writes the document content to its associated file path, preserving `line_ending`.
    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = self.path.as_ref() else {
            return Err("Document has no file path; use save_as first".to_string());
        };
        let serialized = self.serialized_content();
        fs::write(path, serialized.as_bytes())
            .map_err(|e| format!("Failed to save {}: {}", path.display(), e))?;
        self.saved_content = self.content.clone();
        self.saved_line_ending = self.line_ending;
        self.last_disk_mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
        self.external_change_detected = false;
        self.is_dirty = false;
        Ok(())
    }

    /// Writes the document content to `path`, updating the tab's path, title, and mtime.
    pub fn save_as(&mut self, path: PathBuf) -> Result<(), String> {
        let serialized = self.serialized_content();
        fs::write(&path, serialized.as_bytes())
            .map_err(|e| format!("Failed to save {}: {}", path.display(), e))?;
        let normalized = normalize_path(&path);
        self.title = normalized
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| normalized.display().to_string());
        self.last_disk_mtime = fs::metadata(&normalized).and_then(|m| m.modified()).ok();
        self.path = Some(normalized);
        self.saved_content = self.content.clone();
        self.saved_line_ending = self.line_ending;
        self.external_change_detected = false;
        self.is_dirty = false;
        Ok(())
    }

    /// Reloads the document from disk, updating `line_ending`, `last_disk_mtime`, and clearing `external_change_detected`.
    pub fn reload(&mut self) -> Result<(), String> {
        let Some(path) = self.path.as_ref() else {
            return Err("Cannot reload an untitled document".to_string());
        };
        let (raw_content, mtime) = read_text_file_with_mtime(path)?;
        let (disk_content, line_ending) = normalize_line_endings(raw_content);
        if self.content != disk_content {
            let previous = std::mem::replace(&mut self.content, disk_content.clone());
            self.push_undo(previous);
        }
        self.line_ending = line_ending;
        self.saved_line_ending = line_ending;
        self.saved_content = disk_content;
        self.last_disk_mtime = mtime;
        self.external_change_detected = false;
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

    /// Replaces a single match at `(line_1based, char_col_0based)` spanning `match_char_len` chars.
    /// Records an undo snapshot and updates `is_dirty`. Returns `true` if a replacement was applied.
    pub fn replace_match_at(
        &mut self,
        line_1based: usize,
        char_col_0based: usize,
        match_char_len: usize,
        replacement: &str,
    ) -> bool {
        if line_1based == 0 || match_char_len == 0 {
            return false;
        }
        let mut current_line = 1usize;
        let mut line_start_byte = 0usize;
        if line_1based > 1 {
            let mut found = false;
            for (b_idx, ch) in self.content.char_indices() {
                if ch == '\n' {
                    current_line += 1;
                    if current_line == line_1based {
                        line_start_byte = b_idx + 1;
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                return false;
            }
        }

        let line_slice = &self.content[line_start_byte..];
        let line_end_rel = line_slice.find('\n').unwrap_or(line_slice.len());
        let line_str = &line_slice[..line_end_rel];

        let mut start_rel: Option<usize> = None;
        let mut end_rel: Option<usize> = None;
        for (c_idx, (b_idx, ch)) in line_str.char_indices().enumerate() {
            if c_idx == char_col_0based {
                start_rel = Some(b_idx);
            }
            if c_idx == char_col_0based + match_char_len {
                end_rel = Some(b_idx);
                break;
            }
            if c_idx + 1 == char_col_0based + match_char_len {
                end_rel = Some(b_idx + ch.len_utf8());
            }
        }

        let (Some(start_b), Some(end_b)) = (start_rel, end_rel) else {
            return false;
        };
        if start_b > end_b || end_b > line_str.len() {
            return false;
        }

        let abs_start = line_start_byte + start_b;
        let abs_end = line_start_byte + end_b;
        let previous = self.content.clone();
        self.content.replace_range(abs_start..abs_end, replacement);
        self.push_undo(previous);
        true
    }

    /// Replaces all occurrences of `query` with `replacement` in a single atomic undo snapshot.
    /// Returns the number of replacements made.
    pub fn replace_all(&mut self, query: &str, replacement: &str, case_sensitive: bool) -> usize {
        if query.is_empty() {
            return 0;
        }

        let mut count = 0usize;
        let mut out = String::with_capacity(self.content.len());

        if case_sensitive {
            let mut last = 0usize;
            for (pos, _) in self.content.match_indices(query) {
                out.push_str(&self.content[last..pos]);
                out.push_str(replacement);
                last = pos + query.len();
                count += 1;
            }
            if count == 0 {
                return 0;
            }
            out.push_str(&self.content[last..]);
        } else {
            // Case-insensitive replacement per char slice to remain Unicode-safe.
            let needle_chars: Vec<char> = query.to_lowercase().chars().collect();
            let hay_chars: Vec<char> = self.content.chars().collect();
            let hay_lower: Vec<char> = hay_chars
                .iter()
                .map(|c| c.to_lowercase().next().unwrap_or(*c))
                .collect();
            let nlen = needle_chars.len();
            if nlen == 0 || nlen > hay_lower.len() {
                return 0;
            }

            let mut i = 0usize;
            while i < hay_chars.len() {
                if i + nlen <= hay_lower.len() && hay_lower[i..i + nlen] == needle_chars[..] {
                    out.push_str(replacement);
                    i += nlen;
                    count += 1;
                } else {
                    out.push(hay_chars[i]);
                    i += 1;
                }
            }
            if count == 0 {
                return 0;
            }
        }

        let previous = std::mem::replace(&mut self.content, out);
        self.push_undo(previous);
        count
    }

    /// Finds the matching bracket (`()`, `[]`, `{}`) for the character at `cursor_char_idx`
    /// or `cursor_char_idx - 1`, skipping simple quoted strings and tracking nesting depth.
    /// Returns `(bracket_char_idx, match_char_idx)`.
    pub fn find_matching_bracket(content: &str, cursor_char_idx: usize) -> Option<(usize, usize)> {
        let chars: Vec<char> = content.chars().collect();
        if chars.is_empty() {
            return None;
        }

        let probe_idx = if cursor_char_idx < chars.len() && is_bracket(chars[cursor_char_idx]) {
            cursor_char_idx
        } else if cursor_char_idx > 0
            && cursor_char_idx - 1 < chars.len()
            && is_bracket(chars[cursor_char_idx - 1])
        {
            cursor_char_idx - 1
        } else {
            return None;
        };

        // Precompute simple quoted-string mask so brackets inside `"..."` / `'...'` don't confuse nesting.
        let in_str = compute_simple_string_mask(&chars);
        if in_str[probe_idx] {
            return None;
        }

        let ch = chars[probe_idx];
        match ch {
            '(' | '[' | '{' => {
                let target = matching_close(ch)?;
                let mut depth = 0usize;
                for (i, &c) in chars.iter().enumerate().skip(probe_idx) {
                    if in_str[i] {
                        continue;
                    }
                    if c == ch {
                        depth += 1;
                    } else if c == target {
                        depth -= 1;
                        if depth == 0 {
                            return Some((probe_idx, i));
                        }
                    }
                }
                None
            }
            ')' | ']' | '}' => {
                let target = matching_open(ch)?;
                let mut depth = 0usize;
                for i in (0..=probe_idx).rev() {
                    if in_str[i] {
                        continue;
                    }
                    let c = chars[i];
                    if c == ch {
                        depth += 1;
                    } else if c == target {
                        depth -= 1;
                        if depth == 0 {
                            return Some((probe_idx, i));
                        }
                    }
                }
                None
            }
            _ => None,
        }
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

    /// Toggles line comments on the inclusive 1-based line range `start_line_1based..=end_line_1based`.
    /// Uses `# ` for Python/shell/YAML/TOML/plain text and `// ` for Rust/JS/TS/C/C++/Go/Java.
    /// If all non-empty lines in range are commented, uncomments them; otherwise comments them.
    pub fn toggle_line_comment(&mut self, start_line_1based: usize, end_line_1based: usize) {
        let ext = self.extension().to_ascii_lowercase();
        let (prefix_space, prefix_bare) = match ext.as_str() {
            "rs" | "js" | "ts" | "jsx" | "tsx" | "c" | "cpp" | "cc" | "h" | "hpp" | "go"
            | "java" | "cs" | "swift" | "kt" => ("// ", "//"),
            _ => ("# ", "#"),
        };

        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.is_empty() {
            return;
        }
        let lo = start_line_1based.min(end_line_1based).max(1) - 1;
        let hi = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len())
            - 1;
        if lo > hi || lo >= lines.len() {
            return;
        }

        let mut non_empty_count = 0usize;
        let mut all_commented = true;
        for line in &lines[lo..=hi] {
            let clean = line.trim_end_matches('\r');
            let trimmed = clean.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            non_empty_count += 1;
            if !trimmed.starts_with(prefix_bare) {
                all_commented = false;
                break;
            }
        }

        let previous = self.content.clone();
        if non_empty_count > 0 && all_commented {
            // Uncomment each non-empty line in range.
            for line in &mut lines[lo..=hi] {
                let has_cr = line.ends_with('\r');
                let body = if has_cr { &line[..line.len() - 1] } else { line.as_str() };
                let leading_ws = body.len() - body.trim_start().len();
                let after = &body[leading_ws..];
                let new_body = if let Some(rest) = after.strip_prefix(prefix_space) {
                    format!("{}{}", &body[..leading_ws], rest)
                } else if let Some(rest) = after.strip_prefix(prefix_bare) {
                    format!("{}{}", &body[..leading_ws], rest)
                } else {
                    continue;
                };
                *line = if has_cr { format!("{new_body}\r") } else { new_body };
            }
        } else {
            // Comment lines at the minimum indentation among non-empty lines (or 0 if all empty).
            let min_indent = lines[lo..=hi]
                .iter()
                .filter_map(|line| {
                    let clean = line.trim_end_matches('\r');
                    let trimmed = clean.trim_start();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(clean.len() - trimmed.len())
                    }
                })
                .min()
                .unwrap_or(0);

            for line in &mut lines[lo..=hi] {
                let has_cr = line.ends_with('\r');
                let body = if has_cr { &line[..line.len() - 1] } else { line.as_str() };
                if non_empty_count > 0 && body.trim().is_empty() {
                    continue;
                }
                let insert_at = min_indent.min(body.len());
                let new_body = format!("{}{}{}", &body[..insert_at], prefix_space, &body[insert_at..]);
                *line = if has_cr { format!("{new_body}\r") } else { new_body };
            }
        }

        let updated = lines.join("\n");
        if updated != self.content {
            self.content = updated;
            self.push_undo(previous);
        }
    }

    /// Indents or unindents the inclusive 1-based line range `start_line_1based..=end_line_1based`.
    pub fn indent_lines(
        &mut self,
        start_line_1based: usize,
        end_line_1based: usize,
        tab_size: usize,
        unindent: bool,
    ) {
        let step = tab_size.max(1);
        let indent_str = " ".repeat(step);
        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.is_empty() {
            return;
        }
        let lo = start_line_1based.min(end_line_1based).max(1) - 1;
        let hi = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len())
            - 1;
        if lo > hi || lo >= lines.len() {
            return;
        }

        let previous = self.content.clone();
        for line in &mut lines[lo..=hi] {
            let has_cr = line.ends_with('\r');
            let body = if has_cr { &line[..line.len() - 1] } else { line.as_str() };
            let new_body = if unindent {
                if let Some(rest) = body.strip_prefix('\t') {
                    rest.to_string()
                } else {
                    let leading_spaces = body.bytes().take_while(|&b| b == b' ').count();
                    let remove = leading_spaces.min(step);
                    body[remove..].to_string()
                }
            } else {
                format!("{indent_str}{body}")
            };
            *line = if has_cr { format!("{new_body}\r") } else { new_body };
        }

        let updated = lines.join("\n");
        if updated != self.content {
            self.content = updated;
            self.push_undo(previous);
        }
    }

    /// Computes `\n` + indentation to insert on Enter at `cursor_char_idx`.
    /// Preserves current line indentation and adds `tab_size` spaces after `:` (in Python)
    /// or opening brackets (`{`, `(`, `[`).
    pub fn smart_newline_indent(
        content: &str,
        cursor_char_idx: usize,
        tab_size: usize,
        is_python: bool,
    ) -> String {
        let byte_idx = content
            .char_indices()
            .nth(cursor_char_idx)
            .map(|(b, _)| b)
            .unwrap_or(content.len());
        let before = &content[..byte_idx];
        let line_start = before.rfind('\n').map(|p| p + 1).unwrap_or(0);
        let current_line_before = &before[line_start..];

        let base_indent: String = current_line_before
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();

        // Strip trailing inline comment before checking line-ending opener.
        let trimmed_code = if is_python {
            strip_inline_hash_comment(current_line_before).trim_end()
        } else {
            current_line_before.trim_end()
        };

        let increase = if is_python {
            trimmed_code.ends_with(':')
                || trimmed_code.ends_with('(')
                || trimmed_code.ends_with('[')
                || trimmed_code.ends_with('{')
        } else {
            trimmed_code.ends_with('{')
                || trimmed_code.ends_with('(')
                || trimmed_code.ends_with('[')
        };

        let mut out = String::with_capacity(1 + base_indent.len() + tab_size);
        out.push('\n');
        out.push_str(&base_indent);
        if increase {
            for _ in 0..tab_size.max(1) {
                out.push(' ');
            }
        }
        out
    }

    /// Returns the matching auto-closing delimiter for an opening character.
    pub fn auto_pair_closing(ch: char) -> Option<char> {
        match ch {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '"' => Some('"'),
            '\'' => Some('\''),
            _ => None,
        }
    }

    /// Moves the inclusive 1-based line block `[start_line_1based..=end_line_1based]` up by 1 line.
    /// Records an undo snapshot and returns `Some((new_start, new_end))` if moved, or `None` if already at line 1.
    pub fn move_lines_up(
        &mut self,
        start_line_1based: usize,
        end_line_1based: usize,
    ) -> Option<(usize, usize)> {
        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.len() < 2 {
            return None;
        }
        let lo_1 = start_line_1based.min(end_line_1based).max(1);
        let hi_1 = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len());
        if lo_1 <= 1 || lo_1 > hi_1 {
            return None;
        }
        let lo = lo_1 - 1;
        let hi = hi_1 - 1;

        let previous = self.content.clone();
        let above = lines.remove(lo - 1);
        lines.insert(hi, above);
        self.content = lines.join("\n");
        self.push_undo(previous);
        Some((lo_1 - 1, hi_1 - 1))
    }

    /// Moves the inclusive 1-based line block `[start_line_1based..=end_line_1based]` down by 1 line.
    /// Records an undo snapshot and returns `Some((new_start, new_end))` if moved, or `None` if already at the last line.
    pub fn move_lines_down(
        &mut self,
        start_line_1based: usize,
        end_line_1based: usize,
    ) -> Option<(usize, usize)> {
        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.len() < 2 {
            return None;
        }
        let lo_1 = start_line_1based.min(end_line_1based).max(1);
        let hi_1 = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len());
        if hi_1 >= lines.len() || lo_1 > hi_1 {
            return None;
        }
        let lo = lo_1 - 1;
        let hi = hi_1 - 1;

        let previous = self.content.clone();
        let below = lines.remove(hi + 1);
        lines.insert(lo, below);
        self.content = lines.join("\n");
        self.push_undo(previous);
        Some((lo_1 + 1, hi_1 + 1))
    }

    /// Duplicates the inclusive 1-based line block `[start_line_1based..=end_line_1based]`
    /// immediately below `end_line_1based`. Records an undo snapshot and returns `(new_start, new_end)`.
    pub fn duplicate_lines(
        &mut self,
        start_line_1based: usize,
        end_line_1based: usize,
    ) -> (usize, usize) {
        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.is_empty() {
            return (1, 1);
        }
        let lo_1 = start_line_1based.min(end_line_1based).max(1).min(lines.len());
        let hi_1 = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len());
        let lo = lo_1 - 1;
        let hi = hi_1 - 1;
        let count = hi - lo + 1;

        let previous = self.content.clone();
        let block: Vec<String> = lines[lo..=hi].to_vec();
        lines.splice((hi + 1)..(hi + 1), block);
        self.content = lines.join("\n");
        self.push_undo(previous);
        (hi_1 + 1, hi_1 + count)
    }

    /// Deletes the inclusive 1-based line block `[start_line_1based..=end_line_1based]`.
    /// Preserves at least one empty line if all lines are deleted, records an undo snapshot,
    /// and returns the clamped 1-based line number for cursor placement.
    pub fn delete_lines(&mut self, start_line_1based: usize, end_line_1based: usize) -> usize {
        let mut lines: Vec<String> = self.content.split('\n').map(String::from).collect();
        if lines.is_empty() {
            return 1;
        }
        let lo_1 = start_line_1based.min(end_line_1based).max(1).min(lines.len());
        let hi_1 = start_line_1based
            .max(end_line_1based)
            .max(1)
            .min(lines.len());
        let lo = lo_1 - 1;
        let hi = hi_1 - 1;

        let previous = self.content.clone();
        lines.drain(lo..=hi);
        let updated = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n")
        };

        if updated != self.content {
            self.content = updated;
            self.push_undo(previous);
        }

        let new_line_count = self.line_count();
        lo_1.min(new_line_count).max(1)
    }

    /// Strips trailing spaces (`' '`) and tabs (`'\t'`) from every line in `self.content`.
    /// Records an undo snapshot and returns `true` if any characters were removed.
    pub fn trim_trailing_whitespace(&mut self) -> bool {
        let mut changed = false;
        let cleaned: Vec<&str> = self
            .content
            .split('\n')
            .map(|line| {
                let trimmed = line.trim_end_matches([' ', '\t']);
                if trimmed.len() != line.len() {
                    changed = true;
                }
                trimmed
            })
            .collect();

        if !changed {
            return false;
        }

        let updated = cleaned.join("\n");
        let previous = std::mem::replace(&mut self.content, updated);
        self.push_undo(previous);
        true
    }

    /// Returns `(start_char_idx, end_char_idx, word)` for the identifier touching `cursor_char_idx`
    /// (checking `cursor_char_idx`, or `cursor_char_idx - 1` when sitting at the right edge of a word).
    pub fn word_range_at(content: &str, cursor_char_idx: usize) -> Option<(usize, usize, String)> {
        let chars: Vec<char> = content.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';

        let probe = if cursor_char_idx < chars.len() && is_word(chars[cursor_char_idx]) {
            cursor_char_idx
        } else if cursor_char_idx > 0
            && cursor_char_idx - 1 < chars.len()
            && is_word(chars[cursor_char_idx - 1])
        {
            cursor_char_idx - 1
        } else {
            return None;
        };

        let mut start = probe;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = probe + 1;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }

        // Ignore pure numeric literals (e.g. `1234`).
        if chars[start].is_ascii_digit() {
            return None;
        }

        let word: String = chars[start..end].iter().collect();
        Some((start, end, word))
    }

    /// Fast single-pass scan returning up to `max_matches` whole-word occurrences of `word`
    /// as `(start_char_idx, end_char_idx)` pairs.
    pub fn find_word_occurrences(
        content: &str,
        word: &str,
        max_matches: usize,
    ) -> Vec<(usize, usize)> {
        if word.is_empty() || max_matches == 0 || content.is_empty() {
            return Vec::new();
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let word_chars: Vec<char> = word.chars().collect();
        let wlen = word_chars.len();
        let mut results = Vec::new();

        let mut char_idx = 0usize;
        let mut tok_start: Option<usize> = None;
        let mut tok_buf: Vec<char> = Vec::with_capacity(wlen + 8);

        for ch in content.chars() {
            if is_word(ch) {
                if tok_start.is_none() {
                    tok_start = Some(char_idx);
                    tok_buf.clear();
                }
                if tok_buf.len() <= wlen {
                    tok_buf.push(ch);
                }
            } else if let Some(start) = tok_start.take() {
                if tok_buf.len() == wlen && tok_buf == word_chars {
                    results.push((start, char_idx));
                    if results.len() >= max_matches {
                        return results;
                    }
                }
                tok_buf.clear();
            }
            char_idx += 1;
        }

        if let Some(start) = tok_start {
            if tok_buf.len() == wlen && tok_buf == word_chars && results.len() < max_matches {
                results.push((start, char_idx));
            }
        }

        results
    }

    /// Pure-Rust zero-dependency fallback code formatter:
    /// - Strips trailing spaces and tabs on every line
    /// - Converts leading tabs to `tab_size` spaces for Python
    /// - Collapses runs of > 2 consecutive blank lines into at most 2
    /// - Ensures a single trailing `\n` for non-empty buffers
    pub fn basic_format_code(content: &str, is_python: bool, tab_size: usize) -> String {
        if content.trim().is_empty() {
            return String::new();
        }

        let spaces = " ".repeat(tab_size.max(1));
        let normalized = content.replace("\r\n", "\n");
        let mut out_lines: Vec<String> = Vec::new();
        let mut consecutive_blanks = 0usize;

        for raw_line in normalized.split('\n') {
            let trimmed_end = raw_line.trim_end_matches([' ', '\t']);
            if trimmed_end.is_empty() {
                if out_lines.is_empty() {
                    // Drop leading blank lines cleanly.
                    continue;
                }
                consecutive_blanks += 1;
                if consecutive_blanks <= 2 {
                    out_lines.push(String::new());
                }
                continue;
            }

            consecutive_blanks = 0;
            if is_python && trimmed_end.starts_with([' ', '\t']) {
                let mut leading_end = 0usize;
                let mut expanded = String::new();
                for (b_idx, ch) in trimmed_end.char_indices() {
                    match ch {
                        '\t' => {
                            expanded.push_str(&spaces);
                            leading_end = b_idx + 1;
                        }
                        ' ' => {
                            expanded.push(' ');
                            leading_end = b_idx + 1;
                        }
                        _ => break,
                    }
                }
                expanded.push_str(&trimmed_end[leading_end..]);
                out_lines.push(expanded);
            } else {
                out_lines.push(trimmed_end.to_string());
            }
        }

        // Trim trailing blank lines, then ensure exactly one trailing newline.
        while out_lines.last().map(|l| l.is_empty()).unwrap_or(false) {
            out_lines.pop();
        }

        if out_lines.is_empty() {
            String::new()
        } else {
            let mut result = out_lines.join("\n");
            result.push('\n');
            result
        }
    }
}

fn strip_inline_hash_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if (in_single || in_double) && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
        } else if !in_single && ch == '"' {
            in_double = !in_double;
        } else if !in_single && !in_double && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

/// Manages all open editor tabs, active tab selection, and source breakpoints (including conditions).
#[derive(Debug, Default)]
pub struct EditorState {
    pub tabs: Vec<DocumentTab>,
    pub active_tab: Option<usize>,
    pub breakpoints: BTreeMap<PathBuf, BTreeMap<usize, Option<String>>>,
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
        let added = match lines.entry(line) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                entry.remove();
                false
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(None);
                true
            }
        };
        if lines.is_empty() {
            self.breakpoints.remove(&normalized);
        }
        added
    }

    /// Sets or updates a conditional breakpoint at 1-based `line` for `file`.
    /// Creates the breakpoint if it does not yet exist; trims empty conditions to `None`.
    pub fn set_breakpoint_condition(
        &mut self,
        file: &Path,
        line: usize,
        condition: Option<String>,
    ) {
        if line == 0 {
            return;
        }
        let cleaned = condition
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        let normalized = normalize_path(file);
        self.breakpoints
            .entry(normalized)
            .or_default()
            .insert(line, cleaned);
    }

    /// Returns the condition string of a breakpoint on `file` at `line`, if any.
    pub fn breakpoint_condition(&self, file: &Path, line: usize) -> Option<&str> {
        let normalized = normalize_path(file);
        self.breakpoints
            .get(&normalized)
            .and_then(|lines| lines.get(&line))
            .and_then(|cond| cond.as_deref())
    }

    /// Removes a specific breakpoint if present. Returns `true` if it existed.
    pub fn remove_breakpoint(&mut self, file: &Path, line: usize) -> bool {
        let normalized = normalize_path(file);
        if let Some(lines) = self.breakpoints.get_mut(&normalized) {
            let existed = lines.remove(&line).is_some();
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
            .map(|lines| lines.contains_key(&line))
            .unwrap_or(false)
    }

    /// Returns sorted 1-based breakpoint line numbers for `file`.
    #[allow(dead_code)]
    pub fn breakpoints_for_file(&self, file: &Path) -> Vec<usize> {
        let normalized = normalize_path(file);
        self.breakpoints
            .get(&normalized)
            .map(|lines| lines.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Returns all breakpoints for `file` as `crate::types::Breakpoint` entries (preserving conditions).
    #[allow(dead_code)]
    pub fn breakpoints_detailed_for_file(&self, file: &Path) -> Vec<Breakpoint> {
        let normalized = normalize_path(file);
        self.breakpoints
            .get(&normalized)
            .map(|lines| {
                lines
                    .iter()
                    .map(|(&line, cond)| Breakpoint {
                        file: normalized.clone(),
                        line,
                        enabled: true,
                        condition: cond.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns all breakpoints across all files as `crate::types::Breakpoint` entries.
    pub fn all_breakpoints(&self) -> Vec<Breakpoint> {
        let mut out = Vec::new();
        for (file, lines) in &self.breakpoints {
            for (&line, cond) in lines {
                out.push(Breakpoint {
                    file: file.clone(),
                    line,
                    enabled: true,
                    condition: cond.clone(),
                });
            }
        }
        out
    }

    /// Updates open tabs and breakpoint file paths after a file or folder rename.
    pub fn update_path_after_rename(&mut self, old_path: &Path, new_path: &Path) {
        let old_norm = normalize_path(old_path);
        let new_norm = normalize_path(new_path);

        for tab in &mut self.tabs {
            let Some(ref tab_path) = tab.path else {
                continue;
            };
            if *tab_path == old_norm {
                tab.path = Some(new_norm.clone());
                if let Some(name) = new_norm.file_name().map(|n| n.to_string_lossy().into_owned()) {
                    if !name.is_empty() {
                        tab.title = name;
                    }
                }
            } else if let Ok(rel) = tab_path.strip_prefix(&old_norm) {
                let updated = new_norm.join(rel);
                tab.path = Some(updated);
            }
        }

        let moved_keys: Vec<PathBuf> = self
            .breakpoints
            .keys()
            .filter(|k| **k == old_norm || k.starts_with(&old_norm))
            .cloned()
            .collect();

        for key in moved_keys {
            if let Some(lines) = self.breakpoints.remove(&key) {
                let updated_key = if key == old_norm {
                    new_norm.clone()
                } else if let Ok(rel) = key.strip_prefix(&old_norm) {
                    new_norm.join(rel)
                } else {
                    key
                };
                self.breakpoints.insert(updated_key, lines);
            }
        }
    }

    /// Closes open tabs and clears breakpoints located at or underneath `removed_path`.
    pub fn close_tabs_under_path(&mut self, removed_path: &Path) {
        let removed_norm = normalize_path(removed_path);
        let mut idx = 0usize;
        while idx < self.tabs.len() {
            let matches = self.tabs[idx]
                .path
                .as_ref()
                .map(|p| *p == removed_norm || p.starts_with(&removed_norm))
                .unwrap_or(false);
            if matches {
                self.close_tab(idx);
            } else {
                idx += 1;
            }
        }

        self.breakpoints
            .retain(|k, _| *k != removed_norm && !k.starts_with(&removed_norm));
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

/// Syntax highlighter backed by `syntect` (with lazy `OnceLock<SyntaxSet>` and 6 custom
/// programmatic themes, no bundled `default-themes`), plus an internal `LayoutJob` cache
/// and a fast-path highlighter for large files (> 2,500 lines or > 250 KB).
pub struct SyntaxHighlighter {
    themes: BTreeMap<String, Theme>,
    theme_name: String,
    cache: Mutex<Vec<(HighlightCacheKey, LayoutJob)>>,
}

impl Default for SyntaxHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxHighlighter {
    /// Initializes the 6 custom programmatic themes (`strawberry-milk`, `matcha-pudding`,
    /// `aurora-dark`, `vibrant-light`, `dracula-neon`, `emerald-forest`).
    /// `SyntaxSet` itself is loaded lazily on first use via `OnceLock`.
    pub fn new() -> Self {
        let themes: BTreeMap<String, Theme> = build_vibrant_themes().into_iter().collect();

        let theme_name = if themes.contains_key(DEFAULT_SYNTAX_THEME) {
            DEFAULT_SYNTAX_THEME.to_string()
        } else {
            FALLBACK_SYNTAX_THEME.to_string()
        };

        Self {
            themes,
            theme_name,
            cache: Mutex::new(Vec::with_capacity(HIGHLIGHT_CACHE_CAPACITY)),
        }
    }

    /// Switches the active highlighting theme.
    /// Returns `true` if `theme_name` is a known custom theme; otherwise falls back to
    /// `"aurora-dark"` and returns `false`.
    pub fn set_theme(&mut self, theme_name: &str) -> bool {
        if self.themes.contains_key(theme_name) {
            if self.theme_name != theme_name {
                self.theme_name = theme_name.to_string();
                self.clear_cache();
            }
            true
        } else {
            if self.theme_name != FALLBACK_SYNTAX_THEME {
                self.theme_name = FALLBACK_SYNTAX_THEME.to_string();
                self.clear_cache();
            }
            false
        }
    }

    /// Returns the list of available custom theme names.
    #[allow(dead_code)]
    pub fn available_themes(&self) -> Vec<String> {
        self.themes.keys().cloned().collect()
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

    fn current_theme(&self) -> &Theme {
        self.themes
            .get(&self.theme_name)
            .or_else(|| self.themes.get(FALLBACK_SYNTAX_THEME))
            .expect("custom themes are always populated")
    }

    /// Highlights `code` for `extension` into an `egui::text::LayoutJob`.
    /// Uses a lightweight cache keyed by `(extension, content_hash, content_len, font_size, active_debug_line, theme)`.
    /// Automatically switches to a fast-path scanner for large files (> 2,500 lines or > 250 KB).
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

        let is_large = code.len() > LARGE_FILE_BYTE_THRESHOLD
            || code.bytes().filter(|&b| b == b'\n').count() >= LARGE_FILE_LINE_THRESHOLD;
        if is_large {
            return self.build_fast_large_layout_job(code, clean_ext, font_size, active_debug_line);
        }

        let syntax_set = shared_syntax_set();
        let syntax = syntax_set
            .find_syntax_by_extension(clean_ext)
            .or_else(|| syntax_set.find_syntax_by_token(clean_ext))
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());

        let theme = self.current_theme();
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
                .highlight_line(line, syntax_set)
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

    /// Ultra-fast fallback highlighter for very large files (> 2,500 lines or > 250 KB)
    /// so 10,000+ line buffers stay well under 5 ms per rebuild with zero UI stutter.
    fn build_fast_large_layout_job(
        &self,
        code: &str,
        clean_ext: &str,
        font_size: f32,
        active_debug_line: Option<usize>,
    ) -> LayoutJob {
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;

        let theme = self.current_theme();
        let fg_raw = theme
            .settings
            .foreground
            .unwrap_or(rgb(0xE6, 0xEC, 0xF8));
        let default_fg = Color32::from_rgb(fg_raw.r, fg_raw.g, fg_raw.b);
        let comment_fg = theme
            .scopes
            .first()
            .and_then(|s| s.style.foreground)
            .map(|c| Color32::from_rgb(c.r, c.g, c.b))
            .unwrap_or(default_fg);
        let keyword_fg = theme
            .scopes
            .get(1)
            .and_then(|s| s.style.foreground)
            .map(|c| Color32::from_rgb(c.r, c.g, c.b))
            .unwrap_or(default_fg);

        let font_id = FontId::monospace(font_size);
        let debug_bg = self.active_debug_bg();
        let hash_comment = matches!(
            clean_ext,
            "py" | "pyi" | "sh" | "bash" | "yml" | "yaml" | "toml" | "rb"
        );
        let slash_comment = matches!(
            clean_ext,
            "rs" | "js" | "ts" | "jsx" | "tsx" | "c" | "cpp" | "go" | "java"
        );

        let normal_fmt = TextFormat {
            font_id: font_id.clone(),
            color: default_fg,
            ..Default::default()
        };
        let comment_fmt = TextFormat {
            font_id: font_id.clone(),
            color: comment_fg,
            italics: true,
            ..Default::default()
        };
        let keyword_fmt = TextFormat {
            font_id: font_id.clone(),
            color: keyword_fg,
            ..Default::default()
        };

        // Coalesce consecutive plain lines to minimize LayoutJob section count on huge files.
        let mut plain_start: Option<usize> = None;
        let mut byte_cursor = 0usize;

        for (idx, line) in LinesWithEndings::from(code).enumerate() {
            let line_no = idx + 1;
            let is_debug = active_debug_line == Some(line_no);
            let trimmed = line.trim_start();
            let is_comment = (hash_comment && trimmed.starts_with('#'))
                || (slash_comment && trimmed.starts_with("//"));
            let is_decl = (clean_ext == "py"
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")))
                || (clean_ext == "rs"
                    && (trimmed.starts_with("fn ")
                        || trimmed.starts_with("pub fn ")
                        || trimmed.starts_with("struct ")
                        || trimmed.starts_with("pub struct ")));

            if !is_debug && !is_comment && !is_decl {
                if plain_start.is_none() {
                    plain_start = Some(byte_cursor);
                }
            } else {
                if let Some(start) = plain_start.take() {
                    job.append(&code[start..byte_cursor], 0.0, normal_fmt.clone());
                }
                let mut fmt = if is_comment {
                    comment_fmt.clone()
                } else if is_decl {
                    keyword_fmt.clone()
                } else {
                    normal_fmt.clone()
                };
                if is_debug {
                    fmt.background = debug_bg;
                }
                job.append(line, 0.0, fmt);
            }

            byte_cursor += line.len();
        }

        if let Some(start) = plain_start {
            job.append(&code[start..], 0.0, normal_fmt);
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

fn is_bracket(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}')
}

fn matching_close(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn matching_open(close: char) -> Option<char> {
    match close {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

fn compute_simple_string_mask(chars: &[char]) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (i, &ch) in chars.iter().enumerate() {
        if let Some(q) = in_quote {
            mask[i] = true;
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q || ch == '\n' {
                in_quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
            mask[i] = true;
        }
    }
    mask
}

fn normalize_line_endings(raw: String) -> (String, LineEnding) {
    if raw.contains("\r\n") {
        (raw.replace("\r\n", "\n"), LineEnding::Crlf)
    } else {
        (raw, LineEnding::Lf)
    }
}

fn read_text_file_with_mtime(path: &Path) -> Result<(String, Option<SystemTime>), String> {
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
    let mtime = metadata.modified().ok();

    let bytes =
        fs::read(path).map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    if is_likely_binary(&bytes) {
        return Err(format!(
            "Refusing to open binary file: {}",
            path.display()
        ));
    }

    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    Ok((text, mtime))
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

        // Unknown theme falls back cleanly to aurora-dark and returns false.
        assert!(!hl.set_theme("nonexistent-theme"));
        let job_fallback = hl.highlight_to_layout_job(code, "py", 14.0, None);
        assert!(job_fallback
            .sections
            .iter()
            .any(|s| s.format.color == Color32::from_rgb(0xC7, 0x92, 0xEA)));

        // Empty input produces empty LayoutJob cleanly.
        let empty = hl.highlight_to_layout_job("", "py", 14.0, None);
        assert!(empty.text.is_empty());
    }

    #[test]
    fn test_large_file_fast_highlighting() {
        let hl = SyntaxHighlighter::new();
        let mut big = String::with_capacity(5_000 * 32);
        for i in 1..=5_000 {
            if i % 100 == 0 {
                big.push_str("# section comment\n");
            } else if i % 50 == 0 {
                big.push_str(&format!("def func_{i}(x):\n"));
            } else {
                big.push_str(&format!("    value_{i} = {i} + 1\n"));
            }
        }

        let start = std::time::Instant::now();
        let job = hl.highlight_to_layout_job(&big, "py", 14.0, Some(2500));
        let elapsed = start.elapsed();

        assert_eq!(job.text, big);
        assert!(job
            .sections
            .iter()
            .any(|s| s.format.background == ACTIVE_DEBUG_LINE_BG_LIGHT));
        // Fast path should complete well under 250 ms even in debug builds.
        assert!(
            elapsed.as_millis() < 250,
            "large file highlight took {} ms",
            elapsed.as_millis()
        );
    }

    #[test]
    fn test_smart_editing_helpers_and_undo() {
        // Toggle Python line comments (# ) and undo.
        let mut py_doc = DocumentTab::new_untitled("test.py");
        py_doc.path = Some(PathBuf::from("test.py"));
        py_doc.content = "    a = 1\n    b = 2\n\n    c = 3".to_string();

        py_doc.toggle_line_comment(1, 2);
        assert_eq!(py_doc.content, "    # a = 1\n    # b = 2\n\n    c = 3");
        assert!(py_doc.can_undo());

        py_doc.toggle_line_comment(1, 2);
        assert_eq!(py_doc.content, "    a = 1\n    b = 2\n\n    c = 3");

        // Rust line comments (// ).
        let mut rs_doc = DocumentTab::new_untitled("main.rs");
        rs_doc.path = Some(PathBuf::from("main.rs"));
        rs_doc.content = "let x = 1;\nlet y = 2;".to_string();
        rs_doc.toggle_line_comment(1, 2);
        assert_eq!(rs_doc.content, "// let x = 1;\n// let y = 2;");
        rs_doc.toggle_line_comment(1, 2);
        assert_eq!(rs_doc.content, "let x = 1;\nlet y = 2;");

        // Indent & unindent lines.
        rs_doc.indent_lines(1, 2, 4, false);
        assert_eq!(rs_doc.content, "    let x = 1;\n    let y = 2;");
        rs_doc.indent_lines(1, 2, 4, true);
        assert_eq!(rs_doc.content, "let x = 1;\nlet y = 2;");

        // Smart newline indent for Python & Rust.
        let py_src = "    if ok:  # check";
        assert_eq!(
            DocumentTab::smart_newline_indent(py_src, py_src.chars().count(), 4, true),
            "\n        "
        );
        let py_plain = "    x = 1";
        assert_eq!(
            DocumentTab::smart_newline_indent(py_plain, py_plain.chars().count(), 4, true),
            "\n    "
        );
        let rs_src = "  fn demo() {";
        assert_eq!(
            DocumentTab::smart_newline_indent(rs_src, rs_src.chars().count(), 4, false),
            "\n      "
        );

        // Auto-pair closing characters.
        assert_eq!(DocumentTab::auto_pair_closing('('), Some(')'));
        assert_eq!(DocumentTab::auto_pair_closing('['), Some(']'));
        assert_eq!(DocumentTab::auto_pair_closing('{'), Some('}'));
        assert_eq!(DocumentTab::auto_pair_closing('"'), Some('"'));
        assert_eq!(DocumentTab::auto_pair_closing('\''), Some('\''));
        assert_eq!(DocumentTab::auto_pair_closing('a'), None);
    }

    #[test]
    fn test_conditional_breakpoints_and_path_sync() {
        let dir = make_temp_dir("cond_bp");
        let sub = dir.join("pkg");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("a.py");
        fs::write(&file, "x = 1\ny = 2\n").unwrap();

        let mut state = EditorState::new();
        state.open_file(file.clone()).unwrap();

        // Set conditional breakpoint directly.
        state.set_breakpoint_condition(&file, 2, Some("  i == 4  ".to_string()));
        assert!(state.has_breakpoint(&file, 2));
        assert_eq!(state.breakpoint_condition(&file, 2), Some("i == 4"));
        let all = state.all_breakpoints();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].condition.as_deref(), Some("i == 4"));

        // Clearing condition keeps breakpoint unconditional.
        state.set_breakpoint_condition(&file, 2, Some("   ".to_string()));
        assert!(state.has_breakpoint(&file, 2));
        assert_eq!(state.breakpoint_condition(&file, 2), None);

        // Rename updates tab path, title, and breakpoints.
        let renamed = sub.join("b.py");
        fs::rename(&file, &renamed).unwrap();
        state.update_path_after_rename(&file, &renamed);
        assert_eq!(state.tabs[0].title, "b.py");
        assert_eq!(state.tabs[0].path, Some(normalize_path(&renamed)));
        assert!(state.has_breakpoint(&renamed, 2));
        assert!(!state.has_breakpoint(&file, 2));

        // Closing tabs under removed folder closes tab and removes breakpoints.
        state.close_tabs_under_path(&sub);
        assert!(state.tabs.is_empty());
        assert!(state.all_breakpoints().is_empty());

        let _ = fs::remove_dir_all(&dir);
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

    #[test]
    fn test_crlf_preservation_and_external_mtime_detection() {
        let dir = make_temp_dir("crlf_mtime");
        let file = dir.join("win.py");
        fs::write(&file, "a = 1\r\nb = 2\r\n").unwrap();

        let mut doc = DocumentTab::from_file(file.clone()).expect("load crlf");
        assert_eq!(doc.line_ending, LineEnding::Crlf);
        assert_eq!(doc.content, "a = 1\nb = 2\n");
        assert!(!doc.is_dirty);
        assert!(!doc.check_external_change());

        // Saving preserves CRLF on disk.
        doc.set_content("a = 10\nb = 20\n".to_string());
        doc.save().expect("save crlf");
        assert_eq!(fs::read(&file).unwrap(), b"a = 10\r\nb = 20\r\n");
        assert!(!doc.check_external_change());

        // Converting line ending marks dirty and writes LF.
        doc.set_line_ending(LineEnding::Lf);
        assert!(doc.is_dirty);
        doc.save().expect("save lf");
        assert_eq!(fs::read(&file).unwrap(), b"a = 10\nb = 20\n");

        // External modification with bumped mtime is detected and cleared on reload.
        std::thread::sleep(Duration::from_millis(30));
        fs::write(&file, "external = 99\r\n").unwrap();
        assert!(doc.check_external_change());

        doc.reload().expect("reload");
        assert_eq!(doc.line_ending, LineEnding::Crlf);
        assert_eq!(doc.content, "external = 99\n");
        assert!(!doc.check_external_change());
        assert!(!doc.external_change_detected);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_find_replace_at_and_replace_all() {
        let mut doc = DocumentTab::new_untitled("replace.py");
        doc.content = "foo = 1\nFoo = foo + FOO\n".to_string();

        // Replace single match on line 2, 0-based col 6 (`foo`).
        assert!(doc.replace_match_at(2, 6, 3, "bar"));
        assert_eq!(doc.content, "foo = 1\nFoo = bar + FOO\n");
        assert!(doc.is_dirty);

        // Undo reverts single replace cleanly.
        assert!(doc.undo());
        assert_eq!(doc.content, "foo = 1\nFoo = foo + FOO\n");

        // Case-insensitive replace_all in one atomic undo step.
        let replaced = doc.replace_all("foo", "baz", false);
        assert_eq!(replaced, 4);
        assert_eq!(doc.content, "baz = 1\nbaz = baz + baz\n");
        assert!(doc.undo());
        assert_eq!(doc.content, "foo = 1\nFoo = foo + FOO\n");

        // Case-sensitive replace_all.
        let cs = doc.replace_all("foo", "qux", true);
        assert_eq!(cs, 2);
        assert_eq!(doc.content, "qux = 1\nFoo = qux + FOO\n");
    }

    #[test]
    fn test_undo_coalescing_and_byte_cap() {
        let mut doc = DocumentTab::new_untitled("coalesce.txt");

        // First edit pushes initial snapshot ("") and sets last_undo_time.
        let prev1 = doc.content.clone();
        doc.content.push('a');
        doc.push_undo_coalesced(prev1);
        assert_eq!(doc.undo_stack.len(), 1);

        // Rapid consecutive single-char edits coalesce into the same undo step.
        for ch in ['b', 'c', 'd'] {
            let prev = doc.content.clone();
            doc.content.push(ch);
            doc.push_undo_coalesced(prev);
        }
        assert_eq!(doc.content, "abcd");
        assert_eq!(doc.undo_stack.len(), 1);
        assert!(doc.undo());
        assert_eq!(doc.content, "");

        // Byte cap evicts oldest snapshots when exceeding MAX_UNDO_BYTES.
        let mut capped = DocumentTab::new_untitled("cap.txt");
        let chunk = "x".repeat(4 * 1024 * 1024); // 4 MiB each -> max ~4 snapshots under 16 MiB
        for i in 0..6 {
            let snap = format!("{i}{chunk}");
            capped.content = format!("next-{i}");
            capped.push_undo(snap);
        }
        assert!(capped.undo_total_bytes <= MAX_UNDO_BYTES);
        assert!(capped.undo_stack.len() <= 4);
    }

    #[test]
    fn test_find_matching_bracket() {
        let code = "fn foo(a: [i32; 2]) { let s = \")\"; }";
        // Opening `(` at index 6 matches `)` at index 18 (not the `)` inside `")"`).
        assert_eq!(DocumentTab::find_matching_bracket(code, 6), Some((6, 18)));
        // Cursor right after `)` at index 19 checks index 18 and matches back to 6.
        assert_eq!(DocumentTab::find_matching_bracket(code, 19), Some((18, 6)));
        // Nested `[` at 10 matches `]` at 17.
        assert_eq!(DocumentTab::find_matching_bracket(code, 10), Some((10, 17)));
        // `{` at 20 matches `}` at 35.
        assert_eq!(DocumentTab::find_matching_bracket(code, 20), Some((20, 35)));
        // Bracket inside string literal returns None.
        let quote_bracket = code.find("\")\"").unwrap() + 1;
        assert_eq!(DocumentTab::find_matching_bracket(code, quote_bracket), None);
    }

    #[test]
    fn test_pro_line_editing_and_trim_trailing_whitespace() {
        let mut doc = DocumentTab::new_untitled("lines.py");
        doc.content = "line1\nline2\nline3\nline4".to_string();

        // Boundary: moving line 1 up or last line down is a no-op.
        assert_eq!(doc.move_lines_up(1, 1), None);
        assert_eq!(doc.move_lines_down(4, 4), None);

        // Single line move up & down.
        assert_eq!(doc.move_lines_up(2, 2), Some((1, 1)));
        assert_eq!(doc.content, "line2\nline1\nline3\nline4");
        assert!(doc.can_undo());

        assert_eq!(doc.move_lines_down(1, 2), Some((2, 3)));
        assert_eq!(doc.content, "line3\nline2\nline1\nline4");

        // Multi-line move up & boundary.
        assert_eq!(doc.move_lines_up(2, 3), Some((1, 2)));
        assert_eq!(doc.content, "line2\nline1\nline3\nline4");
        assert_eq!(doc.move_lines_up(1, 2), None);

        // Duplicate single line & multi-line block.
        assert_eq!(doc.duplicate_lines(1, 1), (2, 2));
        assert_eq!(doc.content, "line2\nline2\nline1\nline3\nline4");
        assert_eq!(doc.duplicate_lines(3, 4), (5, 6));
        assert_eq!(doc.content, "line2\nline2\nline1\nline3\nline1\nline3\nline4");

        // Delete middle lines & clamp cursor on tail deletion.
        assert_eq!(doc.delete_lines(2, 4), 2);
        assert_eq!(doc.content, "line2\nline1\nline3\nline4");
        assert_eq!(doc.delete_lines(4, 4), 3);
        assert_eq!(doc.content, "line2\nline1\nline3");

        // Deleting all lines leaves empty string and line 1.
        assert_eq!(doc.delete_lines(1, 3), 1);
        assert_eq!(doc.content, "");
        assert!(doc.undo());
        assert_eq!(doc.content, "line2\nline1\nline3");

        // Trim trailing spaces and tabs, preserving leading indentation.
        doc.content = "    def foo():   \n\treturn 1\t \nplain\n".to_string();
        assert!(doc.trim_trailing_whitespace());
        assert_eq!(doc.content, "    def foo():\n\treturn 1\nplain\n");
        assert!(!doc.trim_trailing_whitespace());
        assert!(doc.undo());
        assert_eq!(doc.content, "    def foo():   \n\treturn 1\t \nplain\n");
    }

    #[test]
    fn test_word_range_occurrences_and_basic_format_code() {
        let code = "alpha = 1\nalpha_beta = alpha + alpha\n# 注释 alpha\n";
        // Cursor inside first `alpha` (char index 2) and right after it (char index 5).
        assert_eq!(
            DocumentTab::word_range_at(code, 2),
            Some((0, 5, "alpha".to_string()))
        );
        assert_eq!(
            DocumentTab::word_range_at(code, 5),
            Some((0, 5, "alpha".to_string()))
        );
        // Cursor on number `1` returns None.
        assert_eq!(DocumentTab::word_range_at(code, 8), None);

        // Whole-word occurrences skip `alpha_beta` and match all 4 standalone `alpha` tokens.
        let occ = DocumentTab::find_word_occurrences(code, "alpha", 100);
        assert_eq!(occ.len(), 4);
        assert_eq!(occ[0], (0, 5));
        let capped = DocumentTab::find_word_occurrences(code, "alpha", 2);
        assert_eq!(capped.len(), 2);

        // Built-in fallback formatter for Python.
        let messy_py = "\n\ndef foo():   \n\tx = 1\t \n\n\n\n\treturn x  \n\n";
        let formatted_py = DocumentTab::basic_format_code(messy_py, true, 4);
        assert_eq!(formatted_py, "def foo():\n    x = 1\n\n\n    return x\n");

        // Non-Python preserves leading tabs while cleaning trailing whitespace and excessive blanks.
        let messy_other = "\tline1   \n\n\n\n\tline2\t";
        let formatted_other = DocumentTab::basic_format_code(messy_other, false, 4);
        assert_eq!(formatted_other, "\tline1\n\n\n\tline2\n");
    }
}
