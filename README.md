# LitePy

纯 Rust 打造的超轻量原生 **Q 版代码编辑器**——专为**日常看代码、Python 运行与断点调试（`debugpy` / DAP）、以及 Git 提交**而设计。

单文件可执行程序仅约 **8.4 MB**，实测完整运行内存约 **130–155 MB**（含 GPU 渲染与中文字体图集），相比 PyCharm 节省 **90%+** 内存，打开即用、告别卡顿。

---

## 界面预览

### 草莓奶昔（默认 Q 版主题）· 代码运行与控制台输出
![草莓奶昔主题预览](docs/preview-strawberry.png)

### 活力夜色 · 暗色高对比编码体验
![活力夜色主题预览](docs/preview-aurora-dark.png)

### 内置交互式终端（`Ctrl + \``）· 中文 UTF-8 与持久工作目录
![内置终端预览](docs/preview-terminal.png)

### Git 安全拉取与储藏列表
![Git 安全拉取与储藏列表预览](docs/preview-git-safepull.png)

### 偏好设置 · 6 套主题与工作区会话配置
![偏好设置预览](docs/preview-settings.png)

---

## 核心特性

### 1. 轻量看代码 & 6 套 Q 版高对比主题
- **6 套内置配色**：`草莓奶昔`（默认）、`抹茶布丁`、`活力夜色`、`明快晴空`、`霓虹紫韵`、`森系清新`，界面与语法高亮一一同步，支持顶栏下拉菜单直接点选切换。
- **原创 Q 版小蛇吉祥物**：随运行/调试/暂停/错误状态实时变化表情，搭配纯矢量圆润贴纸风图标，零丑陋系统 Emoji、零模糊锯齿。
- **Windows 字体基线精调**：自动加载 `Segoe UI` + `微软雅黑` + `Cascadia / Consolas`，中文注释与代码对齐清晰锐利。
- **多标签编辑 & 全局查找**：支持文件树懒加载、全项目文本搜索（自动跳过二进制与大文件）、文件内 `Ctrl+F` 查找与撤销/重做栈。

### 2. 纯 Rust 代码智能引擎（无语言服务器常驻内存）
- **悬浮提示（Hover Tooltip）**：鼠标悬停即可查看函数/类/方法签名、Python 三引号 Docstring、Rust `///` 注释、来源路径以及 50+ Python 内置符号说明。
- **定义跳转（Go-to-Definition）**：支持 **`Ctrl + 点击`** 或 **`F12`** 跳转到同文件、跨工作区模块、Python 标准库（如 `json`、`pathlib`）及已安装第三方包（通过解析目标解释器 `sys.path`），并支持 **`Alt + ←` / `Alt + →`** 历史前进后退。

### 3. Python 直接运行与 `debugpy` 断点调试
- **一键直跑（`Ctrl + F5`）**：不走调试器开销，流式实时输出 `stdout` / `stderr` 与运行耗时，支持随时停止。
- **完整 DAP 断点调试（`F5`）**：
  - 点击行号槽打红点断点，支持调试中动态增删断点与“首行暂停”选项；
  - 支持继续（`F5`）、单步跳过（`F10`）、单步步入（`F11`）、单步步出（`Shift + F11`）、暂停、停止（`Shift + F5`）；
  - 底部面板集成**调试控制台**（暂停时支持表达式 REPL 求值）、**调用栈**（点击跳转文件与行号）、**可展开变量树**与**断点管理**。
- **省心环境支持**：启动时自动探测并填充本机真实 `python.exe` 与 `git.exe` 路径（跳过 `WindowsApps` 占位符，设置页支持一键恢复 `默认`）；运行与调试时自动注入工作区 `PYTHONPATH` 及 `PYTHONIOENCODING=utf-8`，并自动检测项目目录下的 `.venv` / `venv` 提供一键切换。

### 4. 内置交互式终端（`Ctrl + \``）
- 底部面板内置持久化 PowerShell 终端，懒启动零空闲内存占用，支持 UTF-8 中文命令与输出、`cd` 目录持久化、`↑`/`↓` 历史命令、一键清空与重启，并在切换工作区时自动同步当前目录。

### 5. 内置 Git 源代码管理（含安全拉取、储藏与远端地址编辑）
- 基于可配置的本机 `git.exe`（Windows 下无黑框闪烁，`core.quotepath=false` 完整支持中文路径），支持在设置页自定义 `git.exe` 路径，并在 Git 面板直接点击 **`修改地址`** 内联修改或新增 `origin` 远端 URL。
- **安全拉取（`安全拉取`）**：自动保存已打开文件 -> 自动储藏本地修改（含未跟踪文件） -> 拉取远端 -> 恢复本地修改并热重载已打开标签；若拉取失败自动回滚储藏，若发生同行冲突自动保留储藏条目，防止数据丢失。
- **储藏管理（`储藏` / `恢复` / `储藏列表`）**：一键储藏未提交改动，随时在可折叠的 `储藏列表` 卡片中查看、按条恢复（Pop）或删除（Drop）。
- 实时展示当前分支、Ahead/Behind 计数、已暂存与未暂存变更列表，支持一键暂存（`+`）、取消暂存（`−`）、丢弃更改（`↺`）、提交（`Ctrl + Enter`）、Pull / Push 与最近提交历史。
- 点击任意变更文件（含未跟踪新文件）即可在主视图中查看彩色 **Unified Diff** 预览。

