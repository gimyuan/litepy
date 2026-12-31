use crate::types::{
    detect_default_git, GitBlameInfo, GitCommitInfo, GitFileEntry, GitFileStatus, GitRepoSnapshot,
    GitStashEntry, GutterDiffKind,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_UNTRACKED_PREVIEW_LINES: usize = 500;
const MAX_UNTRACKED_PREVIEW_BYTES: u64 = 256 * 1024;
const MAX_COMMIT_DIFF_LINES: usize = 3000;
const RECENT_COMMIT_LIMIT: usize = 20;

static GIT_EXECUTABLE: OnceLock<RwLock<String>> = OnceLock::new();

fn git_executable_lock() -> &'static RwLock<String> {
    GIT_EXECUTABLE.get_or_init(|| RwLock::new(detect_default_git()))
}

/// Sets the `git` executable path used by all [`GitClient`] and [`GitWorker`] operations.
/// Blank input resets to [`detect_default_git()`].
#[allow(dead_code)]
pub fn set_git_executable(path: impl Into<String>) {
    let raw = path.into();
    let trimmed = raw.trim();
    let next = if trimmed.is_empty() {
        detect_default_git()
    } else {
        trimmed.to_string()
    };
    if let Ok(mut guard) = git_executable_lock().write() {
        *guard = next;
    }
}

/// Returns the currently configured `git` executable path (falling back to [`detect_default_git()`]).
#[allow(dead_code)]
pub fn git_executable() -> String {
    if let Ok(guard) = git_executable_lock().read() {
        let trimmed = guard.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    detect_default_git()
}

#[derive(Debug)]
struct GitCommandOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

fn build_git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new(git_executable());
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<GitCommandOutput, String> {
    let exe = git_executable();
    let mut cmd = build_git_command(cwd);
    cmd.args(args);

    match cmd.output() {
        Ok(output) => Ok(GitCommandOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("未找到 Git 可执行文件：{exe}"))
        }
        Err(err) => Err(format!("Failed to execute git ({exe}): {err}")),
    }
}

fn combine_output(stdout: &str, stderr: &str) -> String {
    let out = stdout.trim();
    let err = stderr.trim();
    match (out.is_empty(), err.is_empty()) {
        (false, false) => format!("{out}\n{err}"),
        (false, true) => out.to_string(),
        (true, false) => err.to_string(),
        (true, true) => String::new(),
    }
}

/// Stateless Git command wrapper backed by the system `git` executable.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct GitClient;

#[allow(dead_code)]
impl GitClient {
    /// Inspects `dir` (or its parent if `dir` is a file) and returns a complete repository snapshot.
    pub fn snapshot(dir: &Path) -> GitRepoSnapshot {
        let target_dir = if dir.is_file() {
            dir.parent().unwrap_or(dir)
        } else {
            dir
        };

        if !target_dir.exists() {
            return GitRepoSnapshot::default();
        }

        let toplevel_out = match run_git(target_dir, &["rev-parse", "--show-toplevel"]) {
            Ok(out) => out,
            Err(err) => {
                return GitRepoSnapshot {
                    is_repo: false,
                    error: Some(err),
                    ..Default::default()
                };
            }
        };

        if !toplevel_out.success {
            return GitRepoSnapshot::default();
        }

        let root_str = toplevel_out.stdout.trim();
        if root_str.is_empty() {
            return GitRepoSnapshot::default();
        }
        let root = PathBuf::from(root_str);

        let status_out = match run_git(&root, &["status", "--porcelain=v1", "--branch", "-uall"]) {
            Ok(out) => out,
            Err(err) => {
                return GitRepoSnapshot {
                    is_repo: true,
                    root: Some(root),
                    error: Some(err),
                    ..Default::default()
                };
            }
        };

        if !status_out.success {
            let msg = combine_output(&status_out.stdout, &status_out.stderr);
            return GitRepoSnapshot {
                is_repo: true,
                root: Some(root),
                error: Some(if msg.is_empty() {
                    "git status failed".to_string()
                } else {
                    msg
                }),
                ..Default::default()
            };
        }

        let (branch, ahead, behind, entries) = parse_porcelain_status(&status_out.stdout);

        let limit_str = RECENT_COMMIT_LIMIT.to_string();
        let recent_commits = match run_git(
            &root,
            &[
                "log",
                "-n",
                &limit_str,
                "--pretty=format:%h%x1f%an%x1f%ar%x1f%s",
            ],
        ) {
            Ok(out) if out.success => parse_log_output(&out.stdout),
            // Unborn repositories (no commits yet) return a non-zero exit code for `git log`.
            _ => Vec::new(),
        };

        let (remote_name, remote_url) = Self::detect_remote(&root);
        let stashes = Self::list_stashes(&root);
        let mut branches = Self::list_branches(&root);
        if !branch.is_empty() && !branch.starts_with("HEAD") {
            if let Some(pos) = branches.iter().position(|b| b == &branch) {
                let current = branches.remove(pos);
                branches.insert(0, current);
            }
        }

        GitRepoSnapshot {
            is_repo: true,
            root: Some(root),
            branch,
            branches,
            ahead,
            behind,
            remote_name,
            remote_url,
            entries,
            recent_commits,
            stashes,
            error: None,
        }
    }

    /// Returns the unified diff for `rel_path` (staged if `staged == true`, unstaged otherwise).
    /// For untracked files when `staged == false`, generates a synthetic `+` preview diff.
    pub fn diff_file(repo_root: &Path, rel_path: &str, staged: bool) -> Result<String, String> {
        let mut args = vec!["diff"];
        if staged {
            args.push("--cached");
        }
        args.push("--");
        args.push(rel_path);

        let out = run_git(repo_root, &args)?;
        if !out.success {
            let msg = combine_output(&out.stdout, &out.stderr);
            return Err(if msg.is_empty() {
                format!("git diff failed for {rel_path}")
            } else {
                msg
            });
        }

        if !out.stdout.is_empty() || staged {
            return Ok(out.stdout);
        }

        // Unstaged diff was empty: if the file is untracked and exists on disk, synthesize a preview diff.
        let full_path = repo_root.join(rel_path);
        if full_path.is_file() && Self::is_untracked(repo_root, rel_path)? {
            return build_untracked_diff(&full_path, rel_path);
        }

        Ok(String::new())
    }

    /// Stages a single file (modified, added, untracked, or deleted).
    pub fn stage_file(repo_root: &Path, rel_path: &str) -> Result<(), String> {
        let out = run_git(repo_root, &["add", "--", rel_path])?;
        if out.success {
            Ok(())
        } else {
            Err(error_or_default(&out, &format!("Failed to stage {rel_path}")))
        }
    }

    /// Unstages a single file, handling both normal repos (`git reset HEAD --`)
    /// and unborn repos with no commits yet (`git rm --cached --`).
    pub fn unstage_file(repo_root: &Path, rel_path: &str) -> Result<(), String> {
        let has_head = Self::has_head(repo_root)?;
        let out = if has_head {
            run_git(repo_root, &["reset", "HEAD", "--", rel_path])?
        } else {
            run_git(repo_root, &["rm", "--cached", "--", rel_path])?
        };

        if out.success {
            Ok(())
        } else {
            Err(error_or_default(
                &out,
                &format!("Failed to unstage {rel_path}"),
            ))
        }
    }

    /// Stages all changes across the repository (`git add -A`).
    pub fn stage_all(repo_root: &Path) -> Result<(), String> {
        let out = run_git(repo_root, &["add", "-A"])?;
        if out.success {
            Ok(())
        } else {
            Err(error_or_default(&out, "Failed to stage all files"))
        }
    }

    /// Discards unstaged changes for `rel_path`.
    /// Removes untracked files via `git clean -f --` and restores tracked files via `git checkout --`.
    pub fn discard_file(repo_root: &Path, rel_path: &str) -> Result<(), String> {
        let out = if Self::is_untracked(repo_root, rel_path)? {
            run_git(repo_root, &["clean", "-f", "--", rel_path])?
        } else {
            run_git(repo_root, &["checkout", "--", rel_path])?
        };

        if out.success {
            Ok(())
        } else {
            Err(error_or_default(
                &out,
                &format!("Failed to discard changes in {rel_path}"),
            ))
        }
    }

