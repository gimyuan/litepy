use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crate::types::SearchMatch;

/// Options controlling workspace-wide text search and replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Comma/space-separated extensions, e.g. `""` (all), `"py,toml"`, or `"*.py"`.
    pub include_exts: String,
    pub max_results: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            case_sensitive: false,
            whole_word: false,
            include_exts: String::new(),
            max_results: 300,
        }
    }
}

/// Non-blocking background worker for workspace-wide text search.
/// Uses a monotonic generation counter so stale search results are silently discarded.
#[derive(Debug, Default)]
pub struct SearchWorker {
    gen: u64,
    searching: bool,
    rx: Option<Receiver<(u64, Vec<SearchMatch>)>>,
}

impl SearchWorker {
    /// Creates an idle `SearchWorker`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawns a background search for `opts` under `root`, respecting `ignored_dirs`.
    pub fn request_search(
        &mut self,
        root: PathBuf,
        ignored_dirs: Vec<String>,
        opts: SearchOptions,
    ) {
        self.gen = self.gen.wrapping_add(1);
        let gen = self.gen;

        if opts.query.is_empty() || opts.max_results == 0 || !root.is_dir() {
            self.searching = false;
            self.rx = None;
            return;
        }

        let ignored: BTreeSet<String> = ignored_dirs.into_iter().collect();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.searching = true;

        thread::spawn(move || {
            let matches = search_root_with_options(&root, &ignored, &opts);
            let _ = tx.send((gen, matches));
        });
    }

    /// Non-blocking poll returning `Some(matches)` when the latest generation's search finishes.
    pub fn poll_results(&mut self) -> Option<Vec<SearchMatch>> {
        let rx = self.rx.as_ref()?;
        let mut latest: Option<(u64, Vec<SearchMatch>)> = None;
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

        if let Some((gen, matches)) = latest {
            self.rx = None;
            self.searching = false;
            if gen == self.gen {
                return Some(matches);
            }
        } else if disconnected {
            self.rx = None;
            self.searching = false;
        }
        None
    }

    /// Returns whether a background search is currently running.
    pub fn is_searching(&self) -> bool {
        self.searching
    }
}

/// Default directory names skipped when browsing or searching a workspace.
pub const DEFAULT_IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "__pycache__",
    "node_modules",
    ".venv",
    ".mypy_cache",
    ".pytest_cache",
];

/// Maximum file size (2 MiB) scanned during workspace text search.
pub const MAX_SEARCH_FILE_SIZE: u64 = 2 * 1024 * 1024;

/// Maximum number of characters preserved in `SearchMatch::line_text`.
const MAX_MATCH_LINE_CHARS: usize = 400;

/// Number of leading bytes inspected to detect binary files.
const BINARY_SNIFF_BYTES: usize = 8192;

/// A node in the workspace directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeNode {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub children: Vec<FileTreeNode>,
    pub loaded: bool,
}

impl FileTreeNode {
    /// Creates a new directory node with unloaded children.
    pub fn new_dir(name: String, path: PathBuf) -> Self {
        Self {
            name,
            path,
            is_dir: true,
            children: Vec::new(),
            loaded: false,
        }
    }

    /// Creates a new file node (always marked loaded).
    pub fn new_file(name: String, path: PathBuf) -> Self {
        Self {
            name,
            path,
            is_dir: false,
            children: Vec::new(),
            loaded: true,
        }
    }

    /// Finds a node by path recursively (immutable).
    pub fn find(&self, target: &Path) -> Option<&FileTreeNode> {
        if self.path == target {
            return Some(self);
        }
        if !self.is_dir {
            return None;
        }
        for child in &self.children {
            if let Some(found) = child.find(target) {
                return Some(found);
            }
        }
        None
    }

    /// Finds a node by path recursively (mutable).
    pub fn find_mut(&mut self, target: &Path) -> Option<&mut FileTreeNode> {
        if self.path == target {
            return Some(self);
        }
        if !self.is_dir {
            return None;
        }
        for child in &mut self.children {
            if let Some(found) = child.find_mut(target) {
                return Some(found);
            }
        }
        None
    }

    fn collect_loaded_dirs(&self, out: &mut Vec<PathBuf>) {
        if self.is_dir && self.loaded {
            out.push(self.path.clone());
            for child in &self.children {
                child.collect_loaded_dirs(out);
            }
        }
    }
}

