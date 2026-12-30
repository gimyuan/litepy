use eframe::egui::{self, Color32, Margin, Rounding, Stroke, Style, Visuals};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    StrawberryMilk,
    MatchaPudding,
    AuroraDark,
    VibrantLight,
    DraculaNeon,
    EmeraldForest,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 6] = [
        ThemeKind::StrawberryMilk,
        ThemeKind::MatchaPudding,
        ThemeKind::AuroraDark,
        ThemeKind::VibrantLight,
        ThemeKind::DraculaNeon,
        ThemeKind::EmeraldForest,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeKind::StrawberryMilk => "草莓奶昔",
            ThemeKind::MatchaPudding => "抹茶布丁",
            ThemeKind::AuroraDark => "活力夜色",
            ThemeKind::VibrantLight => "明快晴空",
            ThemeKind::DraculaNeon => "霓虹紫韵",
            ThemeKind::EmeraldForest => "森系清新",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            ThemeKind::StrawberryMilk => "甜美粉奶 · Q版默认",
            ThemeKind::MatchaPudding => "治愈抹茶 · 柔和护眼",
            ThemeKind::AuroraDark => "深邃靛蓝 · 夜间推荐",
            ThemeKind::VibrantLight => "清透晴空 · 明亮通透",
            ThemeKind::DraculaNeon => "赛博紫韵 · 酷炫霓虹",
            ThemeKind::EmeraldForest => "静谧松林 · 清新深绿",
        }
    }

    /// 3-dot swatch preview: (canvas_color, primary_accent, secondary_accent)
    pub fn swatches(self) -> (Color32, Color32, Color32) {
        let p = self.palette();
        (p.bg_editor, p.accent, p.secondary)
    }

    pub fn key(self) -> &'static str {
        self.syntax_theme_name()
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "strawberry-milk" => Some(ThemeKind::StrawberryMilk),
            "matcha-pudding" => Some(ThemeKind::MatchaPudding),
            "aurora-dark" => Some(ThemeKind::AuroraDark),
            "vibrant-light" => Some(ThemeKind::VibrantLight),
            "dracula-neon" => Some(ThemeKind::DraculaNeon),
            "emerald-forest" => Some(ThemeKind::EmeraldForest),
            _ => None,
        }
    }

    pub fn syntax_theme_name(self) -> &'static str {
        match self {
            ThemeKind::StrawberryMilk => "strawberry-milk",
            ThemeKind::MatchaPudding => "matcha-pudding",
            ThemeKind::AuroraDark => "aurora-dark",
            ThemeKind::VibrantLight => "vibrant-light",
            ThemeKind::DraculaNeon => "dracula-neon",
            ThemeKind::EmeraldForest => "emerald-forest",
        }
    }

    pub fn palette(self) -> ThemePalette {
        match self {
            ThemeKind::StrawberryMilk => ThemePalette {
                is_dark: false,
                bg_rail: Color32::from_rgb(0xF9, 0xE8, 0xF0),
                bg_status_bar: Color32::from_rgb(0xF6, 0xDC, 0xE8),
                bg_panel: Color32::from_rgb(0xFD, 0xF2, 0xF6),
                bg_editor: Color32::from_rgb(0xFF, 0xFB, 0xFD),
                bg_surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_hover: Color32::from_rgb(0xFB, 0xE2, 0xEC),
                bg_active: Color32::from_rgb(0xFA, 0xD4, 0xE5),
                border: Color32::from_rgb(0xEE, 0xD3, 0xE0),
                border_strong: Color32::from_rgb(0xF0, 0xC4, 0xD9),
                text_primary: Color32::from_rgb(0x3A, 0x2C, 0x42),
                text_secondary: Color32::from_rgb(0x6E, 0x5A, 0x7A),
                text_muted: Color32::from_rgb(0x9E, 0x89, 0xAB),
                accent: Color32::from_rgb(0xEC, 0x48, 0x99),
                accent_soft: Color32::from_rgb(0xFC, 0xE7, 0xF3),
                secondary: Color32::from_rgb(0xA8, 0x55, 0xF7),
                secondary_soft: Color32::from_rgb(0xF3, 0xE8, 0xFF),
                folder: Color32::from_rgb(0xF5, 0x9E, 0x0B),
                folder_soft: Color32::from_rgb(0xFE, 0xF3, 0xC7),
                success: Color32::from_rgb(0x10, 0xB9, 0x81),
                success_soft: Color32::from_rgb(0xD1, 0xFA, 0xE5),
                warning: Color32::from_rgb(0xD9, 0x77, 0x06),
                danger: Color32::from_rgb(0xF4, 0x3F, 0x5E),
                purple: Color32::from_rgb(0xA8, 0x55, 0xF7),
                cyan: Color32::from_rgb(0x0E, 0xA5, 0xE9),
                cyan_soft: Color32::from_rgb(0xE0, 0xF2, 0xFE),
                breakpoint_red: Color32::from_rgb(0xF4, 0x3F, 0x5E),
                debug_arrow: Color32::from_rgb(0xF5, 0x9E, 0x0B),
                debug_line_bg: Color32::from_rgb(0xFE, 0xF0, 0xA8),
                current_line_bg: Color32::from_rgb(0xFC, 0xEF, 0xF5),
                diff_add_bg: Color32::from_rgb(0xDC, 0xFC, 0xE7),
                diff_del_bg: Color32::from_rgb(0xFF, 0xE4, 0xE6),
                diff_hunk_bg: Color32::from_rgb(0xF3, 0xE8, 0xFF),
                mascot_body: Color32::from_rgb(0x86, 0xEF, 0xAC),
                mascot_outline: Color32::from_rgb(0x3A, 0x2C, 0x42),
                mascot_blush: Color32::from_rgb(0xFB, 0x71, 0x85),
            },
            ThemeKind::MatchaPudding => ThemePalette {
                is_dark: false,
                bg_rail: Color32::from_rgb(0xE7, 0xF4, 0xEC),
                bg_status_bar: Color32::from_rgb(0xDE, 0xF0, 0xE5),
                bg_panel: Color32::from_rgb(0xF1, 0xF9, 0xF4),
                bg_editor: Color32::from_rgb(0xF9, 0xFD, 0xFA),
                bg_surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_hover: Color32::from_rgb(0xDE, 0xF1, 0xE4),
                bg_active: Color32::from_rgb(0xCE, 0xEB, 0xD8),
                border: Color32::from_rgb(0xCF, 0xE5, 0xD7),
                border_strong: Color32::from_rgb(0xB4, 0xD8, 0xC2),
                text_primary: Color32::from_rgb(0x26, 0x3A, 0x33),
                text_secondary: Color32::from_rgb(0x4E, 0x6E, 0x62),
                text_muted: Color32::from_rgb(0x7E, 0x9E, 0x90),
                accent: Color32::from_rgb(0x16, 0xA3, 0x4A),
                accent_soft: Color32::from_rgb(0xDC, 0xFC, 0xE7),
                secondary: Color32::from_rgb(0x7C, 0x3A, 0xED),
                secondary_soft: Color32::from_rgb(0xED, 0xE9, 0xFE),
                folder: Color32::from_rgb(0xF5, 0x9E, 0x0B),
                folder_soft: Color32::from_rgb(0xFE, 0xF3, 0xC7),
                success: Color32::from_rgb(0x16, 0xA3, 0x4A),
                success_soft: Color32::from_rgb(0xDC, 0xFC, 0xE7),
                warning: Color32::from_rgb(0xD9, 0x77, 0x06),
                danger: Color32::from_rgb(0xE1, 0x1D, 0x48),
                purple: Color32::from_rgb(0x7C, 0x3A, 0xED),
                cyan: Color32::from_rgb(0x02, 0x84, 0xC7),
                cyan_soft: Color32::from_rgb(0xE0, 0xF2, 0xFE),
                breakpoint_red: Color32::from_rgb(0xE1, 0x1D, 0x48),
                debug_arrow: Color32::from_rgb(0xF5, 0x9E, 0x0B),
                debug_line_bg: Color32::from_rgb(0xFE, 0xF0, 0xA8),
                current_line_bg: Color32::from_rgb(0xEB, 0xF7, 0xEF),
                diff_add_bg: Color32::from_rgb(0xD1, 0xFA, 0xE5),
                diff_del_bg: Color32::from_rgb(0xFF, 0xE4, 0xE6),
                diff_hunk_bg: Color32::from_rgb(0xE0, 0xF2, 0xFE),
                mascot_body: Color32::from_rgb(0x6E, 0xE7, 0xB7),
                mascot_outline: Color32::from_rgb(0x26, 0x3A, 0x33),
                mascot_blush: Color32::from_rgb(0xFB, 0x71, 0x85),
            },
            ThemeKind::AuroraDark => ThemePalette {
                is_dark: true,
                bg_rail: Color32::from_rgb(0x16, 0x18, 0x28),
                bg_status_bar: Color32::from_rgb(0x23, 0x29, 0x49),
                bg_panel: Color32::from_rgb(0x1C, 0x1F, 0x33),
                bg_editor: Color32::from_rgb(0x21, 0x25, 0x3B),
                bg_surface: Color32::from_rgb(0x29, 0x2E, 0x47),
                bg_hover: Color32::from_rgb(0x32, 0x38, 0x56),
                bg_active: Color32::from_rgb(0x31, 0x42, 0x6E),
                border: Color32::from_rgb(0x2F, 0x35, 0x52),
                border_strong: Color32::from_rgb(0x43, 0x4C, 0x76),
                text_primary: Color32::from_rgb(0xED, 0xF2, 0xFF),
                text_secondary: Color32::from_rgb(0xA6, 0xB1, 0xD0),
                text_muted: Color32::from_rgb(0x72, 0x7D, 0xA1),
                accent: Color32::from_rgb(0x60, 0xA5, 0xFA),
                accent_soft: Color32::from_rgb(0x25, 0x37, 0x5C),
                secondary: Color32::from_rgb(0xC0, 0x84, 0xFC),
                secondary_soft: Color32::from_rgb(0x31, 0x26, 0x4D),
                folder: Color32::from_rgb(0xFB, 0xBF, 0x24),
                folder_soft: Color32::from_rgb(0x3B, 0x33, 0x23),
                success: Color32::from_rgb(0x34, 0xD3, 0x99),
                success_soft: Color32::from_rgb(0x1B, 0x3B, 0x3A),
                warning: Color32::from_rgb(0xFB, 0xBF, 0x24),
                danger: Color32::from_rgb(0xFB, 0x71, 0x85),
                purple: Color32::from_rgb(0xC0, 0x84, 0xFC),
                cyan: Color32::from_rgb(0x38, 0xBD, 0xF8),
                cyan_soft: Color32::from_rgb(0x1B, 0x36, 0x4C),
                breakpoint_red: Color32::from_rgb(0xFB, 0x71, 0x85),
                debug_arrow: Color32::from_rgb(0xFB, 0xBF, 0x24),
                debug_line_bg: Color32::from_rgb(0x3D, 0x32, 0x28),
                current_line_bg: Color32::from_rgb(0x28, 0x2D, 0x47),
                diff_add_bg: Color32::from_rgb(0x19, 0x38, 0x32),
                diff_del_bg: Color32::from_rgb(0x40, 0x21, 0x33),
                diff_hunk_bg: Color32::from_rgb(0x22, 0x31, 0x54),
                mascot_body: Color32::from_rgb(0x6E, 0xE7, 0xB7),
                mascot_outline: Color32::from_rgb(0x12, 0x16, 0x26),
                mascot_blush: Color32::from_rgb(0xF4, 0x72, 0xB6),
            },
            ThemeKind::VibrantLight => ThemePalette {
                is_dark: false,
                bg_rail: Color32::from_rgb(0xE8, 0xEF, 0xFA),
                bg_status_bar: Color32::from_rgb(0xDB, 0xEA, 0xFE),
                bg_panel: Color32::from_rgb(0xF1, 0xF5, 0xFB),
                bg_editor: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_hover: Color32::from_rgb(0xDC, 0xE6, 0xF5),
                bg_active: Color32::from_rgb(0xCF, 0xE0, 0xFB),
                border: Color32::from_rgb(0xD4, 0xDF, 0xEF),
                border_strong: Color32::from_rgb(0xB7, 0xC8, 0xE2),
                text_primary: Color32::from_rgb(0x1E, 0x29, 0x3B),
                text_secondary: Color32::from_rgb(0x47, 0x55, 0x69),
                text_muted: Color32::from_rgb(0x7B, 0x8B, 0xA3),
                accent: Color32::from_rgb(0x25, 0x63, 0xEB),
                accent_soft: Color32::from_rgb(0xDB, 0xEA, 0xFE),
                secondary: Color32::from_rgb(0x7C, 0x3A, 0xED),
                secondary_soft: Color32::from_rgb(0xED, 0xE9, 0xFE),
                folder: Color32::from_rgb(0xF5, 0x9E, 0x0B),
                folder_soft: Color32::from_rgb(0xFE, 0xF3, 0xC7),
                success: Color32::from_rgb(0x10, 0xB9, 0x81),
                success_soft: Color32::from_rgb(0xD1, 0xFA, 0xE5),
                warning: Color32::from_rgb(0xD9, 0x77, 0x06),
                danger: Color32::from_rgb(0xE1, 0x1D, 0x48),
                purple: Color32::from_rgb(0x7C, 0x3A, 0xED),
                cyan: Color32::from_rgb(0x02, 0x84, 0xC7),
                cyan_soft: Color32::from_rgb(0xE0, 0xF2, 0xFE),
                breakpoint_red: Color32::from_rgb(0xE1, 0x1D, 0x48),
                debug_arrow: Color32::from_rgb(0xD9, 0x77, 0x06),
                debug_line_bg: Color32::from_rgb(0xFE, 0xF0, 0xA8),
                current_line_bg: Color32::from_rgb(0xF3, 0xF7, 0xFD),
                diff_add_bg: Color32::from_rgb(0xDC, 0xFC, 0xE7),
                diff_del_bg: Color32::from_rgb(0xFF, 0xE4, 0xE6),
                diff_hunk_bg: Color32::from_rgb(0xDB, 0xEA, 0xFE),
                mascot_body: Color32::from_rgb(0x7D, 0xD3, 0xFC),
                mascot_outline: Color32::from_rgb(0x1E, 0x29, 0x3B),
                mascot_blush: Color32::from_rgb(0xFB, 0x71, 0x85),
            },
            ThemeKind::DraculaNeon => ThemePalette {
                is_dark: true,
                bg_rail: Color32::from_rgb(0x17, 0x14, 0x23),
                bg_status_bar: Color32::from_rgb(0x2D, 0x24, 0x4A),
                bg_panel: Color32::from_rgb(0x1F, 0x1B, 0x30),
                bg_editor: Color32::from_rgb(0x28, 0x24, 0x3D),
                bg_surface: Color32::from_rgb(0x32, 0x2C, 0x4D),
                bg_hover: Color32::from_rgb(0x3D, 0x36, 0x5E),
                bg_active: Color32::from_rgb(0x49, 0x38, 0x6B),
                border: Color32::from_rgb(0x39, 0x32, 0x57),
                border_strong: Color32::from_rgb(0x52, 0x48, 0x7D),
                text_primary: Color32::from_rgb(0xF8, 0xF8, 0xF2),
                text_secondary: Color32::from_rgb(0xBE, 0xB8, 0xDB),
                text_muted: Color32::from_rgb(0x82, 0x7B, 0xA8),
                accent: Color32::from_rgb(0xFF, 0x79, 0xC6),
                accent_soft: Color32::from_rgb(0x46, 0x27, 0x49),
                secondary: Color32::from_rgb(0xBD, 0x93, 0xF9),
                secondary_soft: Color32::from_rgb(0x38, 0x2B, 0x59),
                folder: Color32::from_rgb(0xFF, 0xB8, 0x6C),
                folder_soft: Color32::from_rgb(0x43, 0x32, 0x2E),
                success: Color32::from_rgb(0x50, 0xFA, 0x7B),
                success_soft: Color32::from_rgb(0x1F, 0x41, 0x38),
                warning: Color32::from_rgb(0xF1, 0xFA, 0x8C),
                danger: Color32::from_rgb(0xFF, 0x55, 0x55),
                purple: Color32::from_rgb(0xBD, 0x93, 0xF9),
                cyan: Color32::from_rgb(0x8B, 0xE9, 0xFD),
                cyan_soft: Color32::from_rgb(0x20, 0x3B, 0x4F),
                breakpoint_red: Color32::from_rgb(0xFF, 0x55, 0x55),
                debug_arrow: Color32::from_rgb(0xF1, 0xFA, 0x8C),
                debug_line_bg: Color32::from_rgb(0x44, 0x3C, 0x2D),
                current_line_bg: Color32::from_rgb(0x30, 0x2B, 0x48),
                diff_add_bg: Color32::from_rgb(0x1F, 0x3D, 0x34),
                diff_del_bg: Color32::from_rgb(0x4A, 0x23, 0x34),
                diff_hunk_bg: Color32::from_rgb(0x2B, 0x32, 0x58),
                mascot_body: Color32::from_rgb(0xC4, 0xB5, 0xFD),
                mascot_outline: Color32::from_rgb(0x17, 0x14, 0x23),
                mascot_blush: Color32::from_rgb(0xFF, 0x79, 0xC6),
            },
            ThemeKind::EmeraldForest => ThemePalette {
                is_dark: true,
                bg_rail: Color32::from_rgb(0x0E, 0x17, 0x19),
                bg_status_bar: Color32::from_rgb(0x18, 0x33, 0x36),
                bg_panel: Color32::from_rgb(0x14, 0x21, 0x24),
                bg_editor: Color32::from_rgb(0x1B, 0x2C, 0x30),
                bg_surface: Color32::from_rgb(0x21, 0x36, 0x3B),
                bg_hover: Color32::from_rgb(0x29, 0x43, 0x49),
                bg_active: Color32::from_rgb(0x22, 0x4A, 0x4B),
                border: Color32::from_rgb(0x26, 0x3E, 0x44),
                border_strong: Color32::from_rgb(0x35, 0x56, 0x5E),
                text_primary: Color32::from_rgb(0xE6, 0xF6, 0xF3),
                text_secondary: Color32::from_rgb(0x9E, 0xC2, 0xBC),
                text_muted: Color32::from_rgb(0x69, 0x8F, 0x89),
                accent: Color32::from_rgb(0x34, 0xD3, 0x99),
                accent_soft: Color32::from_rgb(0x1A, 0x41, 0x3B),
                secondary: Color32::from_rgb(0x2D, 0xD4, 0xBF),
                secondary_soft: Color32::from_rgb(0x18, 0x3E, 0x40),
                folder: Color32::from_rgb(0xFB, 0xBF, 0x24),
                folder_soft: Color32::from_rgb(0x36, 0x37, 0x22),
                success: Color32::from_rgb(0x4A, 0xDE, 0x80),
                success_soft: Color32::from_rgb(0x1A, 0x3E, 0x30),
                warning: Color32::from_rgb(0xFB, 0xBF, 0x24),
                danger: Color32::from_rgb(0xFB, 0x71, 0x85),
                purple: Color32::from_rgb(0xC0, 0x84, 0xFC),
                cyan: Color32::from_rgb(0x38, 0xBD, 0xF8),
                cyan_soft: Color32::from_rgb(0x18, 0x38, 0x4A),
                breakpoint_red: Color32::from_rgb(0xFB, 0x71, 0x85),
                debug_arrow: Color32::from_rgb(0xFB, 0xBF, 0x24),
                debug_line_bg: Color32::from_rgb(0x3A, 0x35, 0x24),
                current_line_bg: Color32::from_rgb(0x21, 0x35, 0x3A),
                diff_add_bg: Color32::from_rgb(0x18, 0x3B, 0x32),
                diff_del_bg: Color32::from_rgb(0x3F, 0x22, 0x2D),
                diff_hunk_bg: Color32::from_rgb(0x1D, 0x37, 0x4B),
                mascot_body: Color32::from_rgb(0x6E, 0xE7, 0xB7),
                mascot_outline: Color32::from_rgb(0x0E, 0x17, 0x19),
                mascot_blush: Color32::from_rgb(0xFB, 0x71, 0x85),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_rail: Color32,
    pub bg_status_bar: Color32,
    pub bg_panel: Color32,
    pub bg_editor: Color32,
    pub bg_surface: Color32,
    pub bg_hover: Color32,
    pub bg_active: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub secondary: Color32,
    pub secondary_soft: Color32,
    pub folder: Color32,
    pub folder_soft: Color32,
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub purple: Color32,
    pub cyan: Color32,
    pub cyan_soft: Color32,
    pub breakpoint_red: Color32,
    pub debug_arrow: Color32,
    pub debug_line_bg: Color32,
    pub current_line_bg: Color32,
    pub diff_add_bg: Color32,
    pub diff_del_bg: Color32,
    pub diff_hunk_bg: Color32,
    pub mascot_body: Color32,
    pub mascot_outline: Color32,
    pub mascot_blush: Color32,
}

/// Apply plump Q-style rounded geometry and palette to the global `egui::Context`.
pub fn apply_theme(ctx: &egui::Context, pal: &ThemePalette) {
    let mut style = Style::default();
    let mut visuals = if pal.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.dark_mode = pal.is_dark;
    visuals.override_text_color = Some(pal.text_primary);
    visuals.hyperlink_color = pal.accent;
    visuals.faint_bg_color = pal.bg_surface;
    visuals.extreme_bg_color = pal.bg_surface;
    visuals.code_bg_color = pal.bg_surface;
    visuals.warn_fg_color = pal.warning;
    visuals.error_fg_color = pal.danger;

    visuals.window_fill = pal.bg_panel;
    visuals.window_stroke = Stroke::new(1.5_f32, pal.border_strong);
    visuals.window_rounding = Rounding::same(14.0);
    visuals.panel_fill = pal.bg_panel;
    visuals.menu_rounding = Rounding::same(12.0);
    visuals.popup_shadow = egui::Shadow {
        offset: egui::vec2(0.0, 8.0),
        blur: 20.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if pal.is_dark { 100 } else { 28 }),
    };
    visuals.window_shadow = visuals.popup_shadow;

    visuals.selection.bg_fill = pal.bg_active;
    visuals.selection.stroke = Stroke::new(1.2_f32, pal.accent);

    let r = Rounding::same(10.0);
    visuals.widgets.noninteractive.bg_fill = pal.bg_surface;
    visuals.widgets.noninteractive.weak_bg_fill = pal.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_secondary);
    visuals.widgets.noninteractive.rounding = r;

    visuals.widgets.inactive.bg_fill = pal.bg_surface;
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.rounding = r;

    visuals.widgets.hovered.bg_fill = pal.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.hovered.rounding = r;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = pal.bg_active;
    visuals.widgets.active.weak_bg_fill = pal.bg_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, pal.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.active.rounding = r;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = pal.bg_active;
    visuals.widgets.open.weak_bg_fill = pal.bg_active;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, pal.border_strong);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.open.rounding = r;

    visuals.striped = false;
    visuals.slider_trailing_fill = true;

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = Margin::same(16.0);
    style.spacing.menu_margin = Margin::same(8.0);
    style.spacing.indent = 16.0;
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.bar_inner_margin = 2.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.floating = true;

    ctx.set_style(style);
}

