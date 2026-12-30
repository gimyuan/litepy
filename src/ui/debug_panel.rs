use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::types::{Breakpoint, DebugState, ScopeInfo, StackFrameInfo, VariableInfo};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DebugPanelTab {
    #[default]
    Console,
    VariablesAndStack,
    Breakpoints,
}

#[derive(Debug, Clone)]
pub struct ConsoleLine {
    pub category: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum DebugPanelAction {
    Evaluate(String),
    SelectFrame(i64),
    RequestVariables(i64),
    JumpToLocation { file: PathBuf, line: usize },
    RemoveBreakpoint { file: PathBuf, line: usize },
    ClearConsole,
    ClosePanel,
}

pub struct DebugPanelState {
    pub visible: bool,
    pub active_tab: DebugPanelTab,
    pub console_lines: Vec<ConsoleLine>,
    pub eval_input: String,
    pub stack_frames: Vec<StackFrameInfo>,
    pub selected_frame_id: Option<i64>,
    pub scopes_by_frame: HashMap<i64, Vec<ScopeInfo>>,
    pub vars_by_ref: HashMap<i64, Vec<VariableInfo>>,
    pub requested_refs: HashSet<i64>,
}

impl Default for DebugPanelState {
    fn default() -> Self {
        Self {
            visible: true,
            active_tab: DebugPanelTab::Console,
            console_lines: Vec::new(),
            eval_input: String::new(),
            stack_frames: Vec::new(),
            selected_frame_id: None,
            scopes_by_frame: HashMap::new(),
            vars_by_ref: HashMap::new(),
            requested_refs: HashSet::new(),
        }
    }
}

impl DebugPanelState {
    pub fn push_console(&mut self, category: impl Into<String>, text: impl Into<String>) {
        self.console_lines.push(ConsoleLine {
            category: category.into(),
            text: text.into(),
        });
        const MAX_LINES: usize = 2000;
        if self.console_lines.len() > MAX_LINES {
            let overflow = self.console_lines.len() - MAX_LINES;
            self.console_lines.drain(0..overflow);
        }
    }

    pub fn clear_runtime_inspection(&mut self) {
        self.stack_frames.clear();
        self.selected_frame_id = None;
        self.scopes_by_frame.clear();
        self.vars_by_ref.clear();
        self.requested_refs.clear();
    }
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    debug_state: &DebugState,
    breakpoints: &[Breakpoint],
    pal: &ThemePalette,
) -> Vec<DebugPanelAction> {
    let mut actions = Vec::new();

    // Soft top hairline + subtle centered Q-style drag handle pill
    let top_rect = ui.max_rect();
    ui.painter().line_segment(
        [top_rect.left_top(), top_rect.right_top()],
        Stroke::new(1.0_f32, pal.border),
    );
    let handle = Rect::from_center_size(
        Pos2::new(top_rect.center().x, top_rect.top() + 5.5),
        Vec2::new(34.0, 3.5),
    );
    ui.painter()
        .rect_filled(handle, Rounding::same(2.0), pal.border_strong);

    // Cozy pill-tab Header Bar
    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin {
            left: 12.0,
            right: 12.0,
            top: 9.0,
            bottom: 4.0,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Soft capsule container for the 3 pill tabs
                egui::Frame::none()
                    .fill(pal.bg_rail)
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(3.0, 3.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            pill_tab(
                                ui,
                                &mut state.active_tab,
                                DebugPanelTab::Console,
                                Some(Icon::Terminal),
                                "调试控制台",
                                Some(state.console_lines.len()).filter(|&n| n > 0),
                                pal.accent,
                                pal.accent_soft,
                                pal,
                            );
                            pill_tab(
                                ui,
                                &mut state.active_tab,
                                DebugPanelTab::VariablesAndStack,
                                Some(Icon::Layers),
                                "变量与调用栈",
                                Some(state.stack_frames.len()).filter(|&n| n > 0),
                                pal.secondary,
                                pal.secondary_soft,
                                pal,
                            );
                            pill_tab(
                                ui,
                                &mut state.active_tab,
                                DebugPanelTab::Breakpoints,
                                None,
                                "断点",
                                Some(breakpoints.len()).filter(|&n| n > 0),
                                pal.breakpoint_red,
                                pal.diff_del_bg,
                                pal,
                            );
                        });
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if icons::icon_button(
                        ui,
                        Vec2::splat(24.0),
                        Icon::Close,
                        "收起面板",
                        false,
                        pal.text_muted,
                        pal,
                    )
                    .clicked()
                    {
                        actions.push(DebugPanelAction::ClosePanel);
                    }
                    if state.active_tab == DebugPanelTab::Console
                        && icons::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            Icon::Trash,
                            "清空控制台",
                            false,
                            pal.text_muted,
                            pal,
                        )
                        .clicked()
                    {
                        actions.push(DebugPanelAction::ClearConsole);
                    }
                });
            });
        });

    // Body with comfortable margins
    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin {
            left: 12.0,
            right: 12.0,
            top: 2.0,
            bottom: 8.0,
        })
        .show(ui, |ui| match state.active_tab {
            DebugPanelTab::Console => show_console(ui, state, debug_state, pal, &mut actions),
            DebugPanelTab::VariablesAndStack => {
                show_variables_and_stack(ui, state, debug_state, pal, &mut actions)
            }
            DebugPanelTab::Breakpoints => show_breakpoints(ui, breakpoints, pal, &mut actions),
        });

    actions
}