/// Manages an opened project folder, its lazy file tree, and workspace text search.
#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub tree: FileTreeNode,
    pub ignored_dirs: BTreeSet<String>,
}

impl Workspace {
    /// Opens a folder as the active workspace and loads its immediate top-level entries.
    pub fn open_folder(root: PathBuf) -> Result<Self, String> {
        if !root.exists() {
            return Err(format!("Folder does not exist: {}", root.display()));
        }
        if !root.is_dir() {
            return Err(format!("Path is not a directory: {}", root.display()));
        }

        let normalized_root = normalize_workspace_path(&root);
        let root_name = normalized_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| normalized_root.display().to_string());

        let ignored_dirs: BTreeSet<String> = DEFAULT_IGNORED_DIRS
            .iter()
            .map(|s| (*s).to_string())
            .collect();

        let tree = FileTreeNode::new_dir(root_name, normalized_root.clone());
        let mut ws = Self {
            root: normalized_root.clone(),
            tree,
            ignored_dirs,
        };
        ws.load_children(&normalized_root)?;
        Ok(ws)
    }

    /// Returns the workspace root path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the root of the file tree.
    #[allow(dead_code)]
    pub fn tree(&self) -> &FileTreeNode {
        &self.tree
    }

    /// Returns a mutable reference to the root of the file tree.
    #[allow(dead_code)]
    pub fn tree_mut(&mut self) -> &mut FileTreeNode {
        &mut self.tree
    }

    /// Returns whether a directory name is skipped by default.
    pub fn is_ignored_dir(&self, name: &str) -> bool {
        self.ignored_dirs.contains(name)
    }

    /// Computes a path relative to the workspace root, if `path` is inside it.
    pub fn relative_path(&self, path: &Path) -> Option<PathBuf> {
        let normalized = normalize_workspace_path(path);
        normalized
            .strip_prefix(&self.root)
            .ok()
            .map(Path::to_path_buf)
    }

    /// Loads (or reloads) the direct children of `dir` in the file tree.
    /// Folders are sorted before files, alphabetically (case-insensitive with exact tie-break).
    pub fn load_children(&mut self, dir: &Path) -> Result<(), String> {
        let normalized = normalize_workspace_path(dir);
        let children = read_sorted_dir_entries(&normalized, &self.ignored_dirs)?;

        if let Some(node) = self.tree.find_mut(&normalized) {
            if !node.is_dir {
                return Err(format!("Node is not a directory: {}", normalized.display()));
            }
            node.children = children;
            node.loaded = true;
            Ok(())
        } else {
            Err(format!(
                "Directory is not present in workspace tree: {}",
                normalized.display()
            ))
        }
    }

    /// Loads `dir`'s children only if the directory node has not yet been loaded.
    pub fn ensure_loaded(&mut self, dir: &Path) -> Result<(), String> {
        let normalized = normalize_workspace_path(dir);
        let needs_load = match self.tree.find(&normalized) {
            Some(node) if node.is_dir => !node.loaded,
            Some(_) => return Ok(()),
            None => {
                return Err(format!(
                    "Directory is not present in workspace tree: {}",
                    normalized.display()
                ))
            }
        };
        if needs_load {
            self.load_children(&normalized)?;
        }
        Ok(())
    }

    /// Refreshes the workspace tree from disk while preserving previously expanded directories.
    pub fn refresh(&mut self) -> Result<(), String> {
        let mut previously_loaded = Vec::new();
        self.tree.collect_loaded_dirs(&mut previously_loaded);

        // Sort by depth (shallowest first) so parents exist before children are re-loaded.
        previously_loaded.sort_by_key(|p| p.components().count());

        self.tree.children.clear();
        self.tree.loaded = false;
        self.load_children(&self.root.clone())?;

        for dir in previously_loaded {
            if dir == self.root {
                continue;
            }
            if dir.is_dir() {
                let _ = self.load_children(&dir);
            }
        }
        Ok(())
    }

    /// Searches all non-ignored, non-binary files (<= 2 MiB) under the workspace root for `query`.
    #[allow(dead_code)]
    pub fn search_text(
        &self,
        query: &str,
        case_sensitive: bool,
        max_results: usize,
    ) -> Vec<SearchMatch> {
        let opts = SearchOptions {
            query: query.to_string(),
            case_sensitive,
            whole_word: false,
            include_exts: String::new(),
            max_results,
        };
        self.search_with_options(&opts)
    }

    /// Searches workspace files using full `SearchOptions` (case sensitivity, whole-word, extension filter).
    pub fn search_with_options(&self, opts: &SearchOptions) -> Vec<SearchMatch> {
        search_root_with_options(&self.root, &self.ignored_dirs, opts)
    }

    /// Replaces all occurrences matching `opts` across matching non-binary files (<= 2 MiB)
    /// under `root`, preserving each file's `CRLF` vs `LF` line endings.
    /// Returns `(files_changed, total_replacements)`.
    pub fn replace_in_workspace(
        root: &Path,
        opts: &SearchOptions,
        replacement: &str,
    ) -> Result<(usize, usize), String> {
        if opts.query.is_empty() {
            return Err("搜索内容不能为空".to_string());
        }
        if !root.is_dir() {
            return Err(format!("工作区目录不存在：{}", root.display()));
        }

        let ignored: BTreeSet<String> = DEFAULT_IGNORED_DIRS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let exts = parse_include_exts(&opts.include_exts);
        let mut files_changed = 0usize;
        let mut total_replacements = 0usize;

        replace_dir_recursive(
            root,
            &ignored,
            &exts,
            opts,
            replacement,
            &mut files_changed,
            &mut total_replacements,
        )?;
        Ok((files_changed, total_replacements))
    }

    /// Walks the workspace respecting `ignored_dirs` and returns up to `max_files` sorted full paths.
    pub fn collect_all_files(&self, max_files: usize) -> Vec<PathBuf> {
        if max_files == 0 {
            return Vec::new();
        }
        let mut files = Vec::new();
        self.collect_files_recursive(&self.root, max_files, &mut files);
        files
    }

    fn collect_files_recursive(&self, dir: &Path, max_files: usize, out: &mut Vec<PathBuf>) {
        if out.len() >= max_files {
            return;
        }
        let read_dir = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return,
        };

        let mut entries: Vec<(bool, String, PathBuf)> = Vec::new();
        for entry in read_dir.flatten() {
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = file_type.is_dir();
            if is_dir && self.is_ignored_dir(&name) {
                continue;
            }
            entries.push((is_dir, name, entry.path()));
        }

        entries.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                .then_with(|| a.1.cmp(&b.1))
        });

        for (is_dir, _name, path) in entries {
            if out.len() >= max_files {
                break;
            }
            if is_dir {
                self.collect_files_recursive(&path, max_files, out);
            } else {
                out.push(normalize_workspace_path(&path));
            }
        }
    }

    /// Fuzzy-searches workspace files for Quick Open (`Ctrl+P`).
    /// Returns `(full_path, relative_display_path, score)` sorted by score descending.
    pub fn fuzzy_search_files(&self, query: &str, max_results: usize) -> Vec<(PathBuf, String, i32)> {
        if max_results == 0 {
            return Vec::new();
        }
        let all_files = self.collect_all_files(5000);
        let q = query.trim();

        if q.is_empty() {
            return all_files
                .into_iter()
                .take(max_results)
                .map(|full| {
                    let rel = self
                        .relative_path(&full)
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_else(|| full.to_string_lossy().replace('\\', "/"));
                    (full, rel, 0)
                })
                .collect();
        }

        let needle_chars: Vec<char> = q.to_lowercase().chars().collect();
        let mut scored: Vec<(PathBuf, String, i32)> = Vec::new();

        for full in all_files {
            let rel = self
                .relative_path(&full)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| full.to_string_lossy().replace('\\', "/"));
            if let Some(score) = fuzzy_score_path(&rel, &needle_chars) {
                scored.push((full, rel, score));
            }
        }

        scored.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.1.len().cmp(&b.1.len()))
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });
        scored.truncate(max_results);
        scored
    }

    /// Creates a new empty file named `name` inside `dir`.
    pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
        let clean = validate_entry_name(name)?;
        if !dir.is_dir() {
            return Err(format!("目标目录不存在：{}", dir.display()));
        }
        let target = dir.join(clean);
        if target.exists() {
            return Err(format!("目标已存在：{clean}"));
        }
        fs::write(&target, "").map_err(|e| format!("创建文件失败：{e}"))?;
        Ok(normalize_workspace_path(&target))
    }

    /// Creates a new subdirectory named `name` inside `dir`.
    pub fn create_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
        let clean = validate_entry_name(name)?;
        if !dir.is_dir() {
            return Err(format!("目标目录不存在：{}", dir.display()));
        }
        let target = dir.join(clean);
        if target.exists() {
            return Err(format!("目标已存在：{clean}"));
        }
        fs::create_dir(&target).map_err(|e| format!("创建文件夹失败：{e}"))?;
        Ok(normalize_workspace_path(&target))
    }

    /// Renames `old_path` to sibling `new_name`.
    pub fn rename_path(old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
        let clean = validate_entry_name(new_name)?;
        if !old_path.exists() {
            return Err(format!("原路径不存在：{}", old_path.display()));
        }
        let parent = old_path
            .parent()
            .ok_or_else(|| "无法重命名根目录".to_string())?;
        let new_path = parent.join(clean);
        if new_path == old_path {
            return Ok(normalize_workspace_path(&new_path));
        }
        if new_path.exists() {
            return Err(format!("目标名称已存在：{clean}"));
        }
        fs::rename(old_path, &new_path).map_err(|e| format!("重命名失败：{e}"))?;
        Ok(normalize_workspace_path(&new_path))
    }

    /// Deletes a file or directory recursively from disk.
    pub fn delete_path(path: &Path) -> Result<(), String> {
        if !path.exists() {
            return Err(format!("路径不存在：{}", path.display()));
        }
        if path.is_dir() {
            fs::remove_dir_all(path).map_err(|e| format!("删除文件夹失败：{e}"))?;
        } else {
            fs::remove_file(path).map_err(|e| format!("删除文件失败：{e}"))?;
        }
        Ok(())
    }
}

