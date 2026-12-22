//! One visual language for the stage and every window: navy surfaces, blue for "on/selected",
//! gold for headings — the colors the lyrics and count-in already use. Always dark: the app
//! runs on a stage screen in a dim room, whatever the desktop theme is.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};

pub const NAVY: Color32 = Color32::from_rgb(10, 14, 44);
pub const NAVY_2: Color32 = Color32::from_rgb(18, 24, 64);
pub const NAVY_3: Color32 = Color32::from_rgb(30, 38, 88);
pub const LINE: Color32 = Color32::from_rgb(52, 62, 120);
pub const TEXT: Color32 = Color32::from_rgb(226, 230, 245);
pub const MUTED: Color32 = Color32::from_rgb(160, 168, 205);
pub const ACCENT: Color32 = Color32::from_rgb(70, 140, 255);
pub const GOLD: Color32 = Color32::from_rgb(255, 205, 70);
pub const DANGER: Color32 = Color32::from_rgb(255, 110, 100);
pub const OK: Color32 = Color32::from_rgb(90, 220, 140);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = NAVY;
    v.window_fill = NAVY;
    v.extreme_bg_color = Color32::from_rgb(6, 9, 30); // text fields, slider rails
    v.faint_bg_color = NAVY_2;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = GOLD;
    v.error_fg_color = DANGER;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    for (w, fill) in [
        (&mut v.widgets.inactive, NAVY_3),
        (&mut v.widgets.hovered, Color32::from_rgb(44, 56, 120)),
        (&mut v.widgets.active, Color32::from_rgb(56, 72, 150)),
        (&mut v.widgets.open, NAVY_3),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = CornerRadius::same(6);
        w.fg_stroke = Stroke::new(1.0, TEXT);
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    // unchecked boxes, radios and idle buttons need an edge to read against the navy window
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    ctx.set_visuals_of(egui::Theme::Dark, v);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(16.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(16.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(13.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(15.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.window_margin = Margin::same(16);
    });
}

/// Section title inside a settings page.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(title).color(GOLD).size(17.0).strong());
    ui.add_space(2.0);
}

/// One-line explanation under a control.
pub fn help(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).color(MUTED).size(13.5));
}

/// Small colored status tag.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.7)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(egui::RichText::new(text).color(color).size(13.0)));
}

/// File name of a path (full path goes in the tooltip).
pub fn file_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Text layout for every editable field. egui's shaper splits SARA AM (ำ) into two glyphs, while its
/// cursor counts one glyph per char: drop the extra, zero-width one or typing lands off the cursor.
pub fn layouter(font: FontId, multiline: bool) -> impl FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> std::sync::Arc<egui::Galley> {
    move |ui, text, wrap| {
        let (text, color) = (text.as_str(), ui.visuals().text_color());
        let job = if multiline {
            egui::text::LayoutJob::simple(text.to_owned(), font.clone(), color, wrap)
        } else {
            egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), color)
        };
        let mut galley = ui.fonts_mut(|f| f.layout_job(job));
        fix_sara_am(&mut galley, text);
        galley
    }
}

fn fix_sara_am(galley: &mut std::sync::Arc<egui::Galley>, text: &str) {
    let chars: Vec<char> = text.chars().collect();
    // char positions that got an extra glyph: just after the consonant carrying the ำ
    let extra: std::collections::HashSet<usize> = (0..chars.len())
        .filter(|&i| matches!(chars[i], '\u{e33}' | '\u{eb3}'))
        .map(|i| {
            let mut base = i;
            while base > 0 && matches!(chars[base - 1], '\u{e48}'..='\u{e4b}' | '\u{ec8}'..='\u{ecb}') {
                base -= 1;
            }
            if base > 0 && chars[base - 1] != '\n' { base } else { i }
        })
        .collect();
    if extra.is_empty() {
        return;
    }
    let mut at = 0;
    for placed in &mut std::sync::Arc::make_mut(galley).rows {
        let newline = usize::from(placed.ends_with_newline);
        let row = std::sync::Arc::make_mut(&mut placed.row);
        let mut i = 0;
        while i < row.glyphs.len() {
            if extra.contains(&at) && i < row.glyphs.len() {
                row.glyphs.remove(i);
            }
            (i, at) = (i + 1, at + 1);
        }
        at += newline;
    }
}