#[allow(clippy::too_many_arguments)]
fn pill_tab(
    ui: &mut egui::Ui,
    active: &mut DebugPanelTab,
    target: DebugPanelTab,
    icon: Option<Icon>,
    label: &str,
    count: Option<usize>,
    active_fg: Color32,
    active_bg: Color32,
    pal: &ThemePalette,
) {
    let is_active = *active == target;
    let text = match count {
        Some(n) => format!("{} ({})", label, n),
        None => label.to_string(),
    };
    let fg = if is_active {
        active_fg
    } else {
        pal.text_secondary
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(text, FontId::proportional(11.5), fg));
    let w = galley.size().x + 32.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());

    if is_active {
        ui.painter()
            .rect_filled(rect, Rounding::same(9.5), active_bg);
        ui.painter().rect_stroke(
            rect,
            Rounding::same(9.5),
            Stroke::new(1.0_f32, active_fg.gamma_multiply(0.35)),
        );
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, Rounding::same(9.5), pal.bg_hover);
    }

    let draw_fg = if is_active {
        active_fg
    } else if resp.hovered() {
        pal.text_primary
    } else {
        pal.text_secondary
    };

    let icon_center = Pos2::new(rect.left() + 13.0, rect.center().y);
    match icon {
        Some(ic) => {
            let ir = Rect::from_center_size(icon_center, Vec2::splat(12.5));
            icons::paint_icon(ui.painter(), ir, ic, draw_fg);
        }
        None => {
            icons::paint_breakpoint_gem(ui.painter(), icon_center, 3.8, pal.breakpoint_red);
        }
    }

    theme::paint_galley_left_centered(
        ui.painter(),
        rect.left() + 23.0,
        rect.center().y,
        galley,
        draw_fg,
    );

    if resp.clicked() {
        *active = target;
    }
}

fn inner_card_frame(pal: &ThemePalette) -> egui::Frame {
    egui::Frame::none()
        .fill(pal.bg_editor)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(12.0, 8.0))
}

