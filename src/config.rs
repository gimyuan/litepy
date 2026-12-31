use crate::types::{detect_default_git, detect_default_python, AppSettings, OpenFolderBehavior};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

fn default_theme() -> String {
    "strawberry-milk".to_string()
}

fn default_python_path() -> String {
    detect_default_python()
}

fn default_git_path() -> String {
    detect_default_git()
}

fn default_font_size() -> f32 {
    AppSettings::default().font_size
}

fn default_tab_size() -> usize {
    AppSettings::default().tab_size
}

fn default_window_width() -> f32 {
    1360.0
}

fn default_window_height() -> f32 {
    860.0
}

fn default_sidebar_width() -> f32 {
    255.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedConfig {
    pub last_folder: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub reopen_last_folder: bool,
    pub open_folder_behavior: OpenFolderBehavior,
    #[serde(default = "default_theme")]
    pub ui_theme: String,
    #[serde(default = "default_theme")]
    pub syntax_theme: String,
    #[serde(default = "default_python_path")]
    pub python_path: String,
    #[serde(default = "default_git_path")]
    pub git_path: String,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_tab_size")]
    pub tab_size: usize,
    #[serde(default)]
    pub run_args: String,
    #[serde(default = "default_true")]
    pub load_dotenv: bool,
    #[serde(default = "default_true")]
    pub trim_trailing_whitespace: bool,
    #[serde(default = "default_true")]
    pub show_indent_guides: bool,
    #[serde(default = "default_true")]
    pub show_git_blame: bool,
    #[serde(default)]
    pub recent_folders: Vec<PathBuf>,
    #[serde(default)]
    pub last_open_tabs: Vec<PathBuf>,
    #[serde(default)]
    pub last_active_tab: Option<PathBuf>,
    #[serde(default)]
    pub word_wrap: bool,
    #[serde(default = "default_window_width")]
    pub window_width: f32,
    #[serde(default = "default_window_height")]
    pub window_height: f32,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default = "default_true")]
    pub bottom_panel_visible: bool,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        let app = AppSettings::default();
        Self {
            last_folder: None,
            reopen_last_folder: true,
            open_folder_behavior: OpenFolderBehavior::CurrentWindow,
            ui_theme: default_theme(),
            syntax_theme: default_theme(),
            python_path: app.python_path,
            git_path: app.git_path,
            font_size: app.font_size,
            tab_size: app.tab_size,
            run_args: app.run_args,
            load_dotenv: app.load_dotenv,
            trim_trailing_whitespace: app.trim_trailing_whitespace,
            show_indent_guides: app.show_indent_guides,
            show_git_blame: app.show_git_blame,
            recent_folders: Vec::new(),
            last_open_tabs: Vec::new(),
            last_active_tab: None,
            word_wrap: false,
            window_width: default_window_width(),
            window_height: default_window_height(),
            sidebar_width: default_sidebar_width(),
            bottom_panel_visible: true,
        }
    }
}

/// Records a folder at the front of `list`, deduplicating case-insensitively on Windows
/// and truncating to `max_items`.
#[allow(dead_code)]
pub fn record_recent_folder(list: &mut Vec<PathBuf>, folder: PathBuf, max_items: usize) {
    if max_items == 0 {
        list.clear();
        return;
    }
    #[cfg(windows)]
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    #[cfg(not(windows))]
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches('/').to_string();

    let target = norm(&folder);
    list.retain(|existing| norm(existing) != target);
    list.insert(0, folder);
    if list.len() > max_items {
        list.truncate(max_items);
    }
}

/// Resolves the persistent config file path:
/// `%APPDATA%\LitePy\config.json` -> `%USERPROFILE%\.litepy\config.json` -> `litepy_config.json`.
#[allow(dead_code)]
pub fn config_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("LitePy").join("config.json");
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".litepy").join("config.json");
        }
    }
    PathBuf::from("litepy_config.json")
}

/// Loads persisted configuration from the default config location.
/// Never panics; falls back to `PersistedConfig::default()` if missing or corrupt.
#[allow(dead_code)]
pub fn load_config() -> PersistedConfig {
    load_config_from(&config_path())
}