    /// Creates a commit with `message`. Rejects empty or whitespace-only messages.
    pub fn commit(repo_root: &Path, message: &str) -> Result<String, String> {
        if message.trim().is_empty() {
            return Err("Commit message cannot be empty.".to_string());
        }

        let out = run_git(repo_root, &["commit", "-m", message])?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                "Committed successfully.".to_string()
            } else {
                summary
            })
        } else {
            Err(error_or_default(&out, "git commit failed"))
        }
    }

    /// Pushes commits to the configured upstream remote.
    pub fn push(repo_root: &Path) -> Result<String, String> {
        let out = run_git(repo_root, &["push"])?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                "Push completed.".to_string()
            } else {
                summary
            })
        } else {
            Err(error_or_default(&out, "git push failed"))
        }
    }

    /// Pulls changes from the configured upstream remote.
    pub fn pull(repo_root: &Path) -> Result<String, String> {
        let out = run_git(repo_root, &["pull"])?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                "Pull completed.".to_string()
            } else {
                summary
            })
        } else {
            Err(error_or_default(&out, "git pull failed"))
        }
    }

    /// Lists local Git branches (`git branch --format=%(refname:short)`), sorted alphabetically.
    pub fn list_branches(repo_root: &Path) -> Vec<String> {
        let Ok(out) = run_git(repo_root, &["branch", "--format=%(refname:short)"]) else {
            return Vec::new();
        };
        if !out.success {
            return Vec::new();
        }
        let mut branches: Vec<String> = out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        branches.sort();
        branches.dedup();
        branches
    }

    /// Switches the working tree to an existing branch (`git checkout <branch>`).
    pub fn checkout_branch(repo_root: &Path, branch: &str) -> Result<String, String> {
        let name = branch.trim();
        if name.is_empty() {
            return Err("分支名不能为空。".to_string());
        }
        if name.chars().any(char::is_whitespace) {
            return Err("分支名不能包含空白字符。".to_string());
        }

        let out = run_git(repo_root, &["checkout", name])?;
        if out.success {
            Ok(format!("已切换到分支 {name}"))
        } else {
            Err(error_or_default(&out, &format!("切换到分支 {name} 失败")))
        }
    }

    /// Creates a new branch at HEAD and checks it out (`git checkout -b <branch>`).
    pub fn create_branch(repo_root: &Path, branch: &str) -> Result<String, String> {
        let name = branch.trim();
        if name.is_empty() {
            return Err("新分支名不能为空。".to_string());
        }
        if name.chars().any(char::is_whitespace) {
            return Err("新分支名不能包含空白字符。".to_string());
        }

        let out = run_git(repo_root, &["checkout", "-b", name])?;
        if out.success {
            Ok(format!("已创建并切换到分支 {name}"))
        } else {
            Err(error_or_default(&out, &format!("创建分支 {name} 失败")))
        }
    }

    /// Lists stash entries in the repository (`stash@{0}`, `stash@{1}`, ...).
    pub fn list_stashes(repo_root: &Path) -> Vec<GitStashEntry> {
        match run_git(repo_root, &["stash", "list", "--pretty=format:%gd%x1f%gs"]) {
            Ok(out) if out.success => parse_stash_list_output(&out.stdout),
            _ => Vec::new(),
        }
    }

    /// Saves current uncommitted changes (including untracked files) to the stash list.
    pub fn stash_save(repo_root: &Path, message: Option<&str>) -> Result<String, String> {
        if !Self::has_local_changes(repo_root)? {
            return Err("当前没有可储藏的本地修改。".to_string());
        }

        let msg = message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or("LitePy 手动储藏");

        let out = run_git(repo_root, &["stash", "push", "--include-untracked", "-m", msg])?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                format!("已储藏本地修改：{msg}")
            } else {
                summary
            })
        } else {
            Err(error_or_default(&out, "git stash push failed"))
        }
    }

    /// Pops the latest stash (or the specified `stash_ref`) back into the working tree.
    pub fn stash_pop(repo_root: &Path, stash_ref: Option<&str>) -> Result<String, String> {
        let mut args = vec!["stash", "pop"];
        if let Some(reference) = stash_ref.map(str::trim).filter(|r| !r.is_empty()) {
            args.push(reference);
        }

        let out = run_git(repo_root, &args)?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                "已恢复储藏的本地修改。".to_string()
            } else {
                summary
            })
        } else {
            Err(error_or_default(&out, "git stash pop failed"))
        }
    }

    /// Drops the specified `stash_ref` from the stash list.
    pub fn stash_drop(repo_root: &Path, stash_ref: &str) -> Result<String, String> {
        let reference = stash_ref.trim();
        if reference.is_empty() {
            return Err("储藏引用不能为空。".to_string());
        }

        let out = run_git(repo_root, &["stash", "drop", reference])?;
        if out.success {
            let summary = combine_output(&out.stdout, &out.stderr);
            Ok(if summary.is_empty() {
                format!("已删除储藏 {reference}。")
            } else {
                summary
            })
        } else {
            Err(error_or_default(
                &out,
                &format!("git stash drop {reference} failed"),
            ))
        }
    }

    /// Pulls remote updates while preserving local uncommitted changes via auto-stash.
    pub fn pull_keep_local(repo_root: &Path) -> Result<String, String> {
        if !Self::has_local_changes(repo_root)? {
            return Self::pull(repo_root);
        }

        let before = Self::list_stashes(repo_root).len();
        let stash_out = run_git(
            repo_root,
            &[
                "stash",
                "push",
                "--include-untracked",
                "-m",
                "litepy-autostash",
            ],
        )?;
        if !stash_out.success {
            return Err(error_or_default(
                &stash_out,
                "安全拉取前自动储藏本地修改失败。",
            ));
        }

        let stashed = Self::list_stashes(repo_root).len() > before;

        let pull_out = run_git(repo_root, &["pull"])?;
        if !pull_out.success {
            let pull_err = error_or_default(&pull_out, "git pull failed");
            if stashed {
                let pop_out = run_git(repo_root, &["stash", "pop"])?;
                if !pop_out.success {
                    let pop_err = error_or_default(&pop_out, "git stash pop failed");
                    return Err(format!(
                        "拉取远端失败：{pull_err}（自动恢复本地储藏时也发生异常：{pop_err}，改动仍保留在储藏列表中）"
                    ));
                }
            }
            return Err(format!(
                "拉取远端失败（已还原你的本地修改）：{pull_err}"
            ));
        }

        if stashed {
            let pop_out = run_git(repo_root, &["stash", "pop"])?;
            if !pop_out.success {
                return Err(
                    "已拉取远端代码，但恢复本地修改时发生冲突（原改动仍安全保存在储藏列表中，请解决冲突）。"
                        .to_string(),
                );
            }
            let pull_summary = combine_output(&pull_out.stdout, &pull_out.stderr);
            let short = pull_summary
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            return Ok(match short {
                Some(line) => format!("已安全拉取远端代码，并保留了你的本地修改。（{line}）"),
                None => "已安全拉取远端代码，并保留了你的本地修改。".to_string(),
            });
        }

        let summary = combine_output(&pull_out.stdout, &pull_out.stderr);
        Ok(if summary.is_empty() {
            "Pull completed.".to_string()
        } else {
            summary
        })
    }

    /// Shows a commit's summary and unified patch (`git show --stat --patch --no-color <hash>`),
    /// capped cleanly at [`MAX_COMMIT_DIFF_LINES`] lines.
    pub fn show_commit(repo_root: &Path, hash: &str) -> Result<String, String> {
        let rev = hash.trim();
        if rev.is_empty() {
            return Err("提交哈希不能为空。".to_string());
        }
        if rev.starts_with('-') || rev.chars().any(char::is_whitespace) {
            return Err("无效的提交哈希。".to_string());
        }

        let out = run_git(repo_root, &["show", "--stat", "--patch", "--no-color", rev])?;
        if !out.success {
            return Err(error_or_default(&out, &format!("获取提交 {rev} 变更失败")));
        }

        let mut capped = String::new();
        let mut truncated = false;
        for (line_count, raw_line) in out.stdout.lines().enumerate() {
            if line_count >= MAX_COMMIT_DIFF_LINES {
                truncated = true;
                break;
            }
            capped.push_str(raw_line.strip_suffix('\r').unwrap_or(raw_line));
            capped.push('\n');
        }
        if truncated {
            capped.push_str(&format!(
                "\\ ... (提交差异过大，已截断至前 {MAX_COMMIT_DIFF_LINES} 行)\n"
            ));
        }

        Ok(capped)
    }

    /// Resolves a merge/stash conflict for `rel_path` by choosing `--ours` (local) or `--theirs` (remote)
    /// and staging the resolved file (`git add -- <rel_path>`).
    pub fn resolve_conflict(
        repo_root: &Path,
        rel_path: &str,
        use_ours: bool,
    ) -> Result<String, String> {
        let path = rel_path.trim();
        if path.is_empty() {
            return Err("冲突文件路径不能为空。".to_string());
        }

        let side_flag = if use_ours { "--ours" } else { "--theirs" };
        let checkout_out = run_git(repo_root, &["checkout", side_flag, "--", path])?;
        if !checkout_out.success {
            return Err(error_or_default(
                &checkout_out,
                &format!("采用{}版本失败: {path}", if use_ours { "本地" } else { "远端" }),
            ));
        }

        let add_out = run_git(repo_root, &["add", "--", path])?;
        if !add_out.success {
            return Err(error_or_default(
                &add_out,
                &format!("标记冲突已解决失败: {path}"),
            ));
        }

        Ok(format!(
            "已采用{}版本并标记解决: {}",
            if use_ours { "本地" } else { "远端" },
            path
        ))
    }

    /// Computes per-line Git gutter diff indicators (`Added` / `Modified` / `Deleted`)
    /// relative to `HEAD` for `rel_path` via `git diff -U0 --no-color HEAD -- <rel_path>`.
    /// Gracefully returns an empty map for unborn repositories, untracked files, or errors.
    pub fn file_gutter_diff(repo_root: &Path, rel_path: &str) -> BTreeMap<usize, GutterDiffKind> {
        let rel = rel_path.trim();
        if rel.is_empty() {
            return BTreeMap::new();
        }
        let Ok(has_head) = Self::has_head(repo_root) else {
            return BTreeMap::new();
        };
        if !has_head {
            return BTreeMap::new();
        }
        let Ok(out) = run_git(repo_root, &["diff", "-U0", "--no-color", "HEAD", "--", rel]) else {
            return BTreeMap::new();
        };
        if !out.success || out.stdout.is_empty() {
            return BTreeMap::new();
        }
        parse_gutter_diff_hunks(&out.stdout)
    }

    /// Queries line-level Git blame (`git blame -L N,N --porcelain -- <rel_path>`)
    /// for `line_1based`. Returns `None` quietly on untracked files, unborn repos, or out-of-range lines.
    pub fn blame_line(
        repo_root: &Path,
        rel_path: &str,
        line_1based: usize,
    ) -> Option<GitBlameInfo> {
        let rel = rel_path.trim();
        if rel.is_empty() || line_1based == 0 {
            return None;
        }
        if !Self::has_head(repo_root).ok()? {
            return None;
        }
        let range = format!("{line_1based},{line_1based}");
        let out = run_git(repo_root, &["blame", "-L", &range, "--porcelain", "--", rel]).ok()?;
        if !out.success || out.stdout.trim().is_empty() {
            return None;
        }
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        parse_blame_porcelain(&out.stdout, now_unix)
    }

    /// Updates an existing remote URL (`git remote set-url`) or adds the remote (`git remote add`).
    pub fn set_remote_url(
        repo_root: &Path,
        remote_name: &str,
        new_url: &str,
    ) -> Result<String, String> {
        let url = new_url.trim();
        if url.is_empty() {
            return Err("远端地址不能为空。".to_string());
        }

        let remote = {
            let trimmed = remote_name.trim();
            if trimmed.is_empty() {
                "origin"
            } else {
                trimmed
            }
        };

        let exists = matches!(
            run_git(repo_root, &["remote", "get-url", remote]),
            Ok(out) if out.success
        );

        let (args, success_msg, err_fallback) = if exists {
            (
                ["remote", "set-url", remote, url],
                format!("已更新远端 {remote} 地址"),
                format!("更新远端 {remote} 地址失败"),
            )
        } else {
            (
                ["remote", "add", remote, url],
                format!("已添加远端 {remote} 地址"),
                format!("添加远端 {remote} 地址失败"),
            )
        };

        let out = run_git(repo_root, &args)?;
        if out.success {
            Ok(success_msg)
        } else {
            Err(error_or_default(&out, &err_fallback))
        }
    }

    fn detect_remote(repo_root: &Path) -> (String, String) {
        if let Ok(out) = run_git(repo_root, &["remote", "get-url", "origin"]) {
            if out.success {
                let url = out.stdout.trim();
                if !url.is_empty() {
                    return ("origin".to_string(), url.to_string());
                }
            }
        }

        if let Ok(list_out) = run_git(repo_root, &["remote"]) {
            if list_out.success {
                if let Some(first_remote) = list_out
                    .stdout
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                {
                    if let Ok(url_out) = run_git(repo_root, &["remote", "get-url", first_remote]) {
                        if url_out.success {
                            return (first_remote.to_string(), url_out.stdout.trim().to_string());
                        }
                    }
                    return (first_remote.to_string(), String::new());
                }
            }
        }

        ("origin".to_string(), String::new())
    }

    fn has_local_changes(repo_root: &Path) -> Result<bool, String> {
        let out = run_git(repo_root, &["status", "--porcelain=v1", "-uall"])?;
        if !out.success {
            return Err(error_or_default(&out, "git status failed"));
        }
        Ok(out.stdout.lines().any(|line| !line.trim().is_empty()))
    }

    fn has_head(repo_root: &Path) -> Result<bool, String> {
        let out = run_git(repo_root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
        Ok(out.success)
    }

    fn is_untracked(repo_root: &Path, rel_path: &str) -> Result<bool, String> {
        let out = run_git(
            repo_root,
            &["status", "--porcelain=v1", "-uall", "--", rel_path],
        )?;
        if !out.success {
            return Ok(false);
        }
        Ok(out
            .stdout
            .lines()
            .any(|line| line.strip_suffix('\r').unwrap_or(line).starts_with("?? ")))
    }
}

