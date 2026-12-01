//! Overlays im Viewport: Fragezeichen links oben, darunter die Szenen-Statistik
//! (Meshes, Tris, Vertices untereinander), darunter bei Bedarf die Hotkey-Liste.
//! Oben mittig die Anzeige-Modi, rechts daneben ihre Einstellungen (Checker-Kacheln,
//! Füllung der UV-Ansicht), unten der HUD-Einblender.

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke};

use crate::i18n::tr;
use crate::render::uv_space::UvSpace;
use crate::scene::SceneStats;
use crate::tab::{ViewModes, WireMode, CHECKER_TILES_RANGE};

use super::{format_count, help};

pub(super) const MARGIN: f32 = 8.0;
pub(super) const BUTTON_HEIGHT: f32 = 26.0;

pub struct OverlayInput<'a> {
    pub view_modes: Option<&'a mut ViewModes>,
    /// Gesetzt, solange der Viewport die UV-Fläche statt der Szene zeigt.
    pub uv_space: Option<&'a mut UvSpace>,
    pub stats: Option<SceneStats>,
    pub zoom_speed_hud: Option<f32>,
    pub help_open: bool,
}

/// Halbe Kantenlänge des Achsen-Gizmos; die Achsen selbst sind etwas kürzer, damit die
/// Buchstaben an ihren Enden im Feld bleiben.
const GIZMO_RADIUS: f32 = 38.0;
const GIZMO_AXIS: f32 = 24.0;
const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(235, 70, 70),
    Color32::from_rgb(110, 210, 70),
    Color32::from_rgb(80, 140, 255),
];

/// Reihenfolge, in der die Achsen gezeichnet werden: die hinterste zuerst, damit eine
/// Achse, die zum Betrachter zeigt, über den anderen liegt.
fn back_to_front(axes: &[[f32; 3]; 3]) -> [usize; 3] {
    let mut order = [0, 1, 2];
    order.sort_by(|a, b| axes[*a][2].total_cmp(&axes[*b][2]));
    order
}

/// Mittelpunkt des Gizmos: unten links im Viewport, über der Material-Leiste (`avoid`),
/// wenn die bis in seine Ecke reicht — in einem schmalen Viewport tut sie das.
fn gizmo_center(rect: Rect, avoid: Option<Rect>) -> egui::Pos2 {
    let right_edge = rect.min.x + MARGIN + 2.0 * GIZMO_RADIUS;
    let bottom = match avoid {
        Some(strip) if strip.min.x < right_edge => strip.min.y.min(rect.max.y),
        _ => rect.max.y,
    };
    pos2(
        rect.min.x + MARGIN + GIZMO_RADIUS,
        bottom - MARGIN - GIZMO_RADIUS,
    )
}

/// Achsen-Gizmo unten links: wohin X, Y und Z der Szene gerade zeigen
/// (`OrbitCamera::screen_axes`). Nur Anzeige. `avoid` ist die Material-Leiste.
pub fn axis_gizmo(ui: &egui::Ui, rect: Rect, axes: [[f32; 3]; 3], avoid: Option<Rect>) {
    let center = gizmo_center(rect, avoid);
    let painter = ui.painter();
    for index in back_to_front(&axes) {
        let [right, down, toward] = axes[index];
        // Achsen, die vom Betrachter wegzeigen, treten zurück.
        let color = if toward < -0.05 {
            AXIS_COLORS[index].gamma_multiply(0.55)
        } else {
            AXIS_COLORS[index]
        };
        let tip = center + vec2(right, down) * GIZMO_AXIS;
        painter.line_segment([center, tip], Stroke::new(2.5, color));
        // Eine Achse genau in Blickrichtung hat keine Richtung im Bild: Der Buchstabe
        // sitzt dann auf der Mitte.
        let length = vec2(right, down).length();
        let label = if length > 0.05 {
            tip + vec2(right, down) / length * 8.0
        } else {
            center
        };
        painter.text(
            label,
            Align2::CENTER_CENTER,
            ["X", "Y", "Z"][index],
            FontId::proportional(12.0),
            color,
        );
    }
}

