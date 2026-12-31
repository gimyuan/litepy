use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::editor::normalize_path;
use crate::types::{
    CompletionItem, DefinitionLocation, Diagnostic, DiagnosticSeverity, FileSymbol, HoverInfo,
    SearchMatch, SymbolKind,
};
use crate::workspace::is_likely_binary;

/// Windows flag to suppress stray console windows when querying Python `sys.path`.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Directories skipped while indexing a workspace.
const INDEX_IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "__pycache__",
    "node_modules",
    ".venv",
    "venv",
    ".mypy_cache",
    ".pytest_cache",
];

/// Maximum file size (2 MiB) indexed by `CodeIntel`.
const MAX_INDEX_FILE_SIZE: u64 = 2 * 1024 * 1024;

/// Maximum number of docstring lines retained per symbol.
const MAX_DOC_LINES: usize = 8;

/// Identifier token hit under a `(line, col)` cursor position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenHit {
    pub name: String,
    pub qualifier: Option<String>,
    pub full_chain: String,
    /// 1-based line number.
    pub line: usize,
    /// 0-based inclusive char column of `name` on `line`.
    pub start_col: usize,
    /// 0-based exclusive char column of `name` on `line`.
    pub end_col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileLang {
    Python,
    Rust,
}

#[derive(Debug, Clone)]
struct SymbolEntry {
    name: String,
    kind: SymbolKind,
    file: PathBuf,
    /// 1-based line number.
    line: usize,
    /// 0-based char column of symbol name.
    col: usize,
    signature: String,
    docs: Option<String>,
    parent_class: Option<String>,
    /// Indentation level (in leading spaces/tabs expanded) for scope matching.
    indent: usize,
    /// Scope end line (1-based, exclusive) for enclosing class/function tracking.
    scope_end_line: usize,
}

#[derive(Debug, Clone)]
struct ImportEntry {
    /// Local name bound in the importing module (alias if `as`, else leaf or root module).
    local_name: String,
    /// Full module path (e.g., `"utils.helper"` or `"..pkg.mod"`).
    module_path: String,
    /// Imported attribute/symbol name if `from module import symbol`, `None` for `import module`.
    symbol_name: Option<String>,
    /// Number of leading dots for relative Python imports (`from . import x` -> 1).
    relative_dots: usize,
    /// 1-based line number of the import statement.
    line: usize,
}

#[derive(Debug, Clone)]
struct FileIndex {
    lang: FileLang,
    symbols: Vec<SymbolEntry>,
    imports: Vec<ImportEntry>,
    module_doc: Option<String>,
}

type BgIndexMessage = (u64, PathBuf, HashMap<PathBuf, FileIndex>);

/// Pure-Rust, lightweight code intelligence engine powering Ctrl+Click Go-to-Definition,
/// Hover Tooltips, Autocomplete, and Editor Breadcrumbs for Python (with basic Rust support).
#[derive(Debug, Default)]
pub struct CodeIntel {
    workspace_root: Option<PathBuf>,
    python_path: String,
    sys_paths: Option<Vec<PathBuf>>,
    files: HashMap<PathBuf, FileIndex>,
    /// Files modified via `update_buffer` since the latest background index started,
    /// so fresher open-buffer edits are never overwritten by an older disk snapshot.
    live_buffers: HashSet<PathBuf>,
    /// Lazily indexed external stdlib / site-packages `.py` files.
    external_files: HashMap<PathBuf, FileIndex>,
    index_gen: u64,
    indexing: bool,
    bg_rx: Option<Receiver<BgIndexMessage>>,
}

impl CodeIntel {
    /// Creates an empty `CodeIntel` instance.
    pub fn new() -> Self {
        Self {
            workspace_root: None,
            python_path: "python".to_string(),
            sys_paths: None,
            files: HashMap::new(),
            live_buffers: HashSet::new(),
            external_files: HashMap::new(),
            index_gen: 0,
            indexing: false,
            bg_rx: None,
        }
    }

    /// Sets the active Python interpreter path. Clears cached `sys.path` if changed.
    pub fn set_python_path(&mut self, python_path: &str) {
        let trimmed = python_path.trim();
        let next = if trimmed.is_empty() {
            "python".to_string()
        } else {
            trimmed.to_string()
        };
        if self.python_path != next {
            self.python_path = next;
            self.sys_paths = None;
            self.external_files.clear();
        }
    }

    /// Indexes all `.py` and `.rs` files under `root` synchronously (useful in unit tests).
    #[allow(dead_code)]
    pub fn index_workspace(&mut self, root: &Path) {
        let norm_root = normalize_path(root);
        self.index_gen = self.index_gen.wrapping_add(1);
        self.indexing = false;
        self.bg_rx = None;
        self.workspace_root = Some(norm_root.clone());
        self.files.clear();
        self.live_buffers.clear();
        if norm_root.is_dir() {
            walk_and_index_into(&norm_root, &mut self.files);
        }
    }