fn error_or_default(out: &GitCommandOutput, fallback: &str) -> String {
    let combined = combine_output(&out.stdout, &out.stderr);
    if combined.is_empty() {
        fallback.to_string()
    } else {
        combined
    }
}

/// Result emitted by [`GitWorker`] background operations.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum GitTaskResult {
    Snapshot(GitRepoSnapshot),
    Diff {
        path: String,
        staged: bool,
        result: Result<String, String>,
    },
    Action {
        action: String,
        result: Result<String, String>,
    },
    GutterDiff {
        path: PathBuf,
        marks: BTreeMap<usize, GutterDiffKind>,
    },
    BlameLine {
        path: PathBuf,
        line: usize,
        info: Option<GitBlameInfo>,
    },
}

struct InFlightGuard(Arc<AtomicUsize>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Non-blocking channel-backed runner for executing Git operations off the UI thread.
#[allow(dead_code)]
pub struct GitWorker {
    tx: mpsc::Sender<GitTaskResult>,
    rx: mpsc::Receiver<GitTaskResult>,
    in_flight: Arc<AtomicUsize>,
}

#[allow(dead_code)]
impl Default for GitWorker {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl GitWorker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Returns `true` if one or more background Git tasks are currently running.
    pub fn is_busy(&self) -> bool {
        self.in_flight.load(Ordering::Acquire) > 0
    }

    /// Drains all completed background results without blocking.
    pub fn poll_results(&self) -> Vec<GitTaskResult> {
        let mut results = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            results.push(item);
        }
        results
    }

    pub fn request_snapshot(&self, dir: PathBuf) {
        self.spawn_task(move |tx| {
            let snap = GitClient::snapshot(&dir);
            let _ = tx.send(GitTaskResult::Snapshot(snap));
        });
    }

    pub fn request_diff(&self, repo_root: PathBuf, rel_path: String, staged: bool) {
        self.spawn_task(move |tx| {
            let result = GitClient::diff_file(&repo_root, &rel_path, staged);
            let _ = tx.send(GitTaskResult::Diff {
                path: rel_path,
                staged,
                result,
            });
        });
    }

    pub fn request_stage_file(&self, repo_root: PathBuf, rel_path: String) {
        self.spawn_mutating_action("stage", repo_root, move |root| {
            GitClient::stage_file(root, &rel_path).map(|()| format!("Staged {rel_path}"))
        });
    }

    pub fn request_unstage_file(&self, repo_root: PathBuf, rel_path: String) {
        self.spawn_mutating_action("unstage", repo_root, move |root| {
            GitClient::unstage_file(root, &rel_path).map(|()| format!("Unstaged {rel_path}"))
        });
    }

    pub fn request_stage_all(&self, repo_root: PathBuf) {
        self.spawn_mutating_action("stage_all", repo_root, |root| {
            GitClient::stage_all(root).map(|()| "Staged all changes.".to_string())
        });
    }

    pub fn request_discard_file(&self, repo_root: PathBuf, rel_path: String) {
        self.spawn_mutating_action("discard", repo_root, move |root| {
            GitClient::discard_file(root, &rel_path).map(|()| format!("Discarded {rel_path}"))
        });
    }

    pub fn request_commit(&self, repo_root: PathBuf, message: String) {
        self.spawn_mutating_action("commit", repo_root, move |root| {
            GitClient::commit(root, &message)
        });
    }

    pub fn request_push(&self, repo_root: PathBuf) {
        self.spawn_mutating_action("push", repo_root, GitClient::push);
    }

    pub fn request_pull(&self, repo_root: PathBuf) {
        self.spawn_mutating_action("pull", repo_root, GitClient::pull);
    }

    pub fn request_pull_keep_local(&self, repo_root: PathBuf) {
        self.spawn_mutating_action("pull_keep_local", repo_root, GitClient::pull_keep_local);
    }

    pub fn request_stash_save(&self, repo_root: PathBuf, message: Option<String>) {
        self.spawn_mutating_action("stash_save", repo_root, move |root| {
            GitClient::stash_save(root, message.as_deref())
        });
    }

    pub fn request_stash_pop(&self, repo_root: PathBuf, stash_ref: Option<String>) {
        self.spawn_mutating_action("stash_pop", repo_root, move |root| {
            GitClient::stash_pop(root, stash_ref.as_deref())
        });
    }

    pub fn request_stash_drop(&self, repo_root: PathBuf, stash_ref: String) {
        self.spawn_mutating_action("stash_drop", repo_root, move |root| {
            GitClient::stash_drop(root, &stash_ref)
        });
    }

    pub fn request_set_remote_url(&self, repo_root: PathBuf, remote_name: String, new_url: String) {
        self.spawn_mutating_action("set_remote_url", repo_root, move |root| {
            GitClient::set_remote_url(root, &remote_name, &new_url)
        });
    }

    pub fn request_checkout_branch(&self, repo_root: PathBuf, branch: String) {
        self.spawn_mutating_action("checkout_branch", repo_root, move |root| {
            GitClient::checkout_branch(root, &branch)
        });
    }

    pub fn request_create_branch(&self, repo_root: PathBuf, branch: String) {
        self.spawn_mutating_action("create_branch", repo_root, move |root| {
            GitClient::create_branch(root, &branch)
        });
    }

    pub fn request_commit_diff(&self, repo_root: PathBuf, hash: String) {
        self.spawn_task(move |tx| {
            let result = GitClient::show_commit(&repo_root, &hash);
            let _ = tx.send(GitTaskResult::Diff {
                path: format!("commit:{hash}"),
                staged: false,
                result,
            });
        });
    }

    pub fn request_resolve_conflict(&self, repo_root: PathBuf, rel_path: String, use_ours: bool) {
        self.spawn_mutating_action("resolve_conflict", repo_root, move |root| {
            GitClient::resolve_conflict(root, &rel_path, use_ours)
        });
    }

    pub fn request_gutter_diff(&self, repo_root: PathBuf, full_path: PathBuf) {
        self.spawn_task(move |tx| {
            let marks = relative_git_path(&repo_root, &full_path)
                .map(|rel| GitClient::file_gutter_diff(&repo_root, &rel))
                .unwrap_or_default();
            let _ = tx.send(GitTaskResult::GutterDiff {
                path: full_path,
                marks,
            });
        });
    }

    pub fn request_blame_line(&self, repo_root: PathBuf, full_path: PathBuf, line: usize) {
        self.spawn_task(move |tx| {
            let info = relative_git_path(&repo_root, &full_path)
                .and_then(|rel| GitClient::blame_line(&repo_root, &rel, line));
            let _ = tx.send(GitTaskResult::BlameLine {
                path: full_path,
                line,
                info,
            });
        });
    }

    fn spawn_mutating_action<F>(&self, action_name: &'static str, repo_root: PathBuf, op: F)
    where
        F: FnOnce(&Path) -> Result<String, String> + Send + 'static,
    {
        self.spawn_task(move |tx| {
            let result = op(&repo_root);
            let _ = tx.send(GitTaskResult::Action {
                action: action_name.to_string(),
                result,
            });
            let snap = GitClient::snapshot(&repo_root);
            let _ = tx.send(GitTaskResult::Snapshot(snap));
        });
    }

    fn spawn_task<F>(&self, task: F)
    where
        F: FnOnce(&mpsc::Sender<GitTaskResult>) + Send + 'static,
    {
        let tx = self.tx.clone();
        let counter = Arc::clone(&self.in_flight);
        counter.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let _guard = InFlightGuard(counter);
            task(&tx);
        });
    }
}

