//! Oberfläche des Plugin-Systems: das Stecker-Icon rechts oben im Viewport, die Liste
//! der verfügbaren Plugins darunter, die Varianten-Leiste unter den Modi-Icons (samt
//! dem Reiter „UV-Space") und das Panel des geöffneten Plugins in der rechten Seitenleiste.
//!
//! Nichts hiervon liest Dateien oder lädt Code — das macht `PluginHost` in
//! Hintergrund-Threads, ausgelöst durch die Klicks, die hier ankommen.

use egui::{pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, Sense};

use crate::i18n::tr;
use crate::plugin::manifest::PluginInfo;
use crate::plugin::{Listing, PluginHost};
use crate::tab::Tab;

use super::viewport_overlay::{paint_glyph, Glyph, BUTTON_HEIGHT, MARGIN};

pub(super) const ICON_WIDTH: f32 = 34.0;
const LIST_WIDTH: f32 = 340.0;
/// Abstand zwischen den Elementen rechts oben (Icons, Popups, Meldungen).
pub(super) const GAP: f32 = 6.0;

/// Lage des Plugin-Icons: ganz rechts oben im Viewport. Das Zahnrad (`settings_ui`)
/// richtet sich danach aus.
pub(super) fn icon_rect(viewport: Rect) -> Rect {
    Rect::from_min_size(
        pos2(
            viewport.max.x - MARGIN - 3.0 - ICON_WIDTH,
            viewport.min.y + MARGIN,
        ),
        vec2(ICON_WIDTH, BUTTON_HEIGHT),
    )
}

/// Zeichnet Icon, laufende Hintergrund-Jobs und (wenn offen) die Plugin-Liste.
/// `jobs_right` ist die rechte Kante für die Job-Anzeige — die linke Kante des Zahnrads
/// samt Hintergrund. Gibt die Oberkante zurück, ab der rechts oben Platz für Meldungen
/// ist — unter dem Icon bzw. unter der Liste, damit sich beides nie überdeckt.
pub fn overlay(
    ui: &mut egui::Ui,
    viewport: Rect,
    jobs_right: f32,
    host: &mut PluginHost,
    tab: Option<&Tab>,
) -> f32 {
    let backdrop = Color32::from_black_alpha(140);
    let icon = icon_rect(viewport);
    ui.painter().rect_filled(icon.expand(3.0), 6.0, backdrop);

    let response = ui.interact(icon, ui.id().with("plugins"), Sense::click());
    let active = host.list_open() || host.panel_title().is_some();
    let visuals = ui.style().interact_selectable(&response, active);
    let fill = if active {
        visuals.bg_fill
    } else if response.hovered() {
        visuals.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(icon, 4.0, fill);
    let color = if active {
        visuals.fg_stroke.color
    } else {
        Color32::from_white_alpha(170)
    };
    paint_glyph(
        ui.painter(),
        icon.shrink2(vec2(9.0, 6.0)),
        Glyph::Plugin,
        color,
    );
    if response.on_hover_text(tr().plugins_tooltip).clicked() {
        host.toggle_list();
    }

    background_jobs(ui, icon, jobs_right, host);

    let mut notices_top = icon.max.y + 3.0 + GAP;
    if host.list_open() {
        let (list_rect, start) = list(ui, icon, host);
        notices_top = list_rect.max.y + GAP;
        if let Some(info) = start {
            host.start(&info, tab);
        }
    }
    notices_top
}

/// Jobs von Plugins ohne offenes Panel: Name und Fortschritt links neben den Icons
/// (rechte Kante `right`). Ein Klick bricht ab — ein Skript ohne Panel hätte sonst
/// keinen Abbruch-Knopf.
fn background_jobs(ui: &mut egui::Ui, icon: Rect, right: f32, host: &PluginHost) {
    let jobs = host.background_jobs();
    let Some(first) = jobs.first() else {
        return;
    };
    let mut text = format!("{} · {:.0} %", first.plugin, first.fraction * 100.0);
    if !first.text.is_empty() {
        text = format!("{text} · {}", first.text);
    }
    if jobs.len() > 1 {
        text = format!("{text}  (+{})", jobs.len() - 1);
    }
    let galley = ui.painter().layout_no_wrap(
        text,
        FontId::proportional(13.0),
        Color32::from_white_alpha(220),
    );
    let padding = vec2(8.0, 0.0);
    let size = vec2(galley.size().x + 2.0 * padding.x, BUTTON_HEIGHT);
    let rect = Rect::from_min_size(pos2(right - GAP - size.x, icon.min.y), size);
    ui.painter().rect_filled(
        rect.expand2(vec2(0.0, 3.0)),
        6.0,
        Color32::from_black_alpha(140),
    );
    ui.painter().galley(
        pos2(
            rect.min.x + padding.x,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        Color32::WHITE,
    );
    let response = ui.interact(rect, ui.id().with("plugin_jobs"), Sense::click());
    if response.on_hover_text(tr().jobs_cancel_tooltip).clicked() {
        host.cancel_background_jobs();
    }
}

/// Die Plugin-Liste als Popup unter dem Icon. Gibt ihr Rechteck zurück und den
/// Eintrag, den der Nutzer gestartet hat.
fn list(ui: &mut egui::Ui, icon: Rect, host: &PluginHost) -> (Rect, Option<PluginInfo>) {
    let mut start = None;
    let area = egui::Area::new(egui::Id::new("plugin_list"))
        .order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(pos2(icon.max.x + 3.0, icon.max.y + 3.0 + GAP))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(LIST_WIDTH);
                ui.strong(tr().plugins_heading);
                ui.separator();
                match host.listing() {
                    Listing::Scanning => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak(tr().reading_folder);
                        });
                    }
                    Listing::Ready(result) if !result.exists => {
                        ui.label(tr().no_plugin_folder);
                        ui.weak(tr().plugin_folder_hint(&result.dir.display().to_string()));
                    }
                    Listing::Ready(result) if result.plugins.is_empty() => {
                        ui.label(tr().no_plugins_found);
                        ui.weak(tr().plugins_expected_in(&result.dir.display().to_string()));
                    }
                    Listing::Ready(result) => {
                        for info in &result.plugins {
                            if entry(ui, host, info) {
                                start = Some(info.clone());
                            }
                            ui.separator();
                        }
                        ui.weak(egui::RichText::new(result.dir.display().to_string()).size(11.0));
                    }
                }
            });
        });
    (area.response.rect, start)
}