    /// Spawns a non-blocking background thread to walk and index all `.py`/`.rs` files under `root`.
    /// Call `poll_background_index()` periodically from the UI loop to merge results with 0 ms freeze.
    pub fn start_background_index(&mut self, root: PathBuf) {
        let norm_root = normalize_path(&root);
        self.index_gen = self.index_gen.wrapping_add(1);
        let gen = self.index_gen;
        let switching_root = self.workspace_root.as_deref() != Some(norm_root.as_path());
        self.workspace_root = Some(norm_root.clone());
        if switching_root {
            self.files.clear();
            self.live_buffers.clear();
        }

        if !norm_root.is_dir() {
            self.indexing = false;
            self.bg_rx = None;
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.bg_rx = Some(rx);
        self.indexing = true;

        let root_for_thread = norm_root;
        thread::spawn(move || {
            let mut indexed = HashMap::new();
            walk_and_index_into(&root_for_thread, &mut indexed);
            let _ = tx.send((gen, root_for_thread, indexed));
        });
    }

    /// Non-blocking poll for background workspace indexing completion.
    /// Merges results if the generation matches while preserving fresher `update_buffer` entries.
    /// Returns `true` when new workspace index data was merged.
    pub fn poll_background_index(&mut self) -> bool {
        let Some(ref rx) = self.bg_rx else {
            return false;
        };

        let mut latest: Option<BgIndexMessage> = None;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => latest = Some(msg),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        if let Some((gen, root, mut bg_files)) = latest {
            self.bg_rx = None;
            self.indexing = false;
            if gen == self.index_gen {
                self.workspace_root = Some(root);
                // Preserve fresher open-buffer edits from `update_buffer`.
                for live_path in &self.live_buffers {
                    if let Some(fresh) = self.files.get(live_path) {
                        bg_files.insert(live_path.clone(), fresh.clone());
                    }
                }
                self.files = bg_files;
                return true;
            }
        } else if disconnected {
            self.bg_rx = None;
            self.indexing = false;
        }

        false
    }

    /// Returns whether a background workspace index job is currently running.
    pub fn is_indexing(&self) -> bool {
        self.indexing
    }

    /// Re-indexes a single open/edited buffer immediately.
    pub fn update_buffer(&mut self, file: &Path, content: &str) {
        let Some(lang) = detect_lang(file) else {
            return;
        };
        let norm = normalize_path(file);
        let idx = parse_file_index(&norm, content, lang);
        if self.is_in_workspace(&norm) || self.files.contains_key(&norm) {
            self.files.insert(norm.clone(), idx);
            self.live_buffers.insert(norm);
        } else {
            self.external_files.insert(norm, idx);
        }
    }

    /// Returns the innermost enclosing symbol (function, method, class, struct, enum, trait)
    /// at 1-based `line_1based` for the editor breadcrumb bar.
    /// For Python methods inside a class, formats the label as `"ClassName.method_name"`.
    pub fn enclosing_symbol(
        &self,
        file: Option<&Path>,
        content: &str,
        line_1based: usize,
    ) -> Option<(SymbolKind, String)> {
        if line_1based == 0 || content.is_empty() {
            return None;
        }
        let lang = file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);
        let parsed = parse_file_index(
            file.unwrap_or_else(|| Path::new("<untitled>")),
            content,
            lang,
        );

        let enclosing = parsed
            .symbols
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    SymbolKind::Function
                        | SymbolKind::Method
                        | SymbolKind::Class
                        | SymbolKind::Struct
                        | SymbolKind::Enum
                        | SymbolKind::Trait
                ) && s.line <= line_1based
                    && line_1based < s.scope_end_line
            })
            .max_by_key(|s| (s.line, s.indent))?;

        let label = match &enclosing.parent_class {
            Some(cls) => format!("{cls}.{}", enclosing.name),
            None => enclosing.name.clone(),
        };
        Some((enclosing.kind, label))
    }

    /// Returns all top-level and nested structural symbols (`Class`, `Function`, `Method`,
    /// `Struct`, `Enum`, `Trait`, `Const`) in the current buffer sorted by 1-based line ascending.
    pub fn file_symbols(&self, file: Option<&Path>, content: &str) -> Vec<FileSymbol> {
        if content.is_empty() {
            return Vec::new();
        }
        let lang = file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);
        let parsed = parse_file_index(
            file.unwrap_or_else(|| Path::new("<untitled>")),
            content,
            lang,
        );

        let mut out: Vec<FileSymbol> = parsed
            .symbols
            .into_iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    SymbolKind::Class
                        | SymbolKind::Function
                        | SymbolKind::Method
                        | SymbolKind::Struct
                        | SymbolKind::Enum
                        | SymbolKind::Trait
                        | SymbolKind::Const
                )
            })
            .map(|s| FileSymbol {
                name: s.name,
                detail: s.signature,
                kind: s.kind,
                line: s.line,
                col: s.col,
                parent: s.parent_class,
            })
            .collect();

        out.sort_by_key(|s| (s.line, s.col));
        out
    }

    /// Finds all code references to the identifier under `(line_1based, col_0based_chars)`
    /// across the current buffer and all indexed workspace files, skipping comments and strings.
    /// Returns `Some((symbol_name, matches))` with current file first, then workspace files
    /// sorted alphabetically by path and line.
    pub fn find_references(
        &mut self,
        current_file: Option<&Path>,
        content: &str,
        line_1based: usize,
        col_0based_chars: usize,
        max_results: usize,
    ) -> Option<(String, Vec<SearchMatch>)> {
        if max_results == 0 {
            return None;
        }
        let hit = Self::token_at(content, line_1based, col_0based_chars)?;
        let symbol = hit.name;
        let current_norm = current_file.map(normalize_path);
        let current_lang = current_file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);

        let mut results = Vec::new();

        // 1. Scan current live buffer first so unsaved edits are reflected accurately.
        let current_path_display = current_norm
            .clone()
            .unwrap_or_else(|| PathBuf::from("<untitled>"));
        scan_code_references(
            &current_path_display,
            content,
            current_lang,
            &symbol,
            max_results,
            &mut results,
        );

        // 2. Scan all other indexed workspace files in deterministic alphabetical path order.
        let mut other_paths: Vec<(PathBuf, FileLang)> = self
            .files
            .iter()
            .filter_map(|(path, idx)| {
                if current_norm.as_ref() == Some(path) {
                    return None;
                }
                if idx.lang != current_lang {
                    return None;
                }
                Some((path.clone(), idx.lang))
            })
            .collect();
        other_paths.sort_by(|a, b| a.0.cmp(&b.0));

        for (path, lang) in other_paths {
            if results.len() >= max_results {
                break;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() > MAX_INDEX_FILE_SIZE {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if is_likely_binary(&bytes) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            scan_code_references(&path, &text, lang, &symbol, max_results, &mut results);
        }

        Some((symbol, results))
    }

    /// Safely renames all whole-word code occurrences of `old_name` to `new_name` in a buffer,
    /// skipping comments and string literals. Returns `(updated_content, replace_count)`.
    pub fn rename_in_buffer(
        content: &str,
        extension: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(String, usize), String> {
        let new_trimmed = new_name.trim();
        if new_trimmed.is_empty() {
            return Err("新符号名不能为空".to_string());
        }
        let mut new_chars = new_trimmed.chars();
        let first = new_chars.next().unwrap();
        if !(first.is_alphabetic() || first == '_') || !new_chars.all(is_ident_char) {
            return Err("新符号名必须是合法标识符（以字母或下划线开头，仅含字母/数字/下划线）".to_string());
        }
        if new_trimmed == old_name {
            return Err("新符号名与原名称相同".to_string());
        }
        if old_name.is_empty() {
            return Err("原符号名不能为空".to_string());
        }

        let ext = extension.trim_start_matches('.').to_ascii_lowercase();
        let lang = match ext.as_str() {
            "rs" | "js" | "ts" | "jsx" | "tsx" | "c" | "cpp" | "go" | "java" => FileLang::Rust,
            _ => FileLang::Python,
        };

        let spans = find_code_identifier_spans(content, lang, old_name);
        if spans.is_empty() {
            return Ok((content.to_string(), 0));
        }

        let mut out = String::with_capacity(content.len());
        let mut last = 0usize;
        let count = spans.len();
        for (start, end) in spans {
            out.push_str(&content[last..start]);
            out.push_str(new_trimmed);
            last = end;
        }
        out.push_str(&content[last..]);
        Ok((out, count))
    }

    /// Extracts the identifier token under `(line_1based, col_0based_chars)`.
    /// Ignores comments and plain string literals while still recognizing `import` / `from` lines.
    pub fn token_at(content: &str, line_1based: usize, col_0based_chars: usize) -> Option<TokenHit> {
        if line_1based == 0 {
            return None;
        }
        let raw_line = content.split('\n').nth(line_1based - 1)?;
        let line = raw_line.trim_end_matches('\r');
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            return None;
        }

        // Allow hovering slightly on the right edge if cursor is at len, else clamp check.
        let mut idx = if col_0based_chars < chars.len() {
            col_0based_chars
        } else {
            return None;
        };

        if !is_ident_char(chars[idx]) {
            // If immediately after an identifier char (e.g. cursor at end of word), do not snap
            // across whitespace; only bail out.
            if idx > 0 && is_ident_char(chars[idx - 1]) && col_0based_chars == chars.len() {
                idx -= 1;
            } else {
                return None;
            }
        }

        // Ignore positions inside comments or string literals.
        if is_in_comment_or_string(&chars, idx) {
            return None;
        }

        // Expand around `idx` to find identifier start/end.
        let mut start = idx;
        while start > 0 && is_ident_char(chars[start - 1]) {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < chars.len() && is_ident_char(chars[end]) {
            end += 1;
        }

        // Reject pure numeric literals (e.g. `123`, `0x10`).
        if chars[start].is_ascii_digit() {
            return None;
        }

        let name: String = chars[start..end].iter().collect();

        // Walk left over dotted (`.` or `::`) qualifiers to compute `qualifier` and `full_chain`.
        let mut chain_start = start;
        let mut sep_is_double_colon = false;
        loop {
            if chain_start >= 1 && chars[chain_start - 1] == '.' {
                let mut q_end = chain_start - 1;
                // Handle leading relative dots in Python (`from .pkg import x`)
                if q_end == 0 || !is_ident_char(chars[q_end - 1]) {
                    break;
                }
                while q_end > 0 && is_ident_char(chars[q_end - 1]) {
                    q_end -= 1;
                }
                if chars[q_end].is_ascii_digit() {
                    break;
                }
                chain_start = q_end;
            } else if chain_start >= 2
                && chars[chain_start - 1] == ':'
                && chars[chain_start - 2] == ':'
            {
                sep_is_double_colon = true;
                let mut q_end = chain_start - 2;
                if q_end == 0 || !is_ident_char(chars[q_end - 1]) {
                    break;
                }
                while q_end > 0 && is_ident_char(chars[q_end - 1]) {
                    q_end -= 1;
                }
                if chars[q_end].is_ascii_digit() {
                    break;
                }
                chain_start = q_end;
            } else {
                break;
            }
        }

        let full_chain: String = chars[chain_start..end].iter().collect();
        let qualifier = if chain_start < start {
            let trim_len = if sep_is_double_colon && start >= 2 && chars[start - 1] == ':' {
                2
            } else {
                1
            };
            let q: String = chars[chain_start..start.saturating_sub(trim_len)]
                .iter()
                .collect();
            if q.is_empty() {
                None
            } else {
                Some(q)
            }
        } else {
            None
        };

        Some(TokenHit {
            name,
            qualifier,
            full_chain,
            line: line_1based,
            start_col: start,
            end_col: end,
        })
    }

    /// Resolves the Go-to-Definition target for the identifier at `(line_1based, col_0based_chars)`.
    pub fn resolve_definition(
        &mut self,
        current_file: Option<&Path>,
        content: &str,
        line_1based: usize,
        col_0based_chars: usize,
    ) -> Option<DefinitionLocation> {
        let hit = Self::token_at(content, line_1based, col_0based_chars)?;
        let lang = current_file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);
        let norm_file = current_file.map(normalize_path);

        let cur_idx = parse_file_index(
            norm_file
                .as_deref()
                .unwrap_or_else(|| Path::new("<untitled>")),
            content,
            lang,
        );

        let sym = self.resolve_symbol_internal(
            norm_file.as_deref(),
            content,
            &cur_idx,
            &hit,
            /* for_jump = */ true,
        )?;
        Some(DefinitionLocation {
            file: sym.file,
            line: sym.line,
            col: sym.col,
            symbol_name: sym.name,
        })
    }

    /// Resolves rich hover tooltip information for the identifier at `(line_1based, col_0based_chars)`.
    pub fn resolve_hover(
        &mut self,
        current_file: Option<&Path>,
        content: &str,
        line_1based: usize,
        col_0based_chars: usize,
    ) -> Option<HoverInfo> {
        let hit = Self::token_at(content, line_1based, col_0based_chars)?;
        let lang = current_file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);
        let norm_file = current_file.map(normalize_path);

        // Skip plain language keywords (def, return, if, else, for, while, etc.) unless it's a known builtin.
        if is_python_keyword(&hit.name) && lang == FileLang::Python {
            return None;
        }
        if is_rust_keyword(&hit.name) && lang == FileLang::Rust {
            return None;
        }

        let cur_idx = parse_file_index(
            norm_file
                .as_deref()
                .unwrap_or_else(|| Path::new("<untitled>")),
            content,
            lang,
        );

        if let Some(sym) = self.resolve_symbol_internal(
            norm_file.as_deref(),
            content,
            &cur_idx,
            &hit,
            /* for_jump = */ false,
        ) {
            let source_label = self.format_source_label(&sym.file, sym.line);
            let location = if sym.file.as_os_str() != "<untitled>" {
                Some(DefinitionLocation {
                    file: sym.file,
                    line: sym.line,
                    col: sym.col,
                    symbol_name: sym.name.clone(),
                })
            } else {
                None
            };
            return Some(HoverInfo {
                symbol: sym.name,
                kind: sym.kind,
                signature: sym.signature,
                docs: sym.docs,
                location,
                source_label,
            });
        }

        // Fall back to Python builtin catalog (only when unqualified, e.g. `print`, `len`, `Path`).
        if lang == FileLang::Python && hit.qualifier.is_none() {
            if let Some(builtin) = lookup_python_builtin(&hit.name) {
                return Some(HoverInfo {
                    symbol: hit.name,
                    kind: SymbolKind::Builtin,
                    signature: builtin.signature.to_string(),
                    docs: Some(builtin.docs.to_string()),
                    location: None,
                    source_label: "Python 内置".to_string(),
                });
            }
        }

        None
    }

    /// Computes up to 14 ranked autocomplete suggestions at `(line_1based, col_0based_chars)`.
    /// Returns `(replace_start_col, replace_end_col, items)` where columns are 0-based char indices on `line_1based`.
    pub fn complete(
        &mut self,
        current_file: Option<&Path>,
        content: &str,
        line_1based: usize,
        col_0based_chars: usize,
    ) -> Option<(usize, usize, Vec<CompletionItem>)> {
        const MAX_COMPLETIONS: usize = 14;

        if line_1based == 0 {
            return None;
        }
        let raw_line = content.split('\n').nth(line_1based - 1)?;
        let line = raw_line.trim_end_matches('\r');
        let chars: Vec<char> = line.chars().collect();
        let col = col_0based_chars.min(chars.len());

        // Do not trigger inside comments or plain string literals.
        if col > 0 && is_in_comment_or_string(&chars, col - 1) {
            return None;
        }

        // Scan backward from `col` to get the typed identifier prefix.
        let mut start = col;
        while start > 0 && is_ident_char(chars[start - 1]) {
            start -= 1;
        }
        let prefix: String = chars[start..col].iter().collect();

        // Check if preceded by `.` (member completion like `self.` or `mod.cal`).
        let member_qualifier = if start > 0 && chars[start - 1] == '.' {
            let dot_pos = start - 1;
            let mut q_start = dot_pos;
            while q_start > 0 && (is_ident_char(chars[q_start - 1]) || chars[q_start - 1] == '.') {
                q_start -= 1;
            }
            let q: String = chars[q_start..dot_pos].iter().collect();
            let q_trimmed = q.trim_matches('.').to_string();
            if q_trimmed.is_empty() {
                None
            } else {
                Some(q_trimmed)
            }
        } else {
            None
        };

        let lang = current_file
            .and_then(detect_lang)
            .unwrap_or(FileLang::Python);
        let norm_file = current_file.map(normalize_path);
        let cur_idx = parse_file_index(
            norm_file
                .as_deref()
                .unwrap_or_else(|| Path::new("<untitled>")),
            content,
            lang,
        );

        let mut candidates: Vec<(u8, CompletionItem)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Some(qualifier) = member_qualifier {
            self.collect_member_completions(
                norm_file.as_deref(),
                &cur_idx,
                line_1based,
                &qualifier,
                &prefix,
                &mut seen,
                &mut candidates,
            );
        } else {
            if prefix.is_empty() {
                return None;
            }
            self.collect_general_completions(
                norm_file.as_deref(),
                &cur_idx,
                line_1based,
                &prefix,
                &mut seen,
                &mut candidates,
            );
        }

        if candidates.is_empty() {
            return None;
        }

        let prefix_lower = prefix.to_lowercase();
        candidates.sort_by(|a, b| {
            let a_match = completion_match_rank(&a.1.label, &prefix, &prefix_lower);
            let b_match = completion_match_rank(&b.1.label, &prefix, &prefix_lower);
            b_match
                .cmp(&a_match)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| a.1.label.len().cmp(&b.1.label.len()))
                .then_with(|| a.1.label.to_lowercase().cmp(&b.1.label.to_lowercase()))
        });
        candidates.truncate(MAX_COMPLETIONS);

        let items = candidates.into_iter().map(|(_, item)| item).collect();
        Some((start, col, items))
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_member_completions(
        &mut self,
        current_file: Option<&Path>,
        cur_idx: &FileIndex,
        line_1based: usize,
        qualifier: &str,
        prefix: &str,
        seen: &mut HashSet<String>,
        out: &mut Vec<(u8, CompletionItem)>,
    ) {
        let prefix_lower = prefix.to_lowercase();

        // 1. `self.` / `cls.` -> methods & attributes of the enclosing class.
        if cur_idx.lang == FileLang::Python && (qualifier == "self" || qualifier == "cls") {
            if let Some(enclosing_class) = find_enclosing_class(cur_idx, line_1based) {
                for sym in &cur_idx.symbols {
                    if sym.parent_class.as_deref() == Some(enclosing_class.as_str())
                        && matches_completion_prefix(&sym.name, &prefix_lower)
                    {
                        push_completion(
                            seen,
                            out,
                            9,
                            CompletionItem {
                                label: sym.name.clone(),
                                kind: sym.kind,
                                detail: sym.signature.clone(),
                                insert_text: sym.name.clone(),
                            },
                        );
                    }
                }
            }
            return;
        }

        if cur_idx.lang != FileLang::Python {
            return;
        }

        // 2. Imported module or alias (`alias.` / `mod.`).
        let first_seg = qualifier.split('.').next().unwrap_or(qualifier);
        let rest_segs = qualifier
            .strip_prefix(first_seg)
            .and_then(|s| s.strip_prefix('.'));

        if let Some(imp) = cur_idx
            .imports
            .iter()
            .rev()
            .find(|imp| imp.local_name == qualifier || imp.local_name == first_seg)
        {
            let mut base_mod = match &imp.symbol_name {
                Some(sym) => {
                    if imp.module_path.is_empty() {
                        sym.clone()
                    } else {
                        format!("{}.{}", imp.module_path, sym)
                    }
                }
                None => imp.module_path.clone(),
            };
            if imp.local_name == first_seg {
                if let Some(rest) = rest_segs {
                    if !rest.is_empty() {
                        base_mod = format!("{base_mod}.{rest}");
                    }
                }
            }

            if let Some(target_file) =
                self.resolve_python_module_path(current_file, &base_mod, imp.relative_dots)
            {
                let syms: Vec<SymbolEntry> = self
                    .ensure_file_indexed(&target_file)
                    .map(|idx| idx.symbols.clone())
                    .unwrap_or_default();
                for sym in syms {
                    if sym.parent_class.is_none()
                        && sym.kind != SymbolKind::Parameter
                        && !sym.name.starts_with("__")
                        && matches_completion_prefix(&sym.name, &prefix_lower)
                    {
                        push_completion(
                            seen,
                            out,
                            8,
                            CompletionItem {
                                label: sym.name.clone(),
                                kind: sym.kind,
                                detail: sym.signature,
                                insert_text: sym.name,
                            },
                        );
                    }
                }
                return;
            }

            // Imported class (`from pkg import MyClass; MyClass.`)
            if let Some(class_name) = &imp.symbol_name {
                if let Some(target_file) = self.resolve_python_module_path(
                    current_file,
                    &imp.module_path,
                    imp.relative_dots,
                ) {
                    let syms: Vec<SymbolEntry> = self
                        .ensure_file_indexed(&target_file)
                        .map(|idx| idx.symbols.clone())
                        .unwrap_or_default();
                    for sym in syms {
                        if sym.parent_class.as_deref() == Some(class_name.as_str())
                            && matches_completion_prefix(&sym.name, &prefix_lower)
                        {
                            push_completion(
                                seen,
                                out,
                                8,
                                CompletionItem {
                                    label: sym.name.clone(),
                                    kind: sym.kind,
                                    detail: sym.signature,
                                    insert_text: sym.name,
                                },
                            );
                        }
                    }
                    return;
                }
            }
        }

        // 3. Same-file class or inferred instance (`MyClass.` or `calc.`).
        let class_name = if cur_idx
            .symbols
            .iter()
            .any(|s| s.kind == SymbolKind::Class && s.name == qualifier)
        {
            Some(qualifier.to_string())
        } else {
            infer_local_class_type(cur_idx, qualifier)
        };

        if let Some(cls) = class_name {
            for sym in &cur_idx.symbols {
                if sym.parent_class.as_deref() == Some(cls.as_str())
                    && matches_completion_prefix(&sym.name, &prefix_lower)
                {
                    push_completion(
                        seen,
                        out,
                        8,
                        CompletionItem {
                            label: sym.name.clone(),
                            kind: sym.kind,
                            detail: sym.signature.clone(),
                            insert_text: sym.name.clone(),
                        },
                    );
                }
            }
        }
    }

    fn collect_general_completions(
        &self,
        current_file: Option<&Path>,
        cur_idx: &FileIndex,
        line_1based: usize,
        prefix: &str,
        seen: &mut HashSet<String>,
        out: &mut Vec<(u8, CompletionItem)>,
    ) {
        let prefix_lower = prefix.to_lowercase();

        // 1. Same-file parameters in enclosing function + local/top-level symbols.
        let enclosing_fn = cur_idx
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                    && s.line <= line_1based
                    && line_1based < s.scope_end_line
            })
            .max_by_key(|s| s.line);

        for sym in &cur_idx.symbols {
            if !matches_completion_prefix(&sym.name, &prefix_lower) {
                continue;
            }
            if sym.kind == SymbolKind::Parameter {
                let in_scope = enclosing_fn
                    .map(|f| sym.line >= f.line && sym.line < f.scope_end_line)
                    .unwrap_or(false);
                if !in_scope {
                    continue;
                }
            }
            if sym.kind == SymbolKind::Method && sym.parent_class.is_some() {
                continue;
            }
            push_completion(
                seen,
                out,
                8,
                CompletionItem {
                    label: sym.name.clone(),
                    kind: sym.kind,
                    detail: sym.signature.clone(),
                    insert_text: sym.name.clone(),
                },
            );
        }

        // 2. Imported local names in current file.
        for imp in &cur_idx.imports {
            if !matches_completion_prefix(&imp.local_name, &prefix_lower) {
                continue;
            }
            let detail = match &imp.symbol_name {
                Some(sym) => format!("from {} import {sym}", imp.module_path),
                None => format!("import {}", imp.module_path),
            };
            push_completion(
                seen,
                out,
                7,
                CompletionItem {
                    label: imp.local_name.clone(),
                    kind: SymbolKind::Import,
                    detail,
                    insert_text: imp.local_name.clone(),
                },
            );
        }

        // 3. Workspace symbols of the same language.
        for (path, idx) in &self.files {
            if idx.lang != cur_idx.lang || current_file == Some(path.as_path()) {
                continue;
            }
            for sym in &idx.symbols {
                if sym.kind == SymbolKind::Parameter
                    || (sym.kind == SymbolKind::Method && sym.parent_class.is_some())
                    || !matches_completion_prefix(&sym.name, &prefix_lower)
                {
                    continue;
                }
                push_completion(
                    seen,
                    out,
                    5,
                    CompletionItem {
                        label: sym.name.clone(),
                        kind: sym.kind,
                        detail: sym.signature.clone(),
                        insert_text: sym.name.clone(),
                    },
                );
            }
        }

        // 4. Language keywords & Python builtins.
        if cur_idx.lang == FileLang::Python {
            for kw in COMPLETION_PYTHON_KEYWORDS {
                if matches_completion_prefix(kw, &prefix_lower) {
                    push_completion(
                        seen,
                        out,
                        4,
                        CompletionItem {
                            label: (*kw).to_string(),
                            kind: SymbolKind::Const,
                            detail: "Python 关键字".to_string(),
                            insert_text: (*kw).to_string(),
                        },
                    );
                }
            }
            for builtin in PYTHON_BUILTINS {
                if matches_completion_prefix(builtin.name, &prefix_lower) {
                    push_completion(
                        seen,
                        out,
                        4,
                        CompletionItem {
                            label: builtin.name.to_string(),
                            kind: SymbolKind::Builtin,
                            detail: builtin.signature.to_string(),
                            insert_text: builtin.name.to_string(),
                        },
                    );
                }
            }
        }
    }

    fn resolve_symbol_internal(
        &mut self,
        current_file: Option<&Path>,
        content: &str,
        cur_idx: &FileIndex,
        hit: &TokenHit,
        for_jump: bool,
    ) -> Option<SymbolEntry> {
        let line_text = content
            .split('\n')
            .nth(hit.line.saturating_sub(1))
            .unwrap_or("")
            .trim_end_matches('\r');

        // 1. Import line handling (`import pkg.mod [as alias]` / `from .pkg.mod import sym [as alias]`)
        if cur_idx.lang == FileLang::Python {
            if let Some(entry) =
                self.resolve_on_import_line(current_file, line_text, cur_idx, hit)
            {
                return Some(entry);
            }
        }

        // 2. Qualified access (`self.method`, `cls.method`, `alias.sym`, `pkg.mod.sym`)
        if let Some(ref qualifier) = hit.qualifier {
            if cur_idx.lang == FileLang::Python && (qualifier == "self" || qualifier == "cls") {
                if let Some(enclosing_class) = find_enclosing_class(cur_idx, hit.line) {
                    if let Some(method) = cur_idx.symbols.iter().find(|s| {
                        s.name == hit.name
                            && s.parent_class.as_deref() == Some(enclosing_class.as_str())
                    }) {
                        return Some(method.clone());
                    }
                }
            }

            // Follow imported module / alias chains (e.g. `h.calc`, `mypkg.helper.calc`, `json.loads`).
            if cur_idx.lang == FileLang::Python {
                if let Some(sym) =
                    self.resolve_qualified_python(current_file, cur_idx, qualifier, &hit.name)
                {
                    return Some(sym);
                }
            }
        }

        // 3. Same-file definitions (parameters of enclosing function, local vars, top-level defs/classes, methods).
        if let Some(local) = find_same_file_symbol(cur_idx, hit, for_jump) {
            return Some(local);
        }

        // 4. Imported symbols (`from utils.helper import greet` -> hovering/clicking `greet` anywhere in file).
        if cur_idx.lang == FileLang::Python && hit.qualifier.is_none() {
            if let Some(imp) = cur_idx
                .imports
                .iter()
                .rev()
                .find(|imp| imp.local_name == hit.name)
            {
                if let Some(resolved) = self.resolve_import_entry(current_file, imp) {
                    return Some(resolved);
                }
            }
        }

        // 5. Workspace-wide symbol fallback (prefer same language).
        if let Some(ws_sym) = self.find_workspace_symbol(&hit.name, cur_idx.lang, current_file) {
            return Some(ws_sym);
        }

        // For hover (not jump), if we skipped the exact definition site in step 3, still return it.
        if !for_jump {
            if let Some(sym) = cur_idx.symbols.iter().find(|s| s.name == hit.name) {
                return Some(sym.clone());
            }
        }

        None
    }

    fn resolve_on_import_line(
        &mut self,
        current_file: Option<&Path>,
        line_text: &str,
        cur_idx: &FileIndex,
        hit: &TokenHit,
    ) -> Option<SymbolEntry> {
        let trimmed = line_text.trim_start();
        if !(trimmed.starts_with("import ") || trimmed.starts_with("from ")) {
            return None;
        }

        // Ignore the keywords themselves.
        if matches!(hit.name.as_str(), "import" | "from" | "as") {
            return None;
        }

        let line_imports: Vec<ImportEntry> = cur_idx
            .imports
            .iter()
            .filter(|imp| imp.line == hit.line)
            .cloned()
            .collect();

        if trimmed.starts_with("from ") {
            // Determine whether cursor is before ` import ` (module part) or after (imported symbol part).
            let import_kw_char_pos = find_import_kw_char_pos(line_text);
            let in_module_part = import_kw_char_pos
                .map(|pos| hit.start_col < pos)
                .unwrap_or(true);

            if let Some(first) = line_imports.first() {
                if in_module_part {
                    // Build module prefix up to the hovered segment.
                    let target_mod = if hit.full_chain.contains('.') {
                        hit.full_chain.clone()
                    } else if first.module_path.ends_with(&hit.name) {
                        first.module_path.clone()
                    } else {
                        // Hovering an intermediate package segment (e.g. `mypkg` in `from mypkg.helper import calc`).
                        prefix_module_up_to(&first.module_path, &hit.name)
                    };
                    return self.resolve_module_symbol(
                        current_file,
                        &target_mod,
                        first.relative_dots,
                    );
                } else {
                    // Hovering a symbol or alias in `from mod import sym [as alias]`.
                    for imp in &line_imports {
                        if imp.local_name == hit.name
                            || imp.symbol_name.as_deref() == Some(hit.name.as_str())
                        {
                            return self.resolve_import_entry(current_file, imp);
                        }
                    }
                }
            }
        } else if trimmed.starts_with("import ") {
            // Check alias match first, then module path segment match.
            for imp in &line_imports {
                if imp.local_name == hit.name {
                    return self.resolve_module_symbol(current_file, &imp.module_path, 0);
                }
                if imp.module_path == hit.full_chain
                    || imp.module_path.split('.').any(|seg| seg == hit.name)
                {
                    let target_mod = if hit.full_chain.contains('.') {
                        hit.full_chain.clone()
                    } else {
                        prefix_module_up_to(&imp.module_path, &hit.name)
                    };
                    return self.resolve_module_symbol(current_file, &target_mod, 0);
                }
            }
        }

        None
    }

    fn resolve_qualified_python(
        &mut self,
        current_file: Option<&Path>,
        cur_idx: &FileIndex,
        qualifier: &str,
        member_name: &str,
    ) -> Option<SymbolEntry> {
        // Case A: `qualifier` matches an imported local name (e.g., `h.calc` for `import mypkg.helper as h`,
        // or `helper.calc` for `from mypkg import helper`, or `json.loads` for `import json`).
        let first_seg = qualifier.split('.').next().unwrap_or(qualifier);
        let rest_segs = qualifier.strip_prefix(first_seg).and_then(|s| s.strip_prefix('.'));

        if let Some(imp) = cur_idx
            .imports
            .iter()
            .rev()
            .find(|imp| imp.local_name == qualifier || imp.local_name == first_seg)
        {
            // Construct candidate module path.
            let mut base_mod = match &imp.symbol_name {
                Some(sym) => {
                    if imp.module_path.is_empty() {
                        sym.clone()
                    } else {
                        format!("{}.{}", imp.module_path, sym)
                    }
                }
                None => imp.module_path.clone(),
            };
            if imp.local_name == first_seg {
                if let Some(rest) = rest_segs {
                    if !rest.is_empty() {
                        base_mod = format!("{base_mod}.{rest}");
                    }
                }
            }

            if let Some(target_file) =
                self.resolve_python_module_path(current_file, &base_mod, imp.relative_dots)
            {
                if let Some(found) = self.find_symbol_in_file(&target_file, member_name) {
                    return Some(found);
                }
            }

            // Also handle `from pkg import MyClass; MyClass.method` -> locate `MyClass` in `imp.module_path` and find method.
            if let Some(class_name) = &imp.symbol_name {
                if let Some(target_file) = self.resolve_python_module_path(
                    current_file,
                    &imp.module_path,
                    imp.relative_dots,
                ) {
                    if let Some(found) =
                        self.find_class_member_in_file(&target_file, class_name, member_name)
                    {
                        return Some(found);
                    }
                }
            }
        }

        // Case B: `qualifier` is a dotted module path imported via `import a.b` and accessed as `a.b.func`.
        if let Some(target_file) = self.resolve_python_module_path(current_file, qualifier, 0) {
            if let Some(found) = self.find_symbol_in_file(&target_file, member_name) {
                return Some(found);
            }
        }

        // Case C: `qualifier` is a class defined in the same file (`MyClass.method`).
        if let Some(method) = cur_idx.symbols.iter().find(|s| {
            s.name == member_name && s.parent_class.as_deref() == Some(qualifier)
        }) {
            return Some(method.clone());
        }

        // Case D: `qualifier` is an instance variable with type annotation or constructor call (`x = MyClass()` or `x: MyClass`).
        if let Some(class_name) = infer_local_class_type(cur_idx, qualifier) {
            if let Some(method) = cur_idx.symbols.iter().find(|s| {
                s.name == member_name && s.parent_class.as_deref() == Some(class_name.as_str())
            }) {
                return Some(method.clone());
            }
        }

        None
    }

    fn resolve_import_entry(
        &mut self,
        current_file: Option<&Path>,
        imp: &ImportEntry,
    ) -> Option<SymbolEntry> {
        if let Some(ref sym_name) = imp.symbol_name {
            // Try resolving `module_path` and finding `sym_name` inside it.
            if let Some(mod_file) =
                self.resolve_python_module_path(current_file, &imp.module_path, imp.relative_dots)
            {
                if let Some(found) = self.find_symbol_in_file(&mod_file, sym_name) {
                    return Some(found);
                }
            }
            // Otherwise `from pkg import submod` where `submod` itself is a module file/package.
            let submod_path = if imp.module_path.is_empty() {
                sym_name.clone()
            } else {
                format!("{}.{}", imp.module_path, sym_name)
            };
            return self.resolve_module_symbol(current_file, &submod_path, imp.relative_dots);
        }

        self.resolve_module_symbol(current_file, &imp.module_path, imp.relative_dots)
    }

    fn resolve_module_symbol(
        &mut self,
        current_file: Option<&Path>,
        module_path: &str,
        relative_dots: usize,
    ) -> Option<SymbolEntry> {
        let mod_file = self.resolve_python_module_path(current_file, module_path, relative_dots)?;
        let mod_doc = self.ensure_file_indexed(&mod_file).and_then(|idx| idx.module_doc.clone());
        let display_name = if module_path.is_empty() {
            mod_file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "module".to_string())
        } else {
            module_path.to_string()
        };

        Some(SymbolEntry {
            name: display_name.clone(),
            kind: SymbolKind::Module,
            file: mod_file,
            line: 1,
            col: 0,
            signature: format!("module {display_name}"),
            docs: mod_doc,
            parent_class: None,
            indent: 0,
            scope_end_line: usize::MAX,
        })
    }

    fn find_symbol_in_file(&mut self, file: &Path, name: &str) -> Option<SymbolEntry> {
        let idx = self.ensure_file_indexed(file)?;
        // Prefer top-level definitions (functions, classes, vars), then methods.
        if let Some(top) = idx
            .symbols
            .iter()
            .find(|s| s.name == name && s.parent_class.is_none() && s.kind != SymbolKind::Parameter)
        {
            return Some(top.clone());
        }
        if let Some(any) = idx
            .symbols
            .iter()
            .find(|s| s.name == name && s.kind != SymbolKind::Parameter)
        {
            return Some(any.clone());
        }

        // Follow re-exports inside `__init__.py` (e.g. `from .submod import Foo`).
        let reexport = idx
            .imports
            .iter()
            .find(|imp| imp.local_name == name)
            .cloned();
        if let Some(imp) = reexport {
            let file_owned = file.to_path_buf();
            return self.resolve_import_entry(Some(&file_owned), &imp);
        }

        None
    }

    fn find_class_member_in_file(
        &mut self,
        file: &Path,
        class_name: &str,
        member_name: &str,
    ) -> Option<SymbolEntry> {
        let idx = self.ensure_file_indexed(file)?;
        idx.symbols
            .iter()
            .find(|s| s.name == member_name && s.parent_class.as_deref() == Some(class_name))
            .cloned()
    }

    fn find_workspace_symbol(
        &self,
        name: &str,
        preferred_lang: FileLang,
        current_file: Option<&Path>,
    ) -> Option<SymbolEntry> {
        let mut best: Option<(u8, &SymbolEntry)> = None;
        for (path, idx) in &self.files {
            if idx.lang != preferred_lang {
                continue;
            }
            if current_file == Some(path.as_path()) {
                continue;
            }
            for sym in &idx.symbols {
                if sym.name != name || sym.kind == SymbolKind::Parameter {
                    continue;
                }
                let rank = match sym.kind {
                    SymbolKind::Function | SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Trait => 3,
                    SymbolKind::Method | SymbolKind::Const => 2,
                    SymbolKind::Variable => 1,
                    _ => 0,
                };
                if best.map(|(r, _)| rank > r).unwrap_or(true) {
                    best = Some((rank, sym));
                }
            }
        }
        best.map(|(_, sym)| sym.clone())
    }

    fn ensure_file_indexed(&mut self, file: &Path) -> Option<&FileIndex> {
        let norm = normalize_path(file);
        if self.files.contains_key(&norm) {
            return self.files.get(&norm);
        }
        if !self.external_files.contains_key(&norm) {
            let lang = detect_lang(&norm)?;
            let meta = fs::metadata(&norm).ok()?;
            if !meta.is_file() || meta.len() > MAX_INDEX_FILE_SIZE {
                return None;
            }
            let bytes = fs::read(&norm).ok()?;
            if is_likely_binary(&bytes) {
                return None;
            }
            let text = String::from_utf8_lossy(&bytes);
            let parsed = parse_file_index(&norm, &text, lang);
            self.external_files.insert(norm.clone(), parsed);
        }
        self.external_files.get(&norm)
    }

    fn resolve_python_module_path(
        &mut self,
        current_file: Option<&Path>,
        module_path: &str,
        relative_dots: usize,
    ) -> Option<PathBuf> {
        let rel_segments: Vec<&str> = module_path
            .split('.')
            .filter(|s| !s.is_empty())
            .collect();

        // Relative imports (`from . import x`, `from ..utils import y`).
        if relative_dots > 0 {
            let mut base = current_file?.parent()?.to_path_buf();
            for _ in 1..relative_dots {
                base = base.parent()?.to_path_buf();
            }
            return probe_python_module_in_base(&base, &rel_segments);
        }

        if rel_segments.is_empty() {
            return None;
        }

        // 1. Search workspace root first.
        if let Some(root) = self.workspace_root.clone() {
            if let Some(found) = probe_python_module_in_base(&root, &rel_segments) {
                return Some(found);
            }
            // Also check `src/` layout common in Python projects.
            let src_dir = root.join("src");
            if src_dir.is_dir() {
                if let Some(found) = probe_python_module_in_base(&src_dir, &rel_segments) {
                    return Some(found);
                }
            }
        }

        // 2. Search current file's parent directory.
        if let Some(parent) = current_file.and_then(Path::parent) {
            if let Some(found) = probe_python_module_in_base(parent, &rel_segments) {
                return Some(found);
            }
        }

        // 3. Search lazily queried Python `sys.path` (stdlib + site-packages).
        let sys_paths = self.get_or_query_sys_paths().to_vec();
        for base in &sys_paths {
            if let Some(found) = probe_python_module_in_base(base, &rel_segments) {
                return Some(found);
            }
        }

        None
    }

    fn get_or_query_sys_paths(&mut self) -> &[PathBuf] {
        if self.sys_paths.is_none() {
            let paths = query_python_sys_paths(&self.python_path);
            self.sys_paths = Some(paths);
        }
        self.sys_paths.as_deref().unwrap_or(&[])
    }

    fn is_in_workspace(&self, path: &Path) -> bool {
        self.workspace_root
            .as_ref()
            .map(|root| path.starts_with(root))
            .unwrap_or(false)
    }

    fn format_source_label(&self, file: &Path, line: usize) -> String {
        if file.as_os_str() == "<untitled>" {
            return format!("当前缓冲区:{line}");
        }
        if let Some(root) = &self.workspace_root {
            if let Ok(rel) = file.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                return format!("{rel_str}:{line}");
            }
        }
        // Check if inside Python site-packages or stdlib for clean readable label.
        let path_str = file.to_string_lossy().replace('\\', "/");
        if let Some(idx) = path_str.to_ascii_lowercase().find("site-packages/") {
            let tail = &path_str[idx + "site-packages/".len()..];
            return format!("site-packages/{tail}:{line}");
        }
        if let Some(idx) = path_str.to_ascii_lowercase().find("/lib/") {
            let tail = &path_str[idx + "/lib/".len()..];
            return format!("stdlib/{tail}:{line}");
        }
        let file_name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(path_str);
        format!("{file_name}:{line}")
    }
}