fn parse_include_exts(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(|part| {
            part.trim()
                .trim_start_matches('*')
                .trim_start_matches('.')
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn path_matches_exts(path: &Path, exts: &[String]) -> bool {
    if exts.is_empty() {
        return true;
    }
    let Some(file_ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = file_ext.to_ascii_lowercase();
    exts.iter().any(|e| e == &lower)
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn has_word_boundaries(text: &str, start_byte: usize, end_byte: usize) -> bool {
    let before_ok = text[..start_byte]
        .chars()
        .next_back()
        .map(|c| !is_word_char(c))
        .unwrap_or(true);
    let after_ok = text[end_byte..]
        .chars()
        .next()
        .map(|c| !is_word_char(c))
        .unwrap_or(true);
    before_ok && after_ok
}

fn search_root_with_options(
    root: &Path,
    ignored_dirs: &BTreeSet<String>,
    opts: &SearchOptions,
) -> Vec<SearchMatch> {
    if opts.query.is_empty() || opts.max_results == 0 || !root.is_dir() {
        return Vec::new();
    }
    let exts = parse_include_exts(&opts.include_exts);
    let needle = if opts.case_sensitive {
        opts.query.clone()
    } else {
        opts.query.to_lowercase()
    };
    let mut results = Vec::new();
    search_dir_recursive(
        root,
        ignored_dirs,
        &exts,
        &needle,
        opts.case_sensitive,
        opts.whole_word,
        opts.max_results,
        &mut results,
    );
    results
}

#[allow(clippy::too_many_arguments)]
fn search_dir_recursive(
    dir: &Path,
    ignored_dirs: &BTreeSet<String>,
    exts: &[String],
    needle: &str,
    case_sensitive: bool,
    whole_word: bool,
    max_results: usize,
    results: &mut Vec<SearchMatch>,
) {
    if results.len() >= max_results {
        return;
    }

    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    let mut entries: Vec<(bool, String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten() {
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = file_type.is_dir();
        if is_dir && ignored_dirs.contains(&name) {
            continue;
        }
        entries.push((is_dir, name, entry.path()));
    }

    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });

    for (is_dir, _name, path) in entries {
        if results.len() >= max_results {
            break;
        }
        if is_dir {
            search_dir_recursive(
                &path,
                ignored_dirs,
                exts,
                needle,
                case_sensitive,
                whole_word,
                max_results,
                results,
            );
        } else if path_matches_exts(&path, exts) {
            search_file(&path, needle, case_sensitive, whole_word, max_results, results);
        }
    }
}

fn replace_dir_recursive(
    dir: &Path,
    ignored_dirs: &BTreeSet<String>,
    exts: &[String],
    opts: &SearchOptions,
    replacement: &str,
    files_changed: &mut usize,
    total_replacements: &mut usize,
) -> Result<(), String> {
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Ok(()),
    };

    for entry in read_dir.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if ft.is_dir() {
            if ignored_dirs.contains(&name) {
                continue;
            }
            replace_dir_recursive(
                &path,
                ignored_dirs,
                exts,
                opts,
                replacement,
                files_changed,
                total_replacements,
            )?;
        } else if ft.is_file() && path_matches_exts(&path, exts) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() > MAX_SEARCH_FILE_SIZE {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if is_likely_binary(&bytes) {
                continue;
            }
            let raw = String::from_utf8_lossy(&bytes);
            let is_crlf = raw.contains("\r\n");
            let normalized = if is_crlf {
                raw.replace("\r\n", "\n")
            } else {
                raw.into_owned()
            };

            let (updated_lf, count) = replace_in_text(
                &normalized,
                &opts.query,
                replacement,
                opts.case_sensitive,
                opts.whole_word,
            );
            if count > 0 {
                let to_write = if is_crlf {
                    updated_lf.replace('\n', "\r\n")
                } else {
                    updated_lf
                };
                fs::write(&path, to_write.as_bytes())
                    .map_err(|e| format!("写入文件失败 {}: {e}", path.display()))?;
                *files_changed += 1;
                *total_replacements += count;
            }
        }
    }
    Ok(())
}

fn replace_in_text(
    content: &str,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> (String, usize) {
    if query.is_empty() {
        return (content.to_string(), 0);
    }

    let mut out = String::with_capacity(content.len());
    let mut count = 0usize;

    if case_sensitive {
        let mut cursor = 0usize;
        while cursor <= content.len() {
            let Some(rel) = content[cursor..].find(query) else {
                out.push_str(&content[cursor..]);
                break;
            };
            let pos = cursor + rel;
            let end = pos + query.len();
            if !whole_word || has_word_boundaries(content, pos, end) {
                out.push_str(&content[cursor..pos]);
                out.push_str(replacement);
                count += 1;
                cursor = end;
            } else {
                let next_char_len = content[pos..].chars().next().map(char::len_utf8).unwrap_or(1);
                out.push_str(&content[cursor..pos + next_char_len]);
                cursor = pos + next_char_len;
            }
        }
    } else {
        let needle_chars: Vec<char> = query.to_lowercase().chars().collect();
        let hay_chars: Vec<char> = content.chars().collect();
        let hay_lower: Vec<char> = hay_chars
            .iter()
            .map(|c| c.to_lowercase().next().unwrap_or(*c))
            .collect();
        let nlen = needle_chars.len();
        if nlen == 0 || nlen > hay_lower.len() {
            return (content.to_string(), 0);
        }

        let mut i = 0usize;
        while i < hay_chars.len() {
            if i + nlen <= hay_lower.len() && hay_lower[i..i + nlen] == needle_chars[..] {
                let before_ok = i == 0 || !is_word_char(hay_chars[i - 1]);
                let after_ok = i + nlen == hay_chars.len() || !is_word_char(hay_chars[i + nlen]);
                if !whole_word || (before_ok && after_ok) {
                    out.push_str(replacement);
                    count += 1;
                    i += nlen;
                    continue;
                }
            }
            out.push(hay_chars[i]);
            i += 1;
        }
    }

    (out, count)
}

fn validate_entry_name(raw: &str) -> Result<&str, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("名称不能为空".to_string());
    }
    if name == "." || name == ".." {
        return Err("名称不能为 '.' 或 '..'".to_string());
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err("名称不能包含路径分隔符 '/' 或 '\\'".to_string());
    }
    #[cfg(windows)]
    if name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')) {
        return Err("名称包含 Windows 不允许的非法字符".to_string());
    }
    Ok(name)
}