/// Loads persisted configuration from an explicit path.
/// Never panics; falls back to `PersistedConfig::default()` if missing or corrupt.
/// Automatically upgrades legacy bare `"python"` / `"git"` (or empty) paths to detected real paths.
pub fn load_config_from(path: &Path) -> PersistedConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return PersistedConfig::default();
    };
    let mut cfg = serde_json::from_str::<PersistedConfig>(&raw).unwrap_or_default();

    let py_trimmed = cfg.python_path.trim();
    if py_trimmed.is_empty() || py_trimmed.eq_ignore_ascii_case("python") {
        cfg.python_path = detect_default_python();
    }

    let git_trimmed = cfg.git_path.trim();
    if git_trimmed.is_empty() || git_trimmed.eq_ignore_ascii_case("git") {
        cfg.git_path = detect_default_git();
    }

    cfg
}

/// Saves configuration as pretty JSON to the default config location.
#[allow(dead_code)]
pub fn save_config(cfg: &PersistedConfig) -> Result<(), String> {
    save_config_to(&config_path(), cfg)
}

/// Saves configuration as pretty JSON to an explicit path, auto-creating parent directories.
pub fn save_config_to(path: &Path, cfg: &PersistedConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建配置目录 {}: {}", parent.display(), e))?;
        }
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("序列化配置失败: {}", e))?;
    fs::write(path, json).map_err(|e| format!("写入配置文件 {} 失败: {}", path.display(), e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "litepy_cfg_test_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_roundtrip_with_chinese_path() {
        let dir = unique_temp_dir("roundtrip");
        let cfg_file = dir.join("nested").join("config.json");

        let original = PersistedConfig {
            last_folder: Some(PathBuf::from(r"F:\学习\编辑器\测试项目")),
            reopen_last_folder: false,
            open_folder_behavior: OpenFolderBehavior::Ask,
            ui_theme: "emerald-forest".to_string(),
            syntax_theme: "aurora-dark".to_string(),
            python_path: r"D:\python3.9.10\python.exe".to_string(),
            git_path: r"C:\Program Files\Git\cmd\git.exe".to_string(),
            font_size: 16.0,
            tab_size: 2,
            run_args: "--port 8080 --env \"测试\"".to_string(),
            load_dotenv: false,
            trim_trailing_whitespace: false,
            show_indent_guides: false,
            show_git_blame: false,
            recent_folders: vec![
                PathBuf::from(r"F:\学习\编辑器\测试项目"),
                PathBuf::from(r"D:\Projects\Demo"),
            ],
            last_open_tabs: vec![
                PathBuf::from(r"F:\学习\编辑器\测试项目\main.py"),
                PathBuf::from(r"F:\学习\编辑器\测试项目\utils\中文.py"),
            ],
            last_active_tab: Some(PathBuf::from(r"F:\学习\编辑器\测试项目\utils\中文.py")),
            word_wrap: true,
            window_width: 1440.0,
            window_height: 920.0,
            sidebar_width: 280.0,
            bottom_panel_visible: false,
        };

        save_config_to(&cfg_file, &original).expect("save_config_to should succeed");
        assert!(cfg_file.is_file());

        let loaded = load_config_from(&cfg_file);
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_missing_and_corrupt_files_return_default() {
        let dir = unique_temp_dir("missing_corrupt");
        let missing = dir.join("does_not_exist.json");
        assert_eq!(load_config_from(&missing), PersistedConfig::default());

        fs::create_dir_all(&dir).expect("create temp dir");
        let corrupt = dir.join("corrupt.json");
        fs::write(&corrupt, "{ not valid json !!!").expect("write corrupt file");
        assert_eq!(load_config_from(&corrupt), PersistedConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_partial_json_backward_compatibility() {
        let dir = unique_temp_dir("partial");
        fs::create_dir_all(&dir).expect("create temp dir");
        let partial = dir.join("partial.json");
        fs::write(
            &partial,
            r#"{
                "last_folder": "C:\\Projects\\中文目录",
                "ui_theme": "matcha-pudding",
                "font_size": 15.0
            }"#,
        )
        .expect("write partial json");

        let loaded = load_config_from(&partial);
        assert_eq!(
            loaded.last_folder,
            Some(PathBuf::from(r"C:\Projects\中文目录"))
        );
        assert_eq!(loaded.ui_theme, "matcha-pudding");
        assert_eq!(loaded.font_size, 15.0);
        // Unspecified fields fall back cleanly to defaults.
        assert!(loaded.reopen_last_folder);
        assert_eq!(
            loaded.open_folder_behavior,
            OpenFolderBehavior::CurrentWindow
        );
        assert_eq!(loaded.syntax_theme, "strawberry-milk");
        assert_eq!(loaded.python_path, detect_default_python());
        assert_eq!(loaded.git_path, detect_default_git());
        assert_eq!(loaded.tab_size, 4);
        assert_eq!(loaded.run_args, "");
        assert!(loaded.load_dotenv);
        assert!(loaded.trim_trailing_whitespace);
        assert!(loaded.show_indent_guides);
        assert!(loaded.show_git_blame);
        assert!(loaded.recent_folders.is_empty());
        assert!(loaded.last_open_tabs.is_empty());
        assert_eq!(loaded.last_active_tab, None);
        assert!(!loaded.word_wrap);
        assert_eq!(loaded.window_width, 1360.0);
        assert_eq!(loaded.window_height, 860.0);
        assert_eq!(loaded.sidebar_width, 255.0);
        assert!(loaded.bottom_panel_visible);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_detect_default_python_and_git_find_real_binaries() {
        let py = detect_default_python();
        assert!(
            Path::new(&py).is_file(),
            "detect_default_python should resolve a real existing python binary, got: {py}"
        );
        assert!(
            !py.to_ascii_lowercase().contains("windowsapps"),
            "should prefer real python over WindowsApps stub, got: {py}"
        );

        let git = detect_default_git();
        assert!(
            Path::new(&git).is_file(),
            "detect_default_git should resolve a real existing git binary, got: {git}"
        );
    }

    #[test]
    fn test_legacy_bare_python_and_git_auto_upgrade() {
        let dir = unique_temp_dir("legacy_upgrade");
        fs::create_dir_all(&dir).expect("create temp dir");
        let legacy = dir.join("legacy.json");
        fs::write(
            &legacy,
            r#"{
                "python_path": "python",
                "git_path": "git"
            }"#,
        )
        .expect("write legacy json");

        let loaded = load_config_from(&legacy);
        assert_eq!(loaded.python_path, detect_default_python());
        assert_eq!(loaded.git_path, detect_default_git());
        assert!(Path::new(&loaded.python_path).is_file());
        assert!(Path::new(&loaded.git_path).is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_open_folder_behavior_labels() {
        assert_eq!(OpenFolderBehavior::CurrentWindow.label(), "当前会话");
        assert_eq!(OpenFolderBehavior::NewWindow.label(), "新会话");
        assert_eq!(OpenFolderBehavior::Ask.label(), "每次询问");
    }

    #[test]
    fn test_record_recent_folder_dedup_and_cap() {
        let mut recent = vec![
            PathBuf::from(r"F:\Work\Alpha"),
            PathBuf::from(r"F:\Work\Beta"),
            PathBuf::from(r"F:\Work\Gamma"),
        ];

        // Case-insensitive & trailing-slash deduplication moves item to front.
        record_recent_folder(&mut recent, PathBuf::from(r"f:\work\beta\"), 3);
        assert_eq!(
            recent,
            vec![
                PathBuf::from(r"f:\work\beta\"),
                PathBuf::from(r"F:\Work\Alpha"),
                PathBuf::from(r"F:\Work\Gamma"),
            ]
        );

        // Adding a 4th item caps the list at max_items = 3.
        record_recent_folder(&mut recent, PathBuf::from(r"F:\学习\中文项目"), 3);
        assert_eq!(
            recent,
            vec![
                PathBuf::from(r"F:\学习\中文项目"),
                PathBuf::from(r"f:\work\beta\"),
                PathBuf::from(r"F:\Work\Alpha"),
            ]
        );
    }
}
