use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};

use crate::types::{GitFileEntry, GitFileStatus, GitRepoSnapshot, GitStashEntry};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone)]
pub enum GitPanelAction {
    Refresh,
    PullKeepLocal,
    Push,
    StashSave,
    StashPop(Option<String>),
    StashDrop(String),
    SetRemoteUrl { remote_name: String, url: String },
    CheckoutBranch(String),
    CreateBranch(String),
    Commit(String),
    StageAll,
    StageFile(String),
    UnstageFile(String),
    DiscardFile(String),
    OpenDiff { path: String, staged: bool },
    OpenCommitDiff(String),
    ResolveConflict { path: String, use_ours: bool },
}

#[derive(Default)]
pub struct GitPanelState {
    pub commit_message: String,
    pub busy: bool,
    pub busy_label: String,
    pub status_banner: Option<(String, bool)>,
    pub editing_remote: bool,
    pub remote_url_input: String,
    pub branch_menu_open: bool,
    pub new_branch_input: String,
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
                "安全拉取远端（自动储藏并保留本地修改）",
                false,
                pal.text_secondary,
                pal,
            )
            .clicked()
            {
                action = Some(GitPanelAction::PullKeepLocal);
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

    // Cute Q-style empty / non-Git card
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

    // Clickable Branch summary capsule (`[🌿 main ▾]`) + ahead/behind badges
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let branch = if snapshot.branch.is_empty() {
            "HEAD"
        } else {
            snapshot.branch.as_str()
        };
        let br_g = ui.fonts(|f| {
            f.layout_no_wrap(branch.to_string(), FontId::proportional(11.5), pal.secondary)
        });
        let br_w = (br_g.size().x + 42.0).ceil();
        let (br_r, br_resp) = ui.allocate_exact_size(Vec2::new(br_w, 22.0), Sense::click());
        ui.painter().rect_filled(
            br_r,
            Rounding::same(9.0),
            if state.branch_menu_open || br_resp.hovered() {
                pal.bg_hover
            } else {
                pal.secondary_soft
            },
        );
        if state.branch_menu_open {
            ui.painter().rect_stroke(
                br_r,
                Rounding::same(9.0),
                Stroke::new(1.1_f32, pal.secondary.gamma_multiply(0.55)),
            );
        }
        let icon_r = Rect::from_center_size(
            Pos2::new(br_r.left() + 13.0, br_r.center().y),
            Vec2::splat(12.0),
        );
        icons::paint_icon(ui.painter(), icon_r, Icon::GitBranch, pal.secondary);
        theme::paint_galley_left_centered(
            ui.painter(),
            br_r.left() + 23.0,
            br_r.center().y,
            br_g,
            pal.secondary,
        );
        let ch_r = Rect::from_center_size(
            Pos2::new(br_r.right() - 10.0, br_r.center().y),
            Vec2::splat(9.5),
        );
        icons::paint_icon(ui.painter(), ch_r, Icon::ChevronDown, pal.secondary);

        if br_resp.on_hover_text("点击切换或新建本地分支").clicked() {
            state.branch_menu_open = !state.branch_menu_open;
        }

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

    // Inline Q-style Branch Switcher & Creator sub-card
    if state.branch_menu_open {
        ui.add_space(6.0);
        egui::Frame::none()
            .fill(pal.bg_rail)
            .stroke(Stroke::new(1.2_f32, pal.secondary.gamma_multiply(0.45)))
            .rounding(Rounding::same(11.0))
            .inner_margin(Margin::same(8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("分支管理 ({})", snapshot.branches.len()))
                            .size(11.0)
                            .strong()
                            .color(pal.secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            Vec2::splat(18.0),
                            Icon::Close,
                            "关闭分支管理",
                            false,
                            pal.text_muted,
                            pal,
                        )
                        .clicked()
                        {
                            state.branch_menu_open = false;
                        }
                    });
                });
                ui.add_space(4.0);

                if snapshot.branches.is_empty() {
                    ui.label(
                        RichText::new("暂无本地分支")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                } else {
                    ScrollArea::vertical()
                        .id_salt("git_branch_list_scroll")
                        .max_height(124.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for b in &snapshot.branches {
                                let is_cur = b == &snapshot.branch;
                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 24.0),
                                    if !is_cur && !state.busy {
                                        Sense::click()
                                    } else {
                                        Sense::hover()
                                    },
                                );
                                if is_cur {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(7.0),
                                        pal.secondary_soft,
                                    );
                                } else if r_resp.hovered() {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(7.0),
                                        pal.bg_hover,
                                    );
                                }
                                let fg = if is_cur {
                                    pal.secondary
                                } else {
                                    pal.text_primary
                                };
                                let g = ui.fonts(|f| {
                                    f.layout_no_wrap(b.clone(), FontId::monospace(11.0), fg)
                                });
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    rr.left() + 8.0,
                                    rr.center().y,
                                    g,
                                    fg,
                                );
                                if is_cur {
                                    let ck = Pos2::new(rr.right() - 12.0, rr.center().y);
                                    ui.painter().circle_filled(ck, 6.0, pal.secondary);
                                    ui.painter().add(egui::Shape::line(
                                        vec![
                                            Pos2::new(ck.x - 2.6, ck.y),
                                            Pos2::new(ck.x - 0.6, ck.y + 2.0),
                                            Pos2::new(ck.x + 2.8, ck.y - 1.9),
                                        ],
                                        Stroke::new(1.4_f32, Color32::WHITE),
                                    ));
                                } else if !state.busy && r_resp.clicked() {
                                    action = Some(GitPanelAction::CheckoutBranch(b.clone()));
                                    state.branch_menu_open = false;
                                }
                            }
                        });
                }

                ui.add_space(6.0);
                // Inline New Branch input + `新建` pill
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let btn_w = 46.0;
                    let input_w = (ui.available_width() - btn_w - 5.0).max(80.0);
                    let edit_resp = egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(7.0, 0.0))
                        .show(ui, |ui| {
                            ui.set_width(input_w - 16.0);
                            ui.set_height(24.0);
                            ui.horizontal_centered(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.new_branch_input)
                                        .frame(false)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY)
                                        .hint_text(
                                            RichText::new("输入新分支名…")
                                                .size(11.0)
                                                .color(pal.text_muted),
                                        ),
                                )
                            })
                            .inner
                        })
                        .inner;

                    let can_create = !state.busy
                        && !state.new_branch_input.trim().is_empty()
                        && !state.new_branch_input.trim().contains(' ');
                    let (cr, c_resp) = ui.allocate_exact_size(
                        Vec2::new(btn_w, 25.0),
                        if can_create {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let (bg, fg) = if can_create {
                        (
                            if c_resp.hovered() {
                                pal.secondary.gamma_multiply(0.92)
                            } else {
                                pal.secondary
                            },
                            Color32::WHITE,
                        )
                    } else {
                        (pal.bg_hover, pal.text_muted)
                    };
                    ui.painter().rect_filled(cr, Rounding::same(8.0), bg);
                    let cg = ui.fonts(|f| {
                        f.layout_no_wrap("新建".to_string(), FontId::proportional(11.0), fg)
                    });
                    theme::paint_galley_centered(ui.painter(), cr.center(), cg, fg);

                    let enter = edit_resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if can_create && (c_resp.clicked() || enter) {
                        let name = state.new_branch_input.trim().to_string();
                        state.new_branch_input.clear();
                        state.branch_menu_open = false;
                        action = Some(GitPanelAction::CreateBranch(name));
                    }
                });
            });
    }

    ui.add_space(7.0);

    // Quick Actions row: 安全拉取 / 储藏 / 恢复 (direct-painted Q-style pills!)
    {
        let avail_w = ui.available_width();
        let gap = 6.0;
        let pull_w = ((avail_w - gap * 2.0) * 0.40).max(76.0);
        let stash_w = ((avail_w - gap * 2.0) * 0.26).max(46.0);
        let pop_w = (avail_w - pull_w - stash_w - gap * 2.0).max(52.0);
        let has_changes = !snapshot.entries.is_empty();
        let stash_count = snapshot.stashes.len();
        let has_stashes = stash_count > 0;
        let enabled_base = !state.busy;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // 1. 安全拉取
            let (pr, p_resp) = ui.allocate_exact_size(
                Vec2::new(pull_w, 26.0),
                if enabled_base {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let (p_bg, p_fg) = if enabled_base {
                (
                    if p_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.accent_soft
                    },
                    pal.accent,
                )
            } else {
                (pal.bg_rail, pal.text_muted)
            };
            ui.painter()
                .rect_filled(pr, Rounding::same(9.0), p_bg);
            ui.painter().rect_stroke(
                pr,
                Rounding::same(9.0),
                Stroke::new(1.0_f32, p_fg.gamma_multiply(0.35)),
            );
            let p_g = ui.fonts(|f| {
                f.layout_no_wrap("安全拉取".to_string(), FontId::proportional(11.0), p_fg)
            });
            let p_inner_w = 13.0 + 4.0 + p_g.size().x;
            let p_x = (pr.center().x - p_inner_w * 0.5).round();
            let p_icon = Rect::from_center_size(
                Pos2::new(p_x + 6.0, pr.center().y),
                Vec2::splat(11.5),
            );
            icons::paint_icon(ui.painter(), p_icon, Icon::ArrowDown, p_fg);
            theme::paint_galley_left_centered(ui.painter(), p_x + 15.0, pr.center().y, p_g, p_fg);
            if p_resp
                .on_hover_text("自动储藏本地修改 -> 拉取远端 -> 恢复本地修改")
                .clicked()
                && enabled_base
            {
                action = Some(GitPanelAction::PullKeepLocal);
            }

            // 2. 储藏
            let can_stash = enabled_base && has_changes;
            let (sr, s_resp) = ui.allocate_exact_size(
                Vec2::new(stash_w, 26.0),
                if can_stash {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let (s_bg, s_fg) = if can_stash {
                (
                    if s_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.secondary_soft
                    },
                    pal.secondary,
                )
            } else {
                (pal.bg_rail, pal.text_muted.gamma_multiply(0.65))
            };
            ui.painter()
                .rect_filled(sr, Rounding::same(9.0), s_bg);
            if can_stash {
                ui.painter().rect_stroke(
                    sr,
                    Rounding::same(9.0),
                    Stroke::new(1.0_f32, s_fg.gamma_multiply(0.35)),
                );
            }
            let s_g = ui.fonts(|f| {
                f.layout_no_wrap("储藏".to_string(), FontId::proportional(11.0), s_fg)
            });
            theme::paint_galley_centered(ui.painter(), sr.center(), s_g, s_fg);
            if s_resp
                .on_hover_text("将当前未提交修改临时存入储藏列表")
                .clicked()
                && can_stash
            {
                action = Some(GitPanelAction::StashSave);
            }

            // 3. 恢复 / 恢复 (N)
            let can_pop = enabled_base && has_stashes;
            let pop_label = if has_stashes {
                format!("恢复 ({})", stash_count)
            } else {
                "恢复".to_string()
            };
            let (rr, r_resp) = ui.allocate_exact_size(
                Vec2::new(pop_w, 26.0),
                if can_pop {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let (r_bg, r_fg) = if can_pop {
                (
                    if r_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.success_soft
                    },
                    pal.success,
                )
            } else {
                (pal.bg_rail, pal.text_muted.gamma_multiply(0.65))
            };
            ui.painter()
                .rect_filled(rr, Rounding::same(9.0), r_bg);
            if can_pop {
                ui.painter().rect_stroke(
                    rr,
                    Rounding::same(9.0),
                    Stroke::new(1.0_f32, r_fg.gamma_multiply(0.35)),
                );
            }
            let r_g = ui.fonts(|f| f.layout_no_wrap(pop_label, FontId::proportional(11.0), r_fg));
            theme::paint_galley_centered(ui.painter(), rr.center(), r_g, r_fg);
            if r_resp
                .on_hover_text("恢复最近一次储藏的本地修改 (git stash pop)")
                .clicked()
                && can_pop
            {
                action = Some(GitPanelAction::StashPop(None));
            }
        });
    }

    ui.add_space(7.0);

    // Compact Remote URL pill/row + inline editor card
    {
        let remote_name = if snapshot.remote_name.trim().is_empty() {
            "origin"
        } else {
            snapshot.remote_name.as_str()
        };
        let has_remote = !snapshot.remote_url.trim().is_empty();

        if !state.editing_remote {
            let row_w = ui.available_width();
            let (row_r, _) = ui.allocate_exact_size(Vec2::new(row_w, 24.0), Sense::hover());
            ui.painter()
                .rect_filled(row_r, Rounding::same(8.0), pal.bg_rail);
            ui.painter().rect_stroke(
                row_r,
                Rounding::same(8.0),
                Stroke::new(1.0_f32, pal.border),
            );

            // Left: remote name badge (`origin`)
            let rn_g = ui.fonts(|f| {
                f.layout_no_wrap(remote_name.to_string(), FontId::monospace(10.0), pal.cyan)
            });
            let rn_w = (rn_g.size().x + 10.0).ceil();
            let rn_r = Rect::from_center_size(
                Pos2::new(row_r.left() + 4.0 + rn_w * 0.5, row_r.center().y),
                Vec2::new(rn_w, 17.0),
            );
            ui.painter()
                .rect_filled(rn_r, Rounding::same(5.5), pal.cyan_soft);
            theme::paint_galley_centered(ui.painter(), rn_r.center(), rn_g, pal.cyan);

            // Right: `修改地址` pill button
            let edit_w = 54.0;
            let edit_r = Rect::from_center_size(
                Pos2::new(row_r.right() - 4.0 - edit_w * 0.5, row_r.center().y),
                Vec2::new(edit_w, 18.0),
            );
            let edit_resp = ui.interact(edit_r, ui.id().with("git_edit_remote_btn"), Sense::click());
            ui.painter().rect_filled(
                edit_r,
                Rounding::same(6.0),
                if edit_resp.hovered() {
                    pal.accent
                } else {
                    pal.accent_soft
                },
            );
            let edit_fg = if edit_resp.hovered() {
                Color32::WHITE
            } else {
                pal.accent
            };
            let edit_g = ui.fonts(|f| {
                f.layout_no_wrap("修改地址".to_string(), FontId::proportional(10.0), edit_fg)
            });
            theme::paint_galley_centered(ui.painter(), edit_r.center(), edit_g, edit_fg);

            // Middle: truncated remote URL
            let url_x = rn_r.right() + 6.0;
            let url_max_w = (edit_r.left() - 6.0 - url_x).max(20.0);
            let url_display = if has_remote {
                snapshot.remote_url.clone()
            } else {
                "未设置远端地址".to_string()
            };
            let url_color = if has_remote {
                pal.text_secondary
            } else {
                pal.text_muted
            };
            let url_g =
                ui.fonts(|f| f.layout_no_wrap(url_display, FontId::monospace(10.0), url_color));
            let clip = Rect::from_min_max(
                Pos2::new(url_x, row_r.top()),
                Pos2::new(url_x + url_max_w, row_r.bottom()),
            );
            theme::paint_galley_left_centered(
                &ui.painter().with_clip_rect(clip),
                url_x,
                row_r.center().y,
                url_g,
                url_color,
            );

            if edit_resp
                .on_hover_text(if has_remote {
                    format!("当前远端: {}\n点击修改仓库远端地址", snapshot.remote_url)
                } else {
                    "点击为当前仓库配置 origin 远端地址".to_string()
                })
                .clicked()
            {
                state.remote_url_input = snapshot.remote_url.clone();
                state.editing_remote = true;
            }
        } else {
            // Inline Q-style Remote URL Editor Card
            egui::Frame::none()
                .fill(pal.bg_rail)
                .stroke(Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.45)))
                .rounding(Rounding::same(11.0))
                .inner_margin(Margin::same(8.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("远端地址 ({})", remote_name))
                            .size(11.0)
                            .strong()
                            .color(pal.accent),
                    );
                    ui.add_space(4.0);
                    let edit_resp = egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(7.0, 4.0))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut state.remote_url_input)
                                    .frame(false)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(
                                        RichText::new("https://github.com/user/repo.git 或 git@...")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    ),
                            )
                        })
                        .inner;

                    ui.add_space(6.0);
                    let can_save = !state.busy && !state.remote_url_input.trim().is_empty();
                    let enter_save = can_save
                        && edit_resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let avail = ui.available_width();
                        let cancel_w = 54.0;
                        let save_w = (avail - cancel_w - 6.0).max(70.0);

                        let (sr, s_resp) = ui.allocate_exact_size(
                            Vec2::new(save_w, 25.0),
                            if can_save {
                                Sense::click()
                            } else {
                                Sense::hover()
                            },
                        );
                        let (s_bg, s_fg) = if can_save {
                            (
                                if s_resp.hovered() {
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
                            .rect_filled(sr, Rounding::same(8.0), s_bg);
                        let sg = ui.fonts(|f| {
                            f.layout_no_wrap("保存地址".to_string(), FontId::proportional(11.0), s_fg)
                        });
                        theme::paint_galley_centered(ui.painter(), sr.center(), sg, s_fg);

                        let (cr, c_resp) =
                            ui.allocate_exact_size(Vec2::new(cancel_w, 25.0), Sense::click());
                        ui.painter().rect_filled(
                            cr,
                            Rounding::same(8.0),
                            if c_resp.hovered() {
                                pal.bg_hover
                            } else {
                                pal.bg_surface
                            },
                        );
                        let cg = ui.fonts(|f| {
                            f.layout_no_wrap(
                                "取消".to_string(),
                                FontId::proportional(11.0),
                                pal.text_secondary,
                            )
                        });
                        theme::paint_galley_centered(
                            ui.painter(),
                            cr.center(),
                            cg,
                            pal.text_secondary,
                        );

                        if (can_save && s_resp.clicked()) || enter_save {
                            action = Some(GitPanelAction::SetRemoteUrl {
                                remote_name: remote_name.to_string(),
                                url: state.remote_url_input.trim().to_string(),
                            });
                            state.editing_remote = false;
                        } else if c_resp.clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Escape))
                        {
                            state.editing_remote = false;
                        }
                    });
                });
        }
    }

    ui.add_space(7.0);

    let conflicted_entries: Vec<&GitFileEntry> = snapshot
        .entries
        .iter()
        .filter(|e| {
            e.index_status == Some(GitFileStatus::Conflicted)
                || e.worktree_status == Some(GitFileStatus::Conflicted)
        })
        .collect();
    let staged_entries: Vec<&GitFileEntry> = snapshot
        .entries
        .iter()
        .filter(|e| {
            e.index_status.is_some()
                && e.index_status != Some(GitFileStatus::Conflicted)
                && e.worktree_status != Some(GitFileStatus::Conflicted)
        })
        .collect();
    let unstaged_entries: Vec<&GitFileEntry> = snapshot
        .entries
        .iter()
        .filter(|e| {
            e.worktree_status.is_some()
                && e.index_status != Some(GitFileStatus::Conflicted)
                && e.worktree_status != Some(GitFileStatus::Conflicted)
        })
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
            let commit_g = ui.fonts(|f| {
                f.layout_no_wrap(commit_label, FontId::proportional(12.0), btn_fg)
            });
            theme::paint_galley_centered(ui.painter(), btn_r.center(), commit_g, btn_fg);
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
            // Conflicted files sub-card (shown prominently whenever merge conflicts exist!)
            if !conflicted_entries.is_empty() {
                egui::Frame::none()
                    .fill(pal.diff_del_bg)
                    .stroke(Stroke::new(1.2_f32, pal.danger.gamma_multiply(0.55)))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(8.0, 7.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(format!("合并冲突 ({})", conflicted_entries.len()))
                                .size(11.5)
                                .strong()
                                .color(pal.danger),
                        );
                        ui.add_space(4.0);
                        for entry in &conflicted_entries {
                            if let Some(a) =
                                render_conflict_row(ui, &entry.path, !state.busy, pal)
                            {
                                action = Some(a);
                            }
                        }
                    });
                ui.add_space(6.0);
            }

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

            if !snapshot.stashes.is_empty() {
                ui.add_space(6.0);

                // Collapsible Stash List Q-style sub-card
                git_section_card(pal).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(
                        RichText::new(format!("储藏列表 ({})", snapshot.stashes.len()))
                            .size(11.5)
                            .strong()
                            .color(pal.secondary),
                    )
                    .id_salt("git_stashes_section")
                    .default_open(true)
                    .show(ui, |ui| {
                        for stash in &snapshot.stashes {
                            if let Some(a) = render_stash_row(ui, stash, !state.busy, pal) {
                                action = Some(a);
                            }
                        }
                    });
                });
            }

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
                            let row_w = ui.available_width();
                            let (cr, c_resp) = ui.allocate_exact_size(
                                Vec2::new(row_w, 54.0),
                                if !state.busy {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            let hovered = c_resp.hovered();
                            ui.painter().rect_filled(
                                cr,
                                Rounding::same(9.0),
                                if hovered { pal.bg_hover } else { pal.bg_editor },
                            );
                            ui.painter().rect_stroke(
                                cr,
                                Rounding::same(9.0),
                                Stroke::new(
                                    1.0_f32,
                                    if hovered {
                                        pal.accent.gamma_multiply(0.55)
                                    } else {
                                        pal.border
                                    },
                                ),
                            );

                            // Top line: hash pill + right-aligned date
                            let hash_y = cr.top() + 13.0;
                            let hash_g = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    c.hash.clone(),
                                    FontId::monospace(10.5),
                                    pal.accent,
                                )
                            });
                            let hash_w = (hash_g.size().x + 10.0).ceil();
                            let hash_r = Rect::from_center_size(
                                Pos2::new(cr.left() + 8.0 + hash_w * 0.5, hash_y),
                                Vec2::new(hash_w, 16.0),
                            );
                            ui.painter().rect_filled(
                                hash_r,
                                Rounding::same(5.0),
                                pal.accent_soft,
                            );
                            theme::paint_galley_centered(
                                ui.painter(),
                                hash_r.center(),
                                hash_g,
                                pal.accent,
                            );

                            let date_g = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    c.date.clone(),
                                    FontId::proportional(10.0),
                                    pal.text_muted,
                                )
                            });
                            let date_x = (cr.right() - 8.0 - date_g.size().x).max(hash_r.right() + 6.0);
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                date_x,
                                hash_y,
                                date_g,
                                pal.text_muted,
                            );

                            // Middle line: clipped commit message
                            let msg_y = cr.top() + 30.0;
                            let msg_g = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    c.message.clone(),
                                    FontId::proportional(11.5),
                                    pal.text_primary,
                                )
                            });
                            let msg_clip = Rect::from_min_max(
                                Pos2::new(cr.left() + 8.0, cr.top() + 21.0),
                                Pos2::new(cr.right() - 8.0, cr.top() + 40.0),
                            );
                            theme::paint_galley_left_centered(
                                &ui.painter().with_clip_rect(msg_clip),
                                cr.left() + 8.0,
                                msg_y,
                                msg_g,
                                pal.text_primary,
                            );

                            // Bottom line: author
                            let auth_y = cr.bottom() - 9.0;
                            let auth_g = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    c.author.clone(),
                                    FontId::proportional(10.0),
                                    pal.text_muted,
                                )
                            });
                            let auth_clip = Rect::from_min_max(
                                Pos2::new(cr.left() + 8.0, cr.bottom() - 17.0),
                                Pos2::new(cr.right() - 8.0, cr.bottom()),
                            );
                            theme::paint_galley_left_centered(
                                &ui.painter().with_clip_rect(auth_clip),
                                cr.left() + 8.0,
                                auth_y,
                                auth_g,
                                pal.text_muted,
                            );

                            if !state.busy
                                && c_resp
                                    .on_hover_text(format!(
                                        "点击查看提交 {} 的完整差异\n{}",
                                        c.hash, c.message
                                    ))
                                    .clicked()
                            {
                                action = Some(GitPanelAction::OpenCommitDiff(c.hash.clone()));
                            }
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