/// Ein Listeneintrag: Name, Art, Start-Knopf, darunter die Beschreibung.
/// Gibt `true` zurück, wenn der Eintrag gestartet wurde.
fn entry(ui: &mut egui::Ui, host: &PluginHost, info: &PluginInfo) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.strong(info.name.get());
        ui.weak(info.kind.label());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let loading = host.is_loading(info);
            let label = if loading {
                tr().plugin_loading
            } else if host.is_loaded(info) {
                tr().plugin_open
            } else {
                tr().plugin_start
            };
            let button = ui
                .add_enabled(!loading, egui::Button::new(label))
                .on_hover_text(tr().plugin_start_tooltip);
            clicked = button.clicked();
        });
    });
    match &info.problem {
        Some(problem) => {
            ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {problem}"));
        }
        None if !info.description.get().is_empty() => {
            ui.label(info.description.get());
        }
        None => {}
    }
    clicked
}

/// Beschriftung des Reiters, der statt der Szene ihre UV-Fläche zeigt.
pub const UV_SPACE_LABEL: &str = "UV-Space";

/// Ein Reiter der Varianten-Leiste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarEntry {
    /// Index in `Tab::variants`.
    Variant(usize),
    /// Keine Variante, sondern eine andere Darstellung der gewählten: ihre UV-Fläche.
    UvSpace,
}

