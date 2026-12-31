use eframe::egui::{
    self, Align2, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};
use std::path::Path;

use crate::types::{detect_default_git, detect_default_python, AppSettings, OpenFolderBehavior};
use crate::ui::icons::{self, Icon, MascotMood};
use crate::ui::theme::{self, ThemeKind, ThemePalette};

#[derive(Default)]
pub struct SettingsModalState {
    pub open: bool,
    pub just_opened: bool,
    pub syntax_dropdown_open: bool,
    pub syntax_btn_rect: Option<Rect>,
    pub selected_syntax_theme: Option<String>,
}

pub struct SettingsModalOutcome {
    pub next_theme: Option<ThemeKind>,
    pub next_syntax_theme: Option<String>,
    pub config_changed: bool,
}

struct SyntaxThemeChoice {
    id: &'static str,
    label: &'static str,
    dot: Color32,
}

const SYNTAX_CHOICES: &[SyntaxThemeChoice] = &[
    SyntaxThemeChoice {
        id: "strawberry-milk",
        label: "草莓奶昔",
        dot: Color32::from_rgb(0xEC, 0x48, 0x99),
    },
    SyntaxThemeChoice {
        id: "matcha-pudding",
        label: "抹茶布丁",
        dot: Color32::from_rgb(0x16, 0xA3, 0x4A),
    },
    SyntaxThemeChoice {
        id: "aurora-dark",
        label: "活力夜色",
        dot: Color32::from_rgb(0x60, 0xA5, 0xFA),
    },
    SyntaxThemeChoice {
        id: "vibrant-light",
        label: "明快晴空",
        dot: Color32::from_rgb(0x25, 0x63, 0xEB),
    },
    SyntaxThemeChoice {
        id: "dracula-neon",
        label: "霓虹紫韵",
        dot: Color32::from_rgb(0xFF, 0x79, 0xC6),
    },
    SyntaxThemeChoice {
        id: "emerald-forest",
        label: "森系清新",
        dot: Color32::from_rgb(0x34, 0xD3, 0x99),
    },
];

