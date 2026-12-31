use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineEnding {
    #[default]
    Lf,
    Crlf,
}

impl LineEnding {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OpenFolderBehavior {
    #[default]
    CurrentWindow,
    NewWindow,
    Ask,
}

impl OpenFolderBehavior {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::CurrentWindow => "当前会话",
            Self::NewWindow => "新会话",
            Self::Ask => "每次询问",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub python_path: String,
    pub git_path: String,
    pub font_size: f32,
    pub tab_size: usize,
    pub run_args: String,
    pub load_dotenv: bool,
    pub trim_trailing_whitespace: bool,
    pub show_indent_guides: bool,
    pub show_git_blame: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            python_path: detect_default_python(),
            git_path: detect_default_git(),
            font_size: 14.0,
            tab_size: 4,
            run_args: String::new(),
            load_dotenv: true,
            trim_trailing_whitespace: true,
            show_indent_guides: true,
            show_git_blame: true,
        }
    }
}

/// Fast pure-Rust detection of the default Python interpreter path (no subprocess).
/// Scans `PATH` (skipping Windows Store alias stubs under `WindowsApps` when a real
/// interpreter exists), then checks common Windows installation directories.
pub fn detect_default_python() -> String {
    let mut windows_apps_fallback: Option<PathBuf> = None;

    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join("python.exe");
            if candidate.is_file() {
                if is_windows_apps_stub(&candidate) {
                    if windows_apps_fallback.is_none() {
                        windows_apps_fallback = Some(candidate);
                    }
                } else {
                    return candidate.to_string_lossy().into_owned();
                }
            }
            #[cfg(not(windows))]
            {
                let unix_cand = dir.join("python3");
                if unix_cand.is_file() {
                    return unix_cand.to_string_lossy().into_owned();
                }
            }
        }
    }

    // Check common Windows Python install roots (`D:\python*`, `C:\Python*`, LocalAppData, Conda).
    let mut scan_roots: Vec<(PathBuf, &str)> = vec![
        (PathBuf::from(r"D:\"), "python"),
        (PathBuf::from(r"C:\"), "python"),
    ];
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app.trim();
        if !trimmed.is_empty() {
            scan_roots.push((
                PathBuf::from(trimmed).join("Programs").join("Python"),
                "python",
            ));
        }
    }

    for (root, prefix) in scan_roots {
        if let Some(found) = find_python_under_prefix_dir(&root, prefix) {
            return found.to_string_lossy().into_owned();
        }
    }

    if let Ok(profile) = std::env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            for rel in [r"anaconda3\python.exe", r"miniconda3\python.exe"] {
                let candidate = PathBuf::from(trimmed).join(rel);
                if candidate.is_file() {
                    return candidate.to_string_lossy().into_owned();
                }
            }
        }
    }

    if let Some(stub) = windows_apps_fallback {
        return stub.to_string_lossy().into_owned();
    }

    "python".to_string()
}

/// Fast pure-Rust detection of the default `git` executable path (no subprocess).
pub fn detect_default_git() -> String {
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join("git.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
            #[cfg(not(windows))]
            {
                let unix_cand = dir.join("git");
                if unix_cand.is_file() {
                    return unix_cand.to_string_lossy().into_owned();
                }
            }
        }
    }

    for known in [
        r"C:\Program Files\Git\cmd\git.exe",
        r"C:\Program Files (x86)\Git\cmd\git.exe",
    ] {
        let p = Path::new(known);
        if p.is_file() {
            return known.to_string();
        }
    }

    "git".to_string()
}

fn is_windows_apps_stub(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .contains("windowsapps")
}