/// Parses `git blame -L N,N --porcelain` output into [`GitBlameInfo`].
pub fn parse_blame_porcelain(output: &str, now_unix_secs: i64) -> Option<GitBlameInfo> {
    let mut lines = output.lines();
    let first_line = lines.next()?;
    let first_line = first_line.strip_suffix('\r').unwrap_or(first_line);
    let full_hash = first_line.split_whitespace().next()?;
    if full_hash.len() < 7 || !full_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    let short_hash = full_hash[..7].to_string();
    if full_hash.starts_with("00000000") {
        return Some(GitBlameInfo {
            hash: short_hash,
            author: "未提交的修改".to_string(),
            relative_time: "刚刚".to_string(),
            summary: "尚未提交的本地改动".to_string(),
            is_uncommitted: true,
        });
    }

    let mut author = String::new();
    let mut author_time: Option<i64> = None;
    let mut summary = String::new();

    for raw_line in lines {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with('\t') {
            break;
        }
        if let Some(rest) = line.strip_prefix("author ") {
            author = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("author-time ") {
            author_time = rest.trim().parse::<i64>().ok();
        } else if let Some(rest) = line.strip_prefix("summary ") {
            summary = rest.trim().to_string();
        }
    }

    if author.is_empty() {
        author = "未知作者".to_string();
    }
    let relative_time = author_time
        .map(|ts| format_relative_time_zh(now_unix_secs.saturating_sub(ts)))
        .unwrap_or_else(|| "刚刚".to_string());

    Some(GitBlameInfo {
        hash: short_hash,
        author,
        relative_time,
        summary,
        is_uncommitted: false,
    })
}

fn format_relative_time_zh(diff_secs: i64) -> String {
    if diff_secs < 60 {
        return "刚刚".to_string();
    }
    let mins = diff_secs / 60;
    if mins < 60 {
        return format!("{mins} 分钟前");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours} 小时前");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days} 天前");
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months} 个月前");
    }
    let years = days / 365;
    format!("{} 年前", years.max(1))
}

/// Parses unified diff hunk headers (`@@ -old_start[,old_count] +new_start[,new_count] @@`)
/// into 1-based line-number gutter marks.
pub fn parse_gutter_diff_hunks(diff_text: &str) -> BTreeMap<usize, GutterDiffKind> {
    let mut marks = BTreeMap::new();

    for raw_line in diff_text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let Some(rest) = line.strip_prefix("@@ ") else {
            continue;
        };
        let Some(header_end) = rest.find(" @@") else {
            continue;
        };
        let header = &rest[..header_end];
        let mut parts = header.split_whitespace();
        let Some(old_part) = parts.next() else {
            continue;
        };
        let Some(new_part) = parts.next() else {
            continue;
        };
        let Some(old_spec) = old_part.strip_prefix('-') else {
            continue;
        };
        let Some(new_spec) = new_part.strip_prefix('+') else {
            continue;
        };

        let Some((_, old_count)) = parse_hunk_range(old_spec) else {
            continue;
        };
        let Some((new_start, new_count)) = parse_hunk_range(new_spec) else {
            continue;
        };

        if old_count == 0 && new_count > 0 {
            for line_no in new_start..(new_start + new_count) {
                if line_no > 0 {
                    marks.insert(line_no, GutterDiffKind::Added);
                }
            }
        } else if new_count == 0 && old_count > 0 {
            let anchor = new_start.max(1);
            marks.entry(anchor).or_insert(GutterDiffKind::Deleted);
        } else if old_count > 0 && new_count > 0 {
            for line_no in new_start..(new_start + new_count) {
                if line_no > 0 {
                    marks.insert(line_no, GutterDiffKind::Modified);
                }
            }
        }
    }

    marks
}

fn parse_hunk_range(spec: &str) -> Option<(usize, usize)> {
    match spec.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((spec.parse().ok()?, 1)),
    }
}

fn relative_git_path(repo_root: &Path, full_path: &Path) -> Option<String> {
    let norm_root = normalize_path_for_git(repo_root);
    let norm_file = normalize_path_for_git(full_path);

    if let Ok(rel) = norm_file.strip_prefix(&norm_root) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            return Some(rel_str);
        }
    }

    #[cfg(windows)]
    {
        let root_str = norm_root
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        let file_str = norm_file.to_string_lossy().replace('\\', "/");
        let root_lower = root_str.to_ascii_lowercase();
        let file_lower = file_str.to_ascii_lowercase();
        if file_lower.starts_with(&root_lower) {
            let tail = &file_str[root_str.len()..];
            if let Some(stripped) = tail.strip_prefix('/') {
                if !stripped.is_empty() {
                    return Some(stripped.to_string());
                }
            }
        }
    }

    None
}

fn normalize_path_for_git(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        let raw = canonical.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    canonical
}

fn parse_porcelain_status(output: &str) -> (String, usize, usize, Vec<GitFileEntry>) {
    let mut branch = String::new();
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut entries = Vec::new();

    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix("## ") {
            let (b, a, bh) = parse_branch_header(header);
            branch = b;
            ahead = a;
            behind = bh;
            continue;
        }
        if let Some(entry) = parse_status_line(line) {
            entries.push(entry);
        }
    }

    if branch.is_empty() {
        branch = "HEAD".to_string();
    }

    (branch, ahead, behind, entries)
}

fn parse_branch_header(header: &str) -> (String, usize, usize) {
    if let Some(rest) = header
        .strip_prefix("No commits yet on ")
        .or_else(|| header.strip_prefix("Initial commit on "))
    {
        return (rest.trim().to_string(), 0, 0);
    }

    if header.starts_with("HEAD (no branch)") {
        return ("HEAD (detached)".to_string(), 0, 0);
    }

    let mut ahead = 0usize;
    let mut behind = 0usize;

    let (branch_part, rest_opt) = match header.find("...") {
        Some(idx) => (&header[..idx], Some(&header[idx + 3..])),
        None => (header, None),
    };

    if let Some(rest) = rest_opt {
        if let (Some(open), Some(close)) = (rest.find('['), rest.rfind(']')) {
            if close > open {
                let inside = &rest[open + 1..close];
                for part in inside.split(',') {
                    let trimmed = part.trim();
                    if let Some(num) = trimmed.strip_prefix("ahead ") {
                        if let Ok(n) = num.trim().parse::<usize>() {
                            ahead = n;
                        }
                    } else if let Some(num) = trimmed.strip_prefix("behind ") {
                        if let Ok(n) = num.trim().parse::<usize>() {
                            behind = n;
                        }
                    }
                }
            }
        }
    }

    (branch_part.trim().to_string(), ahead, behind)
}

fn parse_status_line(line: &str) -> Option<GitFileEntry> {
    let bytes = line.as_bytes();
    if bytes.len() < 4 || bytes[2] != b' ' {
        return None;
    }

    let x = bytes[0] as char;
    let y = bytes[1] as char;
    let raw_path = &line[3..];

    if x == '!' && y == '!' {
        return None;
    }

    let (index_status, worktree_status) = if x == '?' && y == '?' {
        (None, Some(GitFileStatus::Untracked))
    } else if matches!(
        (x, y),
        ('D', 'D')
            | ('A', 'U')
            | ('U', 'D')
            | ('U', 'A')
            | ('D', 'U')
            | ('A', 'A')
            | ('U', 'U')
    ) {
        (
            Some(GitFileStatus::Conflicted),
            Some(GitFileStatus::Conflicted),
        )
    } else {
        (map_status_char(x), map_status_char(y))
    };

    if index_status.is_none() && worktree_status.is_none() {
        return None;
    }

    let is_rename_or_copy = matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C');
    let path = if is_rename_or_copy {
        unquote_git_path(extract_rename_target(raw_path))
    } else {
        unquote_git_path(raw_path)
    };

    Some(GitFileEntry {
        path,
        index_status,
        worktree_status,
    })
}

fn map_status_char(c: char) -> Option<GitFileStatus> {
    match c {
        ' ' => None,
        'M' | 'T' => Some(GitFileStatus::Modified),
        'A' => Some(GitFileStatus::Added),
        'D' => Some(GitFileStatus::Deleted),
        'R' | 'C' => Some(GitFileStatus::Renamed),
        'U' => Some(GitFileStatus::Conflicted),
        '?' => Some(GitFileStatus::Untracked),
        _ => None,
    }
}