#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    state: &mut SettingsModalState,
    settings: &mut AppSettings,
    reopen_last_folder: &mut bool,
    open_folder_behavior: &mut OpenFolderBehavior,
    detected_venv: Option<&Path>,
    theme_kind: ThemeKind,
    pal: &ThemePalette,
    mood: MascotMood,
) -> SettingsModalOutcome {
    let mut outcome = SettingsModalOutcome {
        next_theme: None,
        next_syntax_theme: None,
        config_changed: false,
    };
    if !state.open {
        state.syntax_dropdown_open = false;
        return outcome;
    }

    let prev_settings = settings.clone();
    let prev_reopen = *reopen_last_folder;
    let prev_behavior = *open_folder_behavior;

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if state.syntax_dropdown_open {
            state.syntax_dropdown_open = false;
        } else {
            state.open = false;
        }
        return outcome;
    }

    let screen = ctx.screen_rect();

    // 1. Soft translucent dimmed backdrop (Order::Middle blocks clicks to editor behind,
    //    but NEVER closes the modal before the modal itself handles clicks!)
    let mut backdrop_clicked_pos: Option<Pos2> = None;
    egui::Area::new(Id::new("litepy_settings_backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                bg_r,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 105 } else { 78 }),
            );
            if bg_resp.clicked() {
                backdrop_clicked_pos = bg_resp.interact_pointer_pos();
            }
        });

    let active_syntax_id = state
        .selected_syntax_theme
        .as_deref()
        .unwrap_or_else(|| theme_kind.syntax_theme_name())
        .to_string();

    let modal_w = 500.0_f32.min(screen.width() - 32.0).max(360.0);

    // 2. Centered Q-Style Floating Modal Card (.title_bar(false))
    let area_resp = egui::Area::new(Id::new("litepy_settings_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let card = egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(18.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 12.0),
                    blur: 32.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 145 } else { 52 }),
                })
                .inner_margin(Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);
                    ui.spacing_mut().item_spacing.y = 7.5;

                    // Custom Q-Style Header
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (badge_r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                        ui.painter()
                            .rect_filled(badge_r, Rounding::same(11.0), pal.accent_soft);
                        ui.painter().rect_stroke(
                            badge_r,
                            Rounding::same(11.0),
                            Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.45)),
                        );
                        icons::draw_chibi_mascot(ui.painter(), badge_r.shrink(4.0), mood, pal);

                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new("偏好设置")
                                    .size(16.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            ui.label(
                                RichText::new("个性化外观主题与 Python 调试环境")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (cr, c_resp) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                            ui.painter().circle_filled(
                                cr.center(),
                                13.0,
                                if c_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            icons::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(cr.center(), Vec2::splat(13.0)),
                                Icon::Close,
                                if c_resp.hovered() {
                                    pal.text_primary
                                } else {
                                    pal.text_muted
                                },
                            );
                            if c_resp.on_hover_text("关闭设置 (Esc)").clicked() {
                                state.open = false;
                                state.syntax_dropdown_open = false;
                            }
                        });
                    });

                    // Responsive ScrollArea keeps modal comfortably inside any viewport height
                    egui::ScrollArea::vertical()
                        .id_salt("litepy_settings_body_scroll")
                        .max_height((screen.height() - 155.0).max(360.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 7.5;

                    // Section Card 1: 外观与配色 (3x2 Theme Cards)
                    section_card(pal).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        section_title(ui, "外观与配色", "点击卡片立即切换整套界面与代码配色", pal);
                        ui.add_space(6.0);

                        let grid_w = ui.available_width();
                        let gap = 7.0;
                        let card_w = ((grid_w - gap * 2.0) / 3.0).floor().max(100.0);
                        let card_h = 52.0;

                        for row in 0..2 {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for col in 0..3 {
                                    let kind = ThemeKind::ALL[row * 3 + col];
                                    let selected = theme_kind == kind;
                                    if paint_theme_card(
                                        ui,
                                        Vec2::new(card_w, card_h),
                                        kind,
                                        selected,
                                        pal,
                                    ) {
                                        outcome.next_theme = Some(kind);
                                        state.selected_syntax_theme =
                                            Some(kind.syntax_theme_name().to_string());
                                    }
                                }
                            });
                            if row == 0 {
                                ui.add_space(gap);
                            }
                        }
                    });

                    // Section Card 2: 工作区与会话
                    section_card(pal).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        section_title(ui, "工作区与会话", "自动恢复上次项目及多窗口打开偏好", pal);
                        ui.add_space(5.0);

                        let row_w = ui.available_width();
                        // Row 1: 启动时打开上次文件夹 (custom Q-style pill toggle switch)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(26.0);
                            ui.label(
                                RichText::new("启动时打开上次文件夹")
                                    .size(12.0)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                paint_q_toggle(ui, reopen_last_folder, pal);
                            });
                        });

                        row_divider(ui, pal);

                        // Row 2: 打开文件夹方式 (LTR segmented pill tray)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(28.0);
                            ui.label(
                                RichText::new("打开文件夹方式")
                                    .size(12.0)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                egui::Frame::none()
                                    .fill(pal.bg_editor)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .rounding(Rounding::same(11.0))
                                    .inner_margin(Margin::symmetric(3.0, 2.5))
                                    .show(ui, |ui| {
                                        let seg_w = 64.0;
                                        let seg_gap = 3.0;
                                        let total_w = seg_w * 3.0 + seg_gap * 2.0;
                                        let (tray_r, _) = ui.allocate_exact_size(
                                            Vec2::new(total_w, 22.0),
                                            Sense::hover(),
                                        );
                                        let choices = [
                                            OpenFolderBehavior::CurrentWindow,
                                            OpenFolderBehavior::NewWindow,
                                            OpenFolderBehavior::Ask,
                                        ];
                                        for (i, choice) in choices.iter().copied().enumerate() {
                                            let active = *open_folder_behavior == choice;
                                            let sr = Rect::from_min_size(
                                                Pos2::new(
                                                    tray_r.left() + (i as f32) * (seg_w + seg_gap),
                                                    tray_r.top(),
                                                ),
                                                Vec2::new(seg_w, 22.0),
                                            );
                                            let s_resp = ui.interact(
                                                sr,
                                                ui.id().with(("open_folder_seg", i)),
                                                Sense::click(),
                                            );
                                            if active {
                                                ui.painter().rect_filled(
                                                    sr,
                                                    Rounding::same(8.5),
                                                    pal.accent,
                                                );
                                            } else if s_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    sr,
                                                    Rounding::same(8.5),
                                                    pal.bg_hover,
                                                );
                                            }
                                            let seg_fg = if active {
                                                Color32::WHITE
                                            } else {
                                                pal.text_secondary
                                            };
                                            let seg_g = ui.fonts(|f| {
                                                f.layout_no_wrap(
                                                    choice.label().to_string(),
                                                    FontId::proportional(11.0),
                                                    seg_fg,
                                                )
                                            });
                                            theme::paint_galley_centered(
                                                ui.painter(),
                                                sr.center(),
                                                seg_g,
                                                seg_fg,
                                            );
                                            if s_resp.clicked() {
                                                *open_folder_behavior = choice;
                                            }
                                        }
                                    });
                            });
                        });
                    });

                    // Section Card 3: 运行与工具环境 (Python + Git 可执行文件)
                    section_card(pal).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        section_title(ui, "运行与工具环境", "Python 解释器与 Git 可执行文件", pal);
                        ui.add_space(5.0);

                        let row_w = ui.available_width();
                        let pick_w = 66.0;
                        let reset_w = 46.0;
                        let gap = 6.0;
                        let label_w = 54.0;
                        let input_w = (row_w - label_w - pick_w - reset_w - gap * 3.0).max(120.0);

                        // Row 1: Python 解释器
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            let (lr, _) =
                                ui.allocate_exact_size(Vec2::new(label_w, 30.0), Sense::hover());
                            let lg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "Python".to_string(),
                                    FontId::proportional(12.0),
                                    pal.text_primary,
                                )
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                lr.left(),
                                lr.center().y,
                                lg,
                                pal.text_primary,
                            );

                            egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.2_f32, pal.border_strong))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(8.0, 0.0))
                                .show(ui, |ui| {
                                    ui.set_width(input_w - 18.0);
                                    ui.set_height(28.0);
                                    ui.horizontal_centered(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut settings.python_path)
                                                .frame(false)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .hint_text(
                                                    RichText::new("python.exe 完整路径")
                                                        .color(pal.text_muted),
                                                ),
                                        );
                                    });
                                });

                            // [📁 选择] button (30px tall)
                            let (br, b_resp) =
                                ui.allocate_exact_size(Vec2::new(pick_w, 30.0), Sense::click());
                            ui.painter().rect_filled(
                                br,
                                Rounding::same(9.0),
                                if b_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.accent_soft
                                },
                            );
                            ui.painter().rect_stroke(
                                br,
                                Rounding::same(9.0),
                                Stroke::new(1.1_f32, pal.accent.gamma_multiply(0.45)),
                            );
                            let f_icon = Rect::from_center_size(
                                Pos2::new(br.left() + 16.0, br.center().y),
                                Vec2::splat(12.5),
                            );
                            icons::paint_icon(ui.painter(), f_icon, Icon::FolderOpen, pal.folder);
                            let pg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "选择".to_string(),
                                    FontId::proportional(11.5),
                                    pal.accent,
                                )
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                br.left() + 27.0,
                                br.center().y,
                                pg,
                                pal.accent,
                            );
                            if b_resp.on_hover_text("浏览选择 python.exe").clicked() {
                                if let Some(exe) = rfd::FileDialog::new()
                                    .add_filter("Python", &["exe"])
                                    .pick_file()
                                {
                                    settings.python_path = exe.display().to_string();
                                }
                            }

                            // [默认] reset pill
                            let (rr, r_resp) =
                                ui.allocate_exact_size(Vec2::new(reset_w, 30.0), Sense::click());
                            ui.painter().rect_filled(
                                rr,
                                Rounding::same(9.0),
                                if r_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            ui.painter().rect_stroke(
                                rr,
                                Rounding::same(9.0),
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            let rg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "默认".to_string(),
                                    FontId::proportional(11.0),
                                    pal.text_secondary,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                rr.center(),
                                rg,
                                pal.text_secondary,
                            );
                            if r_resp.on_hover_text("恢复自动检测的默认 Python 路径").clicked() {
                                settings.python_path = detect_default_python();
                            }
                        });

                        ui.add_space(6.0);

                        // Row 2: Git 可执行文件
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            let (lr, _) =
                                ui.allocate_exact_size(Vec2::new(label_w, 30.0), Sense::hover());
                            let lg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "Git 路径".to_string(),
                                    FontId::proportional(12.0),
                                    pal.text_primary,
                                )
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                lr.left(),
                                lr.center().y,
                                lg,
                                pal.text_primary,
                            );

                            egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.2_f32, pal.border_strong))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(8.0, 0.0))
                                .show(ui, |ui| {
                                    ui.set_width(input_w - 18.0);
                                    ui.set_height(28.0);
                                    ui.horizontal_centered(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut settings.git_path)
                                                .frame(false)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .hint_text(
                                                    RichText::new("git.exe 完整路径")
                                                        .color(pal.text_muted),
                                                ),
                                        );
                                    });
                                });

                            let (br, b_resp) =
                                ui.allocate_exact_size(Vec2::new(pick_w, 30.0), Sense::click());
                            ui.painter().rect_filled(
                                br,
                                Rounding::same(9.0),
                                if b_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.secondary_soft
                                },
                            );
                            ui.painter().rect_stroke(
                                br,
                                Rounding::same(9.0),
                                Stroke::new(1.1_f32, pal.secondary.gamma_multiply(0.45)),
                            );
                            let f_icon = Rect::from_center_size(
                                Pos2::new(br.left() + 16.0, br.center().y),
                                Vec2::splat(12.5),
                            );
                            icons::paint_icon(ui.painter(), f_icon, Icon::FolderOpen, pal.folder);
                            let pg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "选择".to_string(),
                                    FontId::proportional(11.5),
                                    pal.secondary,
                                )
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                br.left() + 27.0,
                                br.center().y,
                                pg,
                                pal.secondary,
                            );
                            if b_resp.on_hover_text("浏览选择 git.exe").clicked() {
                                if let Some(exe) = rfd::FileDialog::new()
                                    .add_filter("Git", &["exe"])
                                    .pick_file()
                                {
                                    settings.git_path = exe.display().to_string();
                                }
                            }

                            let (rr, r_resp) =
                                ui.allocate_exact_size(Vec2::new(reset_w, 30.0), Sense::click());
                            ui.painter().rect_filled(
                                rr,
                                Rounding::same(9.0),
                                if r_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            ui.painter().rect_stroke(
                                rr,
                                Rounding::same(9.0),
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            let rg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "默认".to_string(),
                                    FontId::proportional(11.0),
                                    pal.text_secondary,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                rr.center(),
                                rg,
                                pal.text_secondary,
                            );
                            if r_resp.on_hover_text("恢复自动检测的默认 Git 路径").clicked() {
                                settings.git_path = detect_default_git();
                            }
                        });

                        ui.add_space(6.0);

                        // Row 3: 运行参数 + 自动加载 .env 开关
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            let (lr, _) =
                                ui.allocate_exact_size(Vec2::new(label_w, 28.0), Sense::hover());
                            let lg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "运行参数".to_string(),
                                    FontId::proportional(12.0),
                                    pal.text_primary,
                                )
                            });
                            theme::paint_galley_left_centered(
                                ui.painter(),
                                lr.left(),
                                lr.center().y,
                                lg,
                                pal.text_primary,
                            );

                            let dotenv_area_w = 136.0;
                            let args_w = (row_w - label_w - dotenv_area_w - gap * 2.0).max(110.0);
                            egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.2_f32, pal.border_strong))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(8.0, 0.0))
                                .show(ui, |ui| {
                                    ui.set_width(args_w - 18.0);
                                    ui.set_height(26.0);
                                    ui.horizontal_centered(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut settings.run_args)
                                                .frame(false)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .hint_text(
                                                    RichText::new("如 --port 8000")
                                                        .color(pal.text_muted),
                                                ),
                                        );
                                    });
                                });

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                paint_q_toggle(ui, &mut settings.load_dotenv, pal)
                                    .on_hover_text("运行与调试时自动加载项目根目录 .env 文件");
                                let dg = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "自动加载 .env".to_string(),
                                        FontId::proportional(11.5),
                                        pal.text_secondary,
                                    )
                                });
                                let (dr, _) = ui.allocate_exact_size(
                                    Vec2::new(dg.size().x.ceil(), 26.0),
                                    Sense::hover(),
                                );
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    dr.left(),
                                    dr.center().y,
                                    dg,
                                    pal.text_secondary,
                                );
                            });
                        });

                        // Optional 1-click Virtualenv quick-switch pill when local .venv/venv differs
                        if let Some(venv_path) = detected_venv {
                            let venv_str = venv_path.display().to_string();
                            if !settings.python_path.eq_ignore_ascii_case(&venv_str) {
                                ui.add_space(6.0);
                                let venv_dir = venv_path
                                    .parent()
                                    .and_then(|p| p.parent())
                                    .and_then(|p| p.file_name())
                                    .and_then(|n| n.to_str())
                                    .unwrap_or(".venv");
                                let label = format!("检测到项目虚拟环境 ({}) · 点击切换", venv_dir);
                                let g = ui.fonts(|f| {
                                    f.layout_no_wrap(label, FontId::proportional(11.5), pal.success)
                                });
                                let (vr, v_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 26.0),
                                    Sense::click(),
                                );
                                ui.painter().rect_filled(
                                    vr,
                                    Rounding::same(9.0),
                                    if v_resp.hovered() {
                                        pal.bg_hover
                                    } else {
                                        pal.success_soft
                                    },
                                );
                                ui.painter().rect_stroke(
                                    vr,
                                    Rounding::same(9.0),
                                    Stroke::new(1.0_f32, pal.success.gamma_multiply(0.45)),
                                );
                                ui.painter().circle_filled(
                                    Pos2::new(vr.left() + 13.0, vr.center().y),
                                    3.5,
                                    pal.success,
                                );
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    vr.left() + 23.0,
                                    vr.center().y,
                                    g,
                                    pal.success,
                                );
                                if v_resp.on_hover_text(&venv_str).clicked() {
                                    settings.python_path = venv_str;
                                }
                            }
                        }

                        ui.add_space(6.0);

                        // Cute pastel info banner with unified optically centered row
                        egui::Frame::none()
                            .fill(pal.cyan_soft)
                            .stroke(Stroke::new(1.0_f32, pal.cyan.gamma_multiply(0.30)))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(10.0, 5.0))
                            .show(ui, |ui| {
                                let (bar_r, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 22.0),
                                    Sense::hover(),
                                );
                                let cy = bar_r.center().y;
                                let mut x = bar_r.left();
                                let ir = Rect::from_center_size(
                                    Pos2::new(x + 7.0, cy),
                                    Vec2::splat(14.0),
                                );
                                ui.painter().circle_filled(ir.center(), 7.0, pal.cyan);
                                let i_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "i".to_string(),
                                        FontId::proportional(10.0),
                                        Color32::WHITE,
                                    )
                                });
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    ir.center(),
                                    i_g,
                                    Color32::WHITE,
                                );
                                x += 20.0;

                                let hint_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "调试需安装 debugpy：".to_string(),
                                        FontId::proportional(11.5),
                                        pal.text_secondary,
                                    )
                                });
                                let hint_w = hint_g.size().x;
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    x,
                                    cy,
                                    hint_g,
                                    pal.text_secondary,
                                );
                                x += hint_w + 4.0;

                                let cmd_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "pip install debugpy".to_string(),
                                        FontId::monospace(11.0),
                                        pal.cyan,
                                    )
                                });
                                let chip_w = (cmd_g.size().x + 14.0).ceil();
                                let chip_r = Rect::from_center_size(
                                    Pos2::new(x + chip_w * 0.5, cy),
                                    Vec2::new(chip_w, 20.0),
                                );
                                ui.painter().rect_filled(
                                    chip_r,
                                    Rounding::same(6.0),
                                    pal.bg_editor,
                                );
                                ui.painter().rect_stroke(
                                    chip_r,
                                    Rounding::same(6.0),
                                    Stroke::new(1.0_f32, pal.border),
                                );
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    chip_r.center(),
                                    cmd_g,
                                    pal.cyan,
                                );
                            });
                    });

                    // Section Card 4: 编辑器体验
                    section_card(pal).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        section_title(ui, "编辑器体验", "代码排版、字号与语法高亮微调", pal);
                        ui.add_space(4.0);

                        // Row 1: 代码字号 (Custom Q-style pastel slider + value pill)
                        let row_w = ui.available_width();
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(26.0);
                            ui.label(
                                RichText::new("代码字号")
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                // Compact rounded value pill
                                let val_text = if (settings.font_size.fract()).abs() < 0.01 {
                                    format!("{} px", settings.font_size as i32)
                                } else {
                                    format!("{:.1} px", settings.font_size)
                                };
                                let (vr, _) = ui.allocate_exact_size(
                                    Vec2::new(54.0, 24.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    vr,
                                    Rounding::same(8.0),
                                    pal.accent_soft,
                                );
                                let val_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        val_text,
                                        FontId::proportional(11.5),
                                        pal.accent,
                                    )
                                });
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    vr.center(),
                                    val_g,
                                    pal.accent,
                                );

                                // Custom-painted Q-style slider (10..=28, step 0.5)
                                paint_q_slider(
                                    ui,
                                    &mut settings.font_size,
                                    10.0,
                                    28.0,
                                    0.5,
                                    168.0,
                                    pal,
                                );
                            });
                        });

                        row_divider(ui, pal);

                        // Row 2: 缩进空格数 (Q-style segmented pill tray)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(28.0);
                            ui.label(
                                RichText::new("缩进空格数")
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // Row 2 segmented pills: LTR order 2 -> 4 -> 8
                                egui::Frame::none()
                                    .fill(pal.bg_editor)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .rounding(Rounding::same(11.0))
                                    .inner_margin(Margin::symmetric(3.0, 3.0))
                                    .show(ui, |ui| {
                                        let seg_w = 56.0;
                                        let seg_gap = 3.0;
                                        let total_w = seg_w * 3.0 + seg_gap * 2.0;
                                        let (tray_r, _) = ui.allocate_exact_size(
                                            Vec2::new(total_w, 22.0),
                                            Sense::hover(),
                                        );
                                        for (i, &(n, lbl)) in
                                            [(2usize, "2 空格"), (4, "4 空格"), (8, "8 空格")]
                                                .iter()
                                                .enumerate()
                                        {
                                            let active = settings.tab_size == n;
                                            let sr = Rect::from_min_size(
                                                Pos2::new(
                                                    tray_r.left() + (i as f32) * (seg_w + seg_gap),
                                                    tray_r.top(),
                                                ),
                                                Vec2::new(seg_w, 22.0),
                                            );
                                            let s_resp = ui.interact(
                                                sr,
                                                ui.id().with(("tab_size_seg", n)),
                                                Sense::click(),
                                            );
                                            if active {
                                                ui.painter().rect_filled(
                                                    sr,
                                                    Rounding::same(8.5),
                                                    pal.accent,
                                                );
                                            } else if s_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    sr,
                                                    Rounding::same(8.5),
                                                    pal.bg_hover,
                                                );
                                            }
                                            let seg_fg = if active {
                                                Color32::WHITE
                                            } else {
                                                pal.text_secondary
                                            };
                                            let seg_g = ui.fonts(|f| {
                                                f.layout_no_wrap(
                                                    lbl.to_string(),
                                                    FontId::proportional(11.5),
                                                    seg_fg,
                                                )
                                            });
                                            theme::paint_galley_centered(
                                                ui.painter(),
                                                sr.center(),
                                                seg_g,
                                                seg_fg,
                                            );
                                            if s_resp.clicked() {
                                                settings.tab_size = n;
                                            }
                                        }
                                    });
                            });
                        });

                        row_divider(ui, pal);

                        // Row 3: 语法高亮配色 (Custom Q-style dropdown pill — NO raw ComboBox!)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(28.0);
                            ui.label(
                                RichText::new("语法高亮配色")
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (cur_label, cur_dot) = SYNTAX_CHOICES
                                    .iter()
                                    .find(|c| c.id == active_syntax_id)
                                    .map(|c| (c.label, c.dot))
                                    .unwrap_or((active_syntax_id.as_str(), pal.accent));

                                let (dr, d_resp) = ui.allocate_exact_size(
                                    Vec2::new(168.0, 28.0),
                                    Sense::click(),
                                );
                                ui.painter().rect_filled(
                                    dr,
                                    Rounding::same(10.0),
                                    if state.syntax_dropdown_open {
                                        pal.accent_soft
                                    } else if d_resp.hovered() {
                                        pal.bg_hover
                                    } else {
                                        pal.bg_editor
                                    },
                                );
                                ui.painter().rect_stroke(
                                    dr,
                                    Rounding::same(10.0),
                                    Stroke::new(
                                        1.2_f32,
                                        if state.syntax_dropdown_open {
                                            pal.accent
                                        } else {
                                            pal.border_strong
                                        },
                                    ),
                                );
                                ui.painter().circle_filled(
                                    Pos2::new(dr.left() + 14.0, dr.center().y),
                                    4.5,
                                    cur_dot,
                                );
                                let cur_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        cur_label.to_string(),
                                        FontId::proportional(11.5),
                                        pal.text_primary,
                                    )
                                });
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    dr.left() + 25.0,
                                    dr.center().y,
                                    cur_g,
                                    pal.text_primary,
                                );
                                let ch_r = Rect::from_center_size(
                                    Pos2::new(dr.right() - 13.0, dr.center().y),
                                    Vec2::splat(10.0),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    ch_r,
                                    Icon::ChevronDown,
                                    if state.syntax_dropdown_open {
                                        pal.accent
                                    } else {
                                        pal.text_muted
                                    },
                                );
                                state.syntax_btn_rect = Some(dr);
                                if d_resp.clicked() {
                                    state.syntax_dropdown_open = !state.syntax_dropdown_open;
                                }
                            });
                        });

                        row_divider(ui, pal);

                        // Row 4: 保存时清理行尾空格 (Q-style pill toggle)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(26.0);
                            ui.label(
                                RichText::new("保存时清理行尾空格")
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                paint_q_toggle(ui, &mut settings.trim_trailing_whitespace, pal)
                                    .on_hover_text("按下 Ctrl+S 保存时自动去除每行末尾多余空格与制表符");
                            });
                        });

                        row_divider(ui, pal);

                        // Row 5: 缩进参考线 & 显示 Git Blame (compact 2-toggle row)
                        ui.horizontal(|ui| {
                            ui.set_width(row_w);
                            ui.set_height(26.0);
                            ui.label(
                                RichText::new("缩进参考线")
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.add_space(6.0);
                            paint_q_toggle(ui, &mut settings.show_indent_guides, pal)
                                .on_hover_text("在代码缩进空白区绘制柔和竖向参考线");

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                paint_q_toggle(ui, &mut settings.show_git_blame, pal)
                                    .on_hover_text("在面包屑栏右侧显示当前光标行的 Git Blame 作者与提交信息");
                                ui.label(
                                    RichText::new("显示 Git Blame")
                                        .size(12.5)
                                        .color(pal.text_primary),
                                );
                            });
                        });
                    });

                        }); // end settings body ScrollArea

                    // Footer Row: Cute primary `完成` pill button
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (fr, f_resp) =
                                ui.allocate_exact_size(Vec2::new(92.0, 32.0), Sense::click());
                            ui.painter().rect_filled(
                                fr,
                                Rounding::same(12.0),
                                if f_resp.hovered() {
                                    pal.accent.gamma_multiply(0.92)
                                } else {
                                    pal.accent
                                },
                            );
                            ui.painter().text(
                                fr.center(),
                                Align2::CENTER_CENTER,
                                "完成",
                                FontId::proportional(12.5),
                                Color32::WHITE,
                            );
                            if f_resp.clicked() {
                                state.open = false;
                                state.syntax_dropdown_open = false;
                            }
                        });
                    });
                });

            // Neat centered rounded 3-segment top pastel ribbon inside modal top edge
            let cr = card.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 28.0, cr.top() + 3.0),
                Vec2::new((cr.width() - 56.0).max(24.0), 3.5),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
        });

    let modal_rect = area_resp.response.rect;
    let mut syntax_popup_rect: Option<Rect> = None;

    // 3. Floating Q-style Syntax Highlighting Dropdown Popup (Order::Tooltip above modal)
    if state.syntax_dropdown_open {
        if let Some(anchor) = state.syntax_btn_rect {
            let pop_w = 192.0;
            let pop_h = (SYNTAX_CHOICES.len() as f32) * 30.0 + 16.0;
            let mut y = anchor.bottom() + 4.0;
            if y + pop_h > screen.bottom() - 8.0 {
                y = (anchor.top() - pop_h - 4.0).max(8.0);
            }
            let x = (anchor.right() - pop_w).clamp(8.0, (screen.right() - pop_w - 8.0).max(8.0));

            let mut picked_syntax: Option<String> = None;
            let pop_resp = egui::Area::new(Id::new("litepy_settings_syntax_dropdown"))
                .order(Order::Tooltip)
                .fixed_pos(Pos2::new(x, y))
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(pal.bg_panel)
                        .stroke(Stroke::new(1.5_f32, pal.border_strong))
                        .rounding(Rounding::same(12.0))
                        .shadow(egui::Shadow {
                            offset: egui::vec2(0.0, 8.0),
                            blur: 20.0,
                            spread: 0.0,
                            color: Color32::from_black_alpha(if pal.is_dark { 130 } else { 42 }),
                        })
                        .inner_margin(Margin::same(6.0))
                        .show(ui, |ui| {
                            ui.set_width(pop_w - 12.0);
                            for choice in SYNTAX_CHOICES {
                                let is_sel = choice.id == active_syntax_id;
                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 28.0),
                                    Sense::click(),
                                );
                                if is_sel {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(8.0),
                                        pal.accent_soft,
                                    );
                                } else if r_resp.hovered() {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(8.0),
                                        pal.bg_hover,
                                    );
                                }
                                ui.painter().circle_filled(
                                    Pos2::new(rr.left() + 12.0, rr.center().y),
                                    4.5,
                                    choice.dot,
                                );
                                ui.painter().text(
                                    Pos2::new(rr.left() + 24.0, rr.center().y),
                                    Align2::LEFT_CENTER,
                                    choice.label,
                                    FontId::proportional(11.5),
                                    if is_sel { pal.accent } else { pal.text_primary },
                                );
                                if is_sel {
                                    let ck = Pos2::new(rr.right() - 12.0, rr.center().y);
                                    ui.painter().circle_filled(ck, 6.5, pal.accent);
                                    ui.painter().add(egui::Shape::line(
                                        vec![
                                            Pos2::new(ck.x - 2.8, ck.y),
                                            Pos2::new(ck.x - 0.8, ck.y + 2.2),
                                            Pos2::new(ck.x + 3.0, ck.y - 2.0),
                                        ],
                                        Stroke::new(1.5_f32, Color32::WHITE),
                                    ));
                                }
                                if r_resp.clicked() {
                                    picked_syntax = Some(choice.id.to_string());
                                }
                            }
                        });
                });

            syntax_popup_rect = Some(pop_resp.response.rect);
            if let Some(id) = picked_syntax {
                state.selected_syntax_theme = Some(id.clone());
                outcome.next_syntax_theme = Some(id);
                state.syntax_dropdown_open = false;
            } else if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                    if !pop_resp.response.rect.contains(pos) && !anchor.contains(pos) {
                        state.syntax_dropdown_open = false;
                    }
                }
            }
        }
    }

    // 4. Close modal ONLY when clicking strictly outside both the modal card and syntax popup
    //    (and skip the very frame the modal was opened so the gear click itself never closes it).
    if state.just_opened {
        state.just_opened = false;
    } else if let Some(pos) = backdrop_clicked_pos {
        let in_modal = modal_rect.contains(pos);
        let in_dd = syntax_popup_rect.is_some_and(|r| r.contains(pos));
        if !in_modal && !in_dd {
            if state.syntax_dropdown_open {
                state.syntax_dropdown_open = false;
            } else {
                state.open = false;
            }
        }
    }

    if *settings != prev_settings
        || *reopen_last_folder != prev_reopen
        || *open_folder_behavior != prev_behavior
    {
        outcome.config_changed = true;
    }

    outcome
}