fn walk_and_index_into(dir: &Path, out: &mut HashMap<PathBuf, FileIndex>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };

    for entry in read_dir.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();

        if ft.is_dir() {
            if INDEX_IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk_and_index_into(&path, out);
        } else if ft.is_file() {
            let Some(lang) = detect_lang(&path) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() > MAX_INDEX_FILE_SIZE {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if is_likely_binary(&bytes) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let norm = normalize_path(&path);
            let parsed = parse_file_index(&norm, &text, lang);
            out.insert(norm, parsed);
        }
    }
}

fn probe_python_module_in_base(base: &Path, segments: &[&str]) -> Option<PathBuf> {
    if !base.is_dir() {
        return None;
    }
    let mut joined = base.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }

    if segments.is_empty() {
        let init = joined.join("__init__.py");
        if init.is_file() {
            return Some(normalize_path(&init));
        }
        return None;
    }

    let py_file = joined.with_extension("py");
    if py_file.is_file() {
        return Some(normalize_path(&py_file));
    }

    let pkg_init = joined.join("__init__.py");
    if pkg_init.is_file() {
        return Some(normalize_path(&pkg_init));
    }

    let pyi_file = joined.with_extension("pyi");
    if pyi_file.is_file() {
        return Some(normalize_path(&pyi_file));
    }

    None
}

