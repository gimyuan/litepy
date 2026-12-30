use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Response, Rounding, Sense, Stroke, Vec2};
use std::path::Path;

use crate::ui::theme::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotMood {
    Happy,
    Running,
    Paused,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    FolderClosed,
    FolderOpen,
    File,
    FilePlus,
    Search,
    GitBranch,
    Play,
    Continue,
    StepOver,
    StepInto,
    StepOut,
    Pause,
    Stop,
    Settings,
    Refresh,
    Plus,
    Minus,
    Undo,
    ChevronRight,
    ChevronDown,
    Close,
    PanelBottom,
    Save,
    Bug,
    ArrowUp,
    ArrowDown,
    Trash,
    Terminal,
    Layers,
}

/// Draws the adorable Q-style chibi little python mascot!
/// Features a chubby squishy round face, cute sprout leaf on top, glossy dark eyes with
/// white catchlights, rosy cheeks, cute `w` cat-smile, and live expression per `MascotMood`.
pub fn draw_chibi_mascot(
    painter: &egui::Painter,
    rect: Rect,
    mood: MascotMood,
    pal: &ThemePalette,
) {
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let origin = Pos2::new(c.x - s * 0.5, c.y - s * 0.5);
    let p = |x: f32, y: f32| Pos2::new(origin.x + x * s, origin.y + y * s);

    let outline_w = (s * 0.055).clamp(1.0, 2.4);
    let outline = Stroke::new(outline_w, pal.mascot_outline);
    let body_color = pal.mascot_body;

    // 1. Cute little leaf sprout on top of head
    let stem_stroke = Stroke::new((s * 0.055).clamp(1.0, 2.2), pal.success);
    painter.line_segment([p(0.50, 0.24), p(0.50, 0.13)], stem_stroke);
    let leaf_l = Rect::from_center_size(p(0.41, 0.13), Vec2::new(s * 0.18, s * 0.10));
    let leaf_r = Rect::from_center_size(p(0.59, 0.13), Vec2::new(s * 0.18, s * 0.10));
    painter.rect_filled(leaf_l, Rounding::same(s * 0.05), pal.success);
    painter.rect_filled(leaf_r, Rounding::same(s * 0.05), pal.accent);

    // 2. Chubby squishy oval head (rounded rect with big radius = pillowy chibi face!)
    let head = Rect::from_min_max(p(0.11, 0.22), p(0.89, 0.88));
    let head_r = Rounding::same(s * 0.34);
    painter.rect_filled(head, head_r, body_color);

    // Soft glossy forehead sheen
    let sheen = Rect::from_min_max(p(0.24, 0.27), p(0.54, 0.37));
    painter.rect_filled(
        sheen,
        Rounding::same(s * 0.08),
        Color32::from_rgba_unmultiplied(255, 255, 255, 115),
    );

    // Crisp cozy chibi outline
    painter.rect_stroke(head, head_r, outline);

    // 3. Rosy oval cheek blushes on both sides
    let blush_size = Vec2::new(s * 0.16, s * 0.095);
    let blush_color = pal.mascot_blush.gamma_multiply(0.75);
    painter.rect_filled(
        Rect::from_center_size(p(0.25, 0.65), blush_size),
        Rounding::same(s * 0.05),
        blush_color,
    );
    painter.rect_filled(
        Rect::from_center_size(p(0.75, 0.65), blush_size),
        Rounding::same(s * 0.05),
        blush_color,
    );

    // 4. Eyes based on mood
    let eye_col = pal.mascot_outline;
    let eye_stroke = Stroke::new((s * 0.05).clamp(1.0, 2.2), eye_col);
    match mood {
        MascotMood::Happy => {
            // Big glossy round eyes + shiny white catchlight dots
            let r_eye = (s * 0.088).max(1.4);
            let l_eye = p(0.35, 0.52);
            let r_pos = p(0.65, 0.52);
            painter.circle_filled(l_eye, r_eye, eye_col);
            painter.circle_filled(r_pos, r_eye, eye_col);
            if s >= 18.0 {
                let hi = (r_eye * 0.38).max(0.9);
                painter.circle_filled(
                    Pos2::new(l_eye.x - r_eye * 0.28, l_eye.y - r_eye * 0.28),
                    hi,
                    Color32::WHITE,
                );
                painter.circle_filled(
                    Pos2::new(r_pos.x - r_eye * 0.28, r_pos.y - r_eye * 0.28),
                    hi,
                    Color32::WHITE,
                );
            }
        }
        MascotMood::Running => {
            // Excited bright starry/sparkle eyes!
            let r_eye = (s * 0.095).max(1.5);
            let l_eye = p(0.35, 0.52);
            let r_pos = p(0.65, 0.52);
            painter.circle_filled(l_eye, r_eye, eye_col);
            painter.circle_filled(r_pos, r_eye, eye_col);
            let star_c = pal.warning;
            for eye in [l_eye, r_pos] {
                let d = r_eye * 0.55;
                let st = Stroke::new((s * 0.035).clamp(0.8, 1.8), star_c);
                painter.line_segment(
                    [Pos2::new(eye.x - d, eye.y), Pos2::new(eye.x + d, eye.y)],
                    st,
                );
                painter.line_segment(
                    [Pos2::new(eye.x, eye.y - d), Pos2::new(eye.x, eye.y + d)],
                    st,
                );
            }
        }
        MascotMood::Paused => {
            // Curious wide eyes + tiny amber `?` bubble on top-right
            let r_eye = (s * 0.092).max(1.4);
            let l_eye = p(0.35, 0.52);
            let r_pos = p(0.65, 0.52);
            painter.circle_filled(l_eye, r_eye, eye_col);
            painter.circle_filled(r_pos, r_eye, eye_col);
            if s >= 18.0 {
                let hi = (r_eye * 0.42).max(0.9);
                painter.circle_filled(
                    Pos2::new(l_eye.x + r_eye * 0.20, l_eye.y - r_eye * 0.25),
                    hi,
                    Color32::WHITE,
                );
                painter.circle_filled(
                    Pos2::new(r_pos.x + r_eye * 0.20, r_pos.y - r_eye * 0.25),
                    hi,
                    Color32::WHITE,
                );
            }
            if s >= 20.0 {
                let bub = p(0.88, 0.20);
                painter.circle_filled(bub, s * 0.14, pal.warning);
                painter.text(
                    bub,
                    Align2::CENTER_CENTER,
                    "?",
                    FontId::proportional((s * 0.20).max(8.0)),
                    Color32::WHITE,
                );
            }
        }
        MascotMood::Error => {
            // Cute dizzy `x_x` eyes + blue sweatdrop
            let d = s * 0.065;
            for eye in [p(0.35, 0.52), p(0.65, 0.52)] {
                painter.line_segment(
                    [
                        Pos2::new(eye.x - d, eye.y - d),
                        Pos2::new(eye.x + d, eye.y + d),
                    ],
                    eye_stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(eye.x + d, eye.y - d),
                        Pos2::new(eye.x - d, eye.y + d),
                    ],
                    eye_stroke,
                );
            }
            if s >= 18.0 {
                let drop_c = p(0.82, 0.36);
                painter.circle_filled(drop_c, s * 0.065, pal.cyan);
            }
        }
    }

    // 5. Cute tiny `w` cat-smile!
    if s >= 16.0 {
        let mouth_stroke = Stroke::new((s * 0.042).clamp(0.9, 1.9), eye_col);
        match mood {
            MascotMood::Error => {
                painter.add(egui::Shape::line(
                    vec![p(0.41, 0.72), p(0.50, 0.67), p(0.59, 0.72)],
                    mouth_stroke,
                ));
            }
            MascotMood::Paused => {
                painter.circle_stroke(p(0.50, 0.69), s * 0.045, mouth_stroke);
            }
            _ => {
                painter.add(egui::Shape::line(
                    vec![
                        p(0.39, 0.65),
                        p(0.445, 0.71),
                        p(0.50, 0.66),
                        p(0.555, 0.71),
                        p(0.61, 0.65),
                    ],
                    mouth_stroke,
                ));
            }
        }
    }
}