/// Zeichnet die Overlays über das bereits gemalte Viewport-Bild.
/// Gibt `true` zurück, wenn der Hilfe-Button geklickt wurde.
pub fn show(ui: &mut egui::Ui, rect: Rect, input: OverlayInput<'_>) -> bool {
    let backdrop = Color32::from_black_alpha(140);
    let text_color = Color32::from_white_alpha(220);

    let help_rect = Rect::from_min_size(
        rect.min + vec2(MARGIN, MARGIN),
        vec2(BUTTON_HEIGHT, BUTTON_HEIGHT),
    );
    ui.painter()
        .rect_filled(help_rect.expand(2.0), 6.0, backdrop);
    let help_clicked = ui
        .put(
            help_rect,
            egui::Button::selectable(input.help_open, "?").frame(false),
        )
        .on_hover_text(tr().help_tooltip)
        .clicked();

    // Statistik untereinander, direkt unter dem Fragezeichen.
    let mut next_top = help_rect.max.y + MARGIN;
    if let Some(stats) = input.stats {
        let t = tr();
        let mut lines = vec![
            format!("{} {}", format_count(stats.meshes as u64), t.stat_meshes),
            format!("{} {}", format_count(stats.tris), t.stat_tris),
        ];
        if stats.polygons != stats.tris {
            lines.push(format!("{} {}", format_count(stats.polygons), t.stat_polys));
        }
        lines.push(format!(
            "{} {}",
            format_count(stats.vertices),
            t.stat_vertices
        ));
        let font = FontId::proportional(13.0);
        let line_height = 18.0;
        let padding = vec2(8.0, 6.0);
        let width = lines
            .iter()
            .map(|l| {
                ui.painter()
                    .layout_no_wrap(l.clone(), font.clone(), text_color)
                    .size()
                    .x
            })
            .fold(0.0, f32::max);
        let block = Rect::from_min_size(
            pos2(help_rect.min.x, next_top),
            vec2(
                width + 2.0 * padding.x,
                lines.len() as f32 * line_height + 2.0 * padding.y,
            ),
        );
        ui.painter().rect_filled(block, 6.0, backdrop);
        for (i, line) in lines.iter().enumerate() {
            ui.painter().text(
                pos2(
                    block.min.x + padding.x,
                    block.min.y + padding.y + i as f32 * line_height,
                ),
                Align2::LEFT_TOP,
                line,
                font.clone(),
                text_color,
            );
        }
        next_top = block.max.y + MARGIN;
    }

    if input.help_open {
        help::paint(ui, pos2(help_rect.min.x, next_top));
    }

    if let Some(uv_space) = input.uv_space.as_deref() {
        uv_corner_labels(ui, rect, uv_space);
    }

    if let Some(modes) = input.view_modes {
        let wire_glyph = match modes.wire {
            WireMode::Triangles => Glyph::WireTriangles,
            _ => Glyph::WirePolygons,
        };
        let t = tr();
        let mut items = [
            (wire_glyph, t.mode_wire, Toggle::Wire(&mut modes.wire)),
            (
                Glyph::Normals,
                t.mode_split_normals,
                Toggle::Flag(&mut modes.split_normals),
            ),
            (
                Glyph::Checker,
                t.mode_checker,
                Toggle::Flag(&mut modes.uv_checker),
            ),
            (
                Glyph::NormalMap,
                t.mode_normal_map,
                Toggle::Flag(&mut modes.normal_map_shade),
            ),
            (
                Glyph::Shadow,
                t.mode_shadow,
                Toggle::Flag(&mut modes.shadows),
            ),
            (Glyph::Occlusion, t.mode_ssao, Toggle::Flag(&mut modes.ssao)),
        ];

        let width = 34.0;
        let gap = 4.0;
        let total = items.len() as f32 * width + (items.len() as f32 - 1.0) * gap;
        let start_x = rect.center().x - total * 0.5;
        let bar = Rect::from_min_size(
            pos2(start_x, rect.min.y + MARGIN),
            vec2(total, BUTTON_HEIGHT),
        );
        ui.painter().rect_filled(bar.expand(3.0), 6.0, backdrop);

        for (i, (glyph, tooltip, on)) in items.iter_mut().enumerate() {
            let r = Rect::from_min_size(
                pos2(start_x + i as f32 * (width + gap), bar.min.y),
                vec2(width, BUTTON_HEIGHT),
            );
            let response = ui.interact(r, ui.id().with(("mode", i)), Sense::click());
            let is_on = on.is_on();
            let visuals = ui.style().interact_selectable(&response, is_on);
            let fill = if is_on {
                visuals.bg_fill
            } else if response.hovered() {
                visuals.weak_bg_fill
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(r, 4.0, fill);
            let color = if is_on {
                visuals.fg_stroke.color
            } else {
                Color32::from_white_alpha(170)
            };
            paint_glyph(ui.painter(), r.shrink2(vec2(9.0, 6.0)), *glyph, color);
            if response.on_hover_text(*tooltip).clicked() {
                on.cycle();
            }
        }

        // Einstellungen der Modi rechts neben der Leiste — nur, was gerade wirkt.
        if modes.uv_checker || input.uv_space.is_some() {
            let origin = pos2(bar.max.x + 3.0 + SETTINGS_GAP + 3.0, bar.min.y);
            let backdrop_shape = ui.painter().add(egui::Shape::Noop);
            let inner = ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(origin, vec2(320.0, BUTTON_HEIGHT)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    if let Some(uv_space) = input.uv_space {
                        ui.toggle_value(&mut uv_space.fill, tr().uv_fill)
                            .on_hover_text(tr().uv_fill_tooltip);
                    }
                    if modes.uv_checker {
                        checker_tiles(ui, &mut modes.checker_tiles);
                    }
                },
            );
            ui.painter().set(
                backdrop_shape,
                egui::Shape::rect_filled(inner.response.rect.expand(3.0), 6.0, backdrop),
            );
        }
    }

    if let Some(speed) = input.zoom_speed_hud {
        // Oberhalb der Material-Leiste, damit sich beides nicht überlagert.
        ui.painter().text(
            pos2(rect.center().x, rect.max.y - 84.0),
            Align2::CENTER_BOTTOM,
            tr().zoom_speed(speed),
            FontId::proportional(14.0),
            text_color,
        );
    }

    help_clicked
}