fn query_python_sys_paths(python_path: &str) -> Vec<PathBuf> {
    let mut cmd = Command::new(python_path);
    cmd.args([
        "-c",
        "import sys; print('\\n'.join(p for p in sys.path if p))",
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(output) = cmd.output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut paths = Vec::new();
    for raw in stdout.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if p.is_dir() {
            let norm = normalize_path(&p);
            if !paths.contains(&norm) {
                paths.push(norm);
            }
        }
    }
    paths
}

fn detect_lang(path: &Path) -> Option<FileLang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "py" | "pyi" | "pyw" => Some(FileLang::Python),
        "rs" => Some(FileLang::Rust),
        _ => None,
    }
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Scans `content` for exact whole-word code occurrences of `target`, skipping comments
/// (`#` for Python, `//` and `/* ... */` for Rust) and single/double/triple-quoted strings.
/// Returns byte ranges `(start_byte, end_byte)` in ascending order.
fn find_code_identifier_spans(content: &str, lang: FileLang, target: &str) -> Vec<(usize, usize)> {
    if target.is_empty() || content.is_empty() {
        return Vec::new();
    }

    let chars: Vec<(usize, char)> = content.char_indices().collect();
    let len = chars.len();
    let mut spans = Vec::new();

    let mut i = 0usize;
    let mut in_block_comment = false;
    let mut py_triple_quote: Option<char> = None;

    while i < len {
        let (byte_pos, ch) = chars[i];

        // 1. Inside Python triple-quoted string (`"""..."""` or `'''...'''`).
        if let Some(q) = py_triple_quote {
            if ch == '\\' {
                i += 2;
                continue;
            }
            if ch == q
                && i + 2 < len
                && chars[i + 1].1 == q
                && chars[i + 2].1 == q
            {
                py_triple_quote = None;
                i += 3;
            } else {
                i += 1;
            }
            continue;
        }

        // 2. Inside Rust block comment (`/* ... */`).
        if in_block_comment {
            if ch == '*' && i + 1 < len && chars[i + 1].1 == '/' {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        // 3. Start of comments.
        if lang == FileLang::Python && ch == '#' {
            while i < len && chars[i].1 != '\n' {
                i += 1;
            }
            continue;
        }
        if lang == FileLang::Rust && ch == '/' && i + 1 < len {
            if chars[i + 1].1 == '/' {
                while i < len && chars[i].1 != '\n' {
                    i += 1;
                }
                continue;
            }
            if chars[i + 1].1 == '*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
        }

        // 4. Start of string literals.
        if lang == FileLang::Python && (ch == '"' || ch == '\'') {
            if i + 2 < len && chars[i + 1].1 == ch && chars[i + 2].1 == ch {
                py_triple_quote = Some(ch);
                i += 3;
                continue;
            }
            let quote = ch;
            i += 1;
            while i < len {
                let c = chars[i].1;
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == quote || c == '\n' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if lang == FileLang::Rust && ch == '"' {
            i += 1;
            while i < len {
                let c = chars[i].1;
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // 5. Identifier token scan.
        if ch.is_alphabetic() || ch == '_' {
            let start_byte = byte_pos;
            let mut end_idx = i + 1;
            while end_idx < len && is_ident_char(chars[end_idx].1) {
                end_idx += 1;
            }
            let end_byte = if end_idx < len {
                chars[end_idx].0
            } else {
                content.len()
            };
            if &content[start_byte..end_byte] == target {
                spans.push((start_byte, end_byte));
            }
            i = end_idx;
            continue;
        }

        i += 1;
    }

    spans
}

fn scan_code_references(
    file: &Path,
    content: &str,
    lang: FileLang,
    symbol: &str,
    max_results: usize,
    out: &mut Vec<SearchMatch>,
) {
    if out.len() >= max_results {
        return;
    }
    let spans = find_code_identifier_spans(content, lang, symbol);
    if spans.is_empty() {
        return;
    }

    // Build line start byte offsets once for O(log L) byte-offset -> (line, col, line_text).
    let mut line_starts = vec![0usize];
    for (b_idx, ch) in content.char_indices() {
        if ch == '\n' {
            line_starts.push(b_idx + 1);
        }
    }

    for (start_byte, _end_byte) in spans {
        if out.len() >= max_results {
            break;
        }
        let line_idx = match line_starts.binary_search(&start_byte) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = line_starts[line_idx];
        let line_end = line_starts
            .get(line_idx + 1)
            .map(|&n| n.saturating_sub(1))
            .unwrap_or(content.len());
        let line_clean = content[line_start..line_end].trim_end_matches('\r');
        let col_1based = content[line_start..start_byte].chars().count() + 1;
        let line_text: String = line_clean.chars().take(400).collect();

        out.push(SearchMatch {
            file: file.to_path_buf(),
            line: line_idx + 1,
            column: col_1based,
            line_text,
        });
    }
}

fn is_in_comment_or_string(chars: &[char], target_idx: usize) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (i, &ch) in chars.iter().enumerate() {
        if i == target_idx {
            return in_single || in_double;
        }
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
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double {
            if ch == '#' {
                return true;
            }
            if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
                return true;
            }
        }
    }
    false
}

fn find_import_kw_char_pos(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    for (byte_idx, _) in line.match_indices("import") {
        let before_ok = byte_idx == 0 || !bytes[byte_idx - 1].is_ascii_alphanumeric() && bytes[byte_idx - 1] != b'_';
        let after_idx = byte_idx + "import".len();
        let after_ok = after_idx == bytes.len()
            || (!bytes[after_idx].is_ascii_alphanumeric() && bytes[after_idx] != b'_');
        if before_ok && after_ok {
            return Some(line[..byte_idx].chars().count());
        }
    }
    None
}

fn prefix_module_up_to(full_module: &str, segment: &str) -> String {
    let mut acc = Vec::new();
    for part in full_module.split('.') {
        acc.push(part);
        if part == segment {
            return acc.join(".");
        }
    }
    full_module.to_string()
}

fn find_enclosing_class(idx: &FileIndex, line_1based: usize) -> Option<String> {
    idx.symbols
        .iter()
        .filter(|s| {
            s.kind == SymbolKind::Class && s.line <= line_1based && line_1based < s.scope_end_line
        })
        .max_by_key(|s| s.line)
        .map(|s| s.name.clone())
}

fn find_same_file_symbol(
    cur_idx: &FileIndex,
    hit: &TokenHit,
    for_jump: bool,
) -> Option<SymbolEntry> {
    // 1. Parameters of the enclosing function/method take precedence inside that function.
    let enclosing_fn = cur_idx
        .symbols
        .iter()
        .filter(|s| {
            matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                && s.line <= hit.line
                && hit.line < s.scope_end_line
        })
        .max_by_key(|s| s.line);

    if let Some(fn_sym) = enclosing_fn {
        if let Some(param) = cur_idx.symbols.iter().find(|s| {
            s.kind == SymbolKind::Parameter
                && s.name == hit.name
                && s.line >= fn_sym.line
                && s.line < fn_sym.scope_end_line
        }) {
            if !for_jump || param.line != hit.line || param.col != hit.start_col {
                return Some(param.clone());
            }
        }
    }

    // 2. Local variables declared earlier in the enclosing function scope.
    if let Some(fn_sym) = enclosing_fn {
        if let Some(var) = cur_idx
            .symbols
            .iter()
            .filter(|s| {
                s.kind == SymbolKind::Variable
                    && s.name == hit.name
                    && s.line > fn_sym.line
                    && s.line <= hit.line
                    && s.line < fn_sym.scope_end_line
                    && s.indent > fn_sym.indent
            })
            .max_by_key(|s| s.line)
        {
            if !for_jump || var.line != hit.line || var.col != hit.start_col {
                return Some(var.clone());
            }
        }
    }

    // 3. Top-level functions, classes, structs, enums, traits, consts, and variables.
    let mut best: Option<(u8, &SymbolEntry)> = None;
    for sym in &cur_idx.symbols {
        if sym.name != hit.name || sym.kind == SymbolKind::Parameter {
            continue;
        }
        // Skip methods when accessing unqualified name (unless inside same class and not shadowed).
        if sym.kind == SymbolKind::Method && sym.parent_class.is_some() {
            if for_jump && sym.line == hit.line && sym.col == hit.start_col {
                continue;
            }
            if !for_jump && sym.line == hit.line && sym.col == hit.start_col {
                return Some(sym.clone());
            }
            continue;
        }
        if for_jump && sym.line == hit.line && sym.col == hit.start_col {
            continue;
        }
        let rank = match sym.kind {
            SymbolKind::Function
            | SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Trait => 3,
            SymbolKind::Const => 2,
            SymbolKind::Variable => {
                if sym.indent == 0 {
                    2
                } else {
                    1
                }
            }
            _ => 0,
        };
        if best.map(|(r, _)| rank > r).unwrap_or(true) {
            best = Some((rank, sym));
        }
    }
    best.map(|(_, s)| s.clone())
}

fn infer_local_class_type(cur_idx: &FileIndex, var_name: &str) -> Option<String> {
    let sym = cur_idx
        .symbols
        .iter()
        .find(|s| s.name == var_name && matches!(s.kind, SymbolKind::Variable | SymbolKind::Parameter))?;

    // Check type annotation: `var x: MyClass` or `param x: MyClass`
    if let Some(colon) = sym.signature.find(':') {
        let after = sym.signature[colon + 1..].trim();
        let ty = after
            .split(|c: char| !is_ident_char(c))
            .next()
            .unwrap_or("");
        if !ty.is_empty() && cur_idx.symbols.iter().any(|s| s.kind == SymbolKind::Class && s.name == ty) {
            return Some(ty.to_string());
        }
    }
    // Check constructor assignment: `var x = MyClass(...)`
    if let Some(eq) = sym.signature.find('=') {
        let after = sym.signature[eq + 1..].trim();
        let ctor = after
            .split(|c: char| !is_ident_char(c))
            .next()
            .unwrap_or("");
        if !ctor.is_empty() && cur_idx.symbols.iter().any(|s| s.kind == SymbolKind::Class && s.name == ctor) {
            return Some(ctor.to_string());
        }
    }
    None
}

fn parse_file_index(file: &Path, content: &str, lang: FileLang) -> FileIndex {
    match lang {
        FileLang::Python => parse_python_index(file, content),
        FileLang::Rust => parse_rust_index(file, content),
    }
}

fn line_indent(line: &str) -> usize {
    let mut count = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => count += 1,
            '\t' => count += 4,
            _ => break,
        }
    }
    count
}

fn parse_python_index(file: &Path, content: &str) -> FileIndex {
    let raw_lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let total_lines = raw_lines.len();

    let mut symbols: Vec<SymbolEntry> = Vec::new();
    let mut imports: Vec<ImportEntry> = Vec::new();
    let module_doc = extract_python_module_docstring(&raw_lines);

    // Track active scope stack: (indent, symbol_index_in_symbols, is_class)
    let mut scope_stack: Vec<(usize, usize, bool)> = Vec::new();

    let mut i = 0usize;
    while i < total_lines {
        let raw = raw_lines[i];
        let trimmed = raw.trim();
        let line_no = i + 1;

        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }

        let indent = line_indent(raw);

        // Close scopes whose indentation is >= current line's indentation.
        while let Some(&(s_indent, sym_idx, _)) = scope_stack.last() {
            if indent <= s_indent {
                symbols[sym_idx].scope_end_line = line_no;
                scope_stack.pop();
            } else {
                break;
            }
        }

        let current_class = scope_stack
            .iter()
            .rev()
            .find(|&&(_, _, is_cls)| is_cls)
            .map(|&(_, sym_idx, _)| symbols[sym_idx].name.clone());

        // 1. Imports
        if trimmed.starts_with("import ") || trimmed.starts_with("from ") {
            let (joined, next_i) = collect_python_multiline_stmt(&raw_lines, i);
            parse_python_import_stmt(&joined, line_no, &mut imports);
            i = next_i;
            continue;
        }

        // 2. Class definition
        if let Some(after_kw) = trimmed.strip_prefix("class ") {
            if let Some(name) = extract_leading_ident(after_kw.trim_start()) {
                let (header, header_end_idx) = collect_python_header(&raw_lines, i);
                let col = find_ident_col_after(raw, "class ", &name);
                let docs = extract_python_docstring(&raw_lines, header_end_idx + 1, indent);
                let sym_idx = symbols.len();
                symbols.push(SymbolEntry {
                    name,
                    kind: SymbolKind::Class,
                    file: file.to_path_buf(),
                    line: line_no,
                    col,
                    signature: compact_header(&header),
                    docs,
                    parent_class: current_class,
                    indent,
                    scope_end_line: total_lines + 1,
                });
                scope_stack.push((indent, sym_idx, true));
                i = header_end_idx + 1;
                continue;
            }
        }

        // 3. Function / async function / method definition
        let fn_rest = trimmed
            .strip_prefix("def ")
            .or_else(|| trimmed.strip_prefix("async def "));
        if let Some(after_kw) = fn_rest {
            if let Some(name) = extract_leading_ident(after_kw.trim_start()) {
                let (header, header_end_idx) = collect_python_header(&raw_lines, i);
                let col = find_ident_col_after(raw, "def ", &name);
                let docs = extract_python_docstring(&raw_lines, header_end_idx + 1, indent);
                let kind = if current_class.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let compact_sig = compact_header(&header);
                let sym_idx = symbols.len();
                symbols.push(SymbolEntry {
                    name: name.clone(),
                    kind,
                    file: file.to_path_buf(),
                    line: line_no,
                    col,
                    signature: compact_sig.clone(),
                    docs,
                    parent_class: current_class.clone(),
                    indent,
                    scope_end_line: total_lines + 1,
                });

                // Record function parameters so hovering them inside the body works cleanly.
                parse_python_params(&compact_sig, file, line_no, indent + 1, &mut symbols);

                scope_stack.push((indent, sym_idx, false));
                i = header_end_idx + 1;
                continue;
            }
        }

        // 4. Variable assignments / type annotations (`x = ...`, `x: int = ...`, `x: str`)
        if let Some((var_name, var_col, sig)) = parse_python_assignment(raw, trimmed) {
            let kind = if var_name.len() > 1
                && var_name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && indent == 0
            {
                SymbolKind::Const
            } else {
                SymbolKind::Variable
            };
            symbols.push(SymbolEntry {
                name: var_name,
                kind,
                file: file.to_path_buf(),
                line: line_no,
                col: var_col,
                signature: sig,
                docs: None,
                parent_class: if current_class.is_some() && scope_stack.last().map(|s| s.2).unwrap_or(false) {
                    current_class
                } else {
                    None
                },
                indent,
                scope_end_line: total_lines + 1,
            });
        }

        i += 1;
    }

    FileIndex {
        lang: FileLang::Python,
        symbols,
        imports,
        module_doc,
    }
}

fn collect_python_header(lines: &[&str], start_idx: usize) -> (String, usize) {
    let mut parts = Vec::new();
    let mut paren_depth: i32 = 0;
    let mut idx = start_idx;
    let limit = (start_idx + 20).min(lines.len());

    while idx < limit {
        let stripped = strip_python_inline_comment(lines[idx]).trim();
        parts.push(stripped.to_string());
        for ch in stripped.chars() {
            match ch {
                '(' | '[' | '{' => paren_depth += 1,
                ')' | ']' | '}' => paren_depth -= 1,
                _ => {}
            }
        }
        if paren_depth <= 0 && stripped.ends_with(':') {
            break;
        }
        idx += 1;
    }

    let end_idx = idx.min(lines.len().saturating_sub(1));
    (parts.join(" "), end_idx)
}

fn collect_python_multiline_stmt(lines: &[&str], start_idx: usize) -> (String, usize) {
    let mut parts = Vec::new();
    let mut paren_depth: i32 = 0;
    let mut idx = start_idx;
    let limit = (start_idx + 20).min(lines.len());

    while idx < limit {
        let stripped = strip_python_inline_comment(lines[idx]).trim();
        let continues_backslash = stripped.ends_with('\\');
        let clean = stripped.trim_end_matches('\\').trim();
        parts.push(clean.to_string());
        for ch in clean.chars() {
            match ch {
                '(' => paren_depth += 1,
                ')' => paren_depth -= 1,
                _ => {}
            }
        }
        idx += 1;
        if paren_depth <= 0 && !continues_backslash {
            break;
        }
    }

    (parts.join(" "), idx)
}

fn strip_python_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (byte_idx, ch) in line.char_indices() {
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
            return &line[..byte_idx];
        }
    }
    line
}