/// Computes the pixel-snapped top-left Y coordinate that centers a `Galley`'s
/// actual visual rect vertically on `center_y`.
pub fn galley_y_centered(center_y: f32, galley: &egui::Galley) -> f32 {
    (center_y - galley.rect.center().y).round()
}

/// Paints a pre-laid-out `Galley` vertically centered at `(left_x, center_y)`.
pub fn paint_galley_left_centered(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) {
    let y = galley_y_centered(center_y, &galley);
    painter.galley(egui::pos2(left_x.round(), y), galley, color);
}

/// Paints a pre-laid-out `Galley` dead-center on `center`.
pub fn paint_galley_centered(
    painter: &egui::Painter,
    center: egui::Pos2,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) {
    let x = (center.x - galley.rect.center().x).round();
    let y = galley_y_centered(center.y, &galley);
    painter.galley(egui::pos2(x, y), galley, color);
}

/// Clean panel frame with zero margin.
pub fn panel_frame(fill: Color32) -> egui::Frame {
    egui::Frame::none()
        .fill(fill)
        .inner_margin(Margin::same(0.0))
}

/// Plump rounded Q-style input container with soft pastel border.
pub fn input_frame(pal: &ThemePalette) -> egui::Frame {
    egui::Frame::none()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.5_f32, pal.border_strong))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(10.0, 5.5))
}

