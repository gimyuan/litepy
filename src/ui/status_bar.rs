use eframe::egui::{
    self, Align, Color32, FontId, Layout, Pos2, Rect, Rounding, Sense, Stroke, Vec2,
};
use std::path::Path;

use crate::types::{DebugState, GitRepoSnapshot, LineEnding};
use crate::ui::icons::{self, Icon, MascotMood};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusBarAction {
    OpenGitSidebar,
    ToggleDebugPanel,
    OpenProblemsTab,
    OpenSettings,
    ToggleWordWrap,
    ToggleLineEnding,
}

pub struct StatusBarInfo<'a> {
    pub git_snapshot: &'a GitRepoSnapshot,
    pub debug_state: &'a DebugState,
    pub script_running: bool,
    pub mascot_mood: MascotMood,
    pub diagnostic_errors: usize,
    pub diagnostic_warnings: usize,
    pub cursor_line: usize,
    pub cursor_col: usize,
    pub active_file_encoding: &'a str,
    pub line_ending: Option<LineEnding>,
    pub word_wrap: bool,
    pub python_path: &'a str,
    pub memory_mb: f64,
    pub status_message: Option<&'a str>,
}

pub fn show(
    ui: &mut egui::Ui,
    info: &StatusBarInfo<'_>,
    pal: &ThemePalette,
) -> Option<StatusBarAction> {
    let mut action = None;

    // Gentle 1px top hairline blending smoothly with the panel above
    let rect = ui.max_rect();
    ui.painter().line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(1.0_f32, pal.border),
    );

    // Unified font family & size + unified 22px slot height across the ENTIRE status bar
    let font = FontId::proportional(11.0);
    let chip_h = 22.0;
    let chip_r = Rounding::same(11.0);

    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;

        // Left Pill 1: Soft pastel Git chip
        if info.git_snapshot.is_repo {
            let dirty_count = info.git_snapshot.entries.len();
            let branch = if info.git_snapshot.branch.is_empty() {
                "HEAD"
            } else {
                info.git_snapshot.branch.as_str()
            };
            let mut label = branch.to_string();
            if info.git_snapshot.ahead > 0 {
                label.push_str(&format!(" +{}", info.git_snapshot.ahead));
            }
            if info.git_snapshot.behind > 0 {
                label.push_str(&format!(" -{}", info.git_snapshot.behind));
            }

            let galley = ui.fonts(|f| f.layout_no_wrap(label, font.clone(), pal.secondary));
            let badge_w = if dirty_count > 0 { 22.0 } else { 0.0 };
            let w = (galley.size().x + 30.0 + badge_w).ceil();
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, chip_h), Sense::click());
            let bg = if resp.hovered() {
                pal.bg_hover
            } else {
                pal.secondary_soft
            };
            ui.painter().rect_filled(r, chip_r, bg);

            let icon_r = Rect::from_center_size(
                Pos2::new(r.left() + 13.0, r.center().y),
                Vec2::splat(12.0),
            );
            icons::paint_icon(ui.painter(), icon_r, Icon::GitBranch, pal.secondary);
            theme::paint_galley_left_centered(
                ui.painter(),
                r.left() + 23.0,
                r.center().y,
                galley,
                pal.secondary,
            );
            if dirty_count > 0 {
                let bc = Pos2::new(r.right() - 12.0, r.center().y);
                ui.painter().circle_filled(bc, 7.0, pal.warning);
                let num_g = ui.fonts(|f| {
                    f.layout_no_wrap(
                        dirty_count.to_string(),
                        FontId::proportional(9.0),
                        Color32::from_rgb(0x16, 0x18, 0x28),
                    )
                });
                theme::paint_galley_centered(
                    ui.painter(),
                    bc,
                    num_g,
                    Color32::from_rgb(0x16, 0x18, 0x28),
                );
            }
            if resp.on_hover_text("打开源代码管理面板").clicked() {
                action = Some(StatusBarAction::OpenGitSidebar);
            }
        } else {
            let galley =
                ui.fonts(|f| f.layout_no_wrap("非 Git 仓库".to_string(), font.clone(), pal.text_muted));
            let w = (galley.size().x + 30.0).ceil();
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, chip_h), Sense::click());
            ui.painter().rect_filled(
                r,
                chip_r,
                if resp.hovered() {
                    pal.bg_hover
                } else {
                    pal.bg_surface.gamma_multiply(0.85)
                },
            );
            let icon_r = Rect::from_center_size(
                Pos2::new(r.left() + 13.0, r.center().y),
                Vec2::splat(11.5),
            );
            icons::paint_icon(ui.painter(), icon_r, Icon::GitBranch, pal.text_muted);
            theme::paint_galley_left_centered(
                ui.painter(),
                r.left() + 23.0,
                r.center().y,
                galley,
                pal.text_muted,
            );
            if resp.on_hover_text("打开源代码管理面板").clicked() {
                action = Some(StatusBarAction::OpenGitSidebar);
            }
        }

        // Left Pill 2: Unified Cohesive Mascot + Run/Debug Status Capsule ([🐍 调试 · 空闲])
        let (dbg_bg, dbg_label, dbg_color) = if info.script_running {
            (pal.success_soft, "运行中".to_string(), pal.success)
        } else {
            match info.debug_state {
                DebugState::Idle => (
                    pal.bg_surface.gamma_multiply(0.85),
                    "调试 · 空闲".to_string(),
                    pal.text_secondary,
                ),
                DebugState::Starting => (pal.accent_soft, "调试 · 启动中…".to_string(), pal.accent),
                DebugState::Running => (pal.success_soft, "调试 · 运行中".to_string(), pal.success),
                DebugState::Paused { file, line, .. } => {
                    let name = file
                        .as_deref()
                        .and_then(Path::file_name)
                        .and_then(|s| s.to_str())
                        .unwrap_or("script");
                    (pal.debug_line_bg, format!("已暂停 {}:{}", name, line), pal.warning)
                }
                DebugState::Terminated => (
                    pal.bg_surface.gamma_multiply(0.85),
                    "调试 · 已停止".to_string(),
                    pal.text_secondary,
                ),
            }
        };

        let dbg_galley = ui.fonts(|f| f.layout_no_wrap(dbg_label, font.clone(), dbg_color));
        let dbg_w = (dbg_galley.size().x + 35.0).ceil();
        let (dbg_r, dbg_resp) = ui.allocate_exact_size(Vec2::new(dbg_w, chip_h), Sense::click());
        ui.painter().rect_filled(
            dbg_r,
            chip_r,
            if dbg_resp.hovered() {
                pal.bg_hover
            } else {
                dbg_bg
            },
        );
        let mascot_r = Rect::from_center_size(
            Pos2::new(dbg_r.left() + 13.0, dbg_r.center().y),
            Vec2::splat(16.0),
        );
        icons::draw_chibi_mascot(ui.painter(), mascot_r, info.mascot_mood, pal);
        theme::paint_galley_left_centered(
            ui.painter(),
            dbg_r.left() + 25.0,
            dbg_r.center().y,
            dbg_galley,
            dbg_color,
        );
        if dbg_resp.on_hover_text("展开 / 收起底部调试面板").clicked() {
            action = Some(StatusBarAction::ToggleDebugPanel);
        }

        // Left Pill 3: Clickable Live Python Diagnostics pill (`0 问题` / `N 错误`)
        let (diag_label, diag_fg, diag_bg) = if info.diagnostic_errors > 0 {
            (
                format!("{} 错误", info.diagnostic_errors),
                pal.danger,
                pal.diff_del_bg,
            )
        } else if info.diagnostic_warnings > 0 {
            (
                format!("{} 警告", info.diagnostic_warnings),
                pal.warning,
                pal.folder_soft,
            )
        } else {
            ("0 问题".to_string(), pal.success, pal.success_soft)
        };
        let diag_g = ui.fonts(|f| f.layout_no_wrap(diag_label, font.clone(), diag_fg));
        let diag_w = (diag_g.size().x + 26.0).ceil();
        let (diag_r, diag_resp) = ui.allocate_exact_size(Vec2::new(diag_w, chip_h), Sense::click());
        ui.painter().rect_filled(
            diag_r,
            chip_r,
            if diag_resp.hovered() {
                pal.bg_hover
            } else {
                diag_bg
            },
        );
        ui.painter().circle_filled(
            Pos2::new(diag_r.left() + 10.0, diag_r.center().y),
            3.2,
            diag_fg,
        );
        theme::paint_galley_left_centered(
            ui.painter(),
            diag_r.left() + 18.0,
            diag_r.center().y,
            diag_g,
            diag_fg,
        );
        if diag_resp
            .on_hover_text("点击打开底部「问题」面板查看 Python 实时语法诊断")
            .clicked()
        {
            action = Some(StatusBarAction::OpenProblemsTab);
        }

        // Optional transient status toast with painted center dot
        if let Some(msg) = info.status_message {
            paint_center_dot(ui, chip_h, pal.text_muted);
            let msg_g = ui.fonts(|f| f.layout_no_wrap(msg.to_string(), font.clone(), pal.text_secondary));
            let (mr, _) = ui.allocate_exact_size(Vec2::new(msg_g.size().x.ceil(), chip_h), Sense::hover());
            theme::paint_galley_left_centered(ui.painter(), mr.left(), mr.center().y, msg_g, pal.text_secondary);
        }

        // Right-aligned items — EVERY item uses the exact same `chip_h` (22px) and unified `FontId::proportional(11.0)`!
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            // 1. Soft pastel RAM chip
            let (ram_fg, ram_bg) = if info.memory_mb < 160.0 {
                (pal.cyan, pal.cyan_soft)
            } else if info.memory_mb < 280.0 {
                (pal.warning, pal.debug_line_bg)
            } else {
                (pal.danger, pal.diff_del_bg)
            };
            let ram_text = format!("RAM {:.1} MB", info.memory_mb);
            let ram_galley = ui.fonts(|f| f.layout_no_wrap(ram_text, font.clone(), ram_fg));
            let (ram_r, ram_resp) = ui.allocate_exact_size(
                Vec2::new((ram_galley.size().x + 18.0).ceil(), chip_h),
                Sense::hover(),
            );
            ui.painter().rect_filled(ram_r, chip_r, ram_bg);
            theme::paint_galley_centered(ui.painter(), ram_r.center(), ram_galley, ram_fg);
            ram_resp.on_hover_text("LitePy 进程当前内存占用");

            // 2. Soft pastel Python chip with crisp painted center dot between "Python" and interpreter name
            let py_short = Path::new(info.python_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(info.python_path);
            let py_prefix = ui.fonts(|f| f.layout_no_wrap("Python".to_string(), font.clone(), pal.accent));
            let py_name = ui.fonts(|f| f.layout_no_wrap(py_short.to_string(), font.clone(), pal.accent));
            let dot_slot = 10.0;
            let py_inner_w = py_prefix.size().x + dot_slot + py_name.size().x;
            let (py_r, py_resp) = ui.allocate_exact_size(
                Vec2::new((py_inner_w + 18.0).ceil(), chip_h),
                Sense::click(),
            );
            ui.painter().rect_filled(
                py_r,
                chip_r,
                if py_resp.hovered() {
                    pal.bg_hover
                } else {
                    pal.accent_soft
                },
            );
            let py_x = (py_r.center().x - py_inner_w * 0.5).round();
            let py_cy = py_r.center().y;
            let pre_w = py_prefix.size().x;
            theme::paint_galley_left_centered(ui.painter(), py_x, py_cy, py_prefix, pal.accent);
            ui.painter().circle_filled(
                Pos2::new((py_x + pre_w + dot_slot * 0.5).round(), py_cy.round()),
                1.5,
                pal.accent.gamma_multiply(0.75),
            );
            theme::paint_galley_left_centered(
                ui.painter(),
                py_x + pre_w + dot_slot,
                py_cy,
                py_name,
                pal.accent,
            );
            if py_resp
                .on_hover_text(format!("Python 解释器: {}\n点击打开设置", info.python_path))
                .clicked()
            {
                action = Some(StatusBarAction::OpenSettings);
            }

            // 3. Word Wrap toggle pill (`换行`, Alt+Z)
            let (wrap_fg, wrap_bg) = if info.word_wrap {
                (pal.accent, pal.accent_soft)
            } else {
                (pal.text_muted, pal.bg_surface.gamma_multiply(0.85))
            };
            let wrap_g = ui.fonts(|f| f.layout_no_wrap("换行".to_string(), font.clone(), wrap_fg));
            let (wrap_r, wrap_resp) = ui.allocate_exact_size(
                Vec2::new((wrap_g.size().x + 16.0).ceil(), chip_h),
                Sense::click(),
            );
            ui.painter().rect_filled(
                wrap_r,
                chip_r,
                if wrap_resp.hovered() {
                    pal.bg_hover
                } else {
                    wrap_bg
                },
            );
            if info.word_wrap {
                ui.painter().rect_stroke(
                    wrap_r,
                    chip_r,
                    Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)),
                );
            }
            theme::paint_galley_centered(ui.painter(), wrap_r.center(), wrap_g, wrap_fg);
            if wrap_resp
                .on_hover_text(if info.word_wrap {
                    "自动换行已开启 · 点击关闭 (Alt+Z)"
                } else {
                    "自动换行已关闭 · 点击开启 (Alt+Z)"
                })
                .clicked()
            {
                action = Some(StatusBarAction::ToggleWordWrap);
            }

            // 4. Clickable Line Ending chip (`LF` / `CRLF`) when a document is active
            if let Some(le) = info.line_ending {
                let le_g_measure = ui.fonts(|f| {
                    f.layout_no_wrap(le.label().to_string(), font.clone(), pal.text_secondary)
                });
                let (le_r, le_resp) = ui.allocate_exact_size(
                    Vec2::new((le_g_measure.size().x + 16.0).ceil(), chip_h),
                    Sense::click(),
                );
                let le_fg = if le_resp.hovered() {
                    pal.accent
                } else {
                    pal.text_secondary
                };
                ui.painter().rect_filled(
                    le_r,
                    chip_r,
                    if le_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.bg_surface.gamma_multiply(0.85)
                    },
                );
                let le_g = if le_resp.hovered() {
                    ui.fonts(|f| f.layout_no_wrap(le.label().to_string(), font.clone(), le_fg))
                } else {
                    le_g_measure
                };
                theme::paint_galley_centered(ui.painter(), le_r.center(), le_g, le_fg);
                if le_resp
                    .on_hover_text(format!("当前行尾序列: {} · 点击切换 LF / CRLF", le.label()))
                    .clicked()
                {
                    action = Some(StatusBarAction::ToggleLineEnding);
                }
            }

            // 5. Encoding (`UTF-8`) in unified 22px slot
            let enc_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    info.active_file_encoding.to_string(),
                    font.clone(),
                    pal.text_secondary,
                )
            });
            let (enc_r, _) =
                ui.allocate_exact_size(Vec2::new(enc_g.size().x.ceil(), chip_h), Sense::hover());
            theme::paint_galley_centered(ui.painter(), enc_r.center(), enc_g, pal.text_secondary);

            // 6. Crisp painted center dot separator (guaranteed dead-center!)
            paint_center_dot(ui, chip_h, pal.text_muted);

            // 7. Cursor position (`Ln X, Col Y`) in unified 22px slot & same font
            let pos_text = format!("Ln {}, Col {}", info.cursor_line, info.cursor_col);
            let pos_g = ui.fonts(|f| f.layout_no_wrap(pos_text, font.clone(), pal.text_secondary));
            let (pos_r, _) =
                ui.allocate_exact_size(Vec2::new(pos_g.size().x.ceil(), chip_h), Sense::hover());
            theme::paint_galley_centered(ui.painter(), pos_r.center(), pos_g, pal.text_secondary);
        });
    });

    action
}

fn paint_center_dot(ui: &mut egui::Ui, slot_h: f32, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(6.0, slot_h), Sense::hover());
    ui.painter()
        .circle_filled(Pos2::new(r.center().x.round(), r.center().y.round()), 1.5, color);
}
