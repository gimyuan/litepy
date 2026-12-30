#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod dap;
mod editor;
mod fonts;
mod git;
mod intel;
mod terminal;
mod types;
mod ui;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let initial_dir: Option<PathBuf> = std::env::args_os()
        .nth(1)
        .filter(|arg| arg != "--empty")
        .map(PathBuf::from);

    let startup_cfg = config::load_config();
    let initial_width = startup_cfg.window_width.clamp(900.0, 3840.0);
    let initial_height = startup_cfg.window_height.clamp(600.0, 2160.0);

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LitePy")
            .with_inner_size([initial_width, initial_height])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(Arc::new(create_app_icon())),
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "LitePy",
        native_options,
        Box::new(move |cc| {
            fonts::configure_fonts(&cc.egui_ctx);
            Ok(Box::new(app::LitePyApp::new(cc, initial_dir)))
        }),
    )
}

/// Generates an adorable 32x32 anti-aliased Q-style chibi python mascot icon for the window & taskbar.
fn create_app_icon() -> egui::IconData {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let half = (SIZE as f32) * 0.5;
    let rect_half = 14.8_f32;
    let corner_r = 9.2_f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            // Plump squircle pastel background tile.
            let dx = (px - half).abs() - (rect_half - corner_r);
            let dy = (py - half).abs() - (rect_half - corner_r);
            let tile_sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner_r;
            let bg_alpha = (0.5 - tile_sdf).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }

            // Soft strawberry-cream / pastel sky vertical gradient (#FFF2F8 -> #FCE1EE).
            let t = (py / SIZE as f32).clamp(0.0, 1.0);
            let mut r = lerp(255.0, 250.0, t);
            let mut g = lerp(244.0, 226.0, t);
            let mut b = lerp(249.0, 239.0, t);

            // Cozy strawberry-blush rounded rim (#F2A8C9).
            let rim = (1.15 - (tile_sdf + 0.9).abs()).clamp(0.0, 1.0);
            r = lerp(r, 242.0, rim * 0.85);
            g = lerp(g, 168.0, rim * 0.85);
            b = lerp(b, 201.0, rim * 0.85);

            // Cute tiny sprout/tuft on top of the chibi head (#34D399 with soft darker outline).
            let left_leaf = ellipse_sdf(px, py, 14.4, 6.2, 2.3, 1.4, -0.45);
            let right_leaf = ellipse_sdf(px, py, 17.6, 6.2, 2.3, 1.4, 0.45);
            let leaf_sdf = left_leaf.min(right_leaf);
            blend_cov(&mut r, &mut g, &mut b, 46.0, 125.0, 96.0, (0.9 - leaf_sdf).clamp(0.0, 1.0));
            blend_cov(&mut r, &mut g, &mut b, 94.0, 224.0, 166.0, (0.25 - leaf_sdf).clamp(0.0, 1.0));

            // Plump chubby mint-green chibi snake head (squishy oval, wider cheeks).
            let head_sdf = ellipse_sdf(px, py, 16.0, 17.4, 10.2, 8.8, 0.0);
            // Soft warm berry-slate outline around head.
            let head_outline = (1.15 - head_sdf).clamp(0.0, 1.0);
            blend_cov(&mut r, &mut g, &mut b, 52.0, 94.0, 86.0, head_outline);

            let head_fill = (0.15 - head_sdf).clamp(0.0, 1.0);
            if head_fill > 0.0 {
                // Mint-aqua vertical gradient (#8EF0C6 top -> #5BD6B2 bottom).
                let ht = ((py - 9.0) / 17.0).clamp(0.0, 1.0);
                let hr = lerp(152.0, 94.0, ht);
                let hg = lerp(244.0, 218.0, ht);
                let hb = lerp(206.0, 184.0, ht);
                blend_cov(&mut r, &mut g, &mut b, hr, hg, hb, head_fill);

                // Soft creamy tummy/chin highlight at bottom of head.
                let chin_sdf = ellipse_sdf(px, py, 16.0, 23.6, 6.2, 3.0, 0.0);
                let chin_cov = (0.5 - chin_sdf).clamp(0.0, 1.0) * head_fill * 0.72;
                blend_cov(&mut r, &mut g, &mut b, 236.0, 253.0, 245.0, chin_cov);

                // Subtle glossy sheen arc near forehead.
                let sheen_sdf = ellipse_sdf(px, py, 13.0, 11.4, 3.4, 1.3, -0.3);
                let sheen_cov = (0.5 - sheen_sdf).clamp(0.0, 1.0) * head_fill * 0.55;
                blend_cov(&mut r, &mut g, &mut b, 255.0, 255.0, 255.0, sheen_cov);
            }

            // Rosy pink oval cheek blushes (#FF87B2).
            let l_blush = ellipse_sdf(px, py, 9.8, 19.8, 2.35, 1.35, 0.0);
            let r_blush = ellipse_sdf(px, py, 22.2, 19.8, 2.35, 1.35, 0.0);
            let blush_cov = ((0.6 - l_blush.min(r_blush)).clamp(0.0, 1.0) * head_fill) * 0.85;
            blend_cov(&mut r, &mut g, &mut b, 255.0, 134.0, 178.0, blush_cov);

            // Big shiny dark eyes (#2B2338).
            let l_eye = ellipse_sdf(px, py, 11.7, 16.6, 2.05, 2.35, 0.0);
            let r_eye = ellipse_sdf(px, py, 20.3, 16.6, 2.05, 2.35, 0.0);
            let eye_cov = (0.55 - l_eye.min(r_eye)).clamp(0.0, 1.0);
            blend_cov(&mut r, &mut g, &mut b, 43.0, 35.0, 56.0, eye_cov);

            // Crisp white specular catchlight sparkles in both eyes.
            let l_spark = (px - 11.0).hypot(py - 15.7) - 0.78;
            let r_spark = (px - 19.6).hypot(py - 15.7) - 0.78;
            let spark_cov = (0.55 - l_spark.min(r_spark)).clamp(0.0, 1.0);
            blend_cov(&mut r, &mut g, &mut b, 255.0, 255.0, 255.0, spark_cov);

            // Tiny lower-right secondary sparkle for extra kawaii gloss.
            let l_spark2 = (px - 12.5).hypot(py - 17.5) - 0.38;
            let r_spark2 = (px - 21.1).hypot(py - 17.5) - 0.38;
            let spark2_cov = (0.5 - l_spark2.min(r_spark2)).clamp(0.0, 1.0) * 0.75;
            blend_cov(&mut r, &mut g, &mut b, 255.0, 255.0, 255.0, spark2_cov);

            // Cute little 'w' cat-smile mouth centered below the eyes.
            let l_arc_d = ((px - 14.8).hypot(py - 19.6) - 1.25).abs();
            let r_arc_d = ((px - 17.2).hypot(py - 19.6) - 1.25).abs();
            let smile_mask = if py >= 19.6 && (13.4..=18.6).contains(&px) {
                (0.72 - l_arc_d.min(r_arc_d)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            blend_cov(&mut r, &mut g, &mut b, 58.0, 44.0, 68.0, smile_mask);

            let idx = (y * SIZE + x) * 4;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn blend_cov(r: &mut f32, g: &mut f32, b: &mut f32, tr: f32, tg: f32, tb: f32, cov: f32) {
    if cov > 0.0 {
        *r = lerp(*r, tr, cov);
        *g = lerp(*g, tg, cov);
        *b = lerp(*b, tb, cov);
    }
}

/// Approximate signed distance (in pixels) to a rotated ellipse centered at (cx, cy).
fn ellipse_sdf(px: f32, py: f32, cx: f32, cy: f32, rx: f32, ry: f32, angle: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let (s, c) = angle.sin_cos();
    let lx = dx * c + dy * s;
    let ly = -dx * s + dy * c;
    let norm = (lx / rx).hypot(ly / ry);
    (norm - 1.0) * rx.min(ry)
}