const SETTINGS_GAP: f32 = 6.0;

/// Kacheln des Checkers je UV-Einheit: Zahl zum Ziehen oder Eintippen, daneben ±1.
fn checker_tiles(ui: &mut egui::Ui, tiles: &mut u32) {
    let (min, max) = (*CHECKER_TILES_RANGE.start(), *CHECKER_TILES_RANGE.end());
    if ui
        .small_button("-")
        .on_hover_text(tr().tiles_fewer)
        .clicked()
    {
        *tiles = tiles.saturating_sub(1);
    }
    ui.add(
        egui::DragValue::new(tiles)
            .range(CHECKER_TILES_RANGE)
            .speed(0.25),
    )
    .on_hover_text(tr().tiles_drag);
    if ui
        .small_button("+")
        .on_hover_text(tr().tiles_more)
        .clicked()
    {
        *tiles += 1;
    }
    *tiles = (*tiles).clamp(min, max);
}

/// Beschriftet die Ecken des Quadrats 0–1 in der UV-Ansicht: Der Ursprung liegt oben
/// links, und das soll man nicht aus dem Handbuch wissen müssen.
fn uv_corner_labels(ui: &egui::Ui, rect: Rect, uv_space: &UvSpace) {
    let size = glam::Vec2::new(rect.width(), rect.height());
    let painter = ui.painter().with_clip_rect(rect);
    let font = FontId::proportional(12.0);
    let color = Color32::from_white_alpha(150);
    for (uv, text, align, offset) in [
        (glam::Vec2::ZERO, "0 , 0", Align2::RIGHT_BOTTOM, -4.0),
        (glam::Vec2::ONE, "1 , 1", Align2::LEFT_TOP, 4.0),
    ] {
        let p = uv_space.view.uv_to_screen(uv, size);
        painter.text(
            rect.min + vec2(p.x + offset, p.y + offset),
            align,
            text,
            font.clone(),
            color,
        );
    }
}