fn fuzzy_score_path(rel_path: &str, needle: &[char]) -> Option<i32> {
    let filename = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let file_score = fuzzy_subsequence_score(filename, needle).map(|s| s + 120);
    let full_score = fuzzy_subsequence_score(rel_path, needle);

    match (file_score, full_score) {
        (Some(fs), Some(ps)) => Some(fs.max(ps)),
        (Some(fs), None) => Some(fs),
        (None, Some(ps)) => Some(ps),
        (None, None) => None,
    }
}

fn fuzzy_subsequence_score(haystack: &str, needle: &[char]) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay_chars: Vec<char> = haystack.chars().collect();
    let hay_lower: Vec<char> = haystack.to_lowercase().chars().collect();
    if needle.len() > hay_lower.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut n_idx = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;
    let mut consecutive = 0i32;

    for (h_idx, &ch) in hay_lower.iter().enumerate() {
        if ch == needle[n_idx] {
            score += 10;

            if h_idx == 0 {
                score += 35;
            } else {
                let prev = hay_chars[h_idx - 1];
                if matches!(prev, '/' | '\\' | '_' | '-' | '.' | ' ') {
                    score += 28;
                } else if hay_chars[h_idx].is_uppercase() && prev.is_lowercase() {
                    score += 18;
                }
            }

            if let Some(prev) = prev_match {
                let gap = h_idx - prev - 1;
                if gap == 0 {
                    consecutive += 1;
                    score += 16 + consecutive * 4;
                } else {
                    consecutive = 0;
                    score -= (gap as i32 * 3).min(24);
                }
            } else {
                first_match = Some(h_idx);
            }

            prev_match = Some(h_idx);
            n_idx += 1;
            if n_idx == needle.len() {
                break;
            }
        }
    }

    if n_idx < needle.len() {
        return None;
    }

    // Prefer tight spans and shorter/exact filenames.
    if let (Some(first), Some(last)) = (first_match, prev_match) {
        let span_extra = (last - first + 1).saturating_sub(needle.len()) as i32;
        score -= (span_extra * 2).min(40);
    }
    if hay_lower.len() == needle.len() {
        score += 80;
    }
    score -= (hay_lower.len() as i32 - needle.len() as i32).min(60);
    Some(score)
}