fn section_card(pal: &ThemePalette) -> egui::Frame {
    egui::Frame::none()
        .fill(pal.bg_rail)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(Rounding::same(13.0))
        .inner_margin(Margin::symmetric(12.0, 7.5))
}

fn section_title(ui: &mut egui::Ui, title: &str, subtitle: &str, pal: &ThemePalette) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            RichText::new(title)
                .size(12.5)
                .strong()
                .color(pal.text_primary),
        );
        ui.label(
            RichText::new(subtitle)
                .size(11.0)
                .color(pal.text_muted),
        );
    });
}

fn row_divider(ui: &mut egui::Ui, pal: &ThemePalette) {
    ui.add_space(2.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, Rounding::ZERO, pal.border);
    ui.add_space(2.0);
}

fn paint_theme_card(
    ui: &mut egui::Ui,
    size: Vec2,
    kind: ThemeKind,
    selected: bool,
    pal: &ThemePalette,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let (c_bg, c_acc, c_sec) = kind.swatches();
    let short_mood = match kind {
        ThemeKind::StrawberryMilk => "甜美粉奶",
        ThemeKind::MatchaPudding => "治愈抹茶",
        ThemeKind::AuroraDark => "深邃靛蓝",
        ThemeKind::VibrantLight => "清透晴空",
        ThemeKind::DraculaNeon => "赛博霓虹",
        ThemeKind::EmeraldForest => "静谧松林",
    };

    let fill = if selected {
        pal.accent_soft
    } else if resp.hovered() {
        pal.bg_hover
    } else {
        pal.bg_surface
    };
    let stroke = if selected {
        Stroke::new(2.0_f32, pal.accent)
    } else {
        Stroke::new(1.0_f32, pal.border_strong)
    };

    ui.painter().rect_filled(rect, Rounding::same(12.0), fill);
    ui.painter().rect_stroke(rect, Rounding::same(12.0), stroke);

    // Top row: 3 cleanly spaced color dots (no overlap!)
    let dot_y = rect.top() + 15.0;
    let sx = rect.left() + 15.0;
    ui.painter().circle_filled(Pos2::new(sx, dot_y), 5.0, c_bg);
    ui.painter().circle_stroke(
        Pos2::new(sx, dot_y),
        5.0,
        Stroke::new(1.0_f32, pal.border_strong),
    );
    ui.painter()
        .circle_filled(Pos2::new(sx + 14.0, dot_y), 5.0, c_acc);
    ui.painter()
        .circle_filled(Pos2::new(sx + 28.0, dot_y), 5.0, c_sec);

    // Selected checkmark badge in top-right corner
    if selected {
        let ck = Pos2::new(rect.right() - 13.0, rect.top() + 13.0);
        ui.painter().circle_filled(ck, 7.5, pal.accent);
        ui.painter().add(egui::Shape::line(
            vec![
                Pos2::new(ck.x - 3.0, ck.y),
                Pos2::new(ck.x - 0.8, ck.y + 2.5),
                Pos2::new(ck.x + 3.4, ck.y - 2.3),
            ],
            Stroke::new(1.6_f32, Color32::WHITE),
        ));
    }

    // Bottom text: bold theme name + tiny mood tag
    ui.painter().text(
        Pos2::new(rect.left() + 11.0, rect.top() + 31.0),
        Align2::LEFT_CENTER,
        kind.label(),
        FontId::proportional(12.0),
        if selected {
            pal.accent
        } else {
            pal.text_primary
        },
    );
    ui.painter().text(
        Pos2::new(rect.left() + 11.0, rect.bottom() - 8.5),
        Align2::LEFT_CENTER,
        short_mood,
        FontId::proportional(10.0),
        pal.text_muted,
    );

    resp.clicked()
}