fn compact_header(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.trim().trim_end_matches(':').chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.replace("( ", "(")
        .replace(" )", ")")
        .replace(" ,", ",")
}

fn extract_python_module_docstring(lines: &[&str]) -> Option<String> {
    let mut idx = 0usize;
    while idx < lines.len() {
        let t = lines[idx].trim();
        if t.is_empty() || t.starts_with('#') {
            idx += 1;
            continue;
        }
        return extract_docstring_at(lines, idx);
    }
    None
}

fn extract_python_docstring(
    lines: &[&str],
    start_idx: usize,
    parent_indent: usize,
) -> Option<String> {
    let mut idx = start_idx;
    while idx < lines.len() {
        let raw = lines[idx];
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }
        if line_indent(raw) <= parent_indent {
            return None;
        }
        return extract_docstring_at(lines, idx);
    }
    None
}

fn extract_docstring_at(lines: &[&str], start_idx: usize) -> Option<String> {
    let trimmed = lines.get(start_idx)?.trim();
    // Allow optional raw/unicode prefix like r"""...""" or f"""..."""
    let rest = trimmed
        .trim_start_matches(['r', 'R', 'u', 'U']);
    let delim = if rest.starts_with("\"\"\"") {
        "\"\"\""
    } else if rest.starts_with("'''") {
        "'''"
    } else {
        return None;
    };

    let after_open = &rest[3..];
    if let Some(close_pos) = after_open.find(delim) {
        let doc = after_open[..close_pos].trim();
        return if doc.is_empty() {
            None
        } else {
            Some(doc.to_string())
        };
    }

    let mut collected = Vec::new();
    if !after_open.trim().is_empty() {
        collected.push(after_open.trim().to_string());
    }

    let mut idx = start_idx + 1;
    let limit = (start_idx + 40).min(lines.len());
    while idx < limit {
        let line = lines[idx];
        if let Some(close_pos) = line.find(delim) {
            let before = line[..close_pos].trim();
            if !before.is_empty() {
                collected.push(before.to_string());
            }
            break;
        }
        collected.push(line.trim().to_string());
        idx += 1;
    }

    while collected.first().map(|s| s.is_empty()).unwrap_or(false) {
        collected.remove(0);
    }
    while collected.last().map(|s| s.is_empty()).unwrap_or(false) {
        collected.pop();
    }
    if collected.is_empty() {
        return None;
    }
    if collected.len() > MAX_DOC_LINES {
        collected.truncate(MAX_DOC_LINES);
        collected.push("...".to_string());
    }
    Some(collected.join("\n"))
}

fn parse_python_import_stmt(stmt: &str, line_no: usize, out: &mut Vec<ImportEntry>) {
    let trimmed = stmt.trim();
    if let Some(rest) = trimmed.strip_prefix("import ") {
        for item in rest.split(',') {
            let part = item.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((mod_part, alias_part)) = part.split_once(" as ") {
                let module_path = mod_part.trim().to_string();
                let local_name = alias_part.trim().to_string();
                if !module_path.is_empty() && !local_name.is_empty() {
                    out.push(ImportEntry {
                        local_name,
                        module_path,
                        symbol_name: None,
                        relative_dots: 0,
                        line: line_no,
                    });
                }
            } else {
                let module_path = part.to_string();
                let local_name = module_path
                    .split('.')
                    .next()
                    .unwrap_or(&module_path)
                    .to_string();
                if !module_path.is_empty() {
                    out.push(ImportEntry {
                        local_name,
                        module_path,
                        symbol_name: None,
                        relative_dots: 0,
                        line: line_no,
                    });
                }
            }
        }
    } else if let Some(rest) = trimmed.strip_prefix("from ") {
        let Some((mod_raw, names_raw)) = rest.split_once(" import ") else {
            return;
        };
        let mod_trimmed = mod_raw.trim();
        let relative_dots = mod_trimmed.chars().take_while(|&c| c == '.').count();
        let module_path = mod_trimmed[relative_dots..].trim().to_string();

        let names_clean = names_raw
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')');

        for item in names_clean.split(',') {
            let part = item.trim();
            if part.is_empty() || part == "*" {
                continue;
            }
            if let Some((sym_part, alias_part)) = part.split_once(" as ") {
                let sym = sym_part.trim().to_string();
                let alias = alias_part.trim().to_string();
                if !sym.is_empty() && !alias.is_empty() {
                    out.push(ImportEntry {
                        local_name: alias,
                        module_path: module_path.clone(),
                        symbol_name: Some(sym),
                        relative_dots,
                        line: line_no,
                    });
                }
            } else {
                let sym = part.to_string();
                out.push(ImportEntry {
                    local_name: sym.clone(),
                    module_path: module_path.clone(),
                    symbol_name: Some(sym),
                    relative_dots,
                    line: line_no,
                });
            }
        }
    }
}