fn read_sorted_dir_entries(
    dir: &Path,
    ignored_dirs: &BTreeSet<String>,
) -> Result<Vec<FileTreeNode>, String> {
    let read_dir = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory {}: {}", dir.display(), e))?;

    let mut children = Vec::new();
    for entry in read_dir {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry
            .file_type()
            .map(|ft| ft.is_dir())
            .unwrap_or_else(|_| path.is_dir());

        if is_dir && ignored_dirs.contains(&name) {
            continue;
        }

        if is_dir {
            children.push(FileTreeNode::new_dir(name, path));
        } else {
            children.push(FileTreeNode::new_file(name, path));
        }
    }

    // Sort folders before files, then alphabetically (case-insensitive with exact tie-break).
    children.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(children)
}

fn search_file(
    path: &Path,
    needle: &str,
    case_sensitive: bool,
    whole_word: bool,
    max_results: usize,
    results: &mut Vec<SearchMatch>,
) {
    let metadata = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return,
    };
    if !metadata.is_file() || metadata.len() > MAX_SEARCH_FILE_SIZE {
        return;
    }

    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return,
    };
    if is_likely_binary(&bytes) {
        return;
    }

    let text = String::from_utf8_lossy(&bytes);
    let normalized_path = normalize_workspace_path(path);

    for (line_idx, raw_line) in text.lines().enumerate() {
        if results.len() >= max_results {
            break;
        }
        let line_clean = raw_line.trim_end_matches('\r');
        let haystack = if case_sensitive {
            std::borrow::Cow::Borrowed(line_clean)
        } else {
            std::borrow::Cow::Owned(line_clean.to_lowercase())
        };

        let mut search_from = 0usize;
        while search_from <= haystack.len() {
            let Some(rel_pos) = haystack[search_from..].find(needle) else {
                break;
            };
            let match_byte_pos = search_from + rel_pos;
            let match_end_pos = match_byte_pos + needle.len();
            if !whole_word || has_word_boundaries(&haystack, match_byte_pos, match_end_pos) {
                let column = haystack[..match_byte_pos].chars().count() + 1;

                results.push(SearchMatch {
                    file: normalized_path.clone(),
                    line: line_idx + 1,
                    column,
                    line_text: truncate_chars(line_clean, MAX_MATCH_LINE_CHARS),
                });

                if results.len() >= max_results {
                    break;
                }

                let step = needle.len().max(1);
                search_from = match_byte_pos + step;
            } else {
                let next_char = haystack[match_byte_pos..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(1);
                search_from = match_byte_pos + next_char;
            }
        }
    }
}

