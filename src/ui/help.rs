//! Hotkey-Liste. Wird im Viewport unter der Statistik eingeblendet, kein eigenes Fenster.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect};

use crate::i18n::tr;

/// Zeichnet die Hotkey-Liste zweispaltig ab `top_left` und gibt das belegte Rechteck zurück.
pub fn paint(ui: &egui::Ui, top_left: Pos2) -> Rect {
    let painter = ui.painter();
    let controls = tr().controls;
    let font = FontId::proportional(13.0);
    let key_color = Color32::from_white_alpha(235);
    let action_color = Color32::from_white_alpha(170);
    let line_height = 19.0;
    let padding = vec2(10.0, 8.0);
    let column_gap = 18.0;

    let key_width = controls
        .iter()
        .map(|(key, _)| {
            painter
                .layout_no_wrap(key.to_string(), font.clone(), key_color)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    let action_width = controls
        .iter()
        .map(|(_, action)| {
            painter
                .layout_no_wrap(action.to_string(), font.clone(), action_color)
                .size()
                .x
        })
        .fold(0.0, f32::max);

    let size = vec2(
        key_width + column_gap + action_width + 2.0 * padding.x,
        controls.len() as f32 * line_height + 2.0 * padding.y,
    );
    let rect = Rect::from_min_size(top_left, size);
    painter.rect_filled(rect, 6.0, Color32::from_black_alpha(160));

    let mut y = rect.min.y + padding.y;
    for (key, action) in controls {
        painter.text(
            pos2(rect.min.x + padding.x, y),
            Align2::LEFT_TOP,
            *key,
            font.clone(),
            key_color,
        );
        painter.text(
            pos2(rect.min.x + padding.x + key_width + column_gap, y),
            Align2::LEFT_TOP,
            *action,
            font.clone(),
            action_color,
        );
        y += line_height;
    }

    rect
}