/// Paints a plump Q-style sticker vector icon inside `rect`.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let origin = Pos2::new(rect.center().x - s * 0.5, rect.center().y - s * 0.5);
    let p = |x: f32, y: f32| Pos2::new(origin.x + x * s, origin.y + y * s);
    let stroke = Stroke::new((s * 0.11).clamp(1.4, 1.9), color);
    let thin = Stroke::new((s * 0.085).clamp(1.15, 1.5), color);

    match icon {
        Icon::FolderClosed => {
            // Plump rounded butter-amber sticker folder with top tab + white sheen
            let tab = Rect::from_min_max(p(0.08, 0.20), p(0.48, 0.44));
            painter.rect_filled(tab, Rounding::same(s * 0.12), color);
            let body = Rect::from_min_max(p(0.08, 0.30), p(0.92, 0.84));
            painter.rect_filled(body, Rounding::same(s * 0.16), color);
            painter.line_segment(
                [p(0.20, 0.42), p(0.56, 0.42)],
                Stroke::new(
                    (s * 0.08).clamp(1.0, 1.6),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 140),
                ),
            );
        }
        Icon::FolderOpen => {
            // Open plump pastel folder with cute tilted front pocket
            let back = Rect::from_min_max(p(0.08, 0.20), p(0.50, 0.42));
            painter.rect_filled(back, Rounding::same(s * 0.11), color.gamma_multiply(0.85));
            let inner = Rect::from_min_max(p(0.08, 0.28), p(0.86, 0.78));
            painter.rect_filled(inner, Rounding::same(s * 0.14), color.gamma_multiply(0.75));
            let front = Rect::from_min_max(p(0.12, 0.42), p(0.92, 0.84));
            painter.rect_filled(front, Rounding::same(s * 0.16), color);
            painter.line_segment(
                [p(0.24, 0.52), p(0.62, 0.52)],
                Stroke::new(
                    (s * 0.08).clamp(1.0, 1.6),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 150),
                ),
            );
        }
        Icon::File => {
            let page = Rect::from_min_max(p(0.18, 0.12), p(0.82, 0.88));
            painter.rect_filled(page, Rounding::same(s * 0.16), color.gamma_multiply(0.22));
            painter.rect_stroke(page, Rounding::same(s * 0.16), stroke);
            painter.line_segment([p(0.32, 0.42), p(0.68, 0.42)], thin);
            painter.line_segment([p(0.32, 0.60), p(0.58, 0.60)], thin);
        }
        Icon::FilePlus => {
            let page = Rect::from_min_max(p(0.16, 0.12), p(0.84, 0.88));
            painter.rect_filled(page, Rounding::same(s * 0.18), color.gamma_multiply(0.18));
            painter.rect_stroke(page, Rounding::same(s * 0.18), stroke);
            painter.line_segment([p(0.50, 0.34), p(0.50, 0.66)], stroke);
            painter.line_segment([p(0.34, 0.50), p(0.66, 0.50)], stroke);
        }
        Icon::Search => {
            painter.circle_filled(p(0.43, 0.43), s * 0.27, color.gamma_multiply(0.18));
            painter.circle_stroke(p(0.43, 0.43), s * 0.27, stroke);
            painter.line_segment([p(0.63, 0.63), p(0.86, 0.86)], stroke);
        }
        Icon::GitBranch => {
            let r = s * 0.12;
            painter.circle_filled(p(0.30, 0.24), r, color);
            painter.circle_filled(p(0.30, 0.76), r, color);
            painter.circle_filled(p(0.72, 0.34), r, color);
            painter.line_segment([p(0.30, 0.32), p(0.30, 0.68)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.72, 0.44), p(0.70, 0.58), p(0.30, 0.68)],
                stroke,
            ));
        }
        Icon::Play => {
            let tri = vec![p(0.28, 0.18), p(0.84, 0.50), p(0.28, 0.82)];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Continue => {
            let bar = Rect::from_min_max(p(0.16, 0.20), p(0.28, 0.80));
            painter.rect_filled(bar, Rounding::same(s * 0.06), color);
            let tri = vec![p(0.38, 0.20), p(0.86, 0.50), p(0.38, 0.80)];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::StepOver => {
            let arc = vec![
                p(0.16, 0.56),
                p(0.26, 0.30),
                p(0.50, 0.20),
                p(0.74, 0.30),
                p(0.82, 0.54),
            ];
            painter.add(egui::Shape::line(arc, stroke));
            painter.add(egui::Shape::line(
                vec![p(0.64, 0.48), p(0.82, 0.56), p(0.88, 0.36)],
                stroke,
            ));
            painter.circle_filled(p(0.50, 0.78), s * 0.13, color);
        }
        Icon::StepInto => {
            painter.line_segment([p(0.50, 0.14), p(0.50, 0.60)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.28, 0.42), p(0.50, 0.62), p(0.72, 0.42)],
                stroke,
            ));
            painter.circle_filled(p(0.50, 0.82), s * 0.13, color);
        }
        Icon::StepOut => {
            painter.line_segment([p(0.50, 0.62), p(0.50, 0.16)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.28, 0.36), p(0.50, 0.16), p(0.72, 0.36)],
                stroke,
            ));
            painter.circle_filled(p(0.50, 0.82), s * 0.13, color);
        }
        Icon::Pause => {
            let w = s * 0.22;
            let h = s * 0.62;
            let left = Rect::from_min_size(p(0.22, 0.19), Vec2::new(w, h));
            let right = Rect::from_min_size(p(0.56, 0.19), Vec2::new(w, h));
            painter.rect_filled(left, Rounding::same(s * 0.10), color);
            painter.rect_filled(right, Rounding::same(s * 0.10), color);
        }
        Icon::Stop => {
            let sq = Rect::from_min_max(p(0.20, 0.20), p(0.80, 0.80));
            painter.rect_filled(sq, Rounding::same(s * 0.18), color);
        }
        Icon::Settings => {
            painter.circle_filled(p(0.50, 0.50), s * 0.30, color.gamma_multiply(0.18));
            painter.circle_stroke(p(0.50, 0.50), s * 0.16, stroke);
            painter.circle_stroke(p(0.50, 0.50), s * 0.31, thin);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let c = a.cos();
                let sn = a.sin();
                painter.line_segment(
                    [
                        p(0.50 + c * 0.31, 0.50 + sn * 0.31),
                        p(0.50 + c * 0.43, 0.50 + sn * 0.43),
                    ],
                    stroke,
                );
            }
        }
        Icon::Refresh => {
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let t = -0.35 + (i as f32 / 12.0) * 1.65 * std::f32::consts::PI;
                pts.push(p(0.50 + t.cos() * 0.32, 0.50 + t.sin() * 0.32));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.add(egui::Shape::line(
                vec![p(0.68, 0.18), p(0.84, 0.26), p(0.74, 0.42)],
                stroke,
            ));
        }
        Icon::Plus => {
            painter.line_segment([p(0.50, 0.20), p(0.50, 0.80)], stroke);
            painter.line_segment([p(0.20, 0.50), p(0.80, 0.50)], stroke);
        }
        Icon::Minus => {
            painter.line_segment([p(0.20, 0.50), p(0.80, 0.50)], stroke);
        }
        Icon::Undo => {
            let pts = vec![
                p(0.22, 0.40),
                p(0.64, 0.40),
                p(0.78, 0.48),
                p(0.80, 0.62),
                p(0.70, 0.76),
                p(0.36, 0.76),
            ];
            painter.add(egui::Shape::line(pts, stroke));
            painter.add(egui::Shape::line(
                vec![p(0.38, 0.24), p(0.20, 0.40), p(0.38, 0.56)],
                stroke,
            ));
        }
        Icon::ChevronRight => {
            painter.add(egui::Shape::line(
                vec![p(0.36, 0.24), p(0.64, 0.50), p(0.36, 0.76)],
                stroke,
            ));
        }
        Icon::ChevronDown => {
            painter.add(egui::Shape::line(
                vec![p(0.24, 0.36), p(0.50, 0.64), p(0.76, 0.36)],
                stroke,
            ));
        }
        Icon::Close => {
            painter.line_segment([p(0.26, 0.26), p(0.74, 0.74)], stroke);
            painter.line_segment([p(0.74, 0.26), p(0.26, 0.74)], stroke);
        }
        Icon::PanelBottom => {
            let outer = Rect::from_min_max(p(0.14, 0.16), p(0.86, 0.84));
            painter.rect_stroke(outer, Rounding::same(s * 0.18), stroke);
            let fill = Rect::from_min_max(p(0.18, 0.58), p(0.82, 0.80));
            painter.rect_filled(fill, Rounding::same(s * 0.10), color.gamma_multiply(0.45));
        }
        Icon::Save => {
            let outer = Rect::from_min_max(p(0.16, 0.16), p(0.84, 0.84));
            painter.rect_filled(outer, Rounding::same(s * 0.18), color.gamma_multiply(0.18));
            painter.rect_stroke(outer, Rounding::same(s * 0.18), stroke);
            let top_slot = Rect::from_min_max(p(0.32, 0.18), p(0.64, 0.42));
            painter.rect_filled(top_slot, Rounding::same(s * 0.06), color);
            let bot_slot = Rect::from_min_max(p(0.30, 0.56), p(0.70, 0.82));
            painter.rect_stroke(bot_slot, Rounding::same(s * 0.08), thin);
        }
        Icon::Bug => {
            painter.circle_filled(p(0.50, 0.56), s * 0.23, color.gamma_multiply(0.28));
            painter.circle_stroke(p(0.50, 0.56), s * 0.23, stroke);
            painter.circle_filled(p(0.50, 0.27), s * 0.11, color);
            painter.line_segment([p(0.27, 0.50), p(0.14, 0.44)], thin);
            painter.line_segment([p(0.73, 0.50), p(0.86, 0.44)], thin);
            painter.line_segment([p(0.27, 0.64), p(0.14, 0.72)], thin);
            painter.line_segment([p(0.73, 0.64), p(0.86, 0.72)], thin);
        }
        Icon::ArrowUp => {
            painter.line_segment([p(0.50, 0.80), p(0.50, 0.20)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.26, 0.44), p(0.50, 0.20), p(0.74, 0.44)],
                stroke,
            ));
        }
        Icon::ArrowDown => {
            painter.line_segment([p(0.50, 0.20), p(0.50, 0.80)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.26, 0.56), p(0.50, 0.80), p(0.74, 0.56)],
                stroke,
            ));
        }
        Icon::Trash => {
            painter.line_segment([p(0.20, 0.26), p(0.80, 0.26)], stroke);
            painter.line_segment([p(0.38, 0.16), p(0.62, 0.16)], stroke);
            let body = Rect::from_min_max(p(0.28, 0.30), p(0.72, 0.84));
            painter.rect_filled(body, Rounding::same(s * 0.14), color.gamma_multiply(0.18));
            painter.rect_stroke(body, Rounding::same(s * 0.14), stroke);
        }
        Icon::Terminal => {
            let box_r = Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.82));
            painter.rect_filled(box_r, Rounding::same(s * 0.18), color.gamma_multiply(0.18));
            painter.rect_stroke(box_r, Rounding::same(s * 0.18), stroke);
            painter.add(egui::Shape::line(
                vec![p(0.28, 0.38), p(0.46, 0.52), p(0.28, 0.66)],
                stroke,
            ));
            painter.line_segment([p(0.54, 0.66), p(0.74, 0.66)], stroke);
        }
        Icon::Layers => {
            let top = vec![p(0.50, 0.18), p(0.84, 0.36), p(0.50, 0.54), p(0.16, 0.36), p(0.50, 0.18)];
            painter.add(egui::Shape::convex_polygon(
                vec![p(0.50, 0.18), p(0.84, 0.36), p(0.50, 0.54), p(0.16, 0.36)],
                color.gamma_multiply(0.22),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::line(top, stroke));
            painter.add(egui::Shape::line(
                vec![p(0.18, 0.54), p(0.50, 0.70), p(0.82, 0.54)],
                thin,
            ));
            painter.add(egui::Shape::line(
                vec![p(0.18, 0.68), p(0.50, 0.84), p(0.82, 0.68)],
                thin,
            ));
        }
    }
}

