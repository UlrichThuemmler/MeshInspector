//! Material-IDs als zentrierte Leiste am unteren Rand des Viewports. Jede Karte zeigt
//! die drei Textur-Slots (Base, Nrm, Msk), nimmt Texturen per Drag & Drop an und
//! bietet für Normal Maps den Umschalter DirectX/OpenGL.
//!
//! Die Karten werden ohne Layout-System direkt positioniert: exakt zentriert, und
//! bei vielen Materialien in mehreren Reihen nach oben wachsend statt zu scrollen.

use std::path::PathBuf;

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Sense};

use crate::i18n::tr;
use crate::scene::MaterialId;
use crate::tab::{PendingDrop, Tab};
use crate::texture::Channel;

const CARD_WIDTH: f32 = 170.0;
const CARD_HEIGHT: f32 = 54.0;
const GAP: f32 = 6.0;
const MARGIN: f32 = 10.0;

/// Zeichnet die Material-Karten über das Viewport-Bild und verarbeitet abgelegte
/// Bilddateien (`image_drops` wird geleert). Gibt die Fläche der Leiste zurück, damit
/// andere Overlays am unteren Rand (Achsen-Gizmo) ihr ausweichen.
pub fn show_overlay(
    ui: &mut egui::Ui,
    viewport: Rect,
    tab: Option<&mut Tab>,
    image_drops: &mut Vec<PathBuf>,
) -> Option<Rect> {
    let Some(tab) = tab else {
        image_drops.clear();
        return None;
    };
    let names: Vec<(MaterialId, String)> = match tab.scene() {
        Some(scene) => scene
            .materials
            .iter()
            .map(|m| (m.id, m.name.clone()))
            .collect(),
        None => Vec::new(),
    };
    let count = names.len();
    if count == 0 {
        image_drops.clear();
        return None;
    }

    let usable_width = (viewport.width() - 2.0 * MARGIN).max(CARD_WIDTH);
    let per_row = (((usable_width + GAP) / (CARD_WIDTH + GAP)).floor() as usize).clamp(1, count);
    let rows = count.div_ceil(per_row);
    let strip_height = rows as f32 * CARD_HEIGHT + (rows as f32 - 1.0) * GAP;
    let strip_top = viewport.max.y - MARGIN - strip_height;

    let dragging_files = ui.input(|i| !i.raw.hovered_files.is_empty());
    let pointer = ui.input(|i| i.pointer.latest_pos());

    // Hintergrund zuerst reservieren, damit er unter den Karten liegt.
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let mut bounds = Rect::NOTHING;
    let mut hovered_card = None;

    for (i, (material, name)) in names.iter().enumerate() {
        let row = i / per_row;
        let col = i % per_row;
        // Die letzte Reihe kann kürzer sein und wird für sich zentriert.
        let in_this_row = if row == rows - 1 {
            count - row * per_row
        } else {
            per_row
        };
        let row_width = in_this_row as f32 * CARD_WIDTH + (in_this_row as f32 - 1.0) * GAP;
        let x = viewport.center().x - row_width * 0.5 + col as f32 * (CARD_WIDTH + GAP);
        let y = strip_top + row as f32 * (CARD_HEIGHT + GAP);
        let rect = Rect::from_min_size(pos2(x, y), vec2(CARD_WIDTH, CARD_HEIGHT));
        bounds = bounds.union(rect);
        if pointer.is_some_and(|p| rect.contains(p)) {
            hovered_card = Some(*material);
        }
        material_card(ui, rect, *material, name, tab, dragging_files);
    }

    let strip = bounds.expand(6.0);
    ui.painter().set(
        backdrop,
        egui::Shape::rect_filled(strip, 8.0, Color32::from_black_alpha(150)),
    );

    // Abgelegte Bilder: eine Datei fragt nach dem Kanal, mehrere werden nach ihrem
    // Namens-Suffix direkt zugewiesen.
    if !image_drops.is_empty() {
        let target = hovered_card.unwrap_or(MaterialId(0));
        if image_drops.len() == 1 {
            let path = image_drops.remove(0);
            tab.pending_drop = Some(PendingDrop {
                material: target,
                channel: Channel::guess_from_path(&path).unwrap_or(Channel::BaseColor),
                normal_directx: true,
                path,
            });
        } else {
            for path in image_drops.drain(..) {
                match Channel::guess_from_path(&path) {
                    Some(channel) => tab.assign_texture(target, channel, path),
                    None => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_default();
                        tab.notices.push(tr().channel_not_recognized(&name));
                    }
                }
            }
        }
    }
    Some(strip)
}

