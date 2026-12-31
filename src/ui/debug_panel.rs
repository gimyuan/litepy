use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, ScrollArea, Sense,
    Stroke, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::dap::parse_traceback_location;
use crate::terminal::AnsiSpan;
use crate::types::{
    Breakpoint, DebugState, Diagnostic, DiagnosticSeverity, ScopeInfo, StackFrameInfo, VariableInfo,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DebugPanelTab {
    #[default]
    Console,
    Terminal,
    VariablesAndStack,
    Breakpoints,
    Problems,
}

#[derive(Debug, Clone)]
pub struct WatchEntry {
    pub expression: String,
    pub value: Option<String>,
    pub is_error: bool,
}

#[derive(Debug, Clone)]
pub struct ConsoleLine {
    pub category: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct TerminalLine {
    pub category: String,
    pub text: String,
    pub spans: Vec<AnsiSpan>,
}

#[derive(Debug, Clone)]
pub enum DebugPanelAction {
    Evaluate(String),
    SelectFrame(i64),
    RequestVariables(i64),
    JumpToLocation { file: PathBuf, line: usize },
    RemoveBreakpoint { file: PathBuf, line: usize },
    EditBreakpointCondition { file: PathBuf, line: usize, pos: Pos2 },
    ClearConsole,
    RunTerminalCommand(String),
    TerminalCtrlC,
    ClearTerminal,
    RestartTerminal,
    SwitchToTerminal,
    AddWatch(String),
    RemoveWatch(usize),
    CopyText { text: String, label: String },
    ClosePanel,
}

pub struct DebugPanelState {
    pub visible: bool,
    pub active_tab: DebugPanelTab,
    pub console_lines: Vec<ConsoleLine>,
    pub eval_input: String,
    pub terminal_lines: Vec<TerminalLine>,
    pub terminal_input: String,
    pub terminal_history: Vec<String>,
    pub terminal_history_idx: Option<usize>,
    pub terminal_cwd_display: String,
    pub focus_terminal_next_frame: bool,
    pub stack_frames: Vec<StackFrameInfo>,
    pub selected_frame_id: Option<i64>,
    pub scopes_by_frame: HashMap<i64, Vec<ScopeInfo>>,
    pub vars_by_ref: HashMap<i64, Vec<VariableInfo>>,
    pub requested_refs: HashSet<i64>,
    pub watch_input: String,
    pub watches: Vec<WatchEntry>,
}

impl Default for DebugPanelState {
    fn default() -> Self {
        Self {
            visible: true,
            active_tab: DebugPanelTab::Console,
            console_lines: Vec::new(),
            eval_input: String::new(),
            terminal_lines: Vec::new(),
            terminal_input: String::new(),
            terminal_history: Vec::new(),
            terminal_history_idx: None,
            terminal_cwd_display: String::new(),
            focus_terminal_next_frame: false,
            stack_frames: Vec::new(),
            selected_frame_id: None,
            scopes_by_frame: HashMap::new(),
            vars_by_ref: HashMap::new(),
            requested_refs: HashSet::new(),
            watch_input: String::new(),
            watches: Vec::new(),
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

    pub fn push_terminal(&mut self, category: impl Into<String>, text: impl Into<String>) {
        let cat = category.into();
        let raw = text.into();
        for piece in raw.split('\n') {
            let clean = piece.trim_end_matches('\r');
            if clean.is_empty() && raw.ends_with('\n') && piece.is_empty() {
                continue;
            }
            self.terminal_lines.push(TerminalLine {
                category: cat.clone(),
                text: clean.to_string(),
                spans: Vec::new(),
            });
        }
        self.trim_terminal_lines();
    }

    pub fn push_terminal_ansi(
        &mut self,
        is_stderr: bool,
        text: String,
        spans: Vec<AnsiSpan>,
        replace_last: bool,
    ) {
        let cat = if is_stderr { "stderr" } else { "stdout" }.to_string();
        let clean_text = text.trim_end_matches(&['\r', '\n'][..]).to_string();
        if replace_last {
            if let Some(last) = self.terminal_lines.last_mut() {
                if last.category == "stdout" || last.category == "stderr" {
                    last.category = cat;
                    last.text = clean_text;
                    last.spans = spans;
                    return;
                }
            }
        }
        self.terminal_lines.push(TerminalLine {
            category: cat,
            text: clean_text,
            spans,
        });
        self.trim_terminal_lines();
    }

    fn trim_terminal_lines(&mut self) {
        const MAX_LINES: usize = 2000;
        if self.terminal_lines.len() > MAX_LINES {
            let overflow = self.terminal_lines.len() - MAX_LINES;
            self.terminal_lines.drain(0..overflow);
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

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    debug_state: &DebugState,
    breakpoints: &[Breakpoint],
    diagnostics: &[Diagnostic],
    workspace_root: Option<&Path>,
    pal: &ThemePalette,
) -> Vec<DebugPanelAction> {
    let mut actions = Vec::new();
    let prev_tab = state.active_tab;

    // Zero vertical spacing at panel level so TopBottomPanel NEVER creeps upward!
    ui.spacing_mut().item_spacing.y = 0.0;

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

    // Fixed-height cozy pill-tab Header Bar (43px total)
    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin {
            left: 12.0,
            right: 12.0,
            top: 9.0,
            bottom: 4.0,
        })
        .show(ui, |ui| {
            ui.set_height(30.0);
            ui.horizontal_centered(|ui| {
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
                                Some(Icon::Bug),
                                "调试控制台",
                                Some(state.console_lines.len()).filter(|&n| n > 0),
                                pal.accent,
                                pal.accent_soft,
                                pal,
                            );
                            pill_tab(
                                ui,
                                &mut state.active_tab,
                                DebugPanelTab::Terminal,
                                Some(Icon::Terminal),
                                "终端",
                                None,
                                pal.cyan,
                                pal.cyan_soft,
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
                            pill_tab(
                                ui,
                                &mut state.active_tab,
                                DebugPanelTab::Problems,
                                Some(Icon::Search),
                                "问题",
                                Some(diagnostics.len()).filter(|&n| n > 0),
                                pal.danger,
                                pal.diff_del_bg,
                                pal,
                            );
                        });
                    });

                // Show active terminal working directory pill when on Terminal tab
                if state.active_tab == DebugPanelTab::Terminal
                    && !state.terminal_cwd_display.is_empty()
                {
                    let max_cwd_w = (ui.available_width() - 178.0).clamp(0.0, 300.0);
                    if max_cwd_w >= 48.0 {
                        ui.add_space(6.0);
                        let cwd_g = ui.fonts(|f| {
                            f.layout_no_wrap(
                                state.terminal_cwd_display.clone(),
                                FontId::monospace(10.5),
                                pal.text_muted,
                            )
                        });
                        let draw_w = cwd_g.size().x.min(max_cwd_w);
                        let (cr, _) =
                            ui.allocate_exact_size(Vec2::new(draw_w, 22.0), Sense::hover());
                        theme::paint_galley_left_centered(
                            &ui.painter().with_clip_rect(cr),
                            cr.left(),
                            cr.center().y,
                            cwd_g,
                            pal.text_muted,
                        );
                    }
                }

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
                    if state.active_tab == DebugPanelTab::Terminal {
                        if icons::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            Icon::Trash,
                            "清空终端",
                            false,
                            pal.text_muted,
                            pal,
                        )
                        .clicked()
                        {
                            actions.push(DebugPanelAction::ClearTerminal);
                        }
                        if icons::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            Icon::Refresh,
                            "重启终端",
                            false,
                            pal.text_muted,
                            pal,
                        )
                        .clicked()
                        {
                            actions.push(DebugPanelAction::RestartTerminal);
                        }
                        // Crisp `Ctrl+C 中断` pill button
                        let c_g_measure = ui.fonts(|f| {
                            f.layout_no_wrap(
                                "Ctrl+C 中断".to_string(),
                                FontId::proportional(10.0),
                                pal.danger,
                            )
                        });
                        let c_w = (c_g_measure.size().x + 14.0).ceil().max(68.0);
                        let (cr, c_resp) =
                            ui.allocate_exact_size(Vec2::new(c_w, 22.0), Sense::click());
                        ui.painter().rect_filled(
                            cr,
                            Rounding::same(8.0),
                            if c_resp.hovered() {
                                pal.danger
                            } else {
                                pal.diff_del_bg
                            },
                        );
                        let c_fg = if c_resp.hovered() {
                            Color32::WHITE
                        } else {
                            pal.danger
                        };
                        let c_g = if c_resp.hovered() {
                            ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "Ctrl+C 中断".to_string(),
                                    FontId::proportional(10.0),
                                    c_fg,
                                )
                            })
                        } else {
                            c_g_measure
                        };
                        theme::paint_galley_centered(ui.painter(), cr.center(), c_g, c_fg);
                        if c_resp.on_hover_text("向终端发送 Ctrl+C 中断信号").clicked() {
                            actions.push(DebugPanelAction::TerminalCtrlC);
                        }
                    }
                });
            });
        });

    if prev_tab != DebugPanelTab::Terminal && state.active_tab == DebugPanelTab::Terminal {
        state.focus_terminal_next_frame = true;
        actions.push(DebugPanelAction::SwitchToTerminal);
    }

    // Strictly height-bounded body frame (0px vertical creep guaranteed!)
    let body_outer_h = ui.available_height().max(96.0);
    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin {
            left: 12.0,
            right: 12.0,
            top: 2.0,
            bottom: 8.0,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let body_h = (body_outer_h - 10.0).max(86.0);
            ui.set_min_height(body_h);
            ui.set_max_height(body_h);
            match state.active_tab {
                DebugPanelTab::Console => show_console(
                    ui,
                    state,
                    debug_state,
                    workspace_root,
                    body_h,
                    pal,
                    &mut actions,
                ),
                DebugPanelTab::Terminal => {
                    show_terminal(ui, state, workspace_root, body_h, pal, &mut actions)
                }
                DebugPanelTab::VariablesAndStack => {
                    show_variables_and_stack(ui, state, debug_state, body_h, pal, &mut actions)
                }
                DebugPanelTab::Breakpoints => {
                    show_breakpoints(ui, breakpoints, body_h, pal, &mut actions)
                }
                DebugPanelTab::Problems => {
                    show_problems(ui, diagnostics, body_h, pal, &mut actions)
                }
            }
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
    let w = (galley.size().x + 32.0).ceil();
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
    workspace_root: Option<&Path>,
    body_h: f32,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    // Strictly partition body_h: card_outer_h + gap (6) + input_total_h (32) + safety (2) <= body_h
    let input_total_h = 32.0;
    let gap = 6.0;
    let card_outer_h = (body_h - input_total_h - gap - 2.0).max(46.0);
    // inner_card_frame vertical overhead = top margin 8 + bottom margin 8 + stroke 2 = 18
    let card_inner_h = (card_outer_h - 18.0).max(28.0);

    inner_card_frame(pal).show(ui, |ui| {
        ui.set_height(card_inner_h);
        ui.set_width(ui.available_width());
        if state.console_lines.is_empty() {
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), card_inner_h), Sense::hover());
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
            let g = 7.0;
            let total_w = icon_w + g + pre_g.size().x + g + key_w + g + post_g.size().x;
            let mut x = (area_r.center().x - total_w * 0.5).max(area_r.left());

            let icon_r =
                Rect::from_center_size(Pos2::new(x + icon_w * 0.5, cy), Vec2::splat(icon_w));
            icons::paint_icon(ui.painter(), icon_r, Icon::Bug, pal.accent);
            x += icon_w + g;

            let pre_w = pre_g.size().x;
            theme::paint_galley_left_centered(ui.painter(), x, cy, pre_g, pal.text_muted);
            x += pre_w + g;

            let key_r =
                Rect::from_center_size(Pos2::new(x + key_w * 0.5, cy), Vec2::new(key_w, key_h));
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
            x += key_w + g;

            theme::paint_galley_left_centered(ui.painter(), x, cy, post_g, pal.text_muted);
        } else {
            ScrollArea::vertical()
                .id_salt("debug_console_scroll")
                .max_height(card_inner_h)
                .min_scrolled_height(card_inner_h)
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for line in &state.console_lines {
                        let color = match line.category.as_str() {
                            "stderr" | "error" => pal.danger,
                            "eval" => pal.cyan,
                            "eval_result" => pal.success,
                            "system" | "console" => pal.text_secondary,
                            _ => pal.text_primary,
                        };
                        let clean = line.text.trim_end_matches(&['\r', '\n'][..]);
                        if let Some((file, line_num)) =
                            parse_traceback_location(clean, workspace_root)
                        {
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(clean)
                                            .monospace()
                                            .size(12.5)
                                            .underline()
                                            .color(color),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("点击跳转到 {}:{}", file.display(), line_num));
                            if resp.clicked() {
                                actions.push(DebugPanelAction::JumpToLocation {
                                    file,
                                    line: line_num,
                                });
                            }
                        } else {
                            ui.label(RichText::new(clean).monospace().size(12.5).color(color));
                        }
                    }
                });
        }
    });

    ui.add_space(gap);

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

    // Total height = 22 inner + 4*2 margin + 2 stroke = 32px exact!
    egui::Frame::none()
        .fill(bar_fill)
        .stroke(bar_stroke)
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .show(ui, |ui| {
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;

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
                let hint = RichText::new(hint_str).size(12.0).color(pal.text_muted);

                let edit_w = (ui.available_width() - 62.0).max(80.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.eval_input)
                        .frame(false)
                        .hint_text(hint)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(edit_w)
                        .interactive(is_paused),
                );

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

fn adapt_ansi_color(rgb: [u8; 3], is_dark: bool, bold: bool) -> Color32 {
    let [r, g, b] = rgb;
    let luma = 0.299 * (r as f32) + 0.587 * (g as f32) + 0.114 * (b as f32);
    let (mut rf, mut gf, mut bf) = (r as f32, g as f32, b as f32);

    if !is_dark && luma > 168.0 {
        // Darken bright ANSI colors (e.g. yellow/cyan/white) so they stay crisp on light themes
        let scale = if luma > 215.0 { 0.42 } else { 0.62 };
        rf *= scale;
        gf *= scale;
        bf *= scale;
    } else if is_dark && luma < 60.0 {
        // Lift very dark ANSI colors on dark themes so text never vanishes
        rf = (rf + 44.0).min(255.0);
        gf = (gf + 44.0).min(255.0);
        bf = (bf + 44.0).min(255.0);
    }

    if bold {
        if is_dark {
            rf = (rf + 18.0).min(255.0);
            gf = (gf + 18.0).min(255.0);
            bf = (bf + 18.0).min(255.0);
        } else {
            rf *= 0.86;
            gf *= 0.86;
            bf *= 0.86;
        }
    }

    Color32::from_rgb(
        rf.round().clamp(0.0, 255.0) as u8,
        gf.round().clamp(0.0, 255.0) as u8,
        bf.round().clamp(0.0, 255.0) as u8,
    )
}

fn show_terminal(
    ui: &mut egui::Ui,
    state: &mut DebugPanelState,
    workspace_root: Option<&Path>,
    body_h: f32,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let input_total_h = 32.0;
    let gap = 6.0;
    let card_outer_h = (body_h - input_total_h - gap - 2.0).max(46.0);
    let card_inner_h = (card_outer_h - 18.0).max(28.0);

    inner_card_frame(pal).show(ui, |ui| {
        ui.set_height(card_inner_h);
        ui.set_width(ui.available_width());
        if state.terminal_lines.is_empty() {
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), card_inner_h), Sense::hover());
            let cy = area_r.center().y;
            let text_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    "内置 PowerShell 终端 · 输入命令（如 pip list、git status、pytest）按 Enter 执行"
                        .to_string(),
                    FontId::proportional(12.0),
                    pal.text_muted,
                )
            });
            let icon_w = 15.0;
            let g = 7.0;
            let total_w = icon_w + g + text_g.size().x;
            let x = (area_r.center().x - total_w * 0.5).max(area_r.left());
            let icon_r =
                Rect::from_center_size(Pos2::new(x + icon_w * 0.5, cy), Vec2::splat(icon_w));
            icons::paint_icon(ui.painter(), icon_r, Icon::Terminal, pal.cyan);
            theme::paint_galley_left_centered(ui.painter(), x + icon_w + g, cy, text_g, pal.text_muted);
        } else {
            ScrollArea::vertical()
                .id_salt("embedded_terminal_scroll")
                .max_height(card_inner_h)
                .min_scrolled_height(card_inner_h)
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for line in &state.terminal_lines {
                        let default_color = match line.category.as_str() {
                            "prompt" => pal.accent,
                            "stderr" | "error" => pal.danger,
                            "system" => pal.text_muted,
                            _ => pal.text_primary,
                        };
                        let tb_loc = parse_traceback_location(&line.text, workspace_root);
                        if !line.spans.is_empty() {
                            let mut job = egui::text::LayoutJob::default();
                            for span in &line.spans {
                                let fg = match span.fg {
                                    Some(rgb) => adapt_ansi_color(rgb, pal.is_dark, span.bold),
                                    None => {
                                        if span.bold && pal.is_dark {
                                            Color32::from_rgb(
                                                default_color.r().saturating_add(18),
                                                default_color.g().saturating_add(18),
                                                default_color.b().saturating_add(18),
                                            )
                                        } else if span.bold {
                                            default_color.gamma_multiply(0.85)
                                        } else {
                                            default_color
                                        }
                                    }
                                };
                                let fmt = egui::TextFormat {
                                    font_id: FontId::monospace(12.0),
                                    color: fg,
                                    underline: if tb_loc.is_some() {
                                        Stroke::new(1.0_f32, fg.gamma_multiply(0.85))
                                    } else {
                                        Stroke::NONE
                                    },
                                    ..Default::default()
                                };
                                job.append(&span.text, 0.0, fmt);
                            }
                            if let Some((file, line_num)) = tb_loc {
                                let resp = ui
                                    .add(egui::Label::new(job).sense(Sense::click()))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(format!(
                                        "点击跳转到 {}:{}",
                                        file.display(),
                                        line_num
                                    ));
                                if resp.clicked() {
                                    actions.push(DebugPanelAction::JumpToLocation {
                                        file,
                                        line: line_num,
                                    });
                                }
                            } else {
                                ui.label(job);
                            }
                        } else if let Some((file, line_num)) = tb_loc {
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&line.text)
                                            .monospace()
                                            .size(12.0)
                                            .underline()
                                            .color(default_color),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("点击跳转到 {}:{}", file.display(), line_num));
                            if resp.clicked() {
                                actions.push(DebugPanelAction::JumpToLocation {
                                    file,
                                    line: line_num,
                                });
                            }
                        } else {
                            ui.label(
                                RichText::new(&line.text)
                                    .monospace()
                                    .size(12.0)
                                    .color(default_color),
                            );
                        }
                    }
                });
        }
    });

    ui.add_space(gap);

    // Bottom command bar (32px exact total height)
    egui::Frame::none()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.2_f32, pal.cyan.gamma_multiply(0.45)))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .show(ui, |ui| {
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;

                // Cute PS> prompt pill
                let ps_g = ui.fonts(|f| {
                    f.layout_no_wrap("PS>".to_string(), FontId::monospace(10.5), pal.cyan)
                });
                let (pr_r, _) = ui.allocate_exact_size(Vec2::new(34.0, 20.0), Sense::hover());
                ui.painter()
                    .rect_filled(pr_r, Rounding::same(7.0), pal.cyan_soft);
                theme::paint_galley_centered(ui.painter(), pr_r.center(), ps_g, pal.cyan);

                let edit_w = (ui.available_width() - 62.0).max(80.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.terminal_input)
                        .frame(false)
                        .hint_text(
                            RichText::new("输入 PowerShell 命令并按 Enter 执行…")
                                .size(12.0)
                                .color(pal.text_muted),
                        )
                        .font(egui::TextStyle::Monospace)
                        .desired_width(edit_w),
                );

                if state.focus_terminal_next_frame {
                    resp.request_focus();
                    state.focus_terminal_next_frame = false;
                }

                // Up / Down command history navigation while focused
                if resp.has_focus() && !state.terminal_history.is_empty() {
                    if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                        let next_idx = match state.terminal_history_idx {
                            None => state.terminal_history.len() - 1,
                            Some(0) => 0,
                            Some(i) => i - 1,
                        };
                        state.terminal_history_idx = Some(next_idx);
                        state.terminal_input = state.terminal_history[next_idx].clone();
                    } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                        if let Some(i) = state.terminal_history_idx {
                            if i + 1 < state.terminal_history.len() {
                                state.terminal_history_idx = Some(i + 1);
                                state.terminal_input = state.terminal_history[i + 1].clone();
                            } else {
                                state.terminal_history_idx = None;
                                state.terminal_input.clear();
                            }
                        }
                    }
                }

                let can_run = !state.terminal_input.trim().is_empty();
                let (btn_r, btn_resp) = ui.allocate_exact_size(
                    Vec2::new(50.0, 22.0),
                    if can_run { Sense::click() } else { Sense::hover() },
                );
                let (btn_bg, btn_fg) = if can_run {
                    (
                        if btn_resp.hovered() {
                            pal.accent.gamma_multiply(0.92)
                        } else {
                            pal.accent
                        },
                        Color32::WHITE,
                    )
                } else {
                    (pal.cyan_soft, pal.cyan)
                };
                ui.painter()
                    .rect_filled(btn_r, Rounding::same(8.0), btn_bg);
                let run_g = ui.fonts(|f| {
                    f.layout_no_wrap("执行".to_string(), FontId::proportional(11.0), btn_fg)
                });
                theme::paint_galley_centered(ui.painter(), btn_r.center(), run_g, btn_fg);

                let submit = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    || (can_run && btn_resp.clicked());
                if submit {
                    let cmd = state.terminal_input.trim().to_string();
                    if !cmd.is_empty() {
                        state.terminal_input.clear();
                        state.terminal_history_idx = None;
                        if state.terminal_history.last().map(String::as_str) != Some(cmd.as_str()) {
                            state.terminal_history.push(cmd.clone());
                            if state.terminal_history.len() > 200 {
                                state.terminal_history.remove(0);
                            }
                        }
                        actions.push(DebugPanelAction::RunTerminalCommand(cmd));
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
    body_h: f32,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let inner_h = (body_h - 18.0 - 2.0).max(32.0);

    inner_card_frame(pal).show(ui, |ui| {
        ui.set_height(inner_h);
        ui.set_width(ui.available_width());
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
        let stack_width = (total_width * 0.28).clamp(150.0, 290.0);
        let watch_width = (total_width * 0.28).clamp(160.0, 290.0);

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
                    .max_height((inner_h - 22.0).max(20.0))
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
            let vars_width = (total_width - stack_width - watch_width - 24.0).max(160.0);
            ui.vertical(|ui| {
                ui.set_width(vars_width);
                ui.label(
                    RichText::new("变量 (点击值可复制)")
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("debug_vars_scroll")
                    .max_height((inner_h - 22.0).max(20.0))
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

            let (div_r2, _) = ui.allocate_exact_size(Vec2::new(1.0, inner_h), Sense::hover());
            ui.painter().rect_filled(div_r2, Rounding::ZERO, pal.border);

            // Watch Expressions
            ui.vertical(|ui| {
                ui.set_width(watch_width);
                ui.label(
                    RichText::new("监视表达式 (Watch)")
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let input_w = (watch_width - 34.0).max(80.0);
                    let w_resp = egui::Frame::none()
                        .fill(pal.bg_panel)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(7.0, 2.0))
                        .show(ui, |ui| {
                            ui.set_width(input_w - 14.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut state.watch_input)
                                    .frame(false)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(
                                        RichText::new("添加监视表达式…")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    ),
                            )
                        })
                        .inner;
                    let can_add = !state.watch_input.trim().is_empty();
                    let (ar, a_resp) = ui.allocate_exact_size(
                        Vec2::splat(22.0),
                        if can_add { Sense::click() } else { Sense::hover() },
                    );
                    ui.painter().rect_filled(
                        ar,
                        Rounding::same(7.0),
                        if can_add {
                            if a_resp.hovered() {
                                pal.accent
                            } else {
                                pal.accent_soft
                            }
                        } else {
                            pal.bg_rail
                        },
                    );
                    let a_fg = if can_add {
                        if a_resp.hovered() {
                            Color32::WHITE
                        } else {
                            pal.accent
                        }
                    } else {
                        pal.text_muted
                    };
                    let ag = ui.fonts(|f| {
                        f.layout_no_wrap("+".to_string(), FontId::proportional(13.0), a_fg)
                    });
                    theme::paint_galley_centered(ui.painter(), ar.center(), ag, a_fg);
                    let submit = can_add
                        && (a_resp.clicked()
                            || (w_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))));
                    if submit {
                        let expr = state.watch_input.trim().to_string();
                        state.watch_input.clear();
                        actions.push(DebugPanelAction::AddWatch(expr));
                    }
                });
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("debug_watch_scroll")
                    .max_height((inner_h - 52.0).max(20.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if state.watches.is_empty() {
                            ui.label(
                                RichText::new("输入变量或表达式，每次暂停自动求值 ~")
                                    .size(11.0)
                                    .color(pal.text_muted),
                            );
                        } else {
                            for (idx, w) in state.watches.iter().enumerate() {
                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 22.0),
                                    Sense::click(),
                                );
                                let hovered = r_resp.hovered() || ui.rect_contains_pointer(rr);
                                if hovered {
                                    ui.painter()
                                        .rect_filled(rr, Rounding::same(6.0), pal.bg_hover);
                                }
                                let val_str = w.value.as_deref().unwrap_or("…");
                                let val_fg = if w.is_error {
                                    pal.danger
                                } else if w.value.is_some() {
                                    pal.text_primary
                                } else {
                                    pal.text_muted
                                };
                                let line_text = format!("{} = {}", w.expression, val_str);
                                let lg = ui.fonts(|f| {
                                    f.layout_no_wrap(line_text, FontId::monospace(11.0), val_fg)
                                });
                                let clip = Rect::from_min_max(
                                    Pos2::new(rr.left() + 6.0, rr.top()),
                                    Pos2::new((rr.right() - 22.0).max(rr.left() + 6.0), rr.bottom()),
                                );
                                theme::paint_galley_left_centered(
                                    &ui.painter().with_clip_rect(clip),
                                    rr.left() + 6.0,
                                    rr.center().y,
                                    lg,
                                    val_fg,
                                );

                                let rm_r = Rect::from_center_size(
                                    Pos2::new(rr.right() - 10.0, rr.center().y),
                                    Vec2::splat(16.0),
                                );
                                let rm_resp = ui.interact(
                                    rm_r,
                                    ui.id().with(("watch_rm", idx)),
                                    Sense::click(),
                                );
                                if hovered || rm_resp.hovered() {
                                    icons::paint_icon(
                                        ui.painter(),
                                        rm_r.shrink(2.0),
                                        Icon::Close,
                                        if rm_resp.hovered() {
                                            pal.danger
                                        } else {
                                            pal.text_muted
                                        },
                                    );
                                }
                                if rm_resp.on_hover_text("移除监视表达式").clicked() {
                                    actions.push(DebugPanelAction::RemoveWatch(idx));
                                } else if r_resp
                                    .on_hover_text("点击复制求值结果")
                                    .clicked()
                                {
                                    if let Some(v) = &w.value {
                                        actions.push(DebugPanelAction::CopyText {
                                            text: v.clone(),
                                            label: "已复制变量值".to_string(),
                                        });
                                    }
                                }
                            }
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
            let val_resp = ui
                .add(
                    egui::Label::new(
                        RichText::new(&var.value)
                            .monospace()
                            .size(12.0)
                            .color(pal.text_primary),
                    )
                    .sense(Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("点击复制变量值");
            if val_resp.clicked() {
                actions.push(DebugPanelAction::CopyText {
                    text: var.value.clone(),
                    label: "已复制变量值".to_string(),
                });
            }
        });
    }
}

fn show_breakpoints(
    ui: &mut egui::Ui,
    breakpoints: &[Breakpoint],
    body_h: f32,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let inner_h = (body_h - 18.0 - 2.0).max(32.0);
    inner_card_frame(pal).show(ui, |ui| {
        ui.set_height(inner_h);
        ui.set_width(ui.available_width());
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
            .min_scrolled_height(inner_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for bp in breakpoints {
                    let row_w = ui.available_width();
                    let (row_r, row_resp) =
                        ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::click());
                    let hovered = row_resp.hovered() || ui.rect_contains_pointer(row_r);
                    if hovered {
                        ui.painter()
                            .rect_filled(row_r, Rounding::same(6.0), pal.bg_hover);
                    }

                    let has_cond = bp.condition.as_deref().is_some_and(|c| !c.trim().is_empty());
                    let gem_center = Pos2::new(row_r.left() + 12.0, row_r.center().y);
                    icons::paint_breakpoint_gem(
                        ui.painter(),
                        gem_center,
                        4.2,
                        pal.breakpoint_red,
                    );
                    if has_cond {
                        ui.painter().circle_stroke(
                            gem_center,
                            6.0,
                            Stroke::new(1.5_f32, pal.warning),
                        );
                    }

                    let file_name = bp
                        .file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file");
                    let loc = format!("{}:{}", file_name, bp.line);
                    let loc_g = ui.fonts(|f| {
                        f.layout_no_wrap(loc.clone(), FontId::monospace(12.0), pal.text_primary)
                    });
                    let loc_w = loc_g.size().x;
                    theme::paint_galley_left_centered(
                        ui.painter(),
                        row_r.left() + 24.0,
                        row_r.center().y,
                        loc_g,
                        pal.text_primary,
                    );

                    let mut next_x = row_r.left() + 24.0 + loc_w + 10.0;
                    if let Some(cond) = bp.condition.as_deref().filter(|c| !c.trim().is_empty()) {
                        let cond_text = format!("if {}", cond);
                        let cg = ui.fonts(|f| {
                            f.layout_no_wrap(cond_text, FontId::monospace(10.5), pal.warning)
                        });
                        let cw = (cg.size().x + 12.0).ceil();
                        let cr = Rect::from_center_size(
                            Pos2::new(next_x + cw * 0.5, row_r.center().y),
                            Vec2::new(cw, 18.0),
                        );
                        ui.painter()
                            .rect_filled(cr, Rounding::same(6.0), pal.folder_soft);
                        theme::paint_galley_centered(ui.painter(), cr.center(), cg, pal.warning);
                        next_x = cr.right() + 10.0;
                    }

                    let path_g = ui.fonts(|f| {
                        f.layout_no_wrap(
                            bp.file.display().to_string(),
                            FontId::proportional(11.0),
                            pal.text_muted,
                        )
                    });
                    let path_clip = Rect::from_min_max(
                        Pos2::new(next_x, row_r.top()),
                        Pos2::new((row_r.right() - 78.0).max(next_x), row_r.bottom()),
                    );
                    theme::paint_galley_left_centered(
                        &ui.painter().with_clip_rect(path_clip),
                        next_x,
                        row_r.center().y,
                        path_g,
                        pal.text_muted,
                    );

                    let mut handled_btn = false;
                    if hovered {
                        let btn_rect = Rect::from_min_max(
                            Pos2::new(row_r.right() - 72.0, row_r.top() + 3.0),
                            Pos2::new(row_r.right() - 4.0, row_r.bottom() - 3.0),
                        );
                        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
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
                                        handled_btn = true;
                                    }

                                    let (er, e_resp) = ui.allocate_exact_size(
                                        Vec2::new(38.0, 20.0),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        er,
                                        Rounding::same(6.0),
                                        if e_resp.hovered() {
                                            pal.warning
                                        } else {
                                            pal.folder_soft
                                        },
                                    );
                                    let e_fg = if e_resp.hovered() {
                                        Color32::WHITE
                                    } else {
                                        pal.warning
                                    };
                                    let eg = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            "条件".to_string(),
                                            FontId::proportional(10.0),
                                            e_fg,
                                        )
                                    });
                                    theme::paint_galley_centered(
                                        ui.painter(),
                                        er.center(),
                                        eg,
                                        e_fg,
                                    );
                                    if e_resp.on_hover_text("编辑条件断点表达式").clicked() {
                                        actions.push(DebugPanelAction::EditBreakpointCondition {
                                            file: bp.file.clone(),
                                            line: bp.line,
                                            pos: er.left_top(),
                                        });
                                        handled_btn = true;
                                    }
                                },
                            );
                        });
                    }

                    if !handled_btn && row_resp.clicked() {
                        actions.push(DebugPanelAction::JumpToLocation {
                            file: bp.file.clone(),
                            line: bp.line,
                        });
                    }
                }
            });
    });
}