/// Paints a plump Q-style glossy cherry/berry breakpoint gem dot!
pub fn paint_breakpoint_gem(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    // Soft outer halo
    painter.circle_filled(center, radius * 1.45, color.gamma_multiply(0.24));
    // Plump berry core
    painter.circle_filled(center, radius, color);
    // Tiny top-left specular white highlight
    painter.circle_filled(
        Pos2::new(center.x - radius * 0.32, center.y - radius * 0.32),
        (radius * 0.30).max(1.1),
        Color32::from_rgba_unmultiplied(255, 255, 255, 210),
    );
}

/// Paints a colorful Q-style chubby file icon with glossy language dot.
pub fn paint_colored_file_icon(
    painter: &egui::Painter,
    rect: Rect,
    filename: &str,
    pal: &ThemePalette,
) {
    let primary = file_lang_color(filename, pal);
    paint_icon(painter, rect, Icon::File, primary);
    let badge_color = file_lang_secondary_color(filename).unwrap_or(primary);
    let dot_pos = Pos2::new(rect.right() - 2.0, rect.bottom() - 2.0);
    painter.circle_filled(dot_pos, 3.0, badge_color);
    painter.circle_filled(
        Pos2::new(dot_pos.x - 0.8, dot_pos.y - 0.8),
        0.9,
        Color32::from_rgba_unmultiplied(255, 255, 255, 190),
    );
}