fn material_card(
    ui: &mut egui::Ui,
    rect: Rect,
    material: MaterialId,
    name: &str,
    tab: &mut Tab,
    dragging_files: bool,
) {
    let response = ui.interact(rect, ui.id().with(("material", material)), Sense::hover());
    let visuals = ui.visuals().clone();
    let fill = if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.widgets.inactive.bg_fill
    };
    let strong = visuals.strong_text_color();
    let weak = visuals.weak_text_color();
    let mut stroke = visuals.widgets.inactive.bg_stroke;
    if dragging_files && response.hovered() {
        stroke = egui::Stroke::new(2.0, Color32::from_rgb(0x66, 0xbb, 0xff));
    }

    ui.painter()
        .rect(rect, 6.0, fill, stroke, egui::StrokeKind::Inside);
    ui.painter().text(
        rect.min + vec2(10.0, 10.0),
        Align2::LEFT_TOP,
        name,
        FontId::proportional(14.0),
        strong,
    );
    // Farbchip in der Checker-Farbe dieser Material-ID (dieselbe Formel wie im Shader),
    // damit im UV-Modus klar ist, welche Kacheln zu welchem Material gehören.
    let chip = Rect::from_min_size(rect.right_top() + vec2(-22.0, 10.0), vec2(12.0, 12.0));
    ui.painter()
        .rect_filled(chip, 3.0, checker_color(material.0));

    let Some(slot) = tab.materials.get(material.0 as usize).cloned() else {
        return;
    };

    // Badges: belegt = kräftig, klickbar zum Entfernen.
    let mut x = rect.min.x + 10.0;
    for channel in Channel::ALL {
        let assigned = slot.handle(channel).is_some();
        let color = if assigned { strong } else { weak };
        let galley = ui.painter().layout_no_wrap(
            channel.short().to_owned(),
            FontId::proportional(12.0),
            color,
        );
        let size = galley.size();
        let badge = Rect::from_min_size(pos2(x, rect.max.y - 10.0 - size.y), size);
        let badge_response = ui.interact(
            badge.expand(3.0),
            ui.id().with(("badge", material, channel.short())),
            Sense::click(),
        );
        ui.painter().galley(badge.min, galley, color);
        let tooltip = match slot.slot(channel) {
            Some(texture) => tr().texture_badge(
                channel.label(),
                &texture
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                texture.size[0],
                texture.size[1],
            ),
            None => tr().texture_badge_empty(channel.label()),
        };
        if badge_response.on_hover_text(tooltip).clicked() && assigned {
            tab.remove_texture(material, channel);
        }
        x += size.x + 10.0;
    }

    // DirectX/OpenGL-Umschalter, sobald eine Normal Map liegt.
    if slot.handle(Channel::Normal).is_some() {
        let label = if slot.normal_directx { "DX" } else { "GL" };
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::proportional(12.0),
            Color32::from_rgb(0x66, 0xbb, 0xff),
        );
        let size = galley.size();
        let toggle = Rect::from_min_size(
            pos2(rect.max.x - 10.0 - size.x, rect.max.y - 10.0 - size.y),
            size,
        );
        let toggle_response = ui.interact(
            toggle.expand(4.0),
            ui.id().with(("normal-convention", material)),
            Sense::click(),
        );
        ui.painter()
            .galley(toggle.min, galley, Color32::from_rgb(0x66, 0xbb, 0xff));
        if toggle_response
            .on_hover_text(tr().normal_convention_tooltip)
            .clicked()
        {
            tab.toggle_normal_convention(material);
        }
    }
}

/// Dialog nach einem Drop: Material, Kanal und Normal-Konvention bestätigen.
pub fn show_assign_dialog(ctx: &egui::Context, tab: &mut Tab) {
    if tab.pending_drop.is_none() {
        return;
    }
    let names: Vec<(MaterialId, String)> = tab
        .scene()
        .map(|s| s.materials.iter().map(|m| (m.id, m.name.clone())).collect())
        .unwrap_or_default();
    let Some(pending) = tab.pending_drop.as_mut() else {
        return;
    };
    let file_name = pending
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut decision: Option<bool> = None;
    // Feste Id: Der Titel wechselt mit der Sprache, das Fenster soll dasselbe bleiben.
    egui::Window::new(tr().assign_title)
        .id(egui::Id::new("assign-texture"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.strong(&file_name);
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label(tr().material_label);
                let current = names
                    .iter()
                    .find(|(id, _)| *id == pending.material)
                    .map(|(_, n)| n.as_str())
                    .unwrap_or("?");
                egui::ComboBox::from_id_salt("assign-material")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for (id, name) in &names {
                            ui.selectable_value(&mut pending.material, *id, name);
                        }
                    });
            });

            ui.horizontal(|ui| {
                for channel in Channel::ALL {
                    ui.selectable_value(&mut pending.channel, channel, channel.label());
                }
            });
            if pending.channel == Channel::Normal {
                ui.checkbox(&mut pending.normal_directx, tr().directx_convention);
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(tr().assign).clicked() {
                    decision = Some(true);
                }
                if ui.button(tr().cancel).clicked() {
                    decision = Some(false);
                }
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                decision = Some(true);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                decision = Some(false);
            }
        });

    match decision {
        Some(true) => {
            let pending = tab.pending_drop.take().expect("gerade noch vorhanden");
            if let Some(slot) = tab.materials.get_mut(pending.material.0 as usize) {
                if pending.channel == Channel::Normal {
                    slot.normal_directx = pending.normal_directx;
                    tab.materials_version += 1;
                }
            }
            tab.assign_texture(pending.material, pending.channel, pending.path);
        }
        Some(false) => tab.pending_drop = None,
        None => {}
    }
}

/// Checker-Farbe einer Material-ID — muss `material_color` in `pbr.wgsl` entsprechen:
/// goldener Schnitt auf dem Farbkreis, Sättigung 0,6, Helligkeit 0,95.
fn checker_color(material: u32) -> Color32 {
    let hue = (material as f32 * 0.618_034 + 0.1).fract();
    let (s, v) = (0.6f32, 0.95f32);
    let h6 = hue * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((h6 % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h6 as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_srgb = |f: f32| ((f + m).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
    Color32::from_rgb(to_srgb(r), to_srgb(g), to_srgb(b))
}
