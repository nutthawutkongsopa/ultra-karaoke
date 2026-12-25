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

/// Text layout for every editable field. egui's cursor counts one glyph per char, but its shaper may
/// add zero-width ones: it splits SARA AM (ำ) in two, and puts a dotted circle under a lone Thai mark.
/// Each Thai syllable gets a section of its own, so that its extra glyphs can be counted and dropped.
pub fn layouter(font: FontId, multiline: bool) -> impl FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> std::sync::Arc<egui::Galley> {
    move |ui, text, wrap| {
        let (text, color) = (text.as_str(), ui.visuals().text_color());
        let mut job = if multiline {
            egui::text::LayoutJob::simple(text.to_owned(), font.clone(), color, wrap)
        } else {
            egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), color)
        };
        let parts = syllables(text);
        if let [whole] = &job.sections[..] {
            let format = whole.format.clone();
            job.sections = parts.iter().map(|r| egui::text::LayoutSection::new(r.start.into()..r.end.into(), format.clone())).collect();
        }
        let (mut extra, mut at) = (Vec::new(), 0);
        for r in parts {
            let s = &text[r];
            let chars = s.chars().filter(|c| *c != '\n').count();
            let mut glyphs = chars;
            if s.starts_with(mark) || s.contains(['\u{e33}', '\u{eb3}']) {
                let alone = egui::text::LayoutJob::simple_singleline(s.to_owned(), font.clone(), color);
                glyphs = ui.fonts_mut(|f| f.layout_job(alone)).rows.iter().map(|r| r.glyphs.len()).sum();
                extra.push((at, glyphs, glyphs.saturating_sub(chars)));
            }
            at += glyphs;
        }
        let mut galley = ui.fonts_mut(|f| f.layout_job(job));
        if extra.iter().any(|e| e.2 > 0) {
            drop_extra_glyphs(&mut galley, extra);
        }
        galley
    }
}

/// A Thai or Lao vowel or tone mark that belongs to the letter before it.
fn mark(c: char) -> bool {
    matches!(c, '\u{e31}' | '\u{e33}'..='\u{e3a}' | '\u{e47}'..='\u{e4e}' | '\u{eb1}' | '\u{eb3}'..='\u{ebc}' | '\u{ec8}'..='\u{ece}')
}

/// Byte ranges covering `text`: each Thai or Lao letter with its marks, and everything between them.
fn syllables(text: &str) -> Vec<std::ops::Range<usize>> {
    let thai = |c| matches!(c, '\u{e00}'..='\u{eff}');
    let mut v: Vec<std::ops::Range<usize>> = Vec::new();
    let mut last = None;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        match v.last_mut() {
            Some(r) if last.is_some_and(|l| if thai(c) { mark(c) && thai(l) } else { !thai(l) }) => r.end = end,
            _ => v.push(i..end),
        }
        last = Some(c);
    }
    v
}

/// `extra`: (index of a syllable's first glyph, its glyphs, how many of them to drop), in order.
fn drop_extra_glyphs(galley: &mut std::sync::Arc<egui::Galley>, extra: Vec<(usize, usize, usize)>) {
    let mut extra = extra.into_iter().peekable();
    let mut at = 0;
    for placed in &mut std::sync::Arc::make_mut(galley).rows {
        std::sync::Arc::make_mut(&mut placed.row).glyphs.retain(|g| {
            while extra.next_if(|(start, glyphs, _)| start + glyphs <= at).is_some() {}
            let mut drop = false;
            if let Some((start, _, n)) = extra.peek_mut() {
                drop = *start <= at && *n > 0 && g.advance_width == 0.0;
                *n -= usize::from(drop);
            }
            at += 1;
            !drop
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One glyph per char, and the cursor after each prefix stands where that prefix ends.
    #[test]
    fn cursor_follows_thai_text() {
        let ctx = egui::Context::default();
        crate::lyrics::ui_font(&ctx);
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear(); // the font is there from the next frame on
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let lay = |s: &str, multiline| layouter(FontId::proportional(16.0), multiline)(ui, &s.to_string(), 120.0);
            for s in ["", "ที่", "น้ำใจ", "หมอลำ", "DNAหมอลำ", "I survive หมอลำ (น้ำ) x", "่", "ี่ท", "a่ำb", "ำ", "กก่กำกำ", "Sax · ขลุ่ย"] {
                let g = lay(s, false);
                let row = &g.rows[0];
                assert_eq!(row.glyphs.len(), s.chars().count(), "{s:?}");
                for (i, (at, c)) in s.char_indices().enumerate() {
                    if !matches!(c, '\u{e31}' | '\u{e33}'..='\u{e3a}' | '\u{e47}'..='\u{e4e}') {
                        let end = lay(&s[..at], false).rows[0].size.x;
                        assert!((row.glyphs[i].pos.x - end).abs() < 1.5, "{s:?} at {i}: {} != {end}", row.glyphs[i].pos.x);
                    }
                }
            }
            let long = "DNA หมอลำ น้ำใจ\n\n่ำ ลำเพลิน ".repeat(8);
            let glyphs: usize = lay(&long, true).rows.iter().map(|r| r.char_count_including_newline().0).sum();
            assert_eq!(glyphs, long.chars().count());
        });
        out.textures_delta.clear();
    }
}