fn parse_python_params(
    compact_sig: &str,
    file: &Path,
    line_no: usize,
    indent: usize,
    out: &mut Vec<SymbolEntry>,
) {
    let Some(open) = compact_sig.find('(') else {
        return;
    };
    let Some(close) = compact_sig.rfind(')') else {
        return;
    };
    if close <= open + 1 {
        return;
    }

    let inner = &compact_sig[open + 1..close];
    for raw_param in split_top_level_commas(inner) {
        let p = raw_param.trim();
        if p.is_empty() || p == "/" || p == "*" {
            continue;
        }
        let clean = p.trim_start_matches('*');
        let Some(name) = extract_leading_ident(clean) else {
            continue;
        };
        if name == "self" || name == "cls" {
            continue;
        }
        out.push(SymbolEntry {
            name,
            kind: SymbolKind::Parameter,
            file: file.to_path_buf(),
            line: line_no,
            col: 0,
            signature: format!("param {p}"),
            docs: None,
            parent_class: None,
            indent,
            scope_end_line: line_no + 1,
        });
    }
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn parse_python_assignment(raw_line: &str, trimmed: &str) -> Option<(String, usize, String)> {
    // Skip control statements & decorators.
    if trimmed.starts_with('@')
        || trimmed.starts_with("return ")
        || trimmed.starts_with("if ")
        || trimmed.starts_with("elif ")
        || trimmed.starts_with("while ")
        || trimmed.starts_with("for ")
        || trimmed.starts_with("assert ")
        || trimmed.starts_with("raise ")
        || trimmed.starts_with("yield ")
    {
        return None;
    }

    let clean = strip_python_inline_comment(trimmed).trim();
    let name = extract_leading_ident(clean)?;
    if is_python_keyword(&name) {
        return None;
    }

    let after_name = clean[name.len()..].trim_start();
    let is_assign = (after_name.starts_with('=') && !after_name.starts_with("=="))
        || (after_name.starts_with(':') && !after_name.starts_with(":="));
    if !is_assign {
        return None;
    }

    let col = raw_line.len() - raw_line.trim_start().len();
    let col_chars = raw_line[..col].chars().count();
    let sig_body: String = clean.chars().take(100).collect();
    Some((name, col_chars, format!("var {sig_body}")))
}

fn parse_rust_index(file: &Path, content: &str) -> FileIndex {
    let raw_lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let total_lines = raw_lines.len();
    let mut symbols: Vec<SymbolEntry> = Vec::new();
    let mut doc_buf: Vec<String> = Vec::new();
    let mut brace_depth: i32 = 0;
    // Active Rust brace scopes: (depth_before_open, symbol_index, is_impl_or_type)
    let mut scope_stack: Vec<(i32, usize, Option<String>)> = Vec::new();
    // Active impl blocks: (depth_before_open, target_type_name)
    let mut impl_stack: Vec<(i32, String)> = Vec::new();

    for (idx, raw) in raw_lines.iter().enumerate() {
        let trimmed = raw.trim();
        let line_no = idx + 1;

        if let Some(doc) = trimmed.strip_prefix("///") {
            doc_buf.push(doc.trim().to_string());
            continue;
        }
        if trimmed.starts_with("#[") {
            continue;
        }

        let docs = if doc_buf.is_empty() {
            None
        } else {
            let mut d = std::mem::take(&mut doc_buf);
            if d.len() > MAX_DOC_LINES {
                d.truncate(MAX_DOC_LINES);
                d.push("...".to_string());
            }
            Some(d.join("\n"))
        };

        let depth_before = brace_depth;
        let current_impl = impl_stack.last().map(|(_, name)| name.clone());

        if let Some(impl_target) = parse_rust_impl_target(trimmed) {
            if raw.contains('{') {
                impl_stack.push((depth_before, impl_target));
            }
        }

        let stripped = strip_rust_visibility(trimmed);
        let parsed = if let Some(rest) = stripped
            .strip_prefix("fn ")
            .or_else(|| stripped.strip_prefix("async fn "))
            .or_else(|| stripped.strip_prefix("const fn "))
            .or_else(|| stripped.strip_prefix("unsafe fn "))
        {
            let kind = if current_impl.is_some() {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            };
            extract_leading_ident(rest).map(|n| (n, kind, "fn "))
        } else if let Some(rest) = stripped.strip_prefix("struct ") {
            extract_leading_ident(rest).map(|n| (n, SymbolKind::Struct, "struct "))
        } else if let Some(rest) = stripped.strip_prefix("enum ") {
            extract_leading_ident(rest).map(|n| (n, SymbolKind::Enum, "enum "))
        } else if let Some(rest) = stripped.strip_prefix("trait ") {
            extract_leading_ident(rest).map(|n| (n, SymbolKind::Trait, "trait "))
        } else if let Some(rest) = stripped.strip_prefix("const ") {
            extract_leading_ident(rest).map(|n| (n, SymbolKind::Const, "const "))
        } else {
            None
        };

        if let Some((name, kind, kw)) = parsed {
            let col = find_ident_col_after(raw, kw, &name);
            let sig = trimmed
                .trim_end_matches('{')
                .trim_end_matches(';')
                .trim()
                .to_string();
            let sym_idx = symbols.len();
            let parent_class = if kind == SymbolKind::Method {
                current_impl.clone()
            } else {
                None
            };
            symbols.push(SymbolEntry {
                name: name.clone(),
                kind,
                file: file.to_path_buf(),
                line: line_no,
                col,
                signature: sig,
                docs,
                parent_class,
                indent: line_indent(raw),
                scope_end_line: total_lines + 1,
            });
            if matches!(
                kind,
                SymbolKind::Function
                    | SymbolKind::Method
                    | SymbolKind::Struct
                    | SymbolKind::Enum
                    | SymbolKind::Trait
            ) && !trimmed.ends_with(';')
            {
                scope_stack.push((depth_before, sym_idx, Some(name)));
            }
        }

        // Update brace depth outside comments & simple string literals.
        let (opens, closes) = count_rust_braces(raw);
        brace_depth = (brace_depth + opens - closes).max(0);

        while let Some(&(start_depth, sym_idx, _)) = scope_stack.last() {
            if brace_depth <= start_depth && closes > 0 {
                symbols[sym_idx].scope_end_line = line_no + 1;
                scope_stack.pop();
            } else {
                break;
            }
        }
        while let Some(&(start_depth, _)) = impl_stack.last() {
            if brace_depth <= start_depth && closes > 0 {
                impl_stack.pop();
            } else {
                break;
            }
        }
    }

    FileIndex {
        lang: FileLang::Rust,
        symbols,
        imports: Vec::new(),
        module_doc: None,
    }
}

fn parse_rust_impl_target(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("impl")?.trim_start();
    // Skip generic params `<...>` after `impl`.
    let rest = if rest.starts_with('<') {
        let mut depth = 0usize;
        let mut end = 0usize;
        for (i, ch) in rest.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest[end..].trim_start()
    } else {
        rest
    };
    // Handle `impl Trait for Type`.
    let target_part = if let Some((_, after_for)) = rest.split_once(" for ") {
        after_for.trim_start()
    } else {
        rest
    };
    extract_leading_ident(target_part)
}

fn count_rust_braces(line: &str) -> (i32, i32) {
    let chars: Vec<char> = line.chars().collect();
    let mut in_double = false;
    let mut escaped = false;
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break;
        }
        if ch == '"' {
            in_double = true;
        } else if ch == '{' {
            opens += 1;
        } else if ch == '}' {
            closes += 1;
        }
        i += 1;
    }
    (opens, closes)
}

fn strip_rust_visibility(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix("pub(") {
        if let Some(close) = rest.find(')') {
            return rest[close + 1..].trim_start();
        }
    }
    s.strip_prefix("pub ").unwrap_or(s)
}

fn extract_leading_ident(s: &str) -> Option<String> {
    let mut chars = s.chars();
    let first = chars.next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    let mut out = String::new();
    out.push(first);
    for ch in chars {
        if is_ident_char(ch) {
            out.push(ch);
        } else {
            break;
        }
    }
    Some(out)
}

fn find_ident_col_after(raw_line: &str, keyword: &str, ident: &str) -> usize {
    if let Some(kw_pos) = raw_line.find(keyword) {
        let after = &raw_line[kw_pos + keyword.len()..];
        if let Some(rel) = after.find(ident) {
            return raw_line[..kw_pos + keyword.len() + rel].chars().count();
        }
    }
    raw_line
        .find(ident)
        .map(|b| raw_line[..b].chars().count())
        .unwrap_or(0)
}

fn is_python_keyword(word: &str) -> bool {
    matches!(
        word,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

fn is_rust_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

struct BuiltinDoc {
    name: &'static str,
    signature: &'static str,
    docs: &'static str,
}

const PYTHON_BUILTINS: &[BuiltinDoc] = &[
    BuiltinDoc {
        name: "print",
        signature: "def print(*values, sep=' ', end='\\n', file=sys.stdout, flush=False) -> None",
        docs: "将对象打印到文本流（默认标准输出），支持自定义分隔符 sep 和结尾字符 end。",
    },
    BuiltinDoc {
        name: "len",
        signature: "def len(obj: Sized) -> int",
        docs: "返回容器或序列（字符串、列表、字典、集合等）中的元素个数。",
    },
    BuiltinDoc {
        name: "range",
        signature: "class range(start, stop[, step])",
        docs: "生成不可变的整数等差序列，常用于 for 循环迭代。",
    },
    BuiltinDoc {
        name: "open",
        signature: "def open(file, mode='r', encoding=None, ...) -> IO",
        docs: "打开文件并返回对应的文件对象；建议配合 with 语句使用以确保自动关闭。",
    },
    BuiltinDoc {
        name: "enumerate",
        signature: "class enumerate(iterable, start=0)",
        docs: "返回枚举迭代器，每次产生 (索引, 元素) 元组。",
    },
    BuiltinDoc {
        name: "zip",
        signature: "class zip(*iterables, strict=False)",
        docs: "并行聚合多个可迭代对象，按位置逐一生成元组。",
    },
    BuiltinDoc {
        name: "dict",
        signature: "class dict(**kwargs) | dict(mapping | iterable)",
        docs: "内置可变映射类型（键值对字典），支持 O(1) 平均查找。",
    },
    BuiltinDoc {
        name: "list",
        signature: "class list(iterable=())",
        docs: "内置可变有序序列类型，支持索引、切片、append 与推导式。",
    },
    BuiltinDoc {
        name: "set",
        signature: "class set(iterable=())",
        docs: "内置无序不重复元素集合，支持交、并、差集运算。",
    },
    BuiltinDoc {
        name: "tuple",
        signature: "class tuple(iterable=())",
        docs: "内置不可变有序序列类型，可用作字典键或固定结构返回值。",
    },
    BuiltinDoc {
        name: "str",
        signature: "class str(object='')",
        docs: "不可变 Unicode 文本字符串类型。",
    },
    BuiltinDoc {
        name: "int",
        signature: "class int(x=0, base=10)",
        docs: "任意精度整数类型；可将数字或字符串转换为整数。",
    },
    BuiltinDoc {
        name: "float",
        signature: "class float(x=0.0)",
        docs: "双精度浮点数类型；可将数字或字符串转换为浮点数。",
    },
    BuiltinDoc {
        name: "bool",
        signature: "class bool(x=False)",
        docs: "布尔类型（True / False），根据对象真值规则求值。",
    },
    BuiltinDoc {
        name: "bytes",
        signature: "class bytes(source=b'', encoding=None)",
        docs: "不可变字节序列类型，用于二进制数据与编码传输。",
    },
    BuiltinDoc {
        name: "bytearray",
        signature: "class bytearray(source=b'', encoding=None)",
        docs: "可变字节数组类型。",
    },
    BuiltinDoc {
        name: "isinstance",
        signature: "def isinstance(obj, class_or_tuple) -> bool",
        docs: "判断对象是否是指定类（或类型元组中任一类）的实例或子类实例。",
    },
    BuiltinDoc {
        name: "issubclass",
        signature: "def issubclass(cls, class_or_tuple) -> bool",
        docs: "判断类 cls 是否是指定类（或类型元组中任一类）的子类。",
    },
    BuiltinDoc {
        name: "sorted",
        signature: "def sorted(iterable, *, key=None, reverse=False) -> list",
        docs: "返回一个新的已排序列表，不修改原可迭代对象。",
    },
    BuiltinDoc {
        name: "reversed",
        signature: "class reversed(seq)",
        docs: "返回反向迭代器，按逆序遍历序列。",
    },
    BuiltinDoc {
        name: "map",
        signature: "class map(func, *iterables)",
        docs: "对可迭代对象中的每个元素应用函数 func，返回惰性结果迭代器。",
    },
    BuiltinDoc {
        name: "filter",
        signature: "class filter(function, iterable)",
        docs: "筛选出使 function(item) 为真的元素，返回惰性迭代器。",
    },
    BuiltinDoc {
        name: "sum",
        signature: "def sum(iterable, /, start=0)",
        docs: "从 start 开始对可迭代对象中的数值元素求和。",
    },
    BuiltinDoc {
        name: "min",
        signature: "def min(iterable, *[, key, default]) | min(arg1, arg2, *args[, key])",
        docs: "返回可迭代对象或多个参数中的最小值。",
    },
    BuiltinDoc {
        name: "max",
        signature: "def max(iterable, *[, key, default]) | max(arg1, arg2, *args[, key])",
        docs: "返回可迭代对象或多个参数中的最大值。",
    },
    BuiltinDoc {
        name: "abs",
        signature: "def abs(x)",
        docs: "返回整数、浮点数的绝对值或复数的模。",
    },
    BuiltinDoc {
        name: "round",
        signature: "def round(number, ndigits=None)",
        docs: "对数字进行四舍六入五成双的舍入，保留 ndigits 位小数。",
    },
    BuiltinDoc {
        name: "any",
        signature: "def any(iterable) -> bool",
        docs: "若可迭代对象中至少有一个元素为真则返回 True（空序列返回 False）。",
    },
    BuiltinDoc {
        name: "all",
        signature: "def all(iterable) -> bool",
        docs: "若可迭代对象中所有元素都为真（或为空）则返回 True。",
    },
    BuiltinDoc {
        name: "super",
        signature: "class super([type[, object_or_type]])",
        docs: "返回委托调用父类或兄弟类方法的代理对象。",
    },
    BuiltinDoc {
        name: "type",
        signature: "class type(object) | type(name, bases, dict)",
        docs: "单参数时返回对象的类型；三参数时动态创建新类对象。",
    },
    BuiltinDoc {
        name: "id",
        signature: "def id(obj) -> int",
        docs: "返回对象在其生命周期内唯一且恒定的整数标识。",
    },
    BuiltinDoc {
        name: "hash",
        signature: "def hash(obj) -> int",
        docs: "返回可哈希对象的哈希值，用于字典键与集合查找。",
    },
    BuiltinDoc {
        name: "dir",
        signature: "def dir([object]) -> list[str]",
        docs: "返回当前作用域名称列表或对象的有效属性名列表。",
    },
    BuiltinDoc {
        name: "vars",
        signature: "def vars([object]) -> dict",
        docs: "返回模块、类或实例的 __dict__ 属性字典。",
    },
    BuiltinDoc {
        name: "getattr",
        signature: "def getattr(object, name[, default])",
        docs: "按字符串名称获取对象属性；属性不存在时返回 default 或抛出 AttributeError。",
    },
    BuiltinDoc {
        name: "setattr",
        signature: "def setattr(object, name, value) -> None",
        docs: "按字符串名称动态设置对象的属性值。",
    },
    BuiltinDoc {
        name: "hasattr",
        signature: "def hasattr(object, name) -> bool",
        docs: "检查对象是否包含指定名称的属性。",
    },
    BuiltinDoc {
        name: "callable",
        signature: "def callable(object) -> bool",
        docs: "判断对象是否可被调用（函数、方法、类或实现 __call__ 的实例）。",
    },
    BuiltinDoc {
        name: "input",
        signature: "def input(prompt='') -> str",
        docs: "从标准输入读取一行文本并去除末尾换行符后返回字符串。",
    },
    BuiltinDoc {
        name: "format",
        signature: "def format(value, format_spec='') -> str",
        docs: "按 format_spec 格式说明符格式化给定值。",
    },
    BuiltinDoc {
        name: "repr",
        signature: "def repr(obj) -> str",
        docs: "返回对象的官方字符串表示，常用于调试输出。",
    },
    BuiltinDoc {
        name: "next",
        signature: "def next(iterator[, default])",
        docs: "从迭代器获取下一个元素；耗尽时返回 default 或抛出 StopIteration。",
    },
    BuiltinDoc {
        name: "iter",
        signature: "def iter(object[, sentinel]) -> Iterator",
        docs: "返回可迭代对象的迭代器对象。",
    },
    BuiltinDoc {
        name: "chr",
        signature: "def chr(i: int) -> str",
        docs: "返回 Unicode 码位为整数 i 的单字符字符串。",
    },
    BuiltinDoc {
        name: "ord",
        signature: "def ord(c: str) -> int",
        docs: "返回单个 Unicode 字符对应的整数码位。",
    },
    BuiltinDoc {
        name: "Exception",
        signature: "class Exception(BaseException)",
        docs: "所有内置非系统退出异常的基类，自定义业务异常通常继承此类。",
    },
    BuiltinDoc {
        name: "ValueError",
        signature: "class ValueError(Exception)",
        docs: "传入参数类型正确但取值不合法时抛出的异常。",
    },
    BuiltinDoc {
        name: "TypeError",
        signature: "class TypeError(Exception)",
        docs: "运算或函数应用于不适当类型的对象时抛出的异常。",
    },
    BuiltinDoc {
        name: "KeyError",
        signature: "class KeyError(LookupError)",
        docs: "在字典/映射中查找不存在的键时抛出的异常。",
    },
    BuiltinDoc {
        name: "IndexError",
        signature: "class IndexError(LookupError)",
        docs: "序列下标超出有效范围时抛出的异常。",
    },
    BuiltinDoc {
        name: "RuntimeError",
        signature: "class RuntimeError(Exception)",
        docs: "检测到不属于其他具体类别的运行时错误时抛出的异常。",
    },
    BuiltinDoc {
        name: "FileNotFoundError",
        signature: "class FileNotFoundError(OSError)",
        docs: "请求的文件或目录不存在时抛出的异常。",
    },
    BuiltinDoc {
        name: "Path",
        signature: "class pathlib.Path(*pathsegments)",
        docs: "面向对象的跨平台文件系统路径类（来自 pathlib 标准库）。",
    },
];

fn lookup_python_builtin(name: &str) -> Option<&'static BuiltinDoc> {
    PYTHON_BUILTINS.iter().find(|b| b.name == name)
}

/// Python one-liner executed via stdin to produce zero-false-positive AST syntax diagnostics
/// without writing unsaved buffers to disk.
const PYTHON_AST_CHECK_SCRIPT: &str = r#"import ast, json, sys
src = sys.stdin.read()
fname = sys.argv[1] if len(sys.argv) > 1 else '<buffer>'
try:
    ast.parse(src, filename=fname)
    print('[]')
except SyntaxError as e:
    line = e.lineno or 1
    off = e.offset or 1
    col = max(off - 1, 0)
    end_off = getattr(e, 'end_offset', None) or off
    end_col = max(end_off - 1, col + 1)
    print(json.dumps([{'line': line, 'col': col, 'end_col': end_col, 'severity': 'error', 'message': f'{type(e).__name__}: {e.msg}'}], ensure_ascii=False))
except Exception as e:
    print(json.dumps([{'line': 1, 'col': 0, 'end_col': 1, 'severity': 'error', 'message': f'{type(e).__name__}: {e}'}], ensure_ascii=False))
"#;

/// Runs Python's `ast.parse` synchronously on `content` via UTF-8 stdin (never touching disk).
/// Returns an empty list for valid syntax or if the Python binary cannot be invoked.
pub fn check_python_syntax_sync(python_path: &str, file: &Path, content: &str) -> Vec<Diagnostic> {
    let py = {
        let t = python_path.trim();
        if t.is_empty() { "python" } else { t }
    };
    let norm_file = normalize_path(file);
    let fname = norm_file.to_string_lossy().into_owned();

    let mut cmd = Command::new(py);
    cmd.args(["-c", PYTHON_AST_CHECK_SCRIPT, &fname])
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(content.as_bytes());
    }

    let Ok(output) = child.wait_with_output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(stdout.trim()) else {
        return Vec::new();
    };

    let mut diags = Vec::with_capacity(items.len());
    for item in items {
        let line = item
            .get("line")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1) as usize;
        let col = item.get("col").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let raw_end = item
            .get("end_col")
            .and_then(|v| v.as_u64())
            .unwrap_or((col + 1) as u64) as usize;
        let end_col = raw_end.max(col + 1);
        let severity = match item.get("severity").and_then(|v| v.as_str()) {
            Some("warning") => DiagnosticSeverity::Warning,
            _ => DiagnosticSeverity::Error,
        };
        let message = item
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("SyntaxError")
            .to_string();

        diags.push(Diagnostic {
            file: norm_file.clone(),
            line,
            col,
            end_col,
            severity,
            message,
        });
    }
    diags
}