fn render_conflict_row(
    ui: &mut egui::Ui,
    path: &str,
    enabled: bool,
    pal: &ThemePalette,
) -> Option<GitPanelAction> {
    let mut action = None;
    let row_w = ui.available_width();
    let (row_r, row_resp) = ui.allocate_exact_size(Vec2::new(row_w, 28.0), Sense::click());
    if row_resp.hovered() || ui.rect_contains_pointer(row_r) {
        ui.painter()
            .rect_filled(row_r, Rounding::same(7.0), pal.bg_surface.gamma_multiply(0.65));
    }

    // Prominent `冲突` capsule badge
    let badge_g = ui.fonts(|f| {
        f.layout_no_wrap("冲突".to_string(), FontId::proportional(10.0), Color32::WHITE)
    });
    let badge_w = (badge_g.size().x + 10.0).ceil();
    let badge_r = Rect::from_center_size(
        Pos2::new(row_r.left() + 4.0 + badge_w * 0.5, row_r.center().y),
        Vec2::new(badge_w, 18.0),
    );
    ui.painter()
        .rect_filled(badge_r, Rounding::same(6.0), pal.danger);
    theme::paint_galley_centered(ui.painter(), badge_r.center(), badge_g, Color32::WHITE);

    // Always-visible `本地` (ours) & `远端` (theirs) pills on the right
    let pill_w = 34.0;
    let pill_gap = 4.0;
    let pills_total_w = pill_w * 2.0 + pill_gap + 6.0;
    let text_x = badge_r.right() + 6.0;
    let text_max_w = (row_r.right() - pills_total_w - text_x).max(20.0);

    let name_g = ui.fonts(|f| {
        f.layout_no_wrap(path.to_string(), FontId::proportional(11.5), pal.text_primary)
    });
    let clip = Rect::from_min_max(
        Pos2::new(text_x, row_r.top()),
        Pos2::new(text_x + text_max_w, row_r.bottom()),
    );
    theme::paint_galley_left_centered(
        &ui.painter().with_clip_rect(clip),
        text_x,
        row_r.center().y,
        name_g,
        pal.text_primary,
    );

    let theirs_r = Rect::from_center_size(
        Pos2::new(row_r.right() - 4.0 - pill_w * 0.5, row_r.center().y),
        Vec2::new(pill_w, 20.0),
    );
    let ours_r = Rect::from_center_size(
        Pos2::new(theirs_r.left() - pill_gap - pill_w * 0.5, row_r.center().y),
        Vec2::new(pill_w, 20.0),
    );

    let ours_resp = ui.interact(
        ours_r,
        ui.id().with(("conflict_ours", path)),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let ours_fg = if enabled && ours_resp.hovered() {
        Color32::WHITE
    } else {
        pal.accent
    };
    ui.painter().rect_filled(
        ours_r,
        Rounding::same(6.0),
        if enabled && ours_resp.hovered() {
            pal.accent
        } else {
            pal.accent_soft
        },
    );
    let ours_g = ui.fonts(|f| f.layout_no_wrap("本地".to_string(), FontId::proportional(10.0), ours_fg));
    theme::paint_galley_centered(ui.painter(), ours_r.center(), ours_g, ours_fg);

    let theirs_resp = ui.interact(
        theirs_r,
        ui.id().with(("conflict_theirs", path)),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let theirs_fg = if enabled && theirs_resp.hovered() {
        Color32::WHITE
    } else {
        pal.secondary
    };
    ui.painter().rect_filled(
        theirs_r,
        Rounding::same(6.0),
        if enabled && theirs_resp.hovered() {
            pal.secondary
        } else {
            pal.secondary_soft
        },
    );
    let theirs_g = ui.fonts(|f| {
        f.layout_no_wrap("远端".to_string(), FontId::proportional(10.0), theirs_fg)
    });
    theme::paint_galley_centered(ui.painter(), theirs_r.center(), theirs_g, theirs_fg);

    let mut pill_clicked = false;
    if enabled
        && ours_resp
            .on_hover_text(format!("采用本地版本解决冲突 (git checkout --ours): {}", path))
            .clicked()
    {
        action = Some(GitPanelAction::ResolveConflict {
            path: path.to_string(),
            use_ours: true,
        });
        pill_clicked = true;
    } else if enabled
        && theirs_resp
            .on_hover_text(format!("采用远端版本解决冲突 (git checkout --theirs): {}", path))
            .clicked()
    {
        action = Some(GitPanelAction::ResolveConflict {
            path: path.to_string(),
            use_ours: false,
        });
        pill_clicked = true;
    }

    if !pill_clicked
        && row_resp
            .on_hover_text(format!("查看冲突差异: {}", path))
            .clicked()
    {
        action = Some(GitPanelAction::OpenDiff {
            path: path.to_string(),
            staged: false,
        });
    }

    action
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
    theme::paint_galley_left_centered(
        &ui.painter().with_clip_rect(text_clip),
        row_rect.left() + 20.0,
        row_rect.center().y,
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

fn render_stash_row(
    ui: &mut egui::Ui,
    stash: &GitStashEntry,
    enabled: bool,
    pal: &ThemePalette,
) -> Option<GitPanelAction> {
    let mut action = None;
    let row_w = ui.available_width();
    let row_h = 28.0;
    let (row_r, row_resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::hover());
    let hovered = row_resp.hovered() || ui.rect_contains_pointer(row_r);

    if hovered {
        ui.painter()
            .rect_filled(row_r, Rounding::same(7.0), pal.bg_hover);
    }

    let ref_g = ui.fonts(|f| {
        f.layout_no_wrap(
            stash.reference.clone(),
            FontId::monospace(10.0),
            pal.secondary,
        )
    });
    let pill_w = (ref_g.size().x + 10.0).ceil();
    let pill_r = Rect::from_center_size(
        Pos2::new(row_r.left() + 4.0 + pill_w * 0.5, row_r.center().y),
        Vec2::new(pill_w, 18.0),
    );
    ui.painter()
        .rect_filled(pill_r, Rounding::same(6.0), pal.secondary_soft);
    theme::paint_galley_centered(ui.painter(), pill_r.center(), ref_g, pal.secondary);

    let action_area_w = if hovered { 54.0 } else { 4.0 };
    let msg_x = pill_r.right() + 6.0;
    let msg_max_w = (row_r.right() - action_area_w - msg_x).max(20.0);
    let msg_g = ui.fonts(|f| {
        f.layout_no_wrap(
            stash.message.clone(),
            FontId::proportional(11.5),
            pal.text_primary,
        )
    });
    let clip = Rect::from_min_max(
        Pos2::new(msg_x, row_r.top()),
        Pos2::new(msg_x + msg_max_w, row_r.bottom()),
    );
    theme::paint_galley_left_centered(
        &ui.painter().with_clip_rect(clip),
        msg_x,
        row_r.center().y,
        msg_g,
        pal.text_primary,
    );

    if hovered {
        let btn_rect = Rect::from_min_max(
            Pos2::new(row_r.right() - action_area_w, row_r.top() + 3.0),
            Pos2::new(row_r.right() - 2.0, row_r.bottom() - 3.0),
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                if icons::icon_button_enabled(
                    ui,
                    enabled,
                    Vec2::splat(20.0),
                    Icon::Close,
                    "删除此储藏 (git stash drop)",
                    false,
                    pal.danger,
                    pal,
                )
                .clicked()
                {
                    action = Some(GitPanelAction::StashDrop(stash.reference.clone()));
                }

                let (pr, p_resp) = ui.allocate_exact_size(
                    Vec2::new(30.0, 20.0),
                    if enabled {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                ui.painter().rect_filled(
                    pr,
                    Rounding::same(6.0),
                    if enabled && p_resp.hovered() {
                        pal.success
                    } else {
                        pal.success_soft
                    },
                );
                let fg = if enabled && p_resp.hovered() {
                    Color32::WHITE
                } else {
                    pal.success
                };
                let pg = ui.fonts(|f| {
                    f.layout_no_wrap("恢复".to_string(), FontId::proportional(10.0), fg)
                });
                theme::paint_galley_centered(ui.painter(), pr.center(), pg, fg);
                if enabled
                    && p_resp
                        .on_hover_text(format!("弹出并恢复 {}", stash.reference))
                        .clicked()
                {
                    action = Some(GitPanelAction::StashPop(Some(stash.reference.clone())));
                }
            });
        });
    }

    row_resp.on_hover_text(format!("{}: {}", stash.reference, stash.message));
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