fn extract_rename_target(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_quotes {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quotes = true;
            i += 1;
            continue;
        }
        if b == b' ' && raw[i..].starts_with(" -> ") {
            return &raw[i + 4..];
        }
        i += 1;
    }

    raw
}

fn unquote_git_path(raw: &str) -> String {
    if !(raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2) {
        return raw.to_string();
    }

    let bytes = &raw.as_bytes()[1..raw.len() - 1];
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'\\' => out.push(b'\\'),
                b'"' => out.push(b'"'),
                b'a' => out.push(0x07),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0C),
                b'v' => out.push(0x0B),
                b'0'..=b'7' => {
                    let mut val = (bytes[i] - b'0') as u16;
                    let mut digits = 1;
                    while digits < 3 && i + 1 < bytes.len() && (b'0'..=b'7').contains(&bytes[i + 1])
                    {
                        i += 1;
                        val = val * 8 + (bytes[i] - b'0') as u16;
                        digits += 1;
                    }
                    out.push((val & 0xFF) as u8);
                }
                other => out.push(other),
            }
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }

    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn parse_log_output(output: &str) -> Vec<GitCommitInfo> {
    let mut commits = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\x1f');
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(author) = parts.next() else {
            continue;
        };
        let Some(date) = parts.next() else {
            continue;
        };
        let message = parts.next().unwrap_or("");

        commits.push(GitCommitInfo {
            hash: hash.to_string(),
            author: author.to_string(),
            date: date.to_string(),
            message: message.to_string(),
        });
    }
    commits
}

fn parse_stash_list_output(output: &str) -> Vec<GitStashEntry> {
    let mut stashes = Vec::new();
    for (idx, raw_line) in output.lines().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, '\x1f');
        let Some(reference) = parts.next() else {
            continue;
        };
        let message = parts.next().unwrap_or("");
        stashes.push(GitStashEntry {
            index: idx,
            reference: reference.trim().to_string(),
            message: message.trim().to_string(),
        });
    }
    stashes
}