type SyntaxCheckMessage = (u64, PathBuf, Vec<Diagnostic>);

/// Non-blocking asynchronous Python syntax checker backed by `ast.parse`.
/// Tracks monotonic check generations so stale results are automatically discarded.
#[derive(Debug, Default)]
pub struct SyntaxChecker {
    gen: u64,
    checking: bool,
    rx: Option<Receiver<SyntaxCheckMessage>>,
}

impl SyntaxChecker {
    /// Creates an idle `SyntaxChecker`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawns a background check for `content` using `python_path`.
    /// Returns the monotonic generation ID of the queued check.
    pub fn request_check(&mut self, python_path: &str, file: PathBuf, content: String) -> u64 {
        self.gen = self.gen.wrapping_add(1);
        let current_gen = self.gen;
        let py = python_path.to_string();
        let norm_file = normalize_path(&file);

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.checking = true;

        thread::spawn(move || {
            let diags = check_python_syntax_sync(&py, &norm_file, &content);
            let _ = tx.send((current_gen, norm_file, diags));
        });

        current_gen
    }

    /// Non-blocking poll returning `Some((file, diagnostics))` only when the latest
    /// generation's check completes. Stale checks are silently discarded.
    pub fn poll_results(&mut self) -> Option<(PathBuf, Vec<Diagnostic>)> {
        let rx = self.rx.as_ref()?;
        let mut latest: Option<SyntaxCheckMessage> = None;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => latest = Some(msg),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        if let Some((gen, file, diags)) = latest {
            self.rx = None;
            self.checking = false;
            if gen == self.gen {
                return Some((file, diags));
            }
        } else if disconnected {
            self.rx = None;
            self.checking = false;
        }
        None
    }

    /// Returns whether a syntax check is currently running in the background.
    pub fn is_checking(&self) -> bool {
        self.checking
    }
}

const COMPLETION_PYTHON_KEYWORDS: &[&str] = &[
    "def", "class", "return", "import", "from", "async", "await", "with", "try", "except",
    "finally", "elif", "else", "for", "while", "yield", "lambda", "True", "False", "None",
    "pass", "raise", "assert",
];

fn matches_completion_prefix(label: &str, prefix_lower: &str) -> bool {
    if prefix_lower.is_empty() {
        return true;
    }
    label.to_lowercase().contains(prefix_lower)
}

fn completion_match_rank(label: &str, prefix: &str, prefix_lower: &str) -> u8 {
    if prefix.is_empty() {
        return 1;
    }
    if label.starts_with(prefix) {
        3
    } else if label.to_lowercase().starts_with(prefix_lower) {
        2
    } else {
        1
    }
}