fn show_console(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    debug_state: &DebugState,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let input_bar_h = 34.0;
    let card_h = (ui.available_height() - input_bar_h - 6.0).max(46.0);

    // Framed inner console card
    inner_card_frame(pal).show(ui, |ui| {
        ui.set_min_size(Vec2::new(ui.available_width(), (card_h - 16.0).max(32.0)));
        if state.console_lines.is_empty() {
            let inner_h = (card_h - 16.0).max(36.0);
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), inner_h), Sense::hover());
            let cy = area_r.center().y;
            let pre_g = ui.fonts(|f| {
                f.layout_no_wrap("按下".to_string(), FontId::proportional(12.0), pal.text_muted)
            });
            let post_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    "开始调试，程序输出与求值结果会显示在这里 ~".to_string(),
                    FontId::proportional(12.0),
                    pal.text_muted,
                )
            });
            let icon_w = 15.0;
            let key_w = 28.0;
            let key_h = 20.0;
            let gap = 7.0;
            let total_w = icon_w + gap + pre_g.size().x + gap + key_w + gap + post_g.size().x;
            let mut x = (area_r.center().x - total_w * 0.5).max(area_r.left());

            let icon_r = Rect::from_center_size(Pos2::new(x + icon_w * 0.5, cy), Vec2::splat(icon_w));
            icons::paint_icon(ui.painter(), icon_r, Icon::Terminal, pal.accent);
            x += icon_w + gap;

            let pre_w = pre_g.size().x;
            theme::paint_galley_left_centered(ui.painter(), x, cy, pre_g, pal.text_muted);
            x += pre_w + gap;

            let key_r = Rect::from_center_size(Pos2::new(x + key_w * 0.5, cy), Vec2::new(key_w, key_h));
            ui.painter()
                .rect_filled(key_r, Rounding::same(6.0), pal.accent_soft);
            ui.painter().rect_stroke(
                key_r,
                Rounding::same(6.0),
                Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.35)),
            );
            let f5_g = ui.fonts(|f| {
                f.layout_no_wrap("F5".to_string(), FontId::proportional(11.0), pal.accent)
            });
            theme::paint_galley_centered(ui.painter(), key_r.center(), f5_g, pal.accent);
            x += key_w + gap;

            theme::paint_galley_left_centered(ui.painter(), x, cy, post_g, pal.text_muted);
        } else {
            ScrollArea::vertical()
                .id_salt("debug_console_scroll")
                .max_height((card_h - 16.0).max(32.0))
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &state.console_lines {
                        let color = match line.category.as_str() {
                            "stderr" | "error" => pal.danger,
                            "eval" => pal.cyan,
                            "eval_result" => pal.success,
                            "system" | "console" => pal.text_secondary,
                            _ => pal.text_primary,
                        };
                        ui.label(
                            RichText::new(line.text.trim_end_matches(&['\r', '\n'][..]))
                                .monospace()
                                .size(12.5)
                                .color(color),
                        );
                    }
                });
        }
    });

    ui.add_space(6.0);

    // Sleek, cozy pastel-tinted REPL bar
    let is_paused = matches!(debug_state, DebugState::Paused { .. });
    let bar_fill = if is_paused {
        pal.bg_surface
    } else {
        pal.bg_rail
    };
    let bar_stroke = if is_paused {
        Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.55))
    } else {
        Stroke::new(1.0_f32, pal.border)
    };

    egui::Frame::none()
        .fill(bar_fill)
        .stroke(bar_stroke)
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .show(ui, |ui| {
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;

                // Cute >>> prompt pill (direct-painted & optically centered)
                let prompt_fg = if is_paused {
                    pal.accent
                } else {
                    pal.text_muted
                };
                let prompt_g = ui.fonts(|f| {
                    f.layout_no_wrap(">>>".to_string(), FontId::monospace(10.5), prompt_fg)
                });
                let (pr_r, _) = ui.allocate_exact_size(Vec2::new(34.0, 20.0), Sense::hover());
                ui.painter().rect_filled(
                    pr_r,
                    Rounding::same(7.0),
                    if is_paused {
                        pal.accent_soft
                    } else {
                        pal.bg_hover
                    },
                );
                theme::paint_galley_centered(ui.painter(), pr_r.center(), prompt_g, prompt_fg);

                let hint_str = if is_paused {
                    "输入 Python 表达式并按 Enter 求值…"
                } else {
                    "在断点处暂停后可在此求值…"
                };
                let hint = RichText::new(hint_str)
                    .size(12.0)
                    .color(pal.text_muted);

                let edit_w = (ui.available_width() - 62.0).max(80.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.eval_input)
                        .frame(false)
                        .hint_text(hint)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(edit_w)
                        .interactive(is_paused),
                );

                // Compact pastel pill `求值` button (direct painted, never washed-out gray!)
                let can_eval = is_paused && !state.eval_input.trim().is_empty();
                let (btn_r, btn_resp) = ui.allocate_exact_size(
                    Vec2::new(50.0, 22.0),
                    if can_eval {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                let (btn_bg, btn_fg) = if can_eval {
                    (
                        if btn_resp.hovered() {
                            pal.accent.gamma_multiply(0.92)
                        } else {
                            pal.accent
                        },
                        Color32::WHITE,
                    )
                } else if is_paused {
                    (pal.accent_soft, pal.accent)
                } else {
                    (pal.bg_hover, pal.text_muted)
                };
                ui.painter()
                    .rect_filled(btn_r, Rounding::same(8.0), btn_bg);
                let eval_g = ui.fonts(|f| {
                    f.layout_no_wrap("求值".to_string(), FontId::proportional(11.0), btn_fg)
                });
                theme::paint_galley_centered(ui.painter(), btn_r.center(), eval_g, btn_fg);

                let submit = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    || (can_eval && btn_resp.clicked());

                if submit && is_paused {
                    let expr = state.eval_input.trim().to_string();
                    if !expr.is_empty() {
                        state.eval_input.clear();
                        actions.push(DebugPanelAction::Evaluate(expr));
                        resp.request_focus();
                    }
                }
            });
        });
}

