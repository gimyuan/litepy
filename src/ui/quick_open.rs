use eframe::egui::{
    self, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};
use std::path::PathBuf;

use crate::types::{FileSymbol, SymbolKind};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemeKind, ThemePalette};
use crate::workspace::Workspace;

#[derive(Default)]
pub struct QuickOpenState {
    pub open: bool,
    pub just_opened: bool,
    pub query: String,
    pub selected_idx: usize,
    pub focus_input_next_frame: bool,
}

#[derive(Default)]
pub struct GoToLineState {
    pub open: bool,
    pub just_opened: bool,
    pub input: String,
    pub focus_input_next_frame: bool,
}

#[derive(Default)]
pub struct CommandPaletteState {
    pub open: bool,
    pub just_opened: bool,
    pub query: String,
    pub selected_idx: usize,
    pub focus_input_next_frame: bool,
}

#[derive(Default)]
pub struct SymbolOutlineState {
    pub open: bool,
    pub just_opened: bool,
    pub query: String,
    pub selected_idx: usize,
    pub focus_input_next_frame: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteCommand {
    RunScript,
    RunSelectedSnippet,
    StartDebug,
    QuickOpen,
    GlobalSearch,
    SymbolOutline,
    FindReferences,
    RenameSymbol,
    GoToLine,
    FindReplace,
    FormatCode,
    ToggleWordWrap,
    ToggleIndentGuides,
    ToggleGitBlame,
    TrimTrailingWhitespace,
    ToggleTerminal,
    GitPullKeepLocal,
    GitBranches,
    SwitchTheme(ThemeKind),
    OpenSettings,
    ToggleSidebar,
    CloseOtherTabs,
    OpenFolder,
    NewFile,
    SaveFile,
}

struct CommandDef {
    category: &'static str,
    title: &'static str,
    shortcut: &'static str,
    keywords: &'static str,
    cmd: PaletteCommand,
}

fn all_palette_commands() -> Vec<CommandDef> {
    let mut cmds = vec![
        CommandDef {
            category: "运行",
            title: "运行当前 Python 脚本",
            shortcut: "Ctrl+F5",
            keywords: "run python script zhixing yunxing",
            cmd: PaletteCommand::RunScript,
        },
        CommandDef {
            category: "运行",
            title: "运行选中代码片段",
            shortcut: "Alt+Enter",
            keywords: "run selection snippet python pianduan xuanzhong",
            cmd: PaletteCommand::RunSelectedSnippet,
        },
        CommandDef {
            category: "调试",
            title: "开始调试 / 继续执行",
            shortcut: "F5",
            keywords: "debug start continue tiaoshi",
            cmd: PaletteCommand::StartDebug,
        },
        CommandDef {
            category: "导航",
            title: "快速打开文件",
            shortcut: "Ctrl+P",
            keywords: "quick open file search kuaisu dakai",
            cmd: PaletteCommand::QuickOpen,
        },
        CommandDef {
            category: "导航",
            title: "全局搜索与替换",
            shortcut: "Ctrl+Shift+F",
            keywords: "global search workspace grep quanju sousuo",
            cmd: PaletteCommand::GlobalSearch,
        },
        CommandDef {
            category: "导航",
            title: "跳转到文件符号",
            shortcut: "Ctrl+Shift+O",
            keywords: "symbol outline function class method fuhao",
            cmd: PaletteCommand::SymbolOutline,
        },
        CommandDef {
            category: "导航",
            title: "查找所有引用",
            shortcut: "Shift+F12",
            keywords: "find references usages yinyong chazhao",
            cmd: PaletteCommand::FindReferences,
        },
        CommandDef {
            category: "编辑",
            title: "重命名当前文件符号",
            shortcut: "F2",
            keywords: "rename symbol refactor chongmingming",
            cmd: PaletteCommand::RenameSymbol,
        },
        CommandDef {
            category: "导航",
            title: "跳转到指定行",
            shortcut: "Ctrl+G",
            keywords: "goto line jump hanghao",
            cmd: PaletteCommand::GoToLine,
        },
        CommandDef {
            category: "编辑",
            title: "查找与替换",
            shortcut: "Ctrl+H",
            keywords: "find replace search chazhao tihuan",
            cmd: PaletteCommand::FindReplace,
        },
        CommandDef {
            category: "编辑",
            title: "格式化当前代码",
            shortcut: "Shift+Alt+F",
            keywords: "format code ruff black rustfmt geshihua",
            cmd: PaletteCommand::FormatCode,
        },
        CommandDef {
            category: "编辑",
            title: "切换自动换行",
            shortcut: "Alt+Z",
            keywords: "word wrap huanhang",
            cmd: PaletteCommand::ToggleWordWrap,
        },
        CommandDef {
            category: "视图",
            title: "切换缩进参考线",
            shortcut: "",
            keywords: "indent guides suojin cankaoxian",
            cmd: PaletteCommand::ToggleIndentGuides,
        },
        CommandDef {
            category: "Git",
            title: "切换行内 Git Blame",
            shortcut: "",
            keywords: "git blame author commit zuozhe",
            cmd: PaletteCommand::ToggleGitBlame,
        },
        CommandDef {
            category: "编辑",
            title: "清理行尾空格",
            shortcut: "",
            keywords: "trim trailing whitespace kongge qingli",
            cmd: PaletteCommand::TrimTrailingWhitespace,
        },
        CommandDef {
            category: "视图",
            title: "切换内置终端",
            shortcut: "Ctrl+`",
            keywords: "terminal powershell conpty zhongduan",
            cmd: PaletteCommand::ToggleTerminal,
        },
        CommandDef {
            category: "Git",
            title: "安全拉取远端 (保留本地修改)",
            shortcut: "",
            keywords: "git pull safe stash laqu",
            cmd: PaletteCommand::GitPullKeepLocal,
        },
        CommandDef {
            category: "Git",
            title: "切换 / 新建 Git 分支",
            shortcut: "",
            keywords: "git branch checkout create fenzhi",
            cmd: PaletteCommand::GitBranches,
        },
        CommandDef {
            category: "视图",
            title: "打开偏好设置",
            shortcut: "",
            keywords: "settings preferences python theme shezhi",
            cmd: PaletteCommand::OpenSettings,
        },
        CommandDef {
            category: "视图",
            title: "显示 / 隐藏左侧栏",
            shortcut: "",
            keywords: "sidebar explorer toggle cebianlan",
            cmd: PaletteCommand::ToggleSidebar,
        },
        CommandDef {
            category: "标签",
            title: "关闭其他标签页",
            shortcut: "",
            keywords: "close other tabs guanbi",
            cmd: PaletteCommand::CloseOtherTabs,
        },
        CommandDef {
            category: "文件",
            title: "打开项目文件夹",
            shortcut: "",
            keywords: "open folder workspace dakai wenjianjia",
            cmd: PaletteCommand::OpenFolder,
        },
        CommandDef {
            category: "文件",
            title: "新建空白文件",
            shortcut: "",
            keywords: "new file untitled xinjian",
            cmd: PaletteCommand::NewFile,
        },
        CommandDef {
            category: "文件",
            title: "保存当前文件",
            shortcut: "Ctrl+S",
            keywords: "save file baocun",
            cmd: PaletteCommand::SaveFile,
        },
    ];
    for kind in ThemeKind::ALL {
        let title = match kind {
            ThemeKind::StrawberryMilk => "切换主题：草莓奶昔",
            ThemeKind::MatchaPudding => "切换主题：抹茶布丁",
            ThemeKind::AuroraDark => "切换主题：活力夜色",
            ThemeKind::VibrantLight => "切换主题：明快晴空",
            ThemeKind::DraculaNeon => "切换主题：霓虹紫韵",
            ThemeKind::EmeraldForest => "切换主题：森系清新",
        };
        cmds.push(CommandDef {
            category: "主题",
            title,
            shortcut: "",
            keywords: kind.key(),
            cmd: PaletteCommand::SwitchTheme(kind),
        });
    }
    cmds
}

fn fuzzy_score(query_lower: &str, haystack_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(100);
    }
    if haystack_lower == query_lower {
        return Some(1000);
    }
    if haystack_lower.starts_with(query_lower) {
        return Some(700);
    }
    if let Some(pos) = haystack_lower.find(query_lower) {
        return Some(450 - (pos as i32).min(200));
    }
    let mut score = 100i32;
    let mut prev_pos: Option<usize> = None;
    let mut cursor = 0usize;
    for qc in query_lower.chars() {
        if qc.is_whitespace() {
            continue;
        }
        let rel = haystack_lower[cursor..].find(qc)?;
        let pos = cursor + rel;
        if let Some(prev) = prev_pos {
            if pos == prev + 1 {
                score += 18;
            } else {
                score -= ((pos - prev) as i32).min(12);
            }
        }
        prev_pos = Some(pos);
        cursor = pos + qc.len_utf8();
    }
    Some(score)
}