fn find_python_under_prefix_dir(root: &Path, prefix_lower: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    let mut matches: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_lower = name.to_string_lossy().to_ascii_lowercase();
        if name_lower.starts_with(prefix_lower) {
            let candidate = entry.path().join("python.exe");
            if candidate.is_file() && !is_windows_apps_stub(&candidate) {
                matches.push(candidate);
            }
        }
    }
    // Prefer newest version directory lexicographically (e.g. Python312 > Python39).
    matches.sort();
    matches.pop()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakpoint {
    pub file: PathBuf,
    pub line: usize,
    pub enabled: bool,
    pub condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackFrameInfo {
    pub id: i64,
    pub name: String,
    pub file: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableInfo {
    pub name: String,
    pub value: String,
    pub type_name: String,
    pub variables_reference: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeInfo {
    pub name: String,
    pub variables_reference: i64,
    pub expensive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DebugState {
    #[default]
    Idle,
    Starting,
    Running,
    Paused {
        thread_id: i64,
        file: Option<PathBuf>,
        line: usize,
        reason: String,
    },
    Terminated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DebugEvent {
    StateChanged(DebugState),
    Output {
        category: String,
        text: String,
    },
    StackFrames(Vec<StackFrameInfo>),
    Scopes {
        frame_id: i64,
        scopes: Vec<ScopeInfo>,
    },
    Variables {
        reference: i64,
        vars: Vec<VariableInfo>,
    },
    EvalResult {
        expression: String,
        result: String,
        is_error: bool,
    },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitFileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileEntry {
    pub path: String,
    pub index_status: Option<GitFileStatus>,
    pub worktree_status: Option<GitFileStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitInfo {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStashEntry {
    pub index: usize,
    pub reference: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBlameInfo {
    pub hash: String,
    pub author: String,
    pub relative_time: String,
    pub summary: String,
    pub is_uncommitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitRepoSnapshot {
    pub is_repo: bool,
    pub root: Option<PathBuf>,
    pub branch: String,
    pub branches: Vec<String>,
    pub ahead: usize,
    pub behind: usize,
    pub remote_name: String,
    pub remote_url: String,
    pub entries: Vec<GitFileEntry>,
    pub recent_commits: Vec<GitCommitInfo>,
    pub stashes: Vec<GitStashEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchMatch {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub line_text: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Class,
    Method,
    Variable,
    Parameter,
    Import,
    Module,
    Builtin,
    Struct,
    Enum,
    Trait,
    Const,
}

impl SymbolKind {
    #[allow(dead_code)]
    pub fn badge(self) -> &'static str {
        match self {
            Self::Function => "def",
            Self::Class => "class",
            Self::Method => "method",
            Self::Variable => "var",
            Self::Parameter => "param",
            Self::Import => "import",
            Self::Module => "module",
            Self::Builtin => "builtin",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Const => "const",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionLocation {
    pub file: PathBuf,
    pub line: usize, // 1-based
    pub col: usize,  // 0-based char column
    pub symbol_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverInfo {
    pub symbol: String,
    pub kind: SymbolKind,
    pub signature: String,
    pub docs: Option<String>,
    pub location: Option<DefinitionLocation>,
    pub source_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: SymbolKind,
    pub detail: String,
    pub insert_text: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: PathBuf,
    pub line: usize,    // 1-based
    pub col: usize,     // 0-based char column
    pub end_col: usize, // 0-based char column (exclusive, >= col + 1 when known)
    pub severity: DiagnosticSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSymbol {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    pub line: usize, // 1-based
    pub col: usize,  // 0-based char column
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterDiffKind {
    Added,
    Modified,
    Deleted,
}

/// Returns the current process resident memory usage (Working Set) in megabytes (MiB).
/// Uses a direct Win32 `K32GetProcessMemoryInfo` call on Windows with zero external crate overhead.
pub fn current_process_memory_mb() -> f64 {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::mem::size_of;

        #[repr(C)]
        #[allow(non_snake_case)]
        struct ProcessMemoryCounters {
            cb: u32,
            PageFaultCount: u32,
            PeakWorkingSetSize: usize,
            WorkingSetSize: usize,
            QuotaPeakPagedPoolUsage: usize,
            QuotaPagedPoolUsage: usize,
            QuotaPeakNonPagedPoolUsage: usize,
            QuotaNonPagedPoolUsage: usize,
            PagefileUsage: usize,
            PeakPagefileUsage: usize,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
            fn K32GetProcessMemoryInfo(
                process: *mut c_void,
                ppsmem_counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }

        let mut counters = ProcessMemoryCounters {
            cb: size_of::<ProcessMemoryCounters>() as u32,
            PageFaultCount: 0,
            PeakWorkingSetSize: 0,
            WorkingSetSize: 0,
            QuotaPeakPagedPoolUsage: 0,
            QuotaPagedPoolUsage: 0,
            QuotaPeakNonPagedPoolUsage: 0,
            QuotaNonPagedPoolUsage: 0,
            PagefileUsage: 0,
            PeakPagefileUsage: 0,
        };

        // SAFETY: `GetCurrentProcess()` returns the pseudo-handle for the current process,
        // and `counters` is a valid, properly sized `PROCESS_MEMORY_COUNTERS` struct.
        let ok = unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut ProcessMemoryCounters,
                counters.cb,
            )
        };
        if ok != 0 {
            counters.WorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }

    #[cfg(not(windows))]
    {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_line_ending_labels() {
        assert_eq!(LineEnding::Lf.label(), "LF");
        assert_eq!(LineEnding::Crlf.label(), "CRLF");
    }

    #[cfg(windows)]
    #[test]
    fn test_current_process_memory_mb_windows() {
        let mb = current_process_memory_mb();
        assert!(
            mb > 1.0 && mb < 10_000.0,
            "expected plausible process working set in MiB, got {mb}"
        );
    }
}