fn build_untracked_diff(full_path: &Path, rel_path: &str) -> Result<String, String> {
    let meta = std::fs::metadata(full_path)
        .map_err(|e| format!("Failed to inspect untracked file {rel_path}: {e}"))?;
    let total_size = meta.len();

    let file = File::open(full_path)
        .map_err(|e| format!("Failed to open untracked file {rel_path}: {e}"))?;
    let mut buf = Vec::new();
    file.take(MAX_UNTRACKED_PREVIEW_BYTES)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read untracked file {rel_path}: {e}"))?;

    let mut diff = format!(
        "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\n"
    );

    if buf.is_empty() {
        diff.push_str("--- /dev/null\n");
        diff.push_str(&format!("+++ b/{rel_path}\n"));
        diff.push_str("\\ (empty untracked file)\n");
        return Ok(diff);
    }

    let sample_len = buf.len().min(8192);
    if buf[..sample_len].contains(&0) {
        diff.push_str(&format!(
            "Binary file {rel_path} (untracked, {total_size} bytes)\n"
        ));
        return Ok(diff);
    }

    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = Vec::new();
    let mut truncated_lines = false;
    for (idx, line) in text.lines().enumerate() {
        if idx >= MAX_UNTRACKED_PREVIEW_LINES {
            truncated_lines = true;
            break;
        }
        lines.push(line.strip_suffix('\r').unwrap_or(line));
    }

    let byte_truncated = total_size > MAX_UNTRACKED_PREVIEW_BYTES;
    diff.push_str("--- /dev/null\n");
    diff.push_str(&format!("+++ b/{rel_path}\n"));
    diff.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    for line in &lines {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }

    if truncated_lines || byte_truncated {
        diff.push_str(&format!(
            "\\ ... (preview truncated at {} lines / {} bytes)\n",
            lines.len(),
            buf.len()
        ));
    }

    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "litepy_git_test_{}_{}_{}",
                prefix,
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_parse_branch_headers() {
        assert_eq!(
            parse_branch_header("No commits yet on main"),
            ("main".to_string(), 0, 0)
        );
        assert_eq!(
            parse_branch_header("Initial commit on master"),
            ("master".to_string(), 0, 0)
        );
        assert_eq!(
            parse_branch_header("HEAD (no branch)"),
            ("HEAD (detached)".to_string(), 0, 0)
        );
        assert_eq!(
            parse_branch_header("main...origin/main [ahead 3, behind 2]"),
            ("main".to_string(), 3, 2)
        );
        assert_eq!(
            parse_branch_header("dev...origin/dev [ahead 5]"),
            ("dev".to_string(), 5, 0)
        );
        assert_eq!(
            parse_branch_header("release...origin/release [behind 1]"),
            ("release".to_string(), 0, 1)
        );
        assert_eq!(
            parse_branch_header("feature/中文分支...origin/feature/中文分支 [gone]"),
            ("feature/中文分支".to_string(), 0, 0)
        );
    }

    #[test]
    fn test_parse_porcelain_status_chinese_spaces_renames_and_conflicts() {
        let sample = [
            "## main...origin/main [ahead 2, behind 1]",
            " M src/main.rs",
            "M  src/my file.rs",
            "AM 中文目录/测试 脚本.py",
            "D  removed.txt",
            "?? 新增文档/说明.md",
            "R  old name.py -> new name.py",
            "R  \"old -> 1.py\" -> \"中文 -> 2.py\"",
            "UU conflict.rs",
            "!! ignored.log",
        ]
        .join("\r\n");

        let (branch, ahead, behind, entries) = parse_porcelain_status(&sample);
        assert_eq!(branch, "main");
        assert_eq!(ahead, 2);
        assert_eq!(behind, 1);
        assert_eq!(entries.len(), 8);

        assert_eq!(
            entries[0],
            GitFileEntry {
                path: "src/main.rs".to_string(),
                index_status: None,
                worktree_status: Some(GitFileStatus::Modified),
            }
        );
        assert_eq!(
            entries[1],
            GitFileEntry {
                path: "src/my file.rs".to_string(),
                index_status: Some(GitFileStatus::Modified),
                worktree_status: None,
            }
        );
        assert_eq!(
            entries[2],
            GitFileEntry {
                path: "中文目录/测试 脚本.py".to_string(),
                index_status: Some(GitFileStatus::Added),
                worktree_status: Some(GitFileStatus::Modified),
            }
        );
        assert_eq!(
            entries[3],
            GitFileEntry {
                path: "removed.txt".to_string(),
                index_status: Some(GitFileStatus::Deleted),
                worktree_status: None,
            }
        );
        assert_eq!(
            entries[4],
            GitFileEntry {
                path: "新增文档/说明.md".to_string(),
                index_status: None,
                worktree_status: Some(GitFileStatus::Untracked),
            }
        );
        assert_eq!(
            entries[5],
            GitFileEntry {
                path: "new name.py".to_string(),
                index_status: Some(GitFileStatus::Renamed),
                worktree_status: None,
            }
        );
        assert_eq!(
            entries[6],
            GitFileEntry {
                path: "中文 -> 2.py".to_string(),
                index_status: Some(GitFileStatus::Renamed),
                worktree_status: None,
            }
        );
        assert_eq!(
            entries[7],
            GitFileEntry {
                path: "conflict.rs".to_string(),
                index_status: Some(GitFileStatus::Conflicted),
                worktree_status: Some(GitFileStatus::Conflicted),
            }
        );
    }

    #[test]
    fn test_unquote_git_path_octal_and_escapes() {
        assert_eq!(unquote_git_path("plain/path.rs"), "plain/path.rs");
        assert_eq!(
            unquote_git_path("\"dir/\\\"quoted\\\" \\\\ file.txt\""),
            "dir/\"quoted\" \\ file.txt"
        );
        // UTF-8 octal for "中文.py": 中 = \344\270\255, 文 = \346\226\207
        assert_eq!(
            unquote_git_path("\"\\344\\270\\255\\346\\226\\207.py\""),
            "中文.py"
        );
    }

    #[test]
    fn test_parse_log_output() {
        let log = "a1b2c3d\x1fAlice\x1f2 hours ago\x1fFix parser bug\n\
                   e4f5g6h\x1f张三\x1f3 days ago\x1f初始化项目\n";
        let commits = parse_log_output(log);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].hash, "a1b2c3d");
        assert_eq!(commits[0].author, "Alice");
        assert_eq!(commits[0].date, "2 hours ago");
        assert_eq!(commits[0].message, "Fix parser bug");
        assert_eq!(commits[1].author, "张三");
        assert_eq!(commits[1].message, "初始化项目");
    }

    #[test]
    fn test_build_untracked_diff_truncation_and_binary() {
        let dir = TempDirGuard::new("untracked_diff");

        // Large text file (>500 lines)
        let long_path = dir.path().join("long.txt");
        let content: String = (1..=600).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&long_path, content).unwrap();
        let diff = build_untracked_diff(&long_path, "long.txt").unwrap();
        assert!(diff.contains("@@ -0,0 +1,500 @@"));
        assert!(diff.contains("+line 1\n"));
        assert!(diff.contains("+line 500\n"));
        assert!(!diff.contains("+line 501\n"));
        assert!(diff.contains("preview truncated"));

        // Binary file
        let bin_path = dir.path().join("data.bin");
        std::fs::write(&bin_path, [0u8, 1, 2, 3, 255]).unwrap();
        let bin_diff = build_untracked_diff(&bin_path, "data.bin").unwrap();
        assert!(bin_diff.contains("Binary file data.bin"));
    }

    #[test]
    fn test_snapshot_non_repo() {
        let dir = TempDirGuard::new("non_repo");
        let snap = GitClient::snapshot(dir.path());
        assert!(!snap.is_repo);
        assert!(snap.root.is_none());
        assert!(snap.entries.is_empty());
        assert!(snap.recent_commits.is_empty());
        assert!(snap.error.is_none());
    }

    #[test]
    fn test_end_to_end_git_workflow() {
        let dir = TempDirGuard::new("e2e");
        let repo = dir.path();

        assert!(run_git(repo, &["init"]).unwrap().success);
        assert!(run_git(repo, &["config", "user.name", "LitePy Tester"])
            .unwrap()
            .success);
        assert!(
            run_git(repo, &["config", "user.email", "tester@litepy.local"])
                .unwrap()
                .success
        );
        assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
            .unwrap()
            .success);
        assert!(run_git(repo, &["config", "core.autocrlf", "false"])
            .unwrap()
            .success);

        // Unborn snapshot
        let snap0 = GitClient::snapshot(repo);
        assert!(snap0.is_repo);
        assert!(snap0.root.is_some());
        assert!(snap0.recent_commits.is_empty());
        assert!(snap0.error.is_none());

        // Create ASCII and Chinese-named files
        let hello = repo.join("hello.py");
        std::fs::write(&hello, "print('hello')\nx = 42\n").unwrap();
        let cn_dir = repo.join("中文目录");
        std::fs::create_dir_all(&cn_dir).unwrap();
        let cn_file = cn_dir.join("测试 文件.py");
        std::fs::write(&cn_file, "# 中文注释\nprint('你好')\n").unwrap();

        let snap1 = GitClient::snapshot(repo);
        assert!(snap1
            .entries
            .iter()
            .any(|e| e.path == "hello.py" && e.worktree_status == Some(GitFileStatus::Untracked)));
        assert!(snap1.entries.iter().any(|e| {
            e.path == "中文目录/测试 文件.py"
                && e.worktree_status == Some(GitFileStatus::Untracked)
        }));

        // Synthetic diff for untracked file
        let untracked_diff = GitClient::diff_file(repo, "hello.py", false).unwrap();
        assert!(untracked_diff.contains("+print('hello')"));
        assert!(untracked_diff.contains("+x = 42"));

        // Stage & inspect staged diff on unborn repo
        GitClient::stage_file(repo, "hello.py").unwrap();
        let staged_diff = GitClient::diff_file(repo, "hello.py", true).unwrap();
        assert!(staged_diff.contains("+print('hello')"));

        // Unstage on unborn repo (exercises `git rm --cached`)
        GitClient::unstage_file(repo, "hello.py").unwrap();
        let snap_unstaged = GitClient::snapshot(repo);
        assert!(snap_unstaged.entries.iter().any(|e| {
            e.path == "hello.py"
                && e.index_status.is_none()
                && e.worktree_status == Some(GitFileStatus::Untracked)
        }));

        // Stage all & reject empty commit message
        GitClient::stage_all(repo).unwrap();
        assert!(GitClient::commit(repo, "   \n\t ").is_err());

        // Commit successfully
        let commit_msg = "Initial commit: 添加示例脚本";
        let commit_out = GitClient::commit(repo, commit_msg).unwrap();
        assert!(!commit_out.is_empty());

        let snap2 = GitClient::snapshot(repo);
        assert!(snap2.entries.is_empty());
        assert_eq!(snap2.recent_commits.len(), 1);
        assert_eq!(snap2.recent_commits[0].message, commit_msg);
        assert_eq!(snap2.recent_commits[0].author, "LitePy Tester");

        // Modify tracked file -> diff -> stage -> unstage (with HEAD) -> discard
        std::fs::write(&hello, "print('hello world')\nx = 99\n").unwrap();
        let mod_diff = GitClient::diff_file(repo, "hello.py", false).unwrap();
        assert!(mod_diff.contains("-print('hello')"));
        assert!(mod_diff.contains("+print('hello world')"));

        GitClient::stage_file(repo, "hello.py").unwrap();
        let snap_staged = GitClient::snapshot(repo);
        assert!(snap_staged.entries.iter().any(|e| {
            e.path == "hello.py"
                && e.index_status == Some(GitFileStatus::Modified)
                && e.worktree_status.is_none()
        }));

        GitClient::unstage_file(repo, "hello.py").unwrap();
        let snap_after_reset = GitClient::snapshot(repo);
        assert!(snap_after_reset.entries.iter().any(|e| {
            e.path == "hello.py"
                && e.index_status.is_none()
                && e.worktree_status == Some(GitFileStatus::Modified)
        }));

        GitClient::discard_file(repo, "hello.py").unwrap();
        assert_eq!(
            std::fs::read_to_string(&hello).unwrap(),
            "print('hello')\nx = 42\n"
        );

        // Discard an untracked file via `git clean -f`
        let junk = repo.join("temp_untracked.txt");
        std::fs::write(&junk, "discard me").unwrap();
        assert!(junk.exists());
        GitClient::discard_file(repo, "temp_untracked.txt").unwrap();
        assert!(!junk.exists());

        // Verify GitWorker non-blocking snapshot
        let worker = GitWorker::new();
        worker.request_snapshot(repo.to_path_buf());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got_snapshot = None;
        while Instant::now() < deadline {
            for res in worker.poll_results() {
                if let GitTaskResult::Snapshot(s) = res {
                    got_snapshot = Some(s);
                }
            }
            if got_snapshot.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let async_snap = got_snapshot.expect("GitWorker should return snapshot");
        assert!(async_snap.is_repo);
        assert_eq!(async_snap.recent_commits.len(), 1);
    }

    #[test]
    fn test_parse_stash_list_output() {
        let raw = "stash@{0}\x1fOn main: litepy-autostash\r\n\
                   stash@{1}\x1fOn dev: 保存草稿\n";
        let stashes = parse_stash_list_output(raw);
        assert_eq!(stashes.len(), 2);
        assert_eq!(
            stashes[0],
            GitStashEntry {
                index: 0,
                reference: "stash@{0}".to_string(),
                message: "On main: litepy-autostash".to_string(),
            }
        );
        assert_eq!(
            stashes[1],
            GitStashEntry {
                index: 1,
                reference: "stash@{1}".to_string(),
                message: "On dev: 保存草稿".to_string(),
            }
        );
    }

    #[test]
    fn test_pull_keep_local_preserves_uncommitted_changes_and_stash_ops() {
        let dir = TempDirGuard::new("pull_keep_local");
        let root = dir.path();
        let remote = root.join("remote.git");
        let clone_a = root.join("clone_a");
        let clone_b = root.join("clone_b");

        std::fs::create_dir_all(&remote).unwrap();
        assert!(run_git(&remote, &["init", "--bare"]).unwrap().success);

        let remote_str = remote.to_string_lossy().to_string();
        assert!(run_git(root, &["clone", &remote_str, "clone_a"])
            .unwrap()
            .success);

        let configure = |repo: &Path| {
            assert!(run_git(repo, &["config", "user.name", "LitePy Tester"])
                .unwrap()
                .success);
            assert!(
                run_git(repo, &["config", "user.email", "tester@litepy.local"])
                    .unwrap()
                    .success
            );
            assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
                .unwrap()
                .success);
            assert!(run_git(repo, &["config", "core.autocrlf", "false"])
                .unwrap()
                .success);
        };

        configure(&clone_a);

        // Initial 10-line app.py committed and pushed from clone_a.
        let initial_lines: String = (1..=10).map(|i| format!("line_{i} = {i}\n")).collect();
        std::fs::write(clone_a.join("app.py"), &initial_lines).unwrap();
        GitClient::stage_all(&clone_a).unwrap();
        GitClient::commit(&clone_a, "initial commit").unwrap();
        assert!(run_git(&clone_a, &["push", "-u", "origin", "HEAD"])
            .unwrap()
            .success);

        // Clone B from the same bare remote.
        assert!(run_git(root, &["clone", &remote_str, "clone_b"])
            .unwrap()
            .success);
        configure(&clone_b);

        // clone_b edits line 1 of app.py + adds remote_file.py, commits, pushes.
        let b_content = initial_lines.replacen("line_1 = 1", "line_1 = 'remote_update'", 1);
        std::fs::write(clone_b.join("app.py"), &b_content).unwrap();
        std::fs::write(clone_b.join("remote_file.py"), "REMOTE = True\n").unwrap();
        GitClient::stage_all(&clone_b).unwrap();
        GitClient::commit(&clone_b, "remote update line 1").unwrap();
        GitClient::push(&clone_b).unwrap();

        // clone_a edits line 10 of the SAME app.py + creates untracked local_draft.txt (uncommitted).
        let a_content = initial_lines.replacen("line_10 = 10", "line_10 = 'local_edit'", 1);
        std::fs::write(clone_a.join("app.py"), &a_content).unwrap();
        std::fs::write(clone_a.join("local_draft.txt"), "我的草稿\n").unwrap();

        // Safe pull on clone_a: must preserve local edits + untracked file and apply remote changes!
        let pull_msg = GitClient::pull_keep_local(&clone_a).expect("pull_keep_local should succeed");
        assert!(
            pull_msg.contains("已安全拉取远端代码"),
            "unexpected pull_keep_local message: {pull_msg}"
        );
        assert!(clone_a.join("remote_file.py").is_file());
        assert_eq!(
            std::fs::read_to_string(clone_a.join("local_draft.txt")).unwrap(),
            "我的草稿\n"
        );
        let merged_app = std::fs::read_to_string(clone_a.join("app.py")).unwrap();
        assert!(
            merged_app.contains("line_1 = 'remote_update'"),
            "remote line 1 missing: {merged_app}"
        );
        assert!(
            merged_app.contains("line_10 = 'local_edit'"),
            "local line 10 missing: {merged_app}"
        );
        assert!(GitClient::list_stashes(&clone_a).is_empty());

        // Test stash_save -> clean tree + 1 stash -> stash_pop -> restored + 0 stashes.
        let save_msg =
            GitClient::stash_save(&clone_a, Some("临时保存")).expect("stash_save should succeed");
        assert!(!save_msg.is_empty());
        let snap_stashed = GitClient::snapshot(&clone_a);
        assert!(snap_stashed.entries.is_empty());
        assert_eq!(snap_stashed.stashes.len(), 1);
        assert_eq!(snap_stashed.stashes[0].reference, "stash@{0}");
        assert!(snap_stashed.stashes[0].message.contains("临时保存"));
        assert!(!clone_a.join("local_draft.txt").exists());

        // Stashing on a clean working tree should return a clear error.
        assert!(GitClient::stash_save(&clone_a, None).is_err());

        // Pop the stash back.
        GitClient::stash_pop(&clone_a, None).expect("stash_pop should succeed");
        assert!(GitClient::list_stashes(&clone_a).is_empty());
        assert!(clone_a.join("local_draft.txt").is_file());
        let restored_app = std::fs::read_to_string(clone_a.join("app.py")).unwrap();
        assert!(restored_app.contains("line_10 = 'local_edit'"));

        // Verify stash_drop removes a stash entry cleanly.
        GitClient::stash_save(&clone_a, Some("待丢弃储藏")).unwrap();
        assert_eq!(GitClient::list_stashes(&clone_a).len(), 1);
        GitClient::stash_drop(&clone_a, "stash@{0}").expect("stash_drop should succeed");
        assert!(GitClient::list_stashes(&clone_a).is_empty());

        // Test same-line conflict safety: clone_b and clone_a both edit line 1 differently.
        let b_conflict = b_content.replacen("line_1 = 'remote_update'", "line_1 = 'from_remote_conflict'", 1);
        std::fs::write(clone_b.join("app.py"), &b_conflict).unwrap();
        GitClient::stage_all(&clone_b).unwrap();
        GitClient::commit(&clone_b, "remote conflict on line 1").unwrap();
        GitClient::push(&clone_b).unwrap();

        let a_conflict = b_content.replacen("line_1 = 'remote_update'", "line_1 = 'from_local_conflict'", 1);
        std::fs::write(clone_a.join("app.py"), &a_conflict).unwrap();

        let err = GitClient::pull_keep_local(&clone_a)
            .expect_err("same-line conflict should return Err");
        assert!(
            err.contains("冲突"),
            "expected conflict message, got: {err}"
        );
        // Zero data loss: stash entry must remain preserved in stash list!
        let remaining_stashes = GitClient::list_stashes(&clone_a);
        assert_eq!(
            remaining_stashes.len(),
            1,
            "stash must be preserved on pop conflict"
        );
        assert!(remaining_stashes[0].message.contains("litepy-autostash"));
    }

    #[test]
    fn test_set_remote_url_add_and_update() {
        let resolved_git = git_executable();
        assert!(!resolved_git.trim().is_empty());

        let dir = TempDirGuard::new("remote_url");
        let repo = dir.path();
        assert!(run_git(repo, &["init"]).unwrap().success);

        // Fresh repo with no remote configured
        let snap0 = GitClient::snapshot(repo);
        assert!(snap0.is_repo);
        assert_eq!(snap0.remote_name, "origin");
        assert!(snap0.remote_url.is_empty());

        // Reject empty remote URL cleanly
        assert!(GitClient::set_remote_url(repo, "origin", "   ").is_err());

        // Add origin remote when missing
        let add_msg = GitClient::set_remote_url(repo, "origin", "https://example.com/a.git")
            .expect("adding origin should succeed");
        assert!(add_msg.contains("已添加远端 origin 地址"));
        let snap1 = GitClient::snapshot(repo);
        assert_eq!(snap1.remote_name, "origin");
        assert_eq!(snap1.remote_url, "https://example.com/a.git");

        // Update existing origin remote URL
        let upd_msg = GitClient::set_remote_url(repo, "origin", "git@example.com:b.git")
            .expect("updating origin should succeed");
        assert!(upd_msg.contains("已更新远端 origin 地址"));
        let snap2 = GitClient::snapshot(repo);
        assert_eq!(snap2.remote_name, "origin");
        assert_eq!(snap2.remote_url, "git@example.com:b.git");
    }

    #[test]
    fn test_branch_list_create_and_switch() {
        let dir = TempDirGuard::new("branches");
        let repo = dir.path();

        assert!(run_git(repo, &["init"]).unwrap().success);
        assert!(run_git(repo, &["config", "user.name", "LitePy Tester"])
            .unwrap()
            .success);
        assert!(
            run_git(repo, &["config", "user.email", "tester@litepy.local"])
                .unwrap()
                .success
        );
        assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
            .unwrap()
            .success);

        std::fs::write(repo.join("main.py"), "print('hi')\n").unwrap();
        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "initial commit").unwrap();

        let snap0 = GitClient::snapshot(repo);
        let initial_branch = snap0.branch.clone();
        assert!(!initial_branch.is_empty());
        assert!(snap0.branches.contains(&initial_branch));

        // Reject invalid branch names cleanly
        assert!(GitClient::create_branch(repo, "   ").is_err());
        assert!(GitClient::create_branch(repo, "bad branch name").is_err());
        assert!(GitClient::checkout_branch(repo, "").is_err());

        // Create and switch to feat/demo
        let create_msg =
            GitClient::create_branch(repo, "feat/demo").expect("create_branch should succeed");
        assert!(create_msg.contains("已创建并切换到分支 feat/demo"));

        let snap1 = GitClient::snapshot(repo);
        assert_eq!(snap1.branch, "feat/demo");
        assert_eq!(snap1.branches.first().map(String::as_str), Some("feat/demo"));
        assert!(snap1.branches.contains(&initial_branch));
        assert!(snap1.branches.contains(&"feat/demo".to_string()));

        // Switch back to initial branch
        let switch_msg = GitClient::checkout_branch(repo, &initial_branch)
            .expect("checkout_branch should succeed");
        assert!(switch_msg.contains(&format!("已切换到分支 {initial_branch}")));

        let snap2 = GitClient::snapshot(repo);
        assert_eq!(snap2.branch, initial_branch);
        assert_eq!(
            snap2.branches.first().map(String::as_str),
            Some(initial_branch.as_str())
        );
        assert!(snap2.branches.contains(&"feat/demo".to_string()));
    }

    #[test]
    fn test_show_commit_and_resolve_conflict() {
        let dir = TempDirGuard::new("commit_diff_and_conflict");
        let repo = dir.path();

        assert!(run_git(repo, &["init"]).unwrap().success);
        assert!(run_git(repo, &["config", "user.name", "LitePy Tester"])
            .unwrap()
            .success);
        assert!(
            run_git(repo, &["config", "user.email", "tester@litepy.local"])
                .unwrap()
                .success
        );
        assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
            .unwrap()
            .success);
        assert!(run_git(repo, &["config", "core.autocrlf", "false"])
            .unwrap()
            .success);

        std::fs::write(repo.join("file.txt"), "base line\n").unwrap();
        std::fs::write(repo.join("second.txt"), "base second\n").unwrap();
        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "base commit").unwrap();

        let base_branch = GitClient::snapshot(repo).branch;

        // Branch feature modifies both files
        GitClient::create_branch(repo, "feature").unwrap();
        std::fs::write(repo.join("file.txt"), "theirs value\n").unwrap();
        std::fs::write(repo.join("second.txt"), "theirs second\n").unwrap();
        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "feature edits").unwrap();

        let feat_hash = GitClient::snapshot(repo)
            .recent_commits
            .first()
            .expect("feature commit present")
            .hash
            .clone();

        // Reject unsafe/invalid hashes
        assert!(GitClient::show_commit(repo, "").is_err());
        assert!(GitClient::show_commit(repo, "--all").is_err());
        assert!(GitClient::show_commit(repo, "abc def").is_err());

        // Inspect commit diff via show_commit
        let commit_diff =
            GitClient::show_commit(repo, &feat_hash).expect("show_commit should succeed");
        assert!(commit_diff.contains("feature edits"));
        assert!(commit_diff.contains("-base line"));
        assert!(commit_diff.contains("+theirs value"));

        // Switch back to base branch and create conflicting edits
        GitClient::checkout_branch(repo, &base_branch).unwrap();
        std::fs::write(repo.join("file.txt"), "ours value\n").unwrap();
        std::fs::write(repo.join("second.txt"), "ours second\n").unwrap();
        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "base conflicting edits").unwrap();

        // Trigger a real merge conflict
        let merge_out = run_git(repo, &["merge", "feature"]).unwrap();
        assert!(!merge_out.success, "merge should report conflicts");

        let snap_conflict = GitClient::snapshot(repo);
        assert!(snap_conflict.entries.iter().any(|e| {
            e.path == "file.txt"
                && (e.index_status == Some(GitFileStatus::Conflicted)
                    || e.worktree_status == Some(GitFileStatus::Conflicted))
        }));
        assert!(snap_conflict.entries.iter().any(|e| {
            e.path == "second.txt"
                && (e.index_status == Some(GitFileStatus::Conflicted)
                    || e.worktree_status == Some(GitFileStatus::Conflicted))
        }));

        // Resolve file.txt with --ours (local)
        let msg_ours = GitClient::resolve_conflict(repo, "file.txt", true)
            .expect("resolve_conflict ours should succeed");
        assert!(msg_ours.contains("本地"));
        let file_content = std::fs::read_to_string(repo.join("file.txt")).unwrap();
        assert_eq!(file_content, "ours value\n");
        assert!(!file_content.contains("<<<<<<<"));

        // Resolve second.txt with --theirs (remote)
        let msg_theirs = GitClient::resolve_conflict(repo, "second.txt", false)
            .expect("resolve_conflict theirs should succeed");
        assert!(msg_theirs.contains("远端"));
        let second_content = std::fs::read_to_string(repo.join("second.txt")).unwrap();
        assert_eq!(second_content, "theirs second\n");
        assert!(!second_content.contains("<<<<<<<"));

        // Both files should now be staged with zero remaining conflicts
        let snap_resolved = GitClient::snapshot(repo);
        assert!(
            !snap_resolved.entries.iter().any(|e| {
                e.index_status == Some(GitFileStatus::Conflicted)
                    || e.worktree_status == Some(GitFileStatus::Conflicted)
            }),
            "no conflicted files should remain: {:?}",
            snap_resolved.entries
        );
        assert!(snap_resolved
            .entries
            .iter()
            .any(|e| e.path == "second.txt" && e.index_status == Some(GitFileStatus::Modified)));
    }

    #[test]
    fn test_parse_gutter_diff_hunks_and_real_repo() {
        let sample = "\
diff --git a/demo.py b/demo.py
index 1111111..2222222 100644
--- a/demo.py
+++ b/demo.py
@@ -2,0 +3,2 @@
+added_1
+added_2
@@ -5 +7 @@ def foo():
-old_line
+new_line
@@ -9,2 +10,0 @@
-deleted_1
-deleted_2
@@ -12,2 +11,3 @@
-mod_a
-mod_b
+mod_a2
+mod_b2
+mod_c2
";
        let marks = parse_gutter_diff_hunks(sample);
        assert_eq!(marks.get(&3), Some(&GutterDiffKind::Added));
        assert_eq!(marks.get(&4), Some(&GutterDiffKind::Added));
        assert_eq!(marks.get(&7), Some(&GutterDiffKind::Modified));
        assert_eq!(marks.get(&10), Some(&GutterDiffKind::Deleted));
        assert_eq!(marks.get(&11), Some(&GutterDiffKind::Modified));
        assert_eq!(marks.get(&12), Some(&GutterDiffKind::Modified));
        assert_eq!(marks.get(&13), Some(&GutterDiffKind::Modified));
        assert_eq!(marks.len(), 7);

        // Real temp repo test: modify line 2, delete line 4, add lines at bottom
        let dir = TempDirGuard::new("gutter_diff");
        let repo = dir.path();
        assert!(run_git(repo, &["init"]).unwrap().success);
        assert!(run_git(repo, &["config", "user.name", "LitePy Tester"])
            .unwrap()
            .success);
        assert!(
            run_git(repo, &["config", "user.email", "tester@litepy.local"])
                .unwrap()
                .success
        );
        assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
            .unwrap()
            .success);
        assert!(run_git(repo, &["config", "core.autocrlf", "false"])
            .unwrap()
            .success);

        let demo_path = repo.join("demo.py");
        std::fs::write(&demo_path, "a = 1\nb = 2\nc = 3\nd = 4\ne = 5\n").unwrap();
        // Unborn repo returns empty map gracefully
        assert!(GitClient::file_gutter_diff(repo, "demo.py").is_empty());

        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "base demo.py").unwrap();

        // Untracked file returns empty map gracefully
        std::fs::write(repo.join("untracked.py"), "x = 1\n").unwrap();
        assert!(GitClient::file_gutter_diff(repo, "untracked.py").is_empty());

        // Line 2 modified (b = 20), line 4 deleted (d = 4 removed), lines 5-6 added
        std::fs::write(
            &demo_path,
            "a = 1\nb = 20\nc = 3\ne = 5\nf = 6\ng = 7\n",
        )
        .unwrap();

        let real_marks = GitClient::file_gutter_diff(repo, "demo.py");
        assert_eq!(real_marks.get(&2), Some(&GutterDiffKind::Modified));
        assert_eq!(real_marks.get(&3), Some(&GutterDiffKind::Deleted));
        assert_eq!(real_marks.get(&5), Some(&GutterDiffKind::Added));
        assert_eq!(real_marks.get(&6), Some(&GutterDiffKind::Added));

        // Verify GitWorker::request_gutter_diff roundtrip
        let worker = GitWorker::new();
        worker.request_gutter_diff(repo.to_path_buf(), demo_path.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = None;
        while Instant::now() < deadline {
            for res in worker.poll_results() {
                if let GitTaskResult::GutterDiff { path, marks } = res {
                    received = Some((path, marks));
                }
            }
            if received.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let (got_path, got_marks) = received.expect("GitWorker should return GutterDiff");
        assert_eq!(got_path, demo_path);
        assert_eq!(got_marks, real_marks);
    }

    #[test]
    fn test_parse_blame_porcelain_and_real_repo() {
        // Pure parser: committed line with relative time formatting
        let committed_sample = "\
a1b2c3d4e5f60718293a4b5c6d7e8f9012345678 1 1 1\n\
author Alice\n\
author-mail <alice@example.com>\n\
author-time 1700000000\n\
author-tz +0800\n\
committer Alice\n\
committer-mail <alice@example.com>\n\
committer-time 1700000000\n\
committer-tz +0800\n\
summary feat: add blame parser\n\
filename src/git.rs\n\
\tlet x = 1;\n";

        let info_hours = parse_blame_porcelain(committed_sample, 1700000000 + 7200)
            .expect("committed blame should parse");
        assert_eq!(info_hours.hash, "a1b2c3d");
        assert_eq!(info_hours.author, "Alice");
        assert_eq!(info_hours.relative_time, "2 小时前");
        assert_eq!(info_hours.summary, "feat: add blame parser");
        assert!(!info_hours.is_uncommitted);

        assert_eq!(format_relative_time_zh(15), "刚刚");
        assert_eq!(format_relative_time_zh(300), "5 分钟前");
        assert_eq!(format_relative_time_zh(3 * 86400), "3 天前");
        assert_eq!(format_relative_time_zh(70 * 86400), "2 个月前");
        assert_eq!(format_relative_time_zh(400 * 86400), "1 年前");

        // Pure parser: uncommitted line (all zeros hash)
        let uncommitted_sample = "\
0000000000000000000000000000000000000000 2 2 1\n\
author Not Committed Yet\n\
author-time 1700000500\n\
summary Version of demo.py from demo.py\n\
\tx = 2\n";
        let info_uncommitted = parse_blame_porcelain(uncommitted_sample, 1700000600)
            .expect("uncommitted blame should parse");
        assert!(info_uncommitted.is_uncommitted);
        assert_eq!(info_uncommitted.author, "未提交的修改");
        assert_eq!(info_uncommitted.relative_time, "刚刚");
        assert_eq!(info_uncommitted.summary, "尚未提交的本地改动");

        // Real temp repo test: commit 3 lines, modify line 2 locally, check line 1 vs line 2
        let dir = TempDirGuard::new("blame_line");
        let repo = dir.path();
        assert!(run_git(repo, &["init"]).unwrap().success);
        assert!(run_git(repo, &["config", "user.name", "LitePy Blamer"])
            .unwrap()
            .success);
        assert!(
            run_git(repo, &["config", "user.email", "blamer@litepy.local"])
                .unwrap()
                .success
        );
        assert!(run_git(repo, &["config", "commit.gpgsign", "false"])
            .unwrap()
            .success);
        assert!(run_git(repo, &["config", "core.autocrlf", "false"])
            .unwrap()
            .success);

        let demo_path = repo.join("demo.py");
        std::fs::write(&demo_path, "line_one = 1\nline_two = 2\nline_three = 3\n").unwrap();
        // Unborn repo returns None cleanly
        assert!(GitClient::blame_line(repo, "demo.py", 1).is_none());

        GitClient::stage_all(repo).unwrap();
        GitClient::commit(repo, "init demo for blame").unwrap();

        // Untracked file returns None cleanly
        std::fs::write(repo.join("untracked.py"), "u = 1\n").unwrap();
        assert!(GitClient::blame_line(repo, "untracked.py", 1).is_none());

        // Modify line 2 without committing
        std::fs::write(&demo_path, "line_one = 1\nline_two = 222\nline_three = 3\n").unwrap();

        let line1 = GitClient::blame_line(repo, "demo.py", 1)
            .expect("line 1 should return committed blame");
        assert!(!line1.is_uncommitted);
        assert_eq!(line1.author, "LitePy Blamer");
        assert_eq!(line1.summary, "init demo for blame");
        assert_eq!(line1.hash.len(), 7);

        let line2 = GitClient::blame_line(repo, "demo.py", 2)
            .expect("line 2 should return uncommitted blame");
        assert!(line2.is_uncommitted);
        assert_eq!(line2.author, "未提交的修改");

        // Out-of-range line returns None cleanly
        assert!(GitClient::blame_line(repo, "demo.py", 99).is_none());

        // Verify GitWorker::request_blame_line roundtrip
        let worker = GitWorker::new();
        worker.request_blame_line(repo.to_path_buf(), demo_path.clone(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = None;
        while Instant::now() < deadline {
            for res in worker.poll_results() {
                if let GitTaskResult::BlameLine { path, line, info } = res {
                    received = Some((path, line, info));
                }
            }
            if received.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let (got_path, got_line, got_info) = received.expect("GitWorker should return BlameLine");
        assert_eq!(got_path, demo_path);
        assert_eq!(got_line, 1);
        assert_eq!(got_info.unwrap().summary, "init demo for blame");
    }
}