/// Plump pill ghost icon button with soft rounded hover fill.
pub fn icon_button(
    ui: &mut egui::Ui,
    size: Vec2,
    icon: Icon,
    tooltip: &str,
    active: bool,
    tint: Color32,
    pal: &ThemePalette,
) -> Response {
    icon_button_enabled(ui, true, size, icon, tooltip, active, tint, pal)
}

/// Plump pill ghost icon button with explicit enabled flag.
#[allow(clippy::too_many_arguments)]
pub fn icon_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    size: Vec2,
    icon: Icon,
    tooltip: &str,
    active: bool,
    tint: Color32,
    pal: &ThemePalette,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    if enabled && (active || resp.hovered()) {
        let fill = if active { pal.bg_active } else { pal.bg_hover };
        ui.painter().rect_filled(rect, Rounding::same(9.0), fill);
    }

    let icon_side = (size.x.min(size.y) * 0.58).clamp(11.0, 20.0);
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_side));
    let color = if enabled {
        tint
    } else {
        pal.text_muted.gamma_multiply(0.50)
    };
    paint_icon(ui.painter(), icon_rect, icon, color);

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Vivid language accent color for file icons and tabs.
pub fn file_lang_color(filename: &str, pal: &ThemePalette) -> Color32 {
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "py" | "pyi" => Color32::from_rgb(0x3B, 0x82, 0xF6),
        "rs" => Color32::from_rgb(0xF9, 0x73, 0x16),
        "json" => Color32::from_rgb(0x10, 0xB9, 0x81),
        "toml" | "yaml" | "yml" | "ini" => Color32::from_rgb(0xA8, 0x55, 0xF7),
        "md" | "txt" => Color32::from_rgb(0x0E, 0xA5, 0xE9),
        "js" | "jsx" => Color32::from_rgb(0xEA, 0xB3, 0x08),
        "ts" | "tsx" => Color32::from_rgb(0x3B, 0x82, 0xF6),
        "html" => Color32::from_rgb(0xF4, 0x3F, 0x5E),
        "css" => Color32::from_rgb(0x0E, 0xA5, 0xE9),
        "sh" | "ps1" | "bat" => Color32::from_rgb(0x22, 0xC5, 0x5E),
        _ => pal.text_secondary,
    }
}

fn file_lang_secondary_color(filename: &str) -> Option<Color32> {
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "py" | "pyi" => Some(Color32::from_rgb(0xFB, 0xBF, 0x24)),
        "md" => Some(Color32::from_rgb(0xEC, 0x48, 0x99)),
        _ => None,
    }
}
