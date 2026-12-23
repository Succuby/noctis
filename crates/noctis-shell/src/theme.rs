//! Black and dark blue. Every color the app and the installer use lives here.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, vec2,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(4, 6, 11);
pub const PANEL: Color32 = Color32::from_rgb(7, 11, 20);
pub const CARD: Color32 = Color32::from_rgb(11, 18, 33);
pub const CARD_HOVER: Color32 = Color32::from_rgb(16, 27, 50);
pub const FIELD: Color32 = Color32::from_rgb(9, 14, 26);
pub const LINE: Color32 = Color32::from_rgb(22, 34, 60);
pub const SELECT: Color32 = Color32::from_rgb(20, 46, 96);
pub const SELECT_SOFT: Color32 = Color32::from_rgb(14, 30, 62);
pub const ACCENT: Color32 = Color32::from_rgb(64, 128, 255);
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(28, 72, 176);
pub const TEXT: Color32 = Color32::from_rgb(222, 230, 245);
pub const MUTED: Color32 = Color32::from_rgb(132, 148, 180);
pub const GOOD: Color32 = Color32::from_rgb(70, 200, 150);
pub const WARN: Color32 = Color32::from_rgb(240, 180, 80);
pub const BAD: Color32 = Color32::from_rgb(245, 98, 110);

pub fn icon_family() -> FontFamily {
    FontFamily::Name("icons".into())
}
pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}
/// A Segoe Fluent / MDL2 glyph as text.
pub fn icon(glyph: char, size: f32) -> egui::RichText {
    egui::RichText::new(glyph).font(FontId::new(size, icon_family()))
}
pub fn bold(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).family(bold_family())
}

/// Fonts come from Windows itself, so none are shipped with the app.
fn fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    let mut load = |name: &str, files: &[&str]| -> bool {
        files.iter().any(|f| match std::fs::read(dir.join(f)) {
            Ok(bytes) => {
                defs.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
                true
            }
            Err(_) => false,
        })
    };
    let has_ui = load("ui", &["segoeui.ttf"]);
    let has_bold = load("ui-bold", &["seguisb.ttf", "segoeuib.ttf"]);
    let has_mono = load("mono", &["CascadiaMono.ttf", "consola.ttf"]);
    let has_icons = load("fluent", &["SegoeIcons.ttf", "segmdl2.ttf"]);

    let base = defs.families[&FontFamily::Proportional].clone();
    let with = |first: Option<&str>| {
        let mut v: Vec<String> = first.map(str::to_owned).into_iter().collect();
        v.extend(base.iter().cloned());
        v
    };
    let ui = with(has_ui.then_some("ui"));
    let bold = with(if has_bold { Some("ui-bold") } else { has_ui.then_some("ui") });
    let icons = with(has_icons.then_some("fluent"));
    if has_mono {
        defs.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    defs.families.insert(FontFamily::Proportional, ui);
    defs.families.insert(bold_family(), bold);
    defs.families.insert(icon_family(), icons);
    defs
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(21.0, bold_family())),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        s.spacing.item_spacing = vec2(6.0, 5.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.scroll.bar_width = 8.0;
        s.interaction.selectable_labels = false;
        s.animation_time = 0.08;

        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = FIELD;
        v.text_edit_bg_color = Some(FIELD);
        v.faint_bg_color = Color32::from_rgb(7, 11, 20);
        v.code.bg_color = CARD;
        v.hyperlink_color = ACCENT;
        v.weak_text_color = Some(MUTED);
        v.warn_fg_color = WARN;
        v.error_fg_color = BAD;
        v.selection.bg_fill = SELECT;
        v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(150, 190, 255));
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        let shadow =
            Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(160) };
        v.popup_shadow = shadow;
        v.window_shadow = shadow;
        let r = CornerRadius::same(6);
        let w = &mut v.widgets;
        for (state, fill, line, text) in [
            (&mut w.noninteractive, PANEL, LINE, TEXT),
            (&mut w.inactive, CARD, Color32::from_rgb(52, 76, 126), TEXT),
            (&mut w.hovered, CARD_HOVER, ACCENT_DEEP, Color32::WHITE),
            (&mut w.active, SELECT, ACCENT, Color32::WHITE),
            (&mut w.open, CARD_HOVER, ACCENT_DEEP, Color32::WHITE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, line);
            state.fg_stroke = Stroke::new(1.0, text);
            state.corner_radius = r;
            state.expansion = 0.0;
        }
    });
}

/// The moon-and-folder mark, drawn in code. `size` × `size` straight RGBA.
pub fn logo_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let rrect = |x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        let dx = (x0 + r - x).max(x - (x1 - r)).max(0.0);
        let dy = (y0 + r - y).max(y - (y1 - r)).max(0.0);
        x >= x0 && x <= x1 && y >= y0 && y <= y1 && dx * dx + dy * dy <= r * r
    };
    const N: u32 = 4;
    for py in 0..size {
        for px in 0..size {
            let (mut rgb, mut a) = ([0f32; 3], 0f32);
            for sy in 0..N {
                for sx in 0..N {
                    let x = (px as f32 + (sx as f32 + 0.5) / N as f32) / s;
                    let y = (py as f32 + (sy as f32 + 0.5) / N as f32) / s;
                    let tab = rrect(x, y, 0.06, 0.14, 0.48, 0.40, 0.07);
                    let body = rrect(x, y, 0.06, 0.24, 0.94, 0.88, 0.10);
                    if !(tab || body) {
                        continue;
                    }
                    let d = |cx: f32, cy: f32| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                    let moon = d(0.49, 0.56) < 0.215 && d(0.585, 0.49) > 0.185;
                    let c = if moon {
                        [226.0, 236.0, 255.0]
                    } else if body {
                        let t = (y - 0.24) / 0.64;
                        [30.0 - 18.0 * t, 78.0 - 50.0 * t, 190.0 - 108.0 * t]
                    } else {
                        [64.0, 128.0, 255.0]
                    };
                    for i in 0..3 {
                        rgb[i] += c[i];
                    }
                    a += 1.0;
                }
            }
            let n = a.max(1.0);
            out.extend(rgb.map(|v| (v / n) as u8));
            out.push((a * 255.0 / (N * N) as f32) as u8);
        }
    }
    out
}

pub fn window_icon() -> egui::IconData {
    egui::IconData { rgba: logo_rgba(64), width: 64, height: 64 }
}