/// Renders the Q-style `Ctrl+P` Quick Open fuzzy file picker modal.
/// Returns `Some(path)` if the user selected a file to open.
pub fn show_quick_open(
    ctx: &egui::Context,
    state: &mut QuickOpenState,
    workspace: Option<&Workspace>,
    pal: &ThemePalette,
) -> Option<PathBuf> {
    if !state.open {
        return None;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }

    let screen = ctx.screen_rect();
    let mut backdrop_clicked_pos: Option<Pos2> = None;

    egui::Area::new(Id::new("litepy_quick_open_backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                bg_r,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 96 } else { 64 }),
            );
            if bg_resp.clicked() {
                backdrop_clicked_pos = bg_resp.interact_pointer_pos();
            }
        });

    let results = workspace
        .map(|ws| ws.fuzzy_search_files(&state.query, 40))
        .unwrap_or_default();

    if results.is_empty() {
        state.selected_idx = 0;
    } else if state.selected_idx >= results.len() {
        state.selected_idx = results.len() - 1;
    }

    let mut picked: Option<PathBuf> = None;
    let (up, down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        )
    });
    if !results.is_empty() {
        if up {
            state.selected_idx = if state.selected_idx == 0 {
                results.len() - 1
            } else {
                state.selected_idx - 1
            };
        } else if down {
            state.selected_idx = (state.selected_idx + 1) % results.len();
        } else if enter {
            picked = Some(results[state.selected_idx].0.clone());
        }
    }

    let modal_w = 520.0_f32.min(screen.width() - 32.0).max(320.0);
    let x = (screen.center().x - modal_w * 0.5).round();
    let y = (screen.top() + 72.0).min((screen.bottom() - 260.0).max(20.0));

    let area_resp = egui::Area::new(Id::new("litepy_quick_open_modal"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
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
                .inner_margin(Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 24.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // Search input pill
                    egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.5_f32, pal.accent.gamma_multiply(0.6)))
                        .rounding(Rounding::same(11.0))
                        .inner_margin(Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (ir, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                icons::paint_icon(ui.painter(), ir, Icon::Search, pal.accent);

                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.query)
                                        .frame(false)
                                        .desired_width(ui.available_width() - 56.0)
                                        .hint_text(
                                            RichText::new("输入文件名快速跳转 (Ctrl+P)…")
                                                .size(13.0)
                                                .color(pal.text_muted),
                                        ),
                                );
                                if state.focus_input_next_frame {
                                    resp.request_focus();
                                    state.focus_input_next_frame = false;
                                }
                                if resp.changed() {
                                    state.selected_idx = 0;
                                }

                                // Result count badge
                                let cnt = format!("{} 项", results.len());
                                let cg = ui.fonts(|f| {
                                    f.layout_no_wrap(cnt, FontId::proportional(10.5), pal.text_muted)
                                });
                                let (cr, _) = ui.allocate_exact_size(
                                    Vec2::new((cg.size().x + 12.0).ceil(), 20.0),
                                    Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(cr, Rounding::same(7.0), pal.bg_rail);
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    cr.center(),
                                    cg,
                                    pal.text_muted,
                                );
                            });
                        });

                    // Filtered file list
                    if workspace.is_none() {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("请先打开一个项目文件夹后再使用快速打开 ~")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        });
                        ui.add_space(6.0);
                    } else if results.is_empty() {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("未找到匹配的文件")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        });
                        ui.add_space(6.0);
                    } else {
                        ScrollArea::vertical()
                            .id_salt("quick_open_results_scroll")
                            .max_height(310.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, (full_path, rel_path, _score)) in
                                    results.iter().enumerate()
                                {
                                    let selected = idx == state.selected_idx;
                                    let row_w = ui.available_width();
                                    let (rr, r_resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 30.0),
                                        Sense::click(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.accent_soft,
                                        );
                                        ui.painter().rect_stroke(
                                            rr,
                                            Rounding::same(9.0),
                                            Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)),
                                        );
                                    } else if r_resp.hovered() {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.bg_hover,
                                        );
                                    }

                                    let file_name = full_path
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or(rel_path.as_str());

                                    let icon_r = Rect::from_center_size(
                                        Pos2::new(rr.left() + 16.0, rr.center().y),
                                        Vec2::splat(14.0),
                                    );
                                    icons::paint_colored_file_icon(
                                        ui.painter(),
                                        icon_r,
                                        file_name,
                                        pal,
                                    );

                                    let name_fg = if selected {
                                        pal.accent
                                    } else {
                                        pal.text_primary
                                    };
                                    let name_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            file_name.to_string(),
                                            FontId::proportional(12.5),
                                            name_fg,
                                        )
                                    });
                                    let name_w = name_g.size().x;
                                    theme::paint_galley_left_centered(
                                        ui.painter(),
                                        rr.left() + 30.0,
                                        rr.center().y,
                                        name_g,
                                        name_fg,
                                    );

                                    let dir_x = rr.left() + 30.0 + name_w + 10.0;
                                    if dir_x + 24.0 < rr.right() - 8.0 {
                                        let rel_g = ui.fonts(|f| {
                                            f.layout_no_wrap(
                                                rel_path.clone(),
                                                FontId::monospace(10.5),
                                                pal.text_muted,
                                            )
                                        });
                                        let clip = Rect::from_min_max(
                                            Pos2::new(dir_x, rr.top()),
                                            Pos2::new(rr.right() - 8.0, rr.bottom()),
                                        );
                                        theme::paint_galley_left_centered(
                                            &ui.painter().with_clip_rect(clip),
                                            dir_x,
                                            rr.center().y,
                                            rel_g,
                                            pal.text_muted,
                                        );
                                    }

                                    if selected && (up || down) {
                                        r_resp.scroll_to_me(None);
                                    }
                                    if r_resp.clicked() {
                                        picked = Some(full_path.clone());
                                    }
                                }
                            });
                    }
                });

            let cr = card.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 24.0, cr.top() + 2.5),
                Vec2::new((cr.width() - 48.0).max(20.0), 3.0),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
        });

    if picked.is_some() {
        state.open = false;
        return picked;
    }

    if state.just_opened {
        state.just_opened = false;
    } else if let Some(pos) = backdrop_clicked_pos {
        if !area_resp.response.rect.contains(pos) {
            state.open = false;
        }
    }

    None
}