/// Reiter der Leiste in Anzeigereihenfolge. Die Varianten bleiben in ihrer Reihenfolge;
/// „UV-Space" steht vor der ersten reduzierten Fassung (Name beginnt mit „Lowpoly" oder
/// „LOD"), sonst am Ende — also `Original`, `UV`, `UV-Space`, `Lowpoly`. Ohne weitere
/// Variante und ohne UVs gibt es keine Leiste.
pub fn bar_entries(variant_names: &[&str], uv_space: bool) -> Vec<BarEntry> {
    if variant_names.is_empty() || (variant_names.len() < 2 && !uv_space) {
        return Vec::new();
    }
    let mut entries: Vec<BarEntry> = (0..variant_names.len()).map(BarEntry::Variant).collect();
    if uv_space {
        let reduced = |name: &str| {
            let name = name.to_lowercase();
            name.starts_with("lowpoly") || name.starts_with("lod")
        };
        // Das Original (`[0]`) ist nie eine reduzierte Fassung, egal wie die Datei heißt.
        let position = variant_names
            .iter()
            .skip(1)
            .position(|name| reduced(name))
            .map_or(entries.len(), |p| p + 1);
        entries.insert(position, BarEntry::UvSpace);
    }
    entries
}

/// Varianten-Leiste mittig unter den Modi-Icons. Erscheint, sobald ein Plugin neben dem
/// Original eine weitere Fassung der Szene erzeugt hat **oder** eine Fassung UVs hat —
/// dann mit dem Reiter „UV-Space". Gibt ihre Unterkante zurück: In einem schmalen
/// Viewport reicht sie bis unter die Meldungen, die deshalb erst darunter beginnen dürfen.
///
/// Ein Klick auf eine Variante wechselt die Szene und lässt die Darstellung (3D oder
/// UV-Space), wie sie ist; ein Klick auf „UV-Space" schaltet zwischen beiden um. Die
/// gewählte Variante bleibt in beiden Darstellungen markiert.
pub fn variant_bar(ui: &mut egui::Ui, viewport: Rect, tab: &mut Tab) -> Option<f32> {
    // `has_uvs` ist beim Erzeugen der Szene bestimmt; hier wird nur das Flag gelesen.
    let any_uvs = tab.variants.iter().any(|v| v.scene.has_uvs);
    let active_has_uvs = tab.scene().is_some_and(|scene| scene.has_uvs);
    let names: Vec<&str> = tab.variants.iter().map(|v| v.name.as_str()).collect();
    let entries = bar_entries(&names, any_uvs);
    if entries.is_empty() {
        return None;
    }
    let font = FontId::proportional(13.0);
    let padding = 10.0;
    let gap = 4.0;
    let text_color = Color32::from_white_alpha(220);
    let galleys: Vec<_> = entries
        .iter()
        .map(|entry| {
            let (label, color) = match entry {
                BarEntry::Variant(i) => (names[*i], text_color),
                BarEntry::UvSpace if active_has_uvs => (UV_SPACE_LABEL, text_color),
                BarEntry::UvSpace => (UV_SPACE_LABEL, Color32::from_white_alpha(90)),
            };
            ui.painter()
                .layout_no_wrap(label.to_owned(), font.clone(), color)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * padding).collect();
    let total: f32 = widths.iter().sum::<f32>() + gap * (widths.len() as f32 - 1.0);
    let top = viewport.min.y + MARGIN + BUTTON_HEIGHT + 3.0 + GAP + 3.0;
    let mut x = viewport.center().x - total * 0.5;
    let bar = Rect::from_min_size(pos2(x, top), vec2(total, BUTTON_HEIGHT));
    ui.painter()
        .rect_filled(bar.expand(3.0), 6.0, Color32::from_black_alpha(140));

    let uv_space_active = tab.uv_space_active();
    let active_variant = tab.active_variant;
    let mut clicked = None;
    for ((galley, width), entry) in galleys.into_iter().zip(widths).zip(&entries) {
        let r = Rect::from_min_size(pos2(x, top), vec2(width, BUTTON_HEIGHT));
        x += width + gap;
        let (id, selected, enabled, tooltip) = match entry {
            BarEntry::Variant(i) => (
                ui.id().with(("variant", *i)),
                *i == active_variant,
                true,
                tr().variant_tooltip,
            ),
            BarEntry::UvSpace => (
                ui.id().with("uv_space"),
                uv_space_active,
                active_has_uvs,
                if active_has_uvs {
                    tr().uv_space_tooltip
                } else {
                    tr().uv_space_no_uvs
                },
            ),
        };
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(r, id, sense);
        let visuals = ui.style().interact_selectable(&response, selected);
        let fill = if selected {
            visuals.bg_fill
        } else if response.hovered() && enabled {
            visuals.weak_bg_fill
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(r, 4.0, fill);
        ui.painter().galley(
            pos2(r.min.x + padding, r.center().y - galley.size().y * 0.5),
            galley,
            Color32::WHITE,
        );
        if response.on_hover_text(tooltip).clicked() {
            clicked = Some(*entry);
        }
    }
    drop(names);
    match clicked {
        Some(BarEntry::Variant(index)) => {
            tab.set_active_variant(index);
        }
        Some(BarEntry::UvSpace) => tab.uv_space.open = !tab.uv_space.open,
        None => {}
    }
    Some(bar.max.y + 3.0 + GAP)
}

/// Rechte Seitenleiste mit dem Panel des geöffneten Plugins. Ohne offenes Plugin gibt
/// es die Leiste nicht, der Viewport behält die ganze Breite.
pub fn side_panel(ui: &mut egui::Ui, host: &mut PluginHost, tab: Option<&mut Tab>) {
    let Some(title) = host.panel_title().map(str::to_owned) else {
        return;
    };
    egui::Panel::right("plugin_panel")
        .default_size(300.0)
        .min_size(220.0)
        .show(ui, |ui| {
            ui.add_space(4.0);
            let mut close = false;
            ui.horizontal(|ui| {
                ui.heading(&title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui
                        .button(tr().close)
                        .on_hover_text(tr().close_panel_tooltip)
                        .clicked();
                });
            });
            ui.separator();

            // Solange der Job läuft, wird `ui` des Plugins nicht aufgerufen (ABI-Vertrag:
            // nie gleichzeitig mit `run`). Fortschritt und Abbruch zeichnet der Host.
            match host.panel_job() {
                Some(job) => {
                    ui.label(if job.text.is_empty() {
                        tr().working
                    } else {
                        job.text.as_str()
                    });
                    ui.add(egui::ProgressBar::new(job.fraction).show_percentage());
                    ui.add_space(4.0);
                    if ui.button(tr().cancel).clicked() {
                        host.cancel_panel_job();
                    }
                }
                None => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Platz für den Rollbalken: Rechtsbündige Werte (`stat`)
                            // lägen sonst unter ihm.
                            egui::Frame::NONE
                                .inner_margin(egui::Margin {
                                    right: 12,
                                    ..egui::Margin::ZERO
                                })
                                .show(ui, |ui| host.panel_ui(ui, tab));
                        });
                }
            }
            if close {
                host.close_panel();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use BarEntry::{UvSpace, Variant};

    #[test]
    fn uv_space_sits_before_the_lowpoly_variant() {
        assert_eq!(
            bar_entries(&["Original", "UV", "Lowpoly"], true),
            [Variant(0), Variant(1), UvSpace, Variant(2)]
        );
        // Auch, wenn das Lowpoly vor der UV-Variante entstanden ist, und für LOD-Stufen.
        assert_eq!(
            bar_entries(&["Original", "Lowpoly", "UV"], true),
            [Variant(0), UvSpace, Variant(1), Variant(2)]
        );
        assert_eq!(
            bar_entries(&["Original", "LOD1", "LOD2"], true),
            [Variant(0), UvSpace, Variant(1), Variant(2)]
        );
    }

    #[test]
    fn uv_space_is_last_without_a_reduced_variant() {
        assert_eq!(bar_entries(&["Original"], true), [Variant(0), UvSpace]);
        assert_eq!(
            bar_entries(&["Original", "UV"], true),
            [Variant(0), Variant(1), UvSpace]
        );
        // Eine Datei namens „Lowpoly…" bleibt das Original und steht vorn.
        assert_eq!(bar_entries(&["Lowpoly"], true), [Variant(0), UvSpace]);
    }

    #[test]
    fn no_bar_without_variants_and_without_uvs() {
        assert!(bar_entries(&[], true).is_empty());
        assert!(bar_entries(&["Original"], false).is_empty());
        // Varianten ohne UVs: Leiste wie bisher, ohne den Reiter.
        assert_eq!(
            bar_entries(&["Original", "Lowpoly"], false),
            [Variant(0), Variant(1)]
        );
    }
}