/// Custom-painted Q-style rounded pill toggle switch (`42x22`).
fn paint_q_toggle(ui: &mut egui::Ui, on: &mut bool, pal: &ThemePalette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(42.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let track_fill = if *on {
        pal.accent
    } else if resp.hovered() {
        pal.bg_hover
    } else {
        pal.bg_editor
    };
    ui.painter()
        .rect_filled(rect, Rounding::same(11.0), track_fill);
    if !*on {
        ui.painter().rect_stroke(
            rect,
            Rounding::same(11.0),
            Stroke::new(1.2_f32, pal.border_strong),
        );
    }
    let knob_x = if *on {
        rect.right() - 11.0
    } else {
        rect.left() + 11.0
    };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, rect.center().y), 8.0, Color32::WHITE);
    resp
}

/// Custom-painted Q-style pastel slider with smooth rounded track and plump white-rimmed thumb.
fn paint_q_slider(
    ui: &mut egui::Ui,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    width: f32,
    pal: &ThemePalette,
) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click_and_drag());
    let pad = 9.0;
    let track_l = rect.left() + pad;
    let track_r = rect.right() - pad;
    let track_w = (track_r - track_l).max(1.0);

    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track_l) / track_w).clamp(0.0, 1.0);
            let raw = min + t * (max - min);
            let snapped = ((raw / step).round() * step).clamp(min, max);
            *value = snapped;
        }
    }

    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let cy = rect.center().y;
    let track_h = 6.0;

    // Background track
    let bg_track = Rect::from_min_max(
        Pos2::new(track_l, cy - track_h * 0.5),
        Pos2::new(track_r, cy + track_h * 0.5),
    );
    ui.painter()
        .rect_filled(bg_track, Rounding::same(3.0), pal.bg_editor);
    ui.painter().rect_stroke(
        bg_track,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, pal.border_strong),
    );

    // Active progress fill
    let thumb_x = track_l + t * track_w;
    let active_track = Rect::from_min_max(
        Pos2::new(track_l, cy - track_h * 0.5),
        Pos2::new(thumb_x.max(track_l + 4.0), cy + track_h * 0.5),
    );
    ui.painter()
        .rect_filled(active_track, Rounding::same(3.0), pal.accent);

    // Plump circular white-rimmed accent thumb
    let thumb_center = Pos2::new(thumb_x, cy);
    let thumb_r = if resp.hovered() || resp.dragged() {
        8.5
    } else {
        7.5
    };
    if resp.hovered() || resp.dragged() {
        ui.painter()
            .circle_filled(thumb_center, thumb_r + 3.0, pal.accent.gamma_multiply(0.22));
    }
    ui.painter().circle_filled(thumb_center, thumb_r, Color32::WHITE);
    ui.painter()
        .circle_filled(thumb_center, thumb_r - 2.2, pal.accent);
}