/// Renders the compact Q-style `Ctrl+G` Go-to-Line modal.
/// Returns `Some(line_1based)` when the user confirms a valid line number.
pub fn show_goto_line(
    ctx: &egui::Context,
    state: &mut GoToLineState,
    max_line: usize,
    pal: &ThemePalette,
) -> Option<usize> {
    if !state.open {
        return None;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }

    let screen = ctx.screen_rect();
    let mut backdrop_clicked_pos: Option<Pos2> = None;

    egui::Area::new(Id::new("litepy_goto_line_backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                bg_r,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 85 } else { 54 }),
            );
            if bg_resp.clicked() {
                backdrop_clicked_pos = bg_resp.interact_pointer_pos();
            }
        });

    let mut target_line: Option<usize> = None;
    let modal_w = 340.0_f32.min(screen.width() - 32.0);
    let x = (screen.center().x - modal_w * 0.5).round();
    let y = (screen.top() + 92.0).min((screen.bottom() - 140.0).max(20.0));

    let area_resp = egui::Area::new(Id::new("litepy_goto_line_modal"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            let card = egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(15.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 10.0),
                    blur: 24.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 130 } else { 42 }),
                })
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 28.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("跳转到指定行")
                                .size(13.0)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("1 - {}", max_line.max(1)))
                                    .monospace()
                                    .size(11.0)
                                    .color(pal.text_muted),
                            );
                        });
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let input_w = (ui.available_width() - 72.0).max(120.0);
                        let resp = egui::Frame::none()
                            .fill(pal.bg_editor)
                            .stroke(Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.55)))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(10.0, 0.0))
                            .show(ui, |ui| {
                                ui.set_width(input_w - 20.0);
                                ui.set_height(30.0);
                                ui.horizontal_centered(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.input)
                                            .frame(false)
                                            .font(egui::TextStyle::Monospace)
                                            .desired_width(f32::INFINITY)
                                            .hint_text(
                                                RichText::new(format!(
                                                    "输入行号 (1 - {})",
                                                    max_line.max(1)
                                                ))
                                                .color(pal.text_muted),
                                            ),
                                    )
                                })
                                .inner
                            })
                            .inner;

                        if state.focus_input_next_frame {
                            resp.request_focus();
                            state.focus_input_next_frame = false;
                        }

                        let parsed = state.input.trim().parse::<usize>().ok();
                        let valid = parsed.is_some_and(|n| n >= 1);
                        let (br, b_resp) = ui.allocate_exact_size(
                            Vec2::new(62.0, 30.0),
                            if valid { Sense::click() } else { Sense::hover() },
                        );
                        let (bg, fg) = if valid {
                            (
                                if b_resp.hovered() {
                                    pal.accent.gamma_multiply(0.92)
                                } else {
                                    pal.accent
                                },
                                Color32::WHITE,
                            )
                        } else {
                            (pal.bg_hover, pal.text_muted)
                        };
                        ui.painter().rect_filled(br, Rounding::same(10.0), bg);
                        let g = ui.fonts(|f| {
                            f.layout_no_wrap("跳转".to_string(), FontId::proportional(12.0), fg)
                        });
                        theme::paint_galley_centered(ui.painter(), br.center(), g, fg);

                        let enter = ui.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        });
                        if (valid && b_resp.clicked()) || (valid && (enter || resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))) {
                            if let Some(n) = parsed {
                                target_line = Some(n.clamp(1, max_line.max(1)));
                            }
                        }
                    });
                });

            let cr = card.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 22.0, cr.top() + 2.5),
                Vec2::new((cr.width() - 44.0).max(20.0), 3.0),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
        });

    if target_line.is_some() {
        state.open = false;
        return target_line;
    }

    if state.just_opened {
        state.just_opened = false;
    } else if let Some(pos) = backdrop_clicked_pos {
        if !area_resp.response.rect.contains(pos) {
            state.open = false;
        }
    }

    None
}

