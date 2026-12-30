use eframe::egui::{
    self, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};
use std::path::PathBuf;

use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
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
