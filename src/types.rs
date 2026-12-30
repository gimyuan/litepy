use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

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
    pub font_size: f32,
    pub tab_size: usize,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            python_path: "python".to_string(),
            font_size: 14.0,
            tab_size: 4,
        }
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitRepoSnapshot {
    pub is_repo: bool,
    pub root: Option<PathBuf>,
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,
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

/// Returns the current process resident memory usage in megabytes (MiB).
pub fn current_process_memory_mb() -> f64 {
    static SYS: OnceLock<Mutex<System>> = OnceLock::new();
    let Ok(pid) = sysinfo::get_current_pid() else {
        return 0.0;
    };
    let sys_mutex = SYS.get_or_init(|| Mutex::new(System::new()));
    let Ok(mut sys) = sys_mutex.lock() else {
        return 0.0;
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        false,
        ProcessRefreshKind::new().with_memory(),
    );
    sys.process(pid)
        .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0)
}