/// Renders the Q-style `Ctrl+Shift+P` Command Palette modal.
pub fn show_command_palette(
    ctx: &egui::Context,
    state: &mut CommandPaletteState,
    pal: &ThemePalette,
) -> Option<PaletteCommand> {
    if !state.open {
        return None;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }

    let screen = ctx.screen_rect();
    let mut backdrop_clicked_pos: Option<Pos2> = None;
    egui::Area::new(Id::new("litepy_cmd_palette_backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                bg_r,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 96 } else { 64 }),
            );
            if bg_resp.clicked() {
                backdrop_clicked_pos = bg_resp.interact_pointer_pos();
            }
        });

    let q_lower = state.query.trim().to_lowercase();
    let mut scored: Vec<(i32, CommandDef)> = all_palette_commands()
        .into_iter()
        .filter_map(|def| {
            let hay = format!(
                "{} {} {} {}",
                def.category, def.title, def.shortcut, def.keywords
            )
            .to_lowercase();
            fuzzy_score(&q_lower, &hay).map(|s| (s, def))
        })
        .collect();
    if !q_lower.is_empty() {
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    }

    if scored.is_empty() {
        state.selected_idx = 0;
    } else if state.selected_idx >= scored.len() {
        state.selected_idx = scored.len() - 1;
    }

    let mut picked: Option<PaletteCommand> = None;
    let (up, down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        )
    });
    if !scored.is_empty() {
        if up {
            state.selected_idx = if state.selected_idx == 0 {
                scored.len() - 1
            } else {
                state.selected_idx - 1
            };
        } else if down {
            state.selected_idx = (state.selected_idx + 1) % scored.len();
        } else if enter {
            picked = Some(scored[state.selected_idx].1.cmd.clone());
        }
    }

    let modal_w = 540.0_f32.min(screen.width() - 32.0).max(340.0);
    let x = (screen.center().x - modal_w * 0.5).round();
    let y = (screen.top() + 68.0).min((screen.bottom() - 280.0).max(20.0));

    let area_resp = egui::Area::new(Id::new("litepy_cmd_palette_modal"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            let card = egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(16.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 12.0),
                    blur: 28.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 145 } else { 46 }),
                })
                .inner_margin(Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 24.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // Command search input
                    egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.5_f32, pal.secondary.gamma_multiply(0.65)))
                        .rounding(Rounding::same(11.0))
                        .inner_margin(Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (pr, _) =
                                    ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::hover());
                                ui.painter()
                                    .rect_filled(pr, Rounding::same(6.0), pal.secondary_soft);
                                let pg = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        ">".to_string(),
                                        FontId::monospace(12.0),
                                        pal.secondary,
                                    )
                                });
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    pr.center(),
                                    pg,
                                    pal.secondary,
                                );

                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.query)
                                        .frame(false)
                                        .desired_width(ui.available_width() - 56.0)
                                        .hint_text(
                                            RichText::new("输入命令名或关键字 (Ctrl+Shift+P)…")
                                                .size(13.0)
                                                .color(pal.text_muted),
                                        ),
                                );
                                if state.focus_input_next_frame {
                                    resp.request_focus();
                                    state.focus_input_next_frame = false;
                                }
                                if resp.changed() {
                                    state.selected_idx = 0;
                                }

                                let cnt = format!("{} 条", scored.len());
                                let cg = ui.fonts(|f| {
                                    f.layout_no_wrap(cnt, FontId::proportional(10.5), pal.text_muted)
                                });
                                let (cr, _) = ui.allocate_exact_size(
                                    Vec2::new((cg.size().x + 12.0).ceil(), 20.0),
                                    Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(cr, Rounding::same(7.0), pal.bg_rail);
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    cr.center(),
                                    cg,
                                    pal.text_muted,
                                );
                            });
                        });

                    if scored.is_empty() {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("未找到匹配的命令")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        });
                        ui.add_space(6.0);
                    } else {
                        ScrollArea::vertical()
                            .id_salt("cmd_palette_results_scroll")
                            .max_height(330.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, (_, def)) in scored.iter().enumerate() {
                                    let selected = idx == state.selected_idx;
                                    let row_w = ui.available_width();
                                    let (rr, r_resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 30.0),
                                        Sense::click(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.accent_soft,
                                        );
                                        ui.painter().rect_stroke(
                                            rr,
                                            Rounding::same(9.0),
                                            Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)),
                                        );
                                    } else if r_resp.hovered() {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.bg_hover,
                                        );
                                    }

                                    let (cat_fg, cat_bg) = category_colors(def.category, pal);
                                    let cat_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            def.category.to_string(),
                                            FontId::proportional(10.0),
                                            cat_fg,
                                        )
                                    });
                                    let cat_w = (cat_g.size().x + 12.0).ceil().max(34.0);
                                    let cat_r = Rect::from_center_size(
                                        Pos2::new(rr.left() + 8.0 + cat_w * 0.5, rr.center().y),
                                        Vec2::new(cat_w, 18.0),
                                    );
                                    ui.painter().rect_filled(cat_r, Rounding::same(6.0), cat_bg);
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        cat_r.center(),
                                        cat_g,
                                        cat_fg,
                                    );

                                    let mut right_limit = rr.right() - 8.0;
                                    if !def.shortcut.is_empty() {
                                        let sc_g = ui.fonts(|f| {
                                            f.layout_no_wrap(
                                                def.shortcut.to_string(),
                                                FontId::monospace(10.0),
                                                pal.text_secondary,
                                            )
                                        });
                                        let sc_w = (sc_g.size().x + 12.0).ceil();
                                        let sc_r = Rect::from_center_size(
                                            Pos2::new(
                                                rr.right() - 8.0 - sc_w * 0.5,
                                                rr.center().y,
                                            ),
                                            Vec2::new(sc_w, 19.0),
                                        );
                                        ui.painter().rect_filled(
                                            sc_r,
                                            Rounding::same(6.0),
                                            pal.bg_rail,
                                        );
                                        ui.painter().rect_stroke(
                                            sc_r,
                                            Rounding::same(6.0),
                                            Stroke::new(1.0_f32, pal.border),
                                        );
                                        theme::paint_galley_centered(
                                            ui.painter(),
                                            sc_r.center(),
                                            sc_g,
                                            pal.text_secondary,
                                        );
                                        right_limit = sc_r.left() - 8.0;
                                    }

                                    let title_fg = if selected {
                                        pal.accent
                                    } else {
                                        pal.text_primary
                                    };
                                    let title_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            def.title.to_string(),
                                            FontId::proportional(12.5),
                                            title_fg,
                                        )
                                    });
                                    let title_x = cat_r.right() + 9.0;
                                    let clip = Rect::from_min_max(
                                        Pos2::new(title_x, rr.top()),
                                        Pos2::new(right_limit.max(title_x), rr.bottom()),
                                    );
                                    theme::paint_galley_left_centered(
                                        &ui.painter().with_clip_rect(clip),
                                        title_x,
                                        rr.center().y,
                                        title_g,
                                        title_fg,
                                    );

                                    if selected && (up || down) {
                                        r_resp.scroll_to_me(None);
                                    }
                                    if r_resp.clicked() {
                                        picked = Some(def.cmd.clone());
                                    }
                                }
                            });
                    }
                });

            let cr = card.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 24.0, cr.top() + 2.5),
                Vec2::new((cr.width() - 48.0).max(20.0), 3.0),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
        });

    if picked.is_some() {
        state.open = false;
        return picked;
    }

    if state.just_opened {
        state.just_opened = false;
    } else if let Some(pos) = backdrop_clicked_pos {
        if !area_resp.response.rect.contains(pos) {
            state.open = false;
        }
    }

    None
}