fn show_variables_and_stack(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    debug_state: &DebugState,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let avail_h = ui.available_height().max(64.0);

    inner_card_frame(pal).show(ui, |ui| {
        let inner_h = (avail_h - 18.0).max(48.0);
        if !matches!(debug_state, DebugState::Paused { .. }) && state.stack_frames.is_empty() {
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), inner_h), Sense::hover());
            let cy = area_r.center().y;
            let text_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    "调试器在断点处暂停后，这里会展示局部变量与调用栈 ~".to_string(),
                    FontId::proportional(12.0),
                    pal.text_muted,
                )
            });
            let icon_w = 15.0;
            let gap = 7.0;
            let total_w = icon_w + gap + text_g.size().x;
            let x = (area_r.center().x - total_w * 0.5).max(area_r.left());
            let icon_r =
                Rect::from_center_size(Pos2::new(x + icon_w * 0.5, cy), Vec2::splat(icon_w));
            icons::paint_icon(ui.painter(), icon_r, Icon::Layers, pal.secondary);
            theme::paint_galley_left_centered(
                ui.painter(),
                x + icon_w + gap,
                cy,
                text_g,
                pal.text_muted,
            );
            return;
        }

        let total_width = ui.available_width();
        let stack_width = (total_width * 0.36).clamp(180.0, 380.0);

        ui.horizontal_top(|ui| {
            // Call Stack
            ui.vertical(|ui| {
                ui.set_width(stack_width);
                ui.label(
                    RichText::new("调用栈")
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("debug_stack_scroll")
                    .max_height((inner_h - 22.0).max(40.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for frame in &state.stack_frames {
                            let selected = state.selected_frame_id == Some(frame.id);
                            let loc = frame
                                .file
                                .as_ref()
                                .and_then(|p| p.file_name())
                                .and_then(|s| s.to_str())
                                .map(|f| format!("{}:{}", f, frame.line))
                                .unwrap_or_else(|| format!("L{}", frame.line));

                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 24.0),
                                Sense::click(),
                            );
                            if selected {
                                ui.painter()
                                    .rect_filled(r, Rounding::same(6.0), pal.bg_active);
                            } else if resp.hovered() {
                                ui.painter()
                                    .rect_filled(r, Rounding::same(6.0), pal.bg_hover);
                            }
                            ui.painter().text(
                                Pos2::new(r.left() + 8.0, r.center().y),
                                Align2::LEFT_CENTER,
                                &frame.name,
                                FontId::monospace(12.0),
                                if selected {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                },
                            );
                            ui.painter().text(
                                Pos2::new(r.right() - 8.0, r.center().y),
                                Align2::RIGHT_CENTER,
                                loc,
                                FontId::monospace(11.0),
                                pal.text_muted,
                            );
                            if resp.clicked() {
                                state.selected_frame_id = Some(frame.id);
                                actions.push(DebugPanelAction::SelectFrame(frame.id));
                                if let Some(file) = &frame.file {
                                    actions.push(DebugPanelAction::JumpToLocation {
                                        file: file.clone(),
                                        line: frame.line,
                                    });
                                }
                            }
                        }
                    });
            });

            let (div_r, _) = ui.allocate_exact_size(Vec2::new(1.0, inner_h), Sense::hover());
            ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);

            // Variables
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("变量")
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("debug_vars_scroll")
                    .max_height((inner_h - 22.0).max(40.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let Some(frame_id) = state
                            .selected_frame_id
                            .or_else(|| state.stack_frames.first().map(|f| f.id))
                        else {
                            ui.label(
                                RichText::new("无活动栈帧。")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                            return;
                        };

                        let scopes = state
                            .scopes_by_frame
                            .get(&frame_id)
                            .cloned()
                            .unwrap_or_default();
                        if scopes.is_empty() {
                            ui.label(
                                RichText::new("正在加载作用域…")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                            return;
                        }

                        for scope in scopes {
                            let default_open = !scope.expensive;
                            egui::CollapsingHeader::new(
                                RichText::new(&scope.name)
                                    .size(12.0)
                                    .strong()
                                    .color(pal.accent),
                            )
                            .id_salt(("scope_hdr", frame_id, scope.variables_reference))
                            .default_open(default_open)
                            .show(ui, |ui| {
                                if let Some(vars) =
                                    state.vars_by_ref.get(&scope.variables_reference).cloned()
                                {
                                    if vars.is_empty() {
                                        ui.label(
                                            RichText::new("(空)")
                                                .size(11.5)
                                                .color(pal.text_muted),
                                        );
                                    } else {
                                        for var in vars {
                                            render_variable(ui, state, &var, 0, pal, actions);
                                        }
                                    }
                                } else {
                                    if scope.variables_reference > 0
                                        && state.requested_refs.insert(scope.variables_reference)
                                    {
                                        actions.push(DebugPanelAction::RequestVariables(
                                            scope.variables_reference,
                                        ));
                                    }
                                    ui.label(
                                        RichText::new("加载中…")
                                            .size(11.5)
                                            .color(pal.text_muted),
                                    );
                                }
                            });
                        }
                    });
            });
        });
    });
}