fn push_completion(
    seen: &mut HashSet<String>,
    out: &mut Vec<(u8, CompletionItem)>,
    source_priority: u8,
    item: CompletionItem,
) {
    if seen.insert(item.label.clone()) {
        out.push((source_priority, item));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "litepy_intel_test_{}_{}_{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn test_token_at_with_chinese_chars_and_qualifiers() {
        let code = "消息 = \"你好\"  # 注释 calc\n结果 = utils.helper.greet(self.calc_total)\n";
        // Line 2: "结果 = utils.helper.greet(self.calc_total)"
        // Chars:  0:结 1:果 2:' ' 3:= 4:' ' 5:u 6:t 7:i 8:l 9:s 10:. 11:h 12:e 13:l 14:p 15:e 16:r 17:. 18:g 19:r 20:e 21:e 22:t 23:( 24:s 25:e 26:l 27:f 28:. 29:c ...
        let hit_greet = CodeIntel::token_at(code, 2, 20).expect("token greet");
        assert_eq!(hit_greet.name, "greet");
        assert_eq!(hit_greet.qualifier.as_deref(), Some("utils.helper"));
        assert_eq!(hit_greet.full_chain, "utils.helper.greet");
        assert_eq!(hit_greet.start_col, 18);
        assert_eq!(hit_greet.end_col, 23);

        let hit_self_method = CodeIntel::token_at(code, 2, 31).expect("token calc_total");
        assert_eq!(hit_self_method.name, "calc_total");
        assert_eq!(hit_self_method.qualifier.as_deref(), Some("self"));
        assert_eq!(hit_self_method.full_chain, "self.calc_total");

        // Comment and string positions should return None.
        assert!(CodeIntel::token_at(code, 1, 6).is_none()); // inside "你好"
        assert!(CodeIntel::token_at(code, 1, 16).is_none()); // inside # 注释 calc
    }

    #[test]
    fn test_same_file_def_class_self_method_and_docstring_hover() {
        let dir = make_temp_dir("same_file");
        let file = dir.join("app.py");
        let code = r#"class Calculator:
    """Simple math helper."""

    def add(
        self,
        a: int,
        b: int,
    ) -> int:
        """Add two integers together."""
        return a + b

    def double_add(self, x: int) -> int:
        return self.add(x, x)

calc = Calculator()
ans = calc.add(2, 3)
"#;
        fs::write(&file, code).unwrap();

        let mut intel = CodeIntel::new();
        intel.index_workspace(&dir);

        // Line 13: "        return self.add(x, x)" -> `add` starts at col 20.
        let def_loc = intel
            .resolve_definition(Some(&file), code, 13, 21)
            .expect("resolve self.add");
        assert_eq!(def_loc.file, normalize_path(&file));
        assert_eq!(def_loc.line, 4);
        assert_eq!(def_loc.symbol_name, "add");

        let hover = intel
            .resolve_hover(Some(&file), code, 13, 21)
            .expect("hover self.add");
        assert_eq!(hover.kind, SymbolKind::Method);
        assert_eq!(
            hover.signature,
            "def add(self, a: int, b: int,) -> int"
        );
        assert_eq!(hover.docs.as_deref(), Some("Add two integers together."));
        assert_eq!(hover.source_label, "app.py:4");

        // Line 15: "calc = Calculator()" -> hover `Calculator` at col 9.
        let cls_hover = intel
            .resolve_hover(Some(&file), code, 15, 9)
            .expect("hover Calculator");
        assert_eq!(cls_hover.kind, SymbolKind::Class);
        assert_eq!(cls_hover.docs.as_deref(), Some("Simple math helper."));

        // Line 16: "ans = calc.add(2, 3)" -> `calc` inferred as `Calculator`, `add` resolves to line 4.
        let inst_def = intel
            .resolve_definition(Some(&file), code, 16, 12)
            .expect("resolve calc.add");
        assert_eq!(inst_def.line, 4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cross_file_imports_and_alias_jump_and_hover() {
        let dir = make_temp_dir("cross_file");
        let pkg = dir.join("mypkg");
        fs::create_dir_all(&pkg).unwrap();
        fs::write(pkg.join("__init__.py"), "\"\"\"My package.\"\"\"\n").unwrap();
        let helper = pkg.join("helper.py");
        fs::write(
            &helper,
            "def calc(a: int, b: int) -> int:\n    \"\"\"Multiply and add.\"\"\"\n    return a * b + 1\n",
        )
        .unwrap();

        let main_file = dir.join("main.py");
        let main_code = "\
from mypkg.helper import calc
import mypkg.helper as h

x = calc(3, 4)
y = h.calc(5, 6)
";
        fs::write(&main_file, main_code).unwrap();

        let mut intel = CodeIntel::new();
        intel.index_workspace(&dir);

        // Line 1: `from mypkg.helper import calc` -> click `calc` (col 26)
        let loc_imp = intel
            .resolve_definition(Some(&main_file), main_code, 1, 26)
            .expect("jump from import symbol");
        assert_eq!(loc_imp.file, normalize_path(&helper));
        assert_eq!(loc_imp.line, 1);

        // Line 4: `x = calc(3, 4)` -> click `calc` (col 5)
        let loc_direct = intel
            .resolve_definition(Some(&main_file), main_code, 4, 5)
            .expect("jump imported calc");
        assert_eq!(loc_direct.file, normalize_path(&helper));
        assert_eq!(loc_direct.line, 1);

        // Line 5: `y = h.calc(5, 6)` -> click `calc` (col 7)
        let loc_alias = intel
            .resolve_definition(Some(&main_file), main_code, 5, 7)
            .expect("jump alias h.calc");
        assert_eq!(loc_alias.file, normalize_path(&helper));
        assert_eq!(loc_alias.line, 1);

        let hover_alias = intel
            .resolve_hover(Some(&main_file), main_code, 5, 7)
            .expect("hover alias h.calc");
        assert_eq!(hover_alias.kind, SymbolKind::Function);
        assert_eq!(hover_alias.docs.as_deref(), Some("Multiply and add."));
        assert_eq!(hover_alias.source_label, "mypkg/helper.py:1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_python_builtin_hover() {
        let mut intel = CodeIntel::new();
        let code = "for i in range(len(items)):\n    print(i)\n";

        let h_range = intel.resolve_hover(None, code, 1, 10).expect("hover range");
        assert_eq!(h_range.kind, SymbolKind::Builtin);
        assert_eq!(h_range.source_label, "Python 内置");
        assert!(h_range.signature.contains("range"));

        let h_len = intel.resolve_hover(None, code, 1, 16).expect("hover len");
        assert_eq!(h_len.kind, SymbolKind::Builtin);
        assert!(h_len.docs.as_deref().unwrap_or("").contains("元素"));

        let h_print = intel.resolve_hover(None, code, 2, 5).expect("hover print");
        assert_eq!(h_print.kind, SymbolKind::Builtin);
        assert!(h_print.signature.contains("print("));
    }

    #[test]
    fn test_real_python_sys_path_stdlib_and_debugpy_jump() {
        let dir = make_temp_dir("sys_path");
        let main_file = dir.join("script.py");
        let code = "import json\nfrom pathlib import Path\nimport debugpy\n";
        fs::write(&main_file, code).unwrap();

        let mut intel = CodeIntel::new();
        intel.set_python_path("python");
        intel.index_workspace(&dir);

        // 1. `import json` (line 1, col 8) -> resolves to stdlib json/__init__.py
        let json_loc = intel
            .resolve_definition(Some(&main_file), code, 1, 8)
            .expect("resolve stdlib json");
        assert!(json_loc.file.exists());
        assert!(json_loc.file.to_string_lossy().to_ascii_lowercase().contains("json"));

        // 2. `from pathlib import Path` (line 2, col 21) -> resolves to `class Path` in pathlib.py
        let path_loc = intel
            .resolve_definition(Some(&main_file), code, 2, 21)
            .expect("resolve stdlib pathlib.Path");
        assert!(path_loc.file.exists());
        assert!(path_loc.line > 1);
        assert_eq!(path_loc.symbol_name, "Path");

        // 3. `import debugpy` (line 3, col 9) -> resolves to installed third-party debugpy package
        let debugpy_loc = intel
            .resolve_definition(Some(&main_file), code, 3, 9)
            .expect("resolve installed debugpy");
        assert!(debugpy_loc.file.exists());
        assert!(debugpy_loc
            .file
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("debugpy"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_autocomplete_same_file_self_imported_and_builtins() {
        let dir = make_temp_dir("complete");
        let pkg = dir.join("mypkg");
        fs::create_dir_all(&pkg).unwrap();
        fs::write(pkg.join("__init__.py"), "").unwrap();
        fs::write(
            pkg.join("math_ops.py"),
            "def compute_sum(a: int, b: int) -> int:\n    return a + b\n\ndef compute_prod(a: int, b: int) -> int:\n    return a * b\n",
        )
        .unwrap();

        let main_file = dir.join("main.py");
        let code = r#"import mypkg.math_ops as ops

def helper_greet(name: str) -> str:
    return f"hi {name}"

class Worker:
    def run_task(self) -> None:
        self.
        hel
        ops.com
        ret
        pri
"#;
        fs::write(&main_file, code).unwrap();

        let mut intel = CodeIntel::new();
        intel.index_workspace(&dir);

        // 1. `self.` completion inside Worker -> suggests `run_task`.
        let (s1, e1, self_items) = intel
            .complete(Some(&main_file), code, 8, 13)
            .expect("self. completions");
        assert_eq!((s1, e1), (13, 13));
        assert!(self_items.iter().any(|i| i.label == "run_task"));

        // 2. Same-file prefix `hel` -> suggests `helper_greet`.
        let (s2, e2, local_items) = intel
            .complete(Some(&main_file), code, 9, 11)
            .expect("local completions");
        assert_eq!((s2, e2), (8, 11));
        assert!(local_items.iter().any(|i| i.label == "helper_greet"));

        // 3. Imported module alias `ops.com` -> suggests `compute_sum` and `compute_prod`.
        let (s3, e3, mod_items) = intel
            .complete(Some(&main_file), code, 10, 15)
            .expect("ops.com completions");
        assert_eq!((s3, e3), (12, 15));
        assert!(mod_items.iter().any(|i| i.label == "compute_sum"));
        assert!(mod_items.iter().any(|i| i.label == "compute_prod"));

        // 4. Keyword `ret` -> suggests `return`.
        let (_, _, kw_items) = intel
            .complete(Some(&main_file), code, 11, 11)
            .expect("keyword completions");
        assert!(kw_items.iter().any(|i| i.label == "return"));

        // 5. Builtin `pri` -> suggests `print`.
        let (_, _, bi_items) = intel
            .complete(Some(&main_file), code, 12, 11)
            .expect("builtin completions");
        assert!(bi_items
            .iter()
            .any(|i| i.label == "print" && i.kind == SymbolKind::Builtin));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_background_indexing_and_live_buffer_preservation() {
        let dir = make_temp_dir("bg_index");
        let helper = dir.join("helper.py");
        let main_file = dir.join("main.py");
        fs::write(&helper, "def bg_func():\n    return 123\n").unwrap();
        fs::write(&main_file, "from helper import bg_func\nbg_func()\n").unwrap();

        let mut intel = CodeIntel::new();
        intel.start_background_index(dir.clone());
        assert!(intel.is_indexing());

        // Simulate a fresher live buffer edit while background indexing runs.
        let edited_main = "def unsaved_live_fn():\n    pass\n";
        intel.update_buffer(&main_file, edited_main);

        let mut merged = false;
        for _ in 0..100 {
            if intel.poll_background_index() {
                merged = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(merged, "background index should finish and merge");
        assert!(!intel.is_indexing());

        // Workspace symbol from disk (`bg_func`) is indexed.
        let def_bg = intel
            .resolve_definition(Some(&main_file), "from helper import bg_func\nbg_func()\n", 2, 2)
            .expect("resolve background-indexed symbol");
        assert_eq!(def_bg.file, normalize_path(&helper));
        assert_eq!(def_bg.line, 1);

        // Live buffer edit (`unsaved_live_fn`) was preserved over the older disk copy.
        let other = dir.join("caller.py");
        let def_live = intel
            .resolve_definition(Some(&other), "unsaved_live_fn()\n", 1, 2)
            .expect("preserve live buffer edit");
        assert_eq!(def_live.file, normalize_path(&main_file));
        assert_eq!(def_live.symbol_name, "unsaved_live_fn");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_enclosing_symbol_python_and_rust() {
        let intel = CodeIntel::new();
        let py_code = r#"def top_fn(n: int) -> int:
    return n * 2

class TaskItem:
    def compute(self, x: int) -> int:
        total = x + 1
        return total

outside = 1
"#;
        let py_path = Path::new("demo.py");
        assert_eq!(
            intel.enclosing_symbol(Some(py_path), py_code, 2),
            Some((SymbolKind::Function, "top_fn".to_string()))
        );
        assert_eq!(
            intel.enclosing_symbol(Some(py_path), py_code, 6),
            Some((SymbolKind::Method, "TaskItem.compute".to_string()))
        );
        assert_eq!(
            intel.enclosing_symbol(Some(py_path), py_code, 4),
            Some((SymbolKind::Class, "TaskItem".to_string()))
        );
        assert_eq!(intel.enclosing_symbol(Some(py_path), py_code, 9), None);

        let rs_code = r#"struct Engine {
    speed: u32,
}

impl Engine {
    pub fn run(&self) {
        let x = self.speed;
    }
}
"#;
        let rs_path = Path::new("engine.rs");
        assert_eq!(
            intel.enclosing_symbol(Some(rs_path), rs_code, 2),
            Some((SymbolKind::Struct, "Engine".to_string()))
        );
        assert_eq!(
            intel.enclosing_symbol(Some(rs_path), rs_code, 7),
            Some((SymbolKind::Method, "Engine.run".to_string()))
        );
    }

    #[test]
    fn test_file_symbols_python_and_rust() {
        let intel = CodeIntel::new();
        let py_code = r#"MAX_RETRY = 3

def helper(x: int) -> int:
    return x

class Service:
    def start(self) -> None:
        pass

    async def stop(self) -> None:
        pass
"#;
        let py_syms = intel.file_symbols(Some(Path::new("svc.py")), py_code);
        let summary: Vec<(&str, SymbolKind, usize, Option<&str>)> = py_syms
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.line, s.parent.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("MAX_RETRY", SymbolKind::Const, 1, None),
                ("helper", SymbolKind::Function, 3, None),
                ("Service", SymbolKind::Class, 6, None),
                ("start", SymbolKind::Method, 7, Some("Service")),
                ("stop", SymbolKind::Method, 10, Some("Service")),
            ]
        );

        let rs_code = r#"pub const LIMIT: usize = 10;

pub struct Runner {
    id: usize,
}

impl Runner {
    pub fn run(&self) {}
}
"#;
        let rs_syms = intel.file_symbols(Some(Path::new("runner.rs")), rs_code);
        let rs_summary: Vec<(&str, SymbolKind, usize, Option<&str>)> = rs_syms
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.line, s.parent.as_deref()))
            .collect();
        assert_eq!(
            rs_summary,
            vec![
                ("LIMIT", SymbolKind::Const, 1, None),
                ("Runner", SymbolKind::Struct, 3, None),
                ("run", SymbolKind::Method, 8, Some("Runner")),
            ]
        );
    }

    #[test]
    fn test_python_syntax_checker_valid_and_syntax_error() {
        let sample_path = Path::new("unsaved_check.py");

        // 1. Valid Chinese UTF-8 Python source -> 0 diagnostics.
        let valid_src = "# 你好世界\ndef 问候(名字: str) -> str:\n    return f'你好 {名字}'\n";
        let ok_diags = check_python_syntax_sync("python", sample_path, valid_src);
        assert!(ok_diags.is_empty(), "expected no errors, got {ok_diags:?}");

        // 2. Missing colon -> 1 Error diagnostic on line 1.
        let broken_src = "def foo()\n    pass\n";
        let err_diags = check_python_syntax_sync("python", sample_path, broken_src);
        assert_eq!(err_diags.len(), 1);
        assert_eq!(err_diags[0].line, 1);
        assert_eq!(err_diags[0].severity, DiagnosticSeverity::Error);
        assert!(err_diags[0].message.contains("SyntaxError"));

        // 3. Async SyntaxChecker polls latest result cleanly.
        let mut checker = SyntaxChecker::new();
        checker.request_check("python", sample_path.to_path_buf(), broken_src.to_string());
        assert!(checker.is_checking());

        let mut received = None;
        for _ in 0..200 {
            if let Some(res) = checker.poll_results() {
                received = Some(res);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let (_, async_diags) = received.expect("async syntax check should complete");
        assert!(!checker.is_checking());
        assert_eq!(async_diags.len(), 1);
        assert_eq!(async_diags[0].line, 1);
    }

    #[test]
    fn test_find_references_and_rename_in_buffer_skips_comments_and_strings() {
        let dir = make_temp_dir("refs_rename");
        let a_py = dir.join("a.py");
        let b_py = dir.join("b.py");

        let a_code = r#""""compute docstring"""
def compute(x):
    # compute in comment
    label = "compute"
    return compute_other(x) + compute(x - 1)
"#;
        let b_code = "from a import compute\nval = compute(5)\n# compute ignored\n";
        fs::write(&a_py, a_code).unwrap();
        fs::write(&b_py, b_code).unwrap();

        let mut intel = CodeIntel::new();
        intel.index_workspace(&dir);

        // Cursor on `compute` at line 2 col 5 in a.py.
        let (sym, refs) = intel
            .find_references(Some(&a_py), a_code, 2, 5, 100)
            .expect("find references");
        assert_eq!(sym, "compute");
        // a.py has 2 code matches (line 2 `def compute`, line 5 `compute(x - 1)`), skipping docstring/comment/string/compute_other.
        // b.py has 2 code matches (line 1 `import compute`, line 2 `compute(5)`), skipping comment.
        assert_eq!(refs.len(), 4);
        assert_eq!(refs[0].file, normalize_path(&a_py));
        assert_eq!(refs[0].line, 2);
        assert_eq!(refs[1].file, normalize_path(&a_py));
        assert_eq!(refs[1].line, 5);
        assert_eq!(refs[2].file, normalize_path(&b_py));
        assert_eq!(refs[2].line, 1);
        assert_eq!(refs[3].file, normalize_path(&b_py));
        assert_eq!(refs[3].line, 2);

        // Safe buffer rename skips docstring, comment, string literal, and `compute_other`.
        let (renamed, count) =
            CodeIntel::rename_in_buffer(a_code, "py", "compute", "calc_value").expect("rename");
        assert_eq!(count, 2);
        assert!(renamed.contains("\"\"\"compute docstring\"\"\""));
        assert!(renamed.contains("# compute in comment"));
        assert!(renamed.contains("label = \"compute\""));
        assert!(renamed.contains("compute_other(x)"));
        assert!(renamed.contains("def calc_value(x):"));
        assert!(renamed.contains("calc_value(x - 1)"));

        // Identifier validation errors cleanly.
        assert!(CodeIntel::rename_in_buffer(a_code, "py", "compute", "").is_err());
        assert!(CodeIntel::rename_in_buffer(a_code, "py", "compute", "1bad").is_err());
        assert!(CodeIntel::rename_in_buffer(a_code, "py", "compute", "bad-name").is_err());
        assert!(CodeIntel::rename_in_buffer(a_code, "py", "compute", "compute").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