/// Renders the Q-style `Ctrl+Shift+O` File Symbol Outline modal.
/// Returns `Some((line_1based, col_0based))` when the user picks a symbol.
pub fn show_symbol_outline(
    ctx: &egui::Context,
    state: &mut SymbolOutlineState,
    symbols: &[FileSymbol],
    pal: &ThemePalette,
) -> Option<(usize, usize)> {
    if !state.open {
        return None;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }

    let screen = ctx.screen_rect();
    let mut backdrop_clicked_pos: Option<Pos2> = None;
    egui::Area::new(Id::new("litepy_symbol_outline_backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                bg_r,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 96 } else { 64 }),
            );
            if bg_resp.clicked() {
                backdrop_clicked_pos = bg_resp.interact_pointer_pos();
            }
        });

    let q_lower = state.query.trim().to_lowercase();
    let mut filtered: Vec<(i32, &FileSymbol)> = symbols
        .iter()
        .filter_map(|sym| {
            let hay = match &sym.parent {
                Some(p) => format!("{}.{} {} {}", p, sym.name, sym.kind.badge(), sym.detail)
                    .to_lowercase(),
                None => format!("{} {} {}", sym.name, sym.kind.badge(), sym.detail).to_lowercase(),
            };
            fuzzy_score(&q_lower, &hay).map(|s| (s, sym))
        })
        .collect();
    if !q_lower.is_empty() {
        filtered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.line.cmp(&b.1.line)));
    }

    if filtered.is_empty() {
        state.selected_idx = 0;
    } else if state.selected_idx >= filtered.len() {
        state.selected_idx = filtered.len() - 1;
    }

    let mut picked: Option<(usize, usize)> = None;
    let (up, down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        )
    });
    if !filtered.is_empty() {
        if up {
            state.selected_idx = if state.selected_idx == 0 {
                filtered.len() - 1
            } else {
                state.selected_idx - 1
            };
        } else if down {
            state.selected_idx = (state.selected_idx + 1) % filtered.len();
        } else if enter {
            let sym = filtered[state.selected_idx].1;
            picked = Some((sym.line, sym.col));
        }
    }

    let modal_w = 500.0_f32.min(screen.width() - 32.0).max(320.0);
    let x = (screen.center().x - modal_w * 0.5).round();
    let y = (screen.top() + 72.0).min((screen.bottom() - 260.0).max(20.0));

    let area_resp = egui::Area::new(Id::new("litepy_symbol_outline_modal"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            let card = egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(16.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 12.0),
                    blur: 28.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 145 } else { 46 }),
                })
                .inner_margin(Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 24.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // Symbol filter input
                    egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.5_f32, pal.cyan.gamma_multiply(0.6)))
                        .rounding(Rounding::same(11.0))
                        .inner_margin(Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (ar, _) =
                                    ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::hover());
                                ui.painter()
                                    .rect_filled(ar, Rounding::same(6.0), pal.cyan_soft);
                                let ag = ui.fonts(|f| {
                                    f.layout_no_wrap("@".to_string(), FontId::monospace(11.5), pal.cyan)
                                });
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    ar.center(),
                                    ag,
                                    pal.cyan,
                                );

                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.query)
                                        .frame(false)
                                        .desired_width(ui.available_width() - 56.0)
                                        .hint_text(
                                            RichText::new("筛选当前文件的函数 / 类 / 方法 (Ctrl+Shift+O)…")
                                                .size(12.5)
                                                .color(pal.text_muted),
                                        ),
                                );
                                if state.focus_input_next_frame {
                                    resp.request_focus();
                                    state.focus_input_next_frame = false;
                                }
                                if resp.changed() {
                                    state.selected_idx = 0;
                                }

                                let cnt = format!("{} 项", filtered.len());
                                let cg = ui.fonts(|f| {
                                    f.layout_no_wrap(cnt, FontId::proportional(10.5), pal.text_muted)
                                });
                                let (cr, _) = ui.allocate_exact_size(
                                    Vec2::new((cg.size().x + 12.0).ceil(), 20.0),
                                    Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(cr, Rounding::same(7.0), pal.bg_rail);
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    cr.center(),
                                    cg,
                                    pal.text_muted,
                                );
                            });
                        });

                    if filtered.is_empty() {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("当前文件未找到匹配的符号")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        });
                        ui.add_space(6.0);
                    } else {
                        ScrollArea::vertical()
                            .id_salt("symbol_outline_scroll")
                            .max_height(310.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, (_, sym)) in filtered.iter().enumerate() {
                                    let selected = idx == state.selected_idx;
                                    let row_w = ui.available_width();
                                    let (rr, r_resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 30.0),
                                        Sense::click(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.accent_soft,
                                        );
                                        ui.painter().rect_stroke(
                                            rr,
                                            Rounding::same(9.0),
                                            Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)),
                                        );
                                    } else if r_resp.hovered() {
                                        ui.painter().rect_filled(
                                            rr,
                                            Rounding::same(9.0),
                                            pal.bg_hover,
                                        );
                                    }

                                    let (k_fg, k_bg) = symbol_kind_colors(sym.kind, pal);
                                    let bg_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            sym.kind.badge().to_string(),
                                            FontId::monospace(9.5),
                                            k_fg,
                                        )
                                    });
                                    let bw = (bg_g.size().x + 10.0).clamp(32.0, 52.0);
                                    let br = Rect::from_center_size(
                                        Pos2::new(rr.left() + 8.0 + bw * 0.5, rr.center().y),
                                        Vec2::new(bw, 18.0),
                                    );
                                    ui.painter().rect_filled(br, Rounding::same(6.0), k_bg);
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        br.center(),
                                        bg_g,
                                        k_fg,
                                    );

                                    // Right-aligned `L{line}` pill
                                    let ln_text = format!("L{}", sym.line);
                                    let ln_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            ln_text,
                                            FontId::monospace(10.0),
                                            pal.text_muted,
                                        )
                                    });
                                    let ln_w = (ln_g.size().x + 10.0).ceil();
                                    let ln_r = Rect::from_center_size(
                                        Pos2::new(rr.right() - 8.0 - ln_w * 0.5, rr.center().y),
                                        Vec2::new(ln_w, 18.0),
                                    );
                                    ui.painter().rect_filled(
                                        ln_r,
                                        Rounding::same(6.0),
                                        pal.bg_rail,
                                    );
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        ln_r.center(),
                                        ln_g,
                                        pal.text_muted,
                                    );

                                    let display_name = match &sym.parent {
                                        Some(p) => format!("{}.{}", p, sym.name),
                                        None => sym.name.clone(),
                                    };
                                    let name_fg = if selected {
                                        pal.accent
                                    } else {
                                        pal.text_primary
                                    };
                                    let name_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            display_name,
                                            FontId::monospace(12.0),
                                            name_fg,
                                        )
                                    });
                                    let name_x = br.right() + 8.0;
                                    let name_w = name_g.size().x;
                                    let name_clip = Rect::from_min_max(
                                        Pos2::new(name_x, rr.top()),
                                        Pos2::new((ln_r.left() - 6.0).max(name_x), rr.bottom()),
                                    );
                                    theme::paint_galley_left_centered(
                                        &ui.painter().with_clip_rect(name_clip),
                                        name_x,
                                        rr.center().y,
                                        name_g,
                                        name_fg,
                                    );

                                    let det_x = name_x + name_w + 8.0;
                                    if !sym.detail.is_empty() && det_x + 24.0 < ln_r.left() - 6.0 {
                                        let det_g = ui.fonts(|f| {
                                            f.layout_no_wrap(
                                                sym.detail.clone(),
                                                FontId::proportional(10.5),
                                                pal.text_muted,
                                            )
                                        });
                                        let det_clip = Rect::from_min_max(
                                            Pos2::new(det_x, rr.top()),
                                            Pos2::new(ln_r.left() - 6.0, rr.bottom()),
                                        );
                                        theme::paint_galley_left_centered(
                                            &ui.painter().with_clip_rect(det_clip),
                                            det_x,
                                            rr.center().y,
                                            det_g,
                                            pal.text_muted,
                                        );
                                    }

                                    if selected && (up || down) {
                                        r_resp.scroll_to_me(None);
                                    }
                                    if r_resp.clicked() {
                                        picked = Some((sym.line, sym.col));
                                    }
                                }
                            });
                    }
                });

            let cr = card.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 24.0, cr.top() + 2.5),
                Vec2::new((cr.width() - 48.0).max(20.0), 3.0),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
        });

    if picked.is_some() {
        state.open = false;
        return picked;
    }

    if state.just_opened {
        state.just_opened = false;
    } else if let Some(pos) = backdrop_clicked_pos {
        if !area_resp.response.rect.contains(pos) {
            state.open = false;
        }
    }

    None
}

fn category_colors(cat: &str, pal: &ThemePalette) -> (Color32, Color32) {
    match cat {
        "运行" | "调试" => (pal.success, pal.success_soft),
        "导航" => (pal.cyan, pal.cyan_soft),
        "编辑" => (pal.accent, pal.accent_soft),
        "Git" | "主题" => (pal.secondary, pal.secondary_soft),
        _ => (pal.warning, pal.folder_soft),
    }
}

fn symbol_kind_colors(kind: SymbolKind, pal: &ThemePalette) -> (Color32, Color32) {
    match kind {
        SymbolKind::Function => (pal.accent, pal.accent_soft),
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Trait => {
            (pal.warning, pal.folder_soft)
        }
        SymbolKind::Method => (pal.cyan, pal.cyan_soft),
        SymbolKind::Variable | SymbolKind::Parameter | SymbolKind::Const => {
            (pal.secondary, pal.secondary_soft)
        }
        SymbolKind::Module => (pal.success, pal.success_soft),
        SymbolKind::Builtin => (pal.accent, pal.accent_soft),
        SymbolKind::Import => (pal.danger, pal.diff_del_bg),
    }
}
