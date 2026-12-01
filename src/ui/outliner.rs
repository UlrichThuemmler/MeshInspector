//! Outliner: alle Meshes der Szene mit Tris-Count, Suche und Sortierung.
//! Klick auf einen Namen selektiert das Mesh, synchron mit dem Viewport; eine
//! Selektion aus dem Viewport scrollt die Liste zum passenden Eintrag. Ctrl+Klick
//! schaltet einzelne Meshes um, Shift+Klick selektiert den Bereich ab dem zuletzt
//! angeklickten Eintrag — in der Reihenfolge, die gerade angezeigt wird. Versteckte
//! Meshes bleiben stehen, grau wie die Tris-Zahl.
//!
//! Zwei Spalten: Name links, Tris in einer festen Spalte rechts mit linksbündigen
//! Zahlen unter dem Spaltenkopf, damit sich die Tris-Werte untereinander vergleichen lassen.

use crate::i18n::tr;
use crate::scene::{Mesh, MeshId};
use crate::tab::Tab;

use super::format_count;

/// Breite der Tris-Spalte in Punkten.
const TRIS_COLUMN: f32 = 84.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
    NameAsc,
    NameDesc,
    TrisAsc,
    TrisDesc,
}

pub struct OutlinerState {
    pub search: String,
    pub sort: SortMode,
    /// Selektion (das zuletzt angeklickte Mesh), zu der die Liste zuletzt gescrollt hat. Ändert sie sich von außen
    /// (Klick im Viewport), wird der neue Eintrag ins Bild geholt.
    synced_selection: Option<MeshId>,
}

impl Default for OutlinerState {
    fn default() -> Self {
        Self {
            search: String::new(),
            sort: SortMode::NameAsc,
            synced_selection: None,
        }
    }
}

pub fn show(ui: &mut egui::Ui, state: &mut OutlinerState, tab: Option<&mut Tab>) {
    ui.add_space(4.0);
    ui.add(
        egui::TextEdit::singleline(&mut state.search)
            .hint_text(tr().search_hint)
            .desired_width(f32::INFINITY),
    );

    ui.horizontal(|ui| {
        let row_width = ui.available_width();
        let t = tr();
        let name = sort_button(
            ui,
            state,
            SortMode::NameAsc,
            SortMode::NameDesc,
            t.column_name,
        );
        pad_to_column(ui, row_width, name.rect.width());
        sort_button(
            ui,
            state,
            SortMode::TrisAsc,
            SortMode::TrisDesc,
            t.column_tris,
        );
    });
    ui.separator();

    let Some(tab) = tab else {
        ui.weak(tr().no_file_loaded);
        return;
    };
    let Some(scene) = tab.scene() else {
        ui.weak(tr().scene_loading);
        return;
    };

    let needle = state.search.to_lowercase();
    let mut visible: Vec<&Mesh> = scene
        .meshes
        .iter()
        .filter(|m| needle.is_empty() || m.name.to_lowercase().contains(&needle))
        .collect();
    sort_meshes(&mut visible, state.sort);

    let primary = tab.selection.primary();
    let scroll_to_selection = primary != state.synced_selection;
    // Klick samt Modifikatoren; angewendet wird nach der Liste, weil sie `tab` liest.
    let mut clicked = None;

    // Füllt die restliche Panelhöhe und scrollt, sobald die Liste länger wird.
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for mesh in &visible {
                let selected = tab.selection.contains(mesh.id);
                let hovered = tab.hovered == Some(mesh.id);
                ui.horizontal(|ui| {
                    let row_width = ui.available_width();
                    let text = if tab.is_hidden(mesh.id) {
                        // Dieselbe Farbe wie `ui.weak` der Tris-Spalte.
                        egui::RichText::new(&mesh.name).color(ui.visuals().weak_text_color())
                    } else if hovered && !selected {
                        egui::RichText::new(&mesh.name).color(ui.visuals().strong_text_color())
                    } else {
                        egui::RichText::new(&mesh.name)
                    };
                    let label = ui.selectable_label(selected, text);
                    if label.clicked() {
                        clicked = Some((mesh.id, ui.input(|i| i.modifiers)));
                    }
                    if primary == Some(mesh.id) && scroll_to_selection {
                        label.scroll_to_me(Some(egui::Align::Center));
                    }
                    pad_to_column(ui, row_width, label.rect.width());
                    ui.weak(format_count(mesh.tri_count() as u64));
                });
            }

            if visible.is_empty() {
                ui.weak(tr().no_matches);
            }
        });

    if let Some((id, modifiers)) = clicked {
        if modifiers.shift {
            let order: Vec<MeshId> = visible.iter().map(|m| m.id).collect();
            tab.selection.select_range(&order, id, modifiers.command);
        } else if modifiers.command {
            tab.selection.toggle(id);
        } else {
            tab.selection.click(id);
        }
    }
    state.synced_selection = tab.selection.primary();
}

/// Schiebt den Cursor an den Anfang der Tris-Spalte.
fn pad_to_column(ui: &mut egui::Ui, row_width: f32, used: f32) {
    let spacing = ui.spacing().item_spacing.x;
    let gap = row_width - TRIS_COLUMN - used - spacing;
    if gap > 0.0 {
        ui.add_space(gap);
    }
}

fn sort_button(
    ui: &mut egui::Ui,
    state: &mut OutlinerState,
    asc: SortMode,
    desc: SortMode,
    label: &str,
) -> egui::Response {
    let arrow = if state.sort == asc {
        " ⏶"
    } else if state.sort == desc {
        " ⏷"
    } else {
        ""
    };
    let active = state.sort == asc || state.sort == desc;
    let response = ui.selectable_label(active, format!("{label}{arrow}"));
    if response.clicked() {
        state.sort = if state.sort == asc { desc } else { asc };
    }
    response
}

fn sort_meshes(meshes: &mut [&Mesh], mode: SortMode) {
    match mode {
        SortMode::NameAsc => meshes.sort_by(|a, b| a.name.cmp(&b.name)),
        SortMode::NameDesc => meshes.sort_by(|a, b| b.name.cmp(&a.name)),
        SortMode::TrisAsc => meshes.sort_by_key(|m| m.tri_count()),
        SortMode::TrisDesc => meshes.sort_by_key(|m| std::cmp::Reverse(m.tri_count())),
    }
}
