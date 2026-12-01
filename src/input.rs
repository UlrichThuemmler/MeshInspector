//! Abbildung der Maus-Eingaben im Viewport auf Kamera- und Licht-Aktionen.
//!
//! | Eingabe               | Aktion                 |
//! |-----------------------|------------------------|
//! | Scroll                | Zoom                   |
//! | Ctrl + Scroll         | Zoom-Geschwindigkeit   |
//! | Mittlere Maustaste    | Pan                    |
//! | Alt + linke Maustaste | Orbit                  |
//! | Alt + mittlere Taste  | Beleuchtung drehen     |
//! | Linke Maustaste       | Selektion              |
//! | Ctrl + linke Taste    | Selektion umschalten   |
//!
//! In der UV-Space-Ansicht (`handle_uv_space`) gibt es nur Zoom (Scroll, um den
//! Zeiger), Verschieben (mittlere Maustaste) und Selektion.

use egui::{Event, MouseWheelUnit, PointerButton};
use glam::Vec2;

use crate::tab::Tab;

#[derive(Default)]
pub struct ViewportInput {
    /// Der Nutzer hat die Zoom-Geschwindigkeit verändert; die UI blendet den Wert kurz ein.
    pub zoom_speed_changed: bool,
    /// Linksklick ohne Alt und ohne Drag: das gehoverte Mesh wird selektiert,
    /// ein Klick ins Leere hebt die Selektion auf.
    pub clicked: bool,
    /// Cursor liegt über dem Viewport und keine Taste zieht — dann lohnt sich Picking.
    pub hover_pos: Option<egui::Pos2>,
}

pub fn handle(
    ui: &egui::Ui,
    response: &egui::Response,
    tab: &mut Tab,
    viewport_height: f32,
) -> ViewportInput {
    let mut result = ViewportInput::default();
    let alt = ui.input(|i| i.modifiers.alt);
    let delta = response.drag_delta();

    if response.dragged_by(PointerButton::Primary) && alt {
        tab.camera.orbit(delta.x, delta.y);
    }

    if response.dragged_by(PointerButton::Middle) {
        if alt {
            const LIGHT_SENSITIVITY: f32 = 0.01;
            tab.light_yaw += delta.x * LIGHT_SENSITIVITY;
        } else {
            tab.camera.pan(delta.x, delta.y, viewport_height);
        }
    }

    if response.clicked_by(PointerButton::Primary) && !alt {
        result.clicked = true;
    }

    if response.hovered() && !response.dragged() {
        result.hover_pos = response.hover_pos();
    }

    if response.hovered() {
        for (steps, command) in wheel_steps(ui) {
            if command {
                tab.camera.adjust_zoom_speed(steps);
                result.zoom_speed_changed = true;
            } else {
                tab.camera.zoom(steps);
            }
        }
    }

    result
}

/// Eingaben der UV-Space-Ansicht. `rect` ist der Viewport; Zoom und Verschieben rechnen
/// in dessen Koordinaten.
pub fn handle_uv_space(
    ui: &egui::Ui,
    response: &egui::Response,
    tab: &mut Tab,
    rect: egui::Rect,
) -> ViewportInput {
    let mut result = ViewportInput::default();
    let size = Vec2::new(rect.width(), rect.height());
    let view = &mut tab.uv_space.view;

    if response.dragged_by(PointerButton::Middle) {
        let delta = response.drag_delta();
        view.pan(Vec2::new(delta.x, delta.y), size);
    }
    if response.clicked_by(PointerButton::Primary) {
        result.clicked = true;
    }
    if response.hovered() && !response.dragged() {
        result.hover_pos = response.hover_pos();
    }
    if let Some(pos) = response.hover_pos() {
        let cursor = Vec2::new(pos.x - rect.min.x, pos.y - rect.min.y);
        for (steps, _) in wheel_steps(ui) {
            view.zoom_at(cursor, size, steps);
        }
    }

    result
}

/// Mausrad-Schritte dieses Frames, jeweils mit „Ctrl gehalten".
///
/// Über die Roh-Events statt über smooth_scroll_delta: egui interpretiert Ctrl+Scroll
/// selbst als Zoom-Geste und würde es uns sonst aus dem Delta entfernen.
fn wheel_steps(ui: &egui::Ui) -> Vec<(f32, bool)> {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } => {
                    let steps = match unit {
                        MouseWheelUnit::Line => delta.y,
                        // Touchpads liefern Punkte; grob auf Zeilen normieren.
                        MouseWheelUnit::Point => delta.y / 40.0,
                        MouseWheelUnit::Page => delta.y * 10.0,
                    };
                    Some((steps, modifiers.command))
                }
                _ => None,
            })
            .collect()
    })
}