fn render_variable(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    var: &VariableInfo,
    depth: usize,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    if var.variables_reference > 0 && depth < 6 {
        let label = format!("{} = {}", var.name, var.value);
        let resp = egui::CollapsingHeader::new(
            RichText::new(label)
                .monospace()
                .size(12.0)
                .color(pal.text_primary),
        )
        .id_salt(("var", depth, &var.name, var.variables_reference))
        .show(ui, |ui| {
            if let Some(children) = state.vars_by_ref.get(&var.variables_reference).cloned() {
                if children.is_empty() {
                    ui.label(RichText::new("(空)").size(11.5).color(pal.text_muted));
                } else {
                    for child in children {
                        render_variable(ui, state, &child, depth + 1, pal, actions);
                    }
                }
            } else {
                if state.requested_refs.insert(var.variables_reference) {
                    actions.push(DebugPanelAction::RequestVariables(var.variables_reference));
                }
                ui.label(RichText::new("加载中…").size(11.5).color(pal.text_muted));
            }
        });
        if !var.type_name.is_empty() {
            resp.header_response
                .on_hover_text(format!("类型: {}", var.type_name));
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&var.name)
                    .monospace()
                    .size(12.0)
                    .color(pal.purple),
            );
            if !var.type_name.is_empty() {
                theme::badge(ui, &var.type_name, pal.text_muted, pal.bg_surface);
            }
            ui.label(RichText::new("=").monospace().size(12.0).color(pal.text_muted));
            ui.label(
                RichText::new(&var.value)
                    .monospace()
                    .size(12.0)
                    .color(pal.text_primary),
            );
        });
    }
}

