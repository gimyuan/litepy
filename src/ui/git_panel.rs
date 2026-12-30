use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};

use crate::types::{GitFileEntry, GitFileStatus, GitRepoSnapshot};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone)]
pub enum GitPanelAction {
    Refresh,
    Pull,
    Push,
    Commit(String),
    StageAll,
    StageFile(String),
    UnstageFile(String),
    DiscardFile(String),
    OpenDiff { path: String, staged: bool },
}

#[derive(Default)]
pub struct GitPanelState {
    pub commit_message: String,
    pub busy: bool,
    pub busy_label: String,
    pub status_banner: Option<(String, bool)>,
}

pub fn show(
    ui: &mut egui::Ui,
    snapshot: &GitRepoSnapshot,
    state: &mut GitPanelState,
    pal: &ThemePalette,
) -> Option<GitPanelAction> {
    let mut action = None;

    // Header row
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("源代码管理")
                .size(11.5)
                .strong()
                .color(pal.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let enabled = !state.busy && snapshot.is_repo;
            if icons::icon_button_enabled(
                ui,
                enabled,
                Vec2::splat(22.0),
                Icon::ArrowUp,
                "推送 (Git Push)",
                false,
                pal.text_secondary,
                pal,
            )
            .clicked()
            {
                action = Some(GitPanelAction::Push);
            }
            if icons::icon_button_enabled(
                ui,
                enabled,
                Vec2::splat(22.0),
                Icon::ArrowDown,
                "拉取 (Git Pull)",
                false,
                pal.text_secondary,
                pal,
            )
            .clicked()
            {
                action = Some(GitPanelAction::Pull);
            }
            if icons::icon_button_enabled(
                ui,
                !state.busy,
                Vec2::splat(22.0),
                Icon::Refresh,
                "刷新 Git 状态",
                false,
                pal.text_secondary,
                pal,
            )
            .clicked()
            {
                action = Some(GitPanelAction::Refresh);
            }
        });
    });

    ui.add_space(8.0);

    // Cute Q-style empty / non-Git card matching Files empty card!
    if !snapshot.is_repo {
        egui::Frame::none()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.2_f32, pal.border))
            .rounding(Rounding::same(14.0))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    let (badge_r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    ui.painter()
                        .rect_filled(badge_r, Rounding::same(12.0), pal.secondary_soft);
                    icons::paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_r.center(), Vec2::splat(20.0)),
                        Icon::GitBranch,
                        pal.secondary,
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("当前目录不是 Git 仓库")
                            .size(12.5)
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("打开包含 .git 的项目文件夹即可查看差异、暂存并一键提交 ~")
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                });
            });
        return action;
    }

    // Branch summary capsule
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let branch = if snapshot.branch.is_empty() {
            "HEAD"
        } else {
            snapshot.branch.as_str()
        };
        egui::Frame::none()
            .fill(pal.secondary_soft)
            .rounding(Rounding::same(9.0))
            .inner_margin(Margin::symmetric(8.0, 2.5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                    icons::paint_icon(ui.painter(), r, Icon::GitBranch, pal.secondary);
                    ui.label(
                        RichText::new(branch)
                            .size(11.5)
                            .strong()
                            .color(pal.secondary),
                    );
                });
            });

        if snapshot.ahead > 0 {
            theme::badge(
                ui,
                &format!("+{}", snapshot.ahead),
                pal.success,
                pal.success_soft,
            );
        }
        if snapshot.behind > 0 {
            theme::badge(
                ui,
                &format!("-{}", snapshot.behind),
                pal.warning,
                pal.debug_line_bg,
            );
        }
        if state.busy {
            ui.spinner();
            ui.label(
                RichText::new(&state.busy_label)
                    .size(11.0)
                    .color(pal.text_secondary),
            );
        }
    });

    ui.add_space(8.0);

    let staged_entries: Vec<&GitFileEntry> = snapshot
        .entries
        .iter()
        .filter(|e| e.index_status.is_some())
        .collect();
    let unstaged_entries: Vec<&GitFileEntry> = snapshot
        .entries
        .iter()
        .filter(|e| e.worktree_status.is_some())
        .collect();

    // Commit Q-style sub-card
    egui::Frame::none()
        .fill(pal.bg_rail)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::same(8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            let edit_resp = egui::Frame::none()
                .fill(pal.bg_editor)
                .stroke(Stroke::new(1.0_f32, pal.border_strong))
                .rounding(Rounding::same(9.0))
                .inner_margin(Margin::symmetric(8.0, 6.0))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut state.commit_message)
                            .frame(false)
                            .hint_text(
                                RichText::new("输入提交说明 (Ctrl+Enter 提交)…")
                                    .color(pal.text_muted),
                            )
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner;

            let can_commit = !state.busy
                && !state.commit_message.trim().is_empty()
                && !staged_entries.is_empty();

            if edit_resp.has_focus()
                && can_commit
                && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter))
            {
                action = Some(GitPanelAction::Commit(
                    state.commit_message.trim().to_string(),
                ));
            }

            ui.add_space(6.0);

            // Direct-painted full-width rounded accent `提交更改` pill button
            let commit_label = if staged_entries.is_empty() {
                "提交更改（先暂存文件）".to_string()
            } else {
                format!("提交更改 ({} 个已暂存)", staged_entries.len())
            };
            let (btn_r, btn_resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 30.0),
                if can_commit {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let (btn_bg, btn_fg) = if can_commit {
                (
                    if btn_resp.hovered() {
                        pal.accent.gamma_multiply(0.92)
                    } else {
                        pal.accent
                    },
                    Color32::WHITE,
                )
            } else {
                (pal.bg_hover, pal.text_muted)
            };
            ui.painter()
                .rect_filled(btn_r, Rounding::same(10.0), btn_bg);
            ui.painter().text(
                btn_r.center(),
                Align2::CENTER_CENTER,
                commit_label,
                FontId::proportional(12.0),
                btn_fg,
            );
            if can_commit && btn_resp.clicked() {
                action = Some(GitPanelAction::Commit(
                    state.commit_message.trim().to_string(),
                ));
            }
        });

    if let Some((msg, is_err)) = &state.status_banner {
        ui.add_space(5.0);
        let (fg, bg) = if *is_err {
            (pal.danger, pal.diff_del_bg)
        } else {
            (pal.success, pal.success_soft)
        };
        egui::Frame::none()
            .fill(bg)
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(8.0, 4.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(msg).size(11.0).color(fg));
            });
    } else if let Some(err) = &snapshot.error {
        ui.add_space(5.0);
        egui::Frame::none()
            .fill(pal.diff_del_bg)
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(8.0, 4.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(err).size(11.0).color(pal.danger));
            });
    }

    ui.add_space(8.0);

    ScrollArea::vertical()
        .id_salt("git_panel_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Staged changes sub-card
            git_section_card(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::CollapsingHeader::new(
                    RichText::new(format!("已暂存更改 ({})", staged_entries.len()))
                        .size(11.5)
                        .strong()
                        .color(pal.text_secondary),
                )
                .id_salt("git_staged_section")
                .default_open(true)
                .show(ui, |ui| {
                    if staged_entries.is_empty() {
                        ui.label(
                            RichText::new("暂无已暂存更改")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    } else {
                        for entry in &staged_entries {
                            if let Some(status) = entry.index_status {
                                if let Some(a) = render_file_row(
                                    ui,
                                    &entry.path,
                                    status,
                                    true,
                                    !state.busy,
                                    pal,
                                ) {
                                    action = Some(a);
                                }
                            }
                        }
                    }
                });
            });

            ui.add_space(6.0);

            // Unstaged changes sub-card
            git_section_card(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("未暂存更改 ({})", unstaged_entries.len()))
                            .size(11.5)
                            .strong()
                            .color(pal.text_secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !unstaged_entries.is_empty()
                            && icons::icon_button_enabled(
                                ui,
                                !state.busy,
                                Vec2::splat(20.0),
                                Icon::Plus,
                                "全部暂存",
                                false,
                                pal.success,
                                pal,
                            )
                            .clicked()
                        {
                            action = Some(GitPanelAction::StageAll);
                        }
                    });
                });
                ui.add_space(3.0);
                if unstaged_entries.is_empty() {
                    ui.label(
                        RichText::new("工作区干干净净 ~")
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                } else {
                    for entry in &unstaged_entries {
                        if let Some(status) = entry.worktree_status {
                            if let Some(a) = render_file_row(
                                ui,
                                &entry.path,
                                status,
                                false,
                                !state.busy,
                                pal,
                            ) {
                                action = Some(a);
                            }
                        }
                    }
                }
            });

            ui.add_space(6.0);

            // Recent commits sub-card
            git_section_card(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::CollapsingHeader::new(
                    RichText::new(format!("最近提交 ({})", snapshot.recent_commits.len()))
                        .size(11.5)
                        .strong()
                        .color(pal.text_secondary),
                )
                .id_salt("git_commits_section")
                .default_open(false)
                .show(ui, |ui| {
                    if snapshot.recent_commits.is_empty() {
                        ui.label(
                            RichText::new("暂无提交记录")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    } else {
                        for c in &snapshot.recent_commits {
                            egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(Margin::symmetric(8.0, 5.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&c.hash)
                                                .size(11.0)
                                                .monospace()
                                                .color(pal.accent),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(&c.date)
                                                        .size(10.5)
                                                        .color(pal.text_muted),
                                                );
                                            },
                                        );
                                    });
                                    ui.label(
                                        RichText::new(&c.message)
                                            .size(11.5)
                                            .color(pal.text_primary),
                                    );
                                    ui.label(
                                        RichText::new(&c.author)
                                            .size(10.5)
                                            .color(pal.text_muted),
                                    );
                                });
                            ui.add_space(4.0);
                        }
                    }
                });
            });
        });

    action
}

