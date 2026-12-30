use std::fs;
use std::path::Path;

/// Configures crisp Windows typography for egui while keeping font memory lean.
/// Loads at most 1 Latin UI font, 1 CJK fallback font, and 1 monospace code font,
/// with calibrated `FontTweak` baselines so Proportional (`segoeui` + `msyh`) and
/// Monospace (`Cascadia`/`consola`) share a clean vertical optical center.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    // 1. Best proportional Latin UI font (Segoe UI on Windows).
    // `segoeui.ttf` has tall internal leading (hhea asc=2210, desc=-514, cap=1434, upm=2048),
    // which pushes glyphs noticeably downward inside egui's `row_height` box.
    // Shifting the baseline upward by `-0.075` centers Latin capitals & mixed text cleanly.
    let latin_candidates: &[(&str, egui::FontTweak)] = &[(
        r"C:\Windows\Fonts\segoeui.ttf",
        egui::FontTweak {
            baseline_offset_factor: -0.075,
            ..Default::default()
        },
    )];
    let has_latin = load_first_font(latin_candidates)
        .map(|(bytes, tweak)| {
            let mut data = egui::FontData::from_owned(bytes);
            data.tweak = tweak;
            fonts.font_data.insert("win_ui_latin".to_owned(), data);
        })
        .is_some();

    // 2. Single CJK font shared by both Proportional and Monospace families.
    // `msyh.ttc` (hhea asc=2167, desc=-536, CJK mid ~0.342em above baseline, upm=2048)
    // aligns with `segoeui.ttf` and centers ideographs inside both Proportional and
    // Monospace rows when nudged upward by `-0.055`.
    let cjk_candidates: &[(&str, egui::FontTweak)] = &[
        (
            r"C:\Windows\Fonts\msyh.ttc",
            egui::FontTweak {
                baseline_offset_factor: -0.055,
                ..Default::default()
            },
        ),
        (
            r"C:\Windows\Fonts\msyh.ttf",
            egui::FontTweak {
                baseline_offset_factor: -0.055,
                ..Default::default()
            },
        ),
        (
            r"C:\Windows\Fonts\simhei.ttf",
            egui::FontTweak {
                baseline_offset_factor: 0.04,
                ..Default::default()
            },
        ),
    ];
    let has_cjk = load_first_font(cjk_candidates)
        .map(|(bytes, tweak)| {
            let mut data = egui::FontData::from_owned(bytes);
            data.tweak = tweak;
            fonts.font_data.insert("win_cjk".to_owned(), data);
        })
        .is_some();

    // 3. Best monospace code font (Cascadia Code / Mono -> Consolas).
    // `consola.ttf` puts all its extra vertical spacing into `hhea.lineGap` (asc=1521,
    // desc=-527, gap=350, cap=1307, upm=2048), leaving glyphs sitting ~1.8–2.5px ABOVE
    // the vertical center of `row_height` in egui. Shifting its baseline downward by
    // `+0.155` centers Consolas optically inside `row_height` and aligns it with both
    // `segoeui` and `msyh`.
    let mono_candidates: &[(&str, egui::FontTweak)] = &[
        (
            r"C:\Windows\Fonts\CascadiaCode.ttf",
            egui::FontTweak {
                baseline_offset_factor: -0.015,
                ..Default::default()
            },
        ),
        (
            r"C:\Windows\Fonts\CascadiaMono.ttf",
            egui::FontTweak {
                baseline_offset_factor: -0.015,
                ..Default::default()
            },
        ),
        (
            r"C:\Windows\Fonts\consola.ttf",
            egui::FontTweak {
                baseline_offset_factor: 0.155,
                ..Default::default()
            },
        ),
    ];
    let has_mono = load_first_font(mono_candidates)
        .map(|(bytes, tweak)| {
            let mut data = egui::FontData::from_owned(bytes);
            data.tweak = tweak;
            fonts.font_data.insert("win_mono".to_owned(), data);
        })
        .is_some();

    // Wire Proportional priority: Segoe UI -> Microsoft YaHei -> egui defaults.
    let prop_family = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    let mut prop_insert_idx = 0;
    if has_latin {
        prop_family.insert(prop_insert_idx, "win_ui_latin".to_owned());
        prop_insert_idx += 1;
    }
    if has_cjk {
        prop_family.insert(prop_insert_idx, "win_cjk".to_owned());
    }

    // Wire Monospace priority: Cascadia/Consolas -> Microsoft YaHei -> egui defaults.
    let mono_family = fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default();
    let mut mono_insert_idx = 0;
    if has_mono {
        mono_family.insert(mono_insert_idx, "win_mono".to_owned());
        mono_insert_idx += 1;
    }
    if has_cjk {
        mono_family.insert(mono_insert_idx, "win_cjk".to_owned());
    }

    ctx.set_fonts(fonts);
}

fn load_first_font(candidates: &[(&str, egui::FontTweak)]) -> Option<(Vec<u8>, egui::FontTweak)> {
    for &(path, tweak) in candidates {
        let p = Path::new(path);
        if p.is_file() {
            if let Ok(bytes) = fs::read(p) {
                return Some((bytes, tweak));
            }
        }
    }
    None
}