fn show_breakpoints(
    ui: &mut egui::Ui,
    breakpoints: &[Breakpoint],
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let avail_h = ui.available_height().max(64.0);
    inner_card_frame(pal).show(ui, |ui| {
        let inner_h = (avail_h - 18.0).max(48.0);
        if breakpoints.is_empty() {
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), inner_h), Sense::hover());
            let cy = area_r.center().y;
            let text_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    "暂无断点，点击代码编辑区左侧行号槽即可添加红宝石断点 ~".to_string(),
                    FontId::proportional(12.0),
                    pal.text_muted,
                )
            });
            let icon_w = 14.0;
            let gap = 7.0;
            let total_w = icon_w + gap + text_g.size().x;
            let x = (area_r.center().x - total_w * 0.5).max(area_r.left());
            icons::paint_breakpoint_gem(
                ui.painter(),
                Pos2::new(x + icon_w * 0.5, cy),
                4.5,
                pal.breakpoint_red,
            );
            theme::paint_galley_left_centered(
                ui.painter(),
                x + icon_w + gap,
                cy,
                text_g,
                pal.text_muted,
            );
            return;
        }

        ScrollArea::vertical()
            .id_salt("debug_breakpoints_scroll")
            .max_height(inner_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for bp in breakpoints {
                    let row_w = ui.available_width();
                    let (row_r, row_resp) =
                        ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::click());
                    let hovered = row_resp.hovered() || ui.rect_contains_pointer(row_r);
                    if hovered {
                        ui.painter()
                            .rect_filled(row_r, Rounding::same(6.0), pal.bg_hover);
                    }

                    icons::paint_breakpoint_gem(
                        ui.painter(),
                        Pos2::new(row_r.left() + 12.0, row_r.center().y),
                        4.2,
                        pal.breakpoint_red,
                    );

                    let file_name = bp
                        .file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file");
                    let loc = format!("{}:{}", file_name, bp.line);
                    ui.painter().text(
                        Pos2::new(row_r.left() + 24.0, row_r.center().y),
                        Align2::LEFT_CENTER,
                        &loc,
                        FontId::monospace(12.0),
                        pal.text_primary,
                    );
                    ui.painter().text(
                        Pos2::new(
                            row_r.left() + 24.0 + (loc.len() as f32) * 7.8 + 14.0,
                            row_r.center().y,
                        ),
                        Align2::LEFT_CENTER,
                        bp.file.display().to_string(),
                        FontId::proportional(11.0),
                        pal.text_muted,
                    );

                    let mut removed = false;
                    if hovered {
                        let close_rect = Rect::from_min_max(
                            Pos2::new(row_r.right() - 24.0, row_r.top() + 3.0),
                            Pos2::new(row_r.right() - 4.0, row_r.bottom() - 3.0),
                        );
                        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(close_rect), |ui| {
                            if icons::icon_button(
                                ui,
                                Vec2::splat(20.0),
                                Icon::Close,
                                "移除断点",
                                false,
                                pal.text_secondary,
                                pal,
                            )
                            .clicked()
                            {
                                actions.push(DebugPanelAction::RemoveBreakpoint {
                                    file: bp.file.clone(),
                                    line: bp.line,
                                });
                                removed = true;
                            }
                        });
                    }

                    if !removed && row_resp.clicked() {
                        actions.push(DebugPanelAction::JumpToLocation {
                            file: bp.file.clone(),
                            line: bp.line,
                        });
                    }
                }
            });
    });
}