/// Heuristic binary file detector: returns `true` if the leading chunk contains NUL bytes.
pub(crate) fn is_likely_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(BINARY_SNIFF_BYTES);
    bytes[..sample_len].contains(&0)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// Normalizes a filesystem path and removes Windows `\\?\` verbatim prefixes so paths
/// display cleanly and match consistently across workspace, editor, Git, and DAP.
pub(crate) fn normalize_workspace_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    strip_verbatim_prefix(resolved)
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "litepy_ws_test_{}_{}_{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn test_open_folder_sorts_and_skips_ignored_dirs() {
        let root = make_temp_dir("sort_ignore");
        fs::create_dir_all(root.join("zeta_dir")).unwrap();
        fs::create_dir_all(root.join("Alpha_dir")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::create_dir_all(root.join("__pycache__")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::create_dir_all(root.join(".venv")).unwrap();
        fs::write(root.join("b.py"), "print('b')\n").unwrap();
        fs::write(root.join("a.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join("Alpha_dir").join("nested.py"), "x = 1\n").unwrap();

        let mut ws = Workspace::open_folder(root.clone()).expect("open workspace");
        assert!(ws.tree.loaded);

        let names: Vec<(&str, bool)> = ws
            .tree
            .children
            .iter()
            .map(|n| (n.name.as_str(), n.is_dir))
            .collect();

        assert_eq!(
            names,
            vec![
                ("Alpha_dir", true),
                ("zeta_dir", true),
                ("a.rs", false),
                ("b.py", false),
            ]
        );

        // Subdirectories are lazily loaded.
        let alpha_path = ws.tree.children[0].path.clone();
        assert!(!ws.tree.children[0].loaded);
        ws.load_children(&alpha_path).expect("load subdir");
        let alpha = ws.tree.find(&alpha_path).unwrap();
        assert!(alpha.loaded);
        assert_eq!(alpha.children.len(), 1);
        assert_eq!(alpha.children[0].name, "nested.py");

        // Refresh picks up new files and preserves loaded subdirectories.
        fs::write(root.join("Alpha_dir").join("second.py"), "y = 2\n").unwrap();
        ws.refresh().expect("refresh workspace");
        let alpha_after = ws.tree.find(&alpha_path).unwrap();
        assert!(alpha_after.loaded);
        let alpha_names: Vec<&str> = alpha_after
            .children
            .iter()
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(alpha_names, vec!["nested.py", "second.py"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_open_folder_errors_on_missing_or_file() {
        let root = make_temp_dir("invalid");
        let file = root.join("file.txt");
        fs::write(&file, "hello").unwrap();

        assert!(Workspace::open_folder(file).is_err());
        assert!(Workspace::open_folder(root.join("does_not_exist")).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_search_text_case_and_skips_binary_and_large_files() {
        let root = make_temp_dir("search");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("__pycache__")).unwrap();

        fs::write(
            root.join("src").join("main.py"),
            "def Hello():\n    return 'hello world hello'\n",
        )
        .unwrap();
        // Ignored dir should not be searched.
        fs::write(root.join("__pycache__").join("cached.py"), "hello\n").unwrap();
        // Binary file with NUL bytes should be skipped.
        fs::write(root.join("binary.bin"), b"hello\0world\0hello").unwrap();
        // Oversized file (> 2 MiB) should be skipped.
        let mut oversized = vec![b'a'; (MAX_SEARCH_FILE_SIZE as usize) + 128];
        oversized[..5].copy_from_slice(b"hello");
        fs::write(root.join("huge.txt"), oversized).unwrap();

        let ws = Workspace::open_folder(root.clone()).unwrap();

        let ci = ws.search_text("hello", false, 50);
        assert_eq!(ci.len(), 3);
        assert_eq!(ci[0].line, 1);
        assert_eq!(ci[0].column, 5);
        assert_eq!(ci[1].line, 2);
        assert_eq!(ci[1].column, 13);
        assert_eq!(ci[2].line, 2);
        assert_eq!(ci[2].column, 25);

        let cs = ws.search_text("Hello", true, 50);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].line, 1);
        assert_eq!(cs[0].column, 5);

        let capped = ws.search_text("hello", false, 2);
        assert_eq!(capped.len(), 2);

        let empty = ws.search_text("", false, 50);
        assert!(empty.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_search_text_utf8_chinese_columns() {
        let root = make_temp_dir("utf8");
        fs::write(root.join("notes.txt"), "你好，世界！hello\n").unwrap();

        let ws = Workspace::open_folder(root.clone()).unwrap();
        let matches = ws.search_text("世界", false, 10);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 1);
        assert_eq!(matches[0].column, 4);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_fuzzy_search_files_ranking() {
        let root = make_temp_dir("fuzzy");
        fs::create_dir_all(root.join("src").join("utils")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("src").join("main.py"), "").unwrap();
        fs::write(root.join("src").join("utils").join("helper.py"), "").unwrap();
        fs::write(root.join("src").join("utils").join("http_client.py"), "").unwrap();
        fs::write(root.join("README.md"), "").unwrap();
        fs::write(root.join(".git").join("helper.py"), "").unwrap();

        let ws = Workspace::open_folder(root.clone()).unwrap();

        // Empty query returns all non-ignored files.
        let all = ws.fuzzy_search_files("", 20);
        assert_eq!(all.len(), 4);

        // Filename match ranks highest.
        let res = ws.fuzzy_search_files("hlp", 10);
        assert!(!res.is_empty());
        assert_eq!(res[0].1, "src/utils/helper.py");

        // Segment acronym match works cleanly.
        let hc = ws.fuzzy_search_files("hc", 10);
        assert!(!hc.is_empty());
        assert_eq!(hc[0].1, "src/utils/http_client.py");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_workspace_file_operations_and_validation() {
        let root = make_temp_dir("file_ops");

        // Validation rejects empty, dot, and separator names.
        assert!(Workspace::create_file(&root, "").is_err());
        assert!(Workspace::create_file(&root, "..").is_err());
        assert!(Workspace::create_file(&root, "a/b.py").is_err());
        assert!(Workspace::create_folder(&root, r"a\b").is_err());

        // Create folder + file + duplicate rejection.
        let folder = Workspace::create_folder(&root, "pkg").expect("create folder");
        assert!(folder.is_dir());
        assert!(Workspace::create_folder(&root, "pkg").is_err());

        let file = Workspace::create_file(&folder, "mod.py").expect("create file");
        assert!(file.is_file());
        assert!(Workspace::create_file(&folder, "mod.py").is_err());

        // Rename file & folder.
        let renamed_file = Workspace::rename_path(&file, "core.py").expect("rename file");
        assert!(renamed_file.is_file());
        assert!(!file.exists());
        assert!(Workspace::rename_path(&renamed_file, "../bad.py").is_err());

        // Delete file & folder.
        Workspace::delete_path(&renamed_file).expect("delete file");
        assert!(!renamed_file.exists());
        Workspace::delete_path(&folder).expect("delete folder");
        assert!(!folder.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_search_options_whole_word_exts_worker_and_replace_crlf() {
        let root = make_temp_dir("search_v050");
        let py_file = root.join("app.py");
        let toml_file = root.join("cfg.toml");
        let md_file = root.join("README.md");

        fs::write(&py_file, "foo = 1\r\nfoobar = foo + Foo\r\n").unwrap();
        fs::write(&toml_file, "name = \"foo\"\nother = \"foobar\"\n").unwrap();
        fs::write(&md_file, "foo docs\n").unwrap();

        let ws = Workspace::open_folder(root.clone()).unwrap();

        // Whole-word + extension filter (`*.py, toml`).
        let opts = SearchOptions {
            query: "foo".to_string(),
            case_sensitive: false,
            whole_word: true,
            include_exts: "*.py, toml".to_string(),
            max_results: 100,
        };
        let hits = ws.search_with_options(&opts);
        // app.py: line 1 `foo`, line 2 `foo` and `Foo` (skips `foobar`); cfg.toml: line 1 `foo` (skips `foobar`); README.md excluded.
        assert_eq!(hits.len(), 4);
        assert!(hits.iter().all(|m| !m.file.ends_with("README.md")));

        // Async SearchWorker returns matching results cleanly.
        let mut worker = SearchWorker::new();
        let ignored: Vec<String> = ws.ignored_dirs.iter().cloned().collect();
        worker.request_search(root.clone(), ignored, opts.clone());
        assert!(worker.is_searching());

        let mut async_hits = None;
        for _ in 0..100 {
            if let Some(res) = worker.poll_results() {
                async_hits = Some(res);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let async_hits = async_hits.expect("async search worker should finish");
        assert!(!worker.is_searching());
        assert_eq!(async_hits.len(), 4);

        // Workspace replace preserves CRLF in app.py and LF in cfg.toml, skips README.md.
        let (files_changed, total_replaced) =
            Workspace::replace_in_workspace(&root, &opts, "bar").expect("replace in workspace");
        assert_eq!(files_changed, 2);
        assert_eq!(total_replaced, 4);
        assert_eq!(fs::read(&py_file).unwrap(), b"bar = 1\r\nfoobar = bar + bar\r\n");
        assert_eq!(
            fs::read(&toml_file).unwrap(),
            b"name = \"bar\"\nother = \"foobar\"\n"
        );
        assert_eq!(fs::read_to_string(&md_file).unwrap(), "foo docs\n");

        let _ = fs::remove_dir_all(&root);
    }
}