/// Cute capsule badge pill.
pub fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::none()
        .fill(bg)
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).color(fg).strong());
        });
}

/// Paints a soft 3-segment candy pastel accent ribbon along a horizontal rectangle.
pub fn paint_accent_ribbon(painter: &egui::Painter, rect: egui::Rect, pal: &ThemePalette) {
    let w = rect.width() / 3.0;
    let r1 = egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height()));
    let r2 = egui::Rect::from_min_size(
        egui::pos2(rect.left() + w, rect.top()),
        egui::vec2(w, rect.height()),
    );
    let r3 = egui::Rect::from_min_size(
        egui::pos2(rect.left() + w * 2.0, rect.top()),
        egui::vec2(rect.width() - w * 2.0, rect.height()),
    );
    painter.rect_filled(r1, Rounding::ZERO, pal.accent);
    painter.rect_filled(r2, Rounding::ZERO, pal.secondary);
    painter.rect_filled(r3, Rounding::ZERO, pal.success);
}

/// Paints a neat centered rounded 3-segment candy pill ribbon (used on cards).
pub fn paint_accent_ribbon_rounded(painter: &egui::Painter, rect: egui::Rect, pal: &ThemePalette) {
    let w = rect.width() / 3.0;
    let r_end = rect.height() * 0.5;
    let r1 = egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height()));
    let r2 = egui::Rect::from_min_size(
        egui::pos2(rect.left() + w, rect.top()),
        egui::vec2(w, rect.height()),
    );
    let r3 = egui::Rect::from_min_size(
        egui::pos2(rect.left() + w * 2.0, rect.top()),
        egui::vec2(rect.width() - w * 2.0, rect.height()),
    );
    painter.rect_filled(
        r1,
        Rounding {
            nw: r_end,
            sw: r_end,
            ne: 0.0,
            se: 0.0,
        },
        pal.accent,
    );
    painter.rect_filled(r2, Rounding::ZERO, pal.secondary);
    painter.rect_filled(
        r3,
        Rounding {
            nw: 0.0,
            sw: 0.0,
            ne: r_end,
            se: r_end,
        },
        pal.success,
    );
}