/// Piktogramme der Anzeige-Modi, mit dem Painter gezeichnet — keine Icon-Schrift, kein
/// Bild, damit sie in jeder Auflösung scharf bleiben und zum schlichten Stil passen.
/// Ein Modus-Schalter: die meisten sind an/aus, Wire schaltet dreistufig durch.
enum Toggle<'a> {
    Flag(&'a mut bool),
    Wire(&'a mut WireMode),
}

impl Toggle<'_> {
    fn is_on(&self) -> bool {
        match self {
            Toggle::Flag(on) => **on,
            Toggle::Wire(mode) => mode.is_on(),
        }
    }

    fn cycle(&mut self) {
        match self {
            Toggle::Flag(on) => **on = !**on,
            Toggle::Wire(mode) => **mode = mode.next(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Glyph {
    WirePolygons,
    WireTriangles,
    Normals,
    Checker,
    NormalMap,
    Shadow,
    Occlusion,
    /// Kein Anzeige-Modus: das Plugin-Icon rechts oben (`plugin_ui.rs`).
    Plugin,
    /// Kein Anzeige-Modus: das Zahnrad links daneben (`settings_ui.rs`).
    Gear,
}

pub(super) fn paint_glyph(painter: &egui::Painter, r: Rect, glyph: Glyph, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let c = r.center();
    match glyph {
        Glyph::WirePolygons => {
            // Quad-Gitter: zwei mal zwei Polygone, keine Diagonalen.
            painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment([pos2(c.x, r.min.y), pos2(c.x, r.max.y)], stroke);
            painter.line_segment([pos2(r.min.x, c.y), pos2(r.max.x, c.y)], stroke);
        }
        Glyph::WireTriangles => {
            // Dasselbe Gitter mit Diagonalen: die Triangulierung.
            painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment([pos2(c.x, r.min.y), pos2(c.x, r.max.y)], stroke);
            painter.line_segment([pos2(r.min.x, c.y), pos2(r.max.x, c.y)], stroke);
            let thin = Stroke::new(1.0, color);
            painter.line_segment([pos2(r.min.x, c.y), pos2(c.x, r.min.y)], thin);
            painter.line_segment([pos2(c.x, c.y), pos2(r.max.x, r.min.y)], thin);
            painter.line_segment([pos2(r.min.x, r.max.y), pos2(c.x, c.y)], thin);
            painter.line_segment([pos2(c.x, r.max.y), pos2(r.max.x, c.y)], thin);
        }
        Glyph::Normals => {
            // Fläche mit drei aufgespreizten Normalen.
            let base_y = r.max.y - 2.0;
            painter.line_segment([pos2(r.min.x, base_y), pos2(r.max.x, base_y)], stroke);
            for (i, dx) in [-0.35_f32, 0.0, 0.35].iter().enumerate() {
                let x = c.x + dx * r.width();
                let tip = pos2(x + dx * r.width() * 0.5, r.min.y + 1.0);
                let s = if i == 1 {
                    stroke
                } else {
                    Stroke::new(1.0, color)
                };
                painter.line_segment([pos2(x, base_y), tip], s);
            }
        }
        Glyph::Checker => {
            let cell = vec2(r.width() / 2.0, r.height() / 2.0);
            for (ix, iy) in [(0, 0), (1, 1)] {
                let min = pos2(r.min.x + ix as f32 * cell.x, r.min.y + iy as f32 * cell.y);
                painter.rect_filled(Rect::from_min_size(min, cell), 0.0, color);
            }
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, color), egui::StrokeKind::Inside);
        }
        Glyph::NormalMap => {
            // Kugel mit Glanzlicht: Nur die Normalen zählen.
            let radius = r.height() * 0.5;
            painter.circle_stroke(c, radius, stroke);
            painter.circle_filled(
                c + vec2(-radius * 0.35, -radius * 0.35),
                radius * 0.22,
                color,
            );
        }
        Glyph::Shadow => {
            // Kugel mit Schlagschatten darunter.
            let radius = r.height() * 0.36;
            let center = pos2(c.x, r.min.y + radius);
            painter.circle_filled(center, radius, color);
            let shadow = Rect::from_center_size(
                pos2(c.x + radius * 0.5, r.max.y - 1.5),
                vec2(r.width() * 0.9, 3.0),
            );
            painter.rect_filled(shadow, 1.5, color.gamma_multiply(0.55));
        }
        Glyph::Plugin => {
            // Stecker: zwei Stifte oben, Gehäuse, Kabel nach unten.
            let body = Rect::from_min_max(
                pos2(c.x - r.width() * 0.34, r.min.y + r.height() * 0.32),
                pos2(c.x + r.width() * 0.34, r.min.y + r.height() * 0.72),
            );
            for dx in [-0.17_f32, 0.17] {
                let x = c.x + dx * r.width();
                painter.line_segment([pos2(x, r.min.y), pos2(x, body.min.y)], stroke);
            }
            painter.rect_filled(body, 2.0, color);
            painter.line_segment([pos2(c.x, body.max.y), pos2(c.x, r.max.y)], stroke);
        }
        Glyph::Gear => {
            // Zahnrad: dicker Ring mit freier Nabe, sechs breite Zähne. Bei ~18 px tragen
            // nur kräftige Striche; schmale Zähne verschwimmen zu einem Kreis mit Noppen.
            let outer = r.height() * 0.5;
            painter.circle_stroke(c, outer * 0.47, Stroke::new(outer * 0.3, color));
            let tooth = Stroke::new(outer * 0.36, color);
            for i in 0..6 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_3;
                let dir = vec2(angle.cos(), angle.sin());
                painter.line_segment([c + dir * outer * 0.5, c + dir * outer], tooth);
            }
        }
        Glyph::Occlusion => {
            // Innenecke, in der es dunkel wird: Kontaktverdeckung.
            painter.line_segment([pos2(r.min.x, r.min.y), pos2(r.min.x, r.max.y)], stroke);
            painter.line_segment([pos2(r.min.x, r.max.y), pos2(r.max.x, r.max.y)], stroke);
            for (i, f) in [0.18_f32, 0.36, 0.54].iter().enumerate() {
                let alpha = 1.0 - i as f32 * 0.3;
                let s = Stroke::new(1.0, color.gamma_multiply(alpha));
                let inset = f * r.width();
                painter.line_segment(
                    [
                        pos2(r.min.x + inset, r.min.y + inset * 0.6),
                        pos2(r.min.x + inset, r.max.y - inset),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        pos2(r.min.x + inset, r.max.y - inset),
                        pos2(r.max.x - inset * 0.6, r.max.y - inset),
                    ],
                    s,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gizmo_draws_the_axis_towards_the_viewer_last() {
        // Von vorn: Z zeigt zum Betrachter und liegt über X und Y.
        let front = [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(back_to_front(&front)[2], 2);
        // Von hinten liegt Z zuunterst.
        let back = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]];
        assert_eq!(back_to_front(&back)[0], 2);
    }

    #[test]
    fn gizmo_sits_in_the_corner_unless_the_material_strip_reaches_it() {
        let viewport = Rect::from_min_max(pos2(300.0, 80.0), pos2(1300.0, 880.0));
        let corner = gizmo_center(viewport, None);
        assert_eq!(corner.x, 300.0 + MARGIN + GIZMO_RADIUS);
        assert_eq!(corner.y, 880.0 - MARGIN - GIZMO_RADIUS);

        // Schmale Leiste in der Mitte: kein Grund auszuweichen.
        let narrow = Rect::from_min_max(pos2(700.0, 800.0), pos2(900.0, 870.0));
        assert_eq!(gizmo_center(viewport, Some(narrow)), corner);
        // Die Leiste reicht bis in die Ecke: Das Gizmo steht darüber, an derselben Stelle in x.
        let wide = Rect::from_min_max(pos2(320.0, 740.0), pos2(1280.0, 870.0));
        let above = gizmo_center(viewport, Some(wide));
        assert_eq!(above.x, corner.x);
        assert_eq!(above.y, 740.0 - MARGIN - GIZMO_RADIUS);
    }
}