fn git_section_card(pal: &ThemePalette) -> egui::Frame {
    egui::Frame::none()
        .fill(pal.bg_rail)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(8.0, 7.0))
}

fn render_file_row(
    ui: &mut egui::Ui,
    path: &str,
    status: GitFileStatus,
    staged: bool,
    enabled: bool,
    pal: &ThemePalette,
) -> Option<GitPanelAction> {
    let mut action = None;
    let (badge_letter, badge_color) = status_badge(status, pal);

    let row_width = ui.available_width();
    let row_height = 26.0;
    let (row_rect, row_resp) =
        ui.allocate_exact_size(Vec2::new(row_width, row_height), Sense::click());
    let hovered = row_resp.hovered() || ui.rect_contains_pointer(row_rect);

    if hovered {
        ui.painter()
            .rect_filled(row_rect, Rounding::same(7.0), pal.bg_hover);
    }

    let action_area_w = if hovered {
        if staged { 24.0 } else { 46.0 }
    } else {
        0.0
    };

    let badge_x = row_rect.right() - action_area_w - 14.0;
    ui.painter().text(
        Pos2::new(badge_x, row_rect.center().y),
        Align2::CENTER_CENTER,
        badge_letter,
        FontId::monospace(11.0),
        badge_color,
    );

    let dot_center = Pos2::new(row_rect.left() + 10.0, row_rect.center().y);
    ui.painter()
        .circle_filled(dot_center, 3.2, icons::file_lang_color(path, pal));

    let text_max_w = (badge_x - 10.0 - (row_rect.left() + 20.0)).max(20.0);
    let galley = ui.fonts(|f| {
        f.layout(
            path.to_string(),
            FontId::proportional(12.0),
            pal.text_primary,
            f32::INFINITY,
        )
    });
    let text_clip = Rect::from_min_max(
        Pos2::new(row_rect.left() + 20.0, row_rect.top()),
        Pos2::new(row_rect.left() + 20.0 + text_max_w, row_rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).galley(
        Pos2::new(
            row_rect.left() + 20.0,
            row_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        pal.text_primary,
    );

    let mut action_clicked = false;
    if hovered {
        let btn_rect = Rect::from_min_max(
            Pos2::new(row_rect.right() - action_area_w, row_rect.top() + 3.0),
            Pos2::new(row_rect.right() - 2.0, row_rect.bottom() - 3.0),
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if staged {
                    if icons::icon_button_enabled(
                        ui,
                        enabled,
                        Vec2::splat(20.0),
                        Icon::Minus,
                        "取消暂存",
                        false,
                        pal.text_primary,
                        pal,
                    )
                    .clicked()
                    {
                        action = Some(GitPanelAction::UnstageFile(path.to_string()));
                        action_clicked = true;
                    }
                } else {
                    if icons::icon_button_enabled(
                        ui,
                        enabled,
                        Vec2::splat(20.0),
                        Icon::Plus,
                        "暂存更改",
                        false,
                        pal.success,
                        pal,
                    )
                    .clicked()
                    {
                        action = Some(GitPanelAction::StageFile(path.to_string()));
                        action_clicked = true;
                    }
                    if icons::icon_button_enabled(
                        ui,
                        enabled,
                        Vec2::splat(20.0),
                        Icon::Undo,
                        "放弃更改",
                        false,
                        pal.danger,
                        pal,
                    )
                    .clicked()
                    {
                        action = Some(GitPanelAction::DiscardFile(path.to_string()));
                        action_clicked = true;
                    }
                }
            });
        });
    }

    if !action_clicked
        && row_resp
            .on_hover_text(format!("查看差异: {}", path))
            .clicked()
    {
        action = Some(GitPanelAction::OpenDiff {
            path: path.to_string(),
            staged,
        });
    }

    action
}

fn status_badge(status: GitFileStatus, pal: &ThemePalette) -> (&'static str, Color32) {
    match status {
        GitFileStatus::Added => ("A", pal.success),
        GitFileStatus::Modified => ("M", pal.warning),
        GitFileStatus::Deleted => ("D", pal.danger),
        GitFileStatus::Renamed => ("R", pal.accent),
        GitFileStatus::Untracked => ("U", pal.cyan),
        GitFileStatus::Conflicted => ("!", pal.danger),
    }
}