fn show_problems(
    ui: &mut egui::Ui,
    diagnostics: &[Diagnostic],
    body_h: f32,
    pal: &ThemePalette,
    actions: &mut Vec<DebugPanelAction>,
) {
    let inner_h = (body_h - 18.0 - 2.0).max(32.0);
    inner_card_frame(pal).show(ui, |ui| {
        ui.set_height(inner_h);
        ui.set_width(ui.available_width());
        if diagnostics.is_empty() {
            let (area_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), inner_h), Sense::hover());
            let cy = area_r.center().y;
            let text_g = ui.fonts(|f| {
                f.layout_no_wrap(
                    "当前没有语法错误或警告，代码干干净净 ~".to_string(),
                    FontId::proportional(12.0),
                    pal.text_muted,
                )
            });
            let dot_w = 12.0;
            let gap = 7.0;
            let total_w = dot_w + gap + text_g.size().x;
            let x = (area_r.center().x - total_w * 0.5).max(area_r.left());
            ui.painter()
                .circle_filled(Pos2::new(x + 5.0, cy), 4.5, pal.success);
            theme::paint_galley_left_centered(
                ui.painter(),
                x + dot_w + gap,
                cy,
                text_g,
                pal.text_muted,
            );
            return;
        }

        ScrollArea::vertical()
            .id_salt("debug_problems_scroll")
            .max_height(inner_h)
            .min_scrolled_height(inner_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for diag in diagnostics {
                    let row_w = ui.available_width();
                    let (row_r, row_resp) =
                        ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::click());
                    if row_resp.hovered() {
                        ui.painter()
                            .rect_filled(row_r, Rounding::same(6.0), pal.bg_hover);
                    }

                    let (sev_lbl, sev_fg, sev_bg) = if diag.severity == DiagnosticSeverity::Error {
                        ("错误", pal.danger, pal.diff_del_bg)
                    } else {
                        ("警告", pal.warning, pal.folder_soft)
                    };
                    let sev_g = ui.fonts(|f| {
                        f.layout_no_wrap(sev_lbl.to_string(), FontId::proportional(10.0), sev_fg)
                    });
                    let sw = (sev_g.size().x + 12.0).ceil();
                    let sr = Rect::from_center_size(
                        Pos2::new(row_r.left() + 6.0 + sw * 0.5, row_r.center().y),
                        Vec2::new(sw, 18.0),
                    );
                    ui.painter().rect_filled(sr, Rounding::same(6.0), sev_bg);
                    theme::paint_galley_centered(ui.painter(), sr.center(), sev_g, sev_fg);

                    let fname = diag
                        .file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("script.py");
                    let loc_text = format!("{}  L{}:{}", fname, diag.line, diag.col + 1);
                    let loc_g = ui.fonts(|f| {
                        f.layout_no_wrap(loc_text, FontId::monospace(11.0), pal.accent)
                    });
                    let loc_x = sr.right() + 8.0;
                    let loc_w = loc_g.size().x;
                    theme::paint_galley_left_centered(
                        ui.painter(),
                        loc_x,
                        row_r.center().y,
                        loc_g,
                        pal.accent,
                    );

                    let msg_x = loc_x + loc_w + 10.0;
                    if msg_x + 16.0 < row_r.right() - 6.0 {
                        let msg_g = ui.fonts(|f| {
                            f.layout_no_wrap(
                                diag.message.clone(),
                                FontId::monospace(11.5),
                                pal.text_primary,
                            )
                        });
                        let clip = Rect::from_min_max(
                            Pos2::new(msg_x, row_r.top()),
                            Pos2::new(row_r.right() - 6.0, row_r.bottom()),
                        );
                        theme::paint_galley_left_centered(
                            &ui.painter().with_clip_rect(clip),
                            msg_x,
                            row_r.center().y,
                            msg_g,
                            pal.text_primary,
                        );
                    }

                    if row_resp
                        .on_hover_text(format!("{}\n点击跳转到 L{}", diag.file.display(), diag.line))
                        .clicked()
                    {
                        actions.push(DebugPanelAction::JumpToLocation {
                            file: diag.file.clone(),
                            line: diag.line,
                        });
                    }
                }
            });
    });
}