### 6. 顺手的日常细节
- **自动记忆上次项目**：默认持久化上次打开的文件夹与主题/字号/解释器配置，下次启动自动恢复（传 `--empty` 可空白启动）。
- **灵活的会话打开方式**：在设置中可选择打开文件夹时使用 `当前会话` / `新会话`（独立窗口） / `每次询问`，也可右键顶栏项目名随时在新窗口打开。
- **标签页右键菜单**：支持关闭当前标签、**一键关闭其他标签**、关闭右侧标签、关闭全部标签、复制文件路径。
- **状态栏实时监控**：右下角常驻实时 `RAM` 占用徽章、行列位置、编码与当前 Python 解释器。

---

## 常用快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `Ctrl + S` | 保存当前文件 |
| `Ctrl + F` | 文件内查找 |
| `Ctrl + Z` / `Ctrl + Y` | 撤销 / 重做 |
| `Ctrl + 点击` / `F12` | 跳转到定义（同文件 / 跨文件 / 标准库 / 第三方包） |
| `Alt + ←` / `Alt + →` | 导航后退 / 前进 |
| `Ctrl + F5` | 直接运行当前 Python 文件 |
| `F5` | 启动调试 / 继续执行 |
| `F10` | 单步跳过（Step Over） |
| `F11` | 单步步入（Step Into） |
| `Shift + F11` | 单步步出（Step Out） |
| `Shift + F5` | 停止运行或调试 |
| ``Ctrl + ` `` | 打开 / 切换内置终端 |
| `Ctrl + Enter` | 在 Git 提交框中快速提交 |

---

## 内存占用对比

| 编辑器 | 架构 | 典型工作区实测内存（Working Set） | 安装/包体大小 |
| :--- | :--- | :--- | :--- |
| **LitePy** | 原生 Rust (`eframe`/`egui`) | **~130 – 155 MB** | **~8.4 MB（单文件）** |
| VS Code | Electron + TypeScript + Pylance | ~700 – 1,500+ MB | ~350+ MB |
| PyCharm | JVM + Kotlin/Java | ~1,500 – 4,000+ MB | ~1,200+ MB |

---

## 快速开始

### 方式一：直接下载预编译版本（推荐）
1. 前往本仓库 [Releases](https://github.com/gimyuan/litepy/releases) 页面下载最新版本的 `litepy.exe`；
2. 双击运行即可，也可在命令行传入项目目录启动：
   ```powershell
   .\litepy.exe "D:\path\to\your\project"
   ```
3. 如需使用 Python 断点调试功能，请在所选 Python 环境中安装 `debugpy`：
   ```powershell
   pip install debugpy
   ```

### 方式二：从源码编译（Windows / Rust 2021）
确保已安装 Rust 工具链与 MSVC Build Tools：

```powershell
git clone https://github.com/gimyuan/litepy.git
cd litepy

# 运行完整测试套件（43 项测试：含内置终端、Git 安全拉取/储藏/远端编辑、DAP debugpy 断点调试与代码智能测试）
cargo test

# 编译 Release 单文件可执行程序（输出至 target\release\litepy.exe）
cargo build --release
```

---

## 更新日志

- **[v0.1.2]** — 修复底部面板自动向上漂移问题（0px 漂移）；新增内置交互式 PowerShell 终端（``Ctrl + ` ``）；支持修改 Git 远端地址与自定义 `git.exe` 路径；自动探测并默认填充真实 Python / Git 路径。
- **[v0.1.1]** — 新增 Git **安全拉取**（自动 Stash -> Pull -> Pop 保留本地未提交修改，失败回滚与冲突兜底）、一键 **储藏/恢复** 与可折叠 **`储藏列表`** 卡片，以及拉取/储藏前自动保存与完成后热重载打开标签。
- **[v0.1.0]** — 首个公开版本：6 套 Q 版主题与动态小蛇吉祥物、纯 Rust 代码跳转与悬浮提示、Python 直跑与 `debugpy` 断点调试、内置 Git 面板、项目记忆与多会话支持。

完整更新记录请查看 [CHANGELOG.md](CHANGELOG.md)。

---

## 技术栈
- **GUI 框架**：[`eframe`](https://crates.io/crates/eframe) / [`egui`](https://crates.io/crates/egui) `0.29`
- **语法高亮**：[`syntect`](https://crates.io/crates/syntect) `5`（纯 Rust `default-fancy` 特性，无需 C/Clang 依赖）
- **调试协议**：内置纯 Rust DAP 客户端，对接 `python -m debugpy.adapter`
- **系统集成**：`rfd`（原生文件对话框）、`sysinfo`（实时内存监控）、`serde` / `serde_json`（配置持久化与 DAP 通信）
