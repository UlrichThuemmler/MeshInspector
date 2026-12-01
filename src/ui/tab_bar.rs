//! Tab-Leiste: eine geladene Datei pro Tab. Schließen per mittlerer Maustaste
//! oder Ctrl+W (behandelt in app.rs). Kein Schließen-Kreuz: die Tabs sind groß,
//! damit man sie sicher trifft, und ein Kreuz wäre nur ein weiteres Ziel zum Verklicken.

use crate::tab::{LoadState, Tab};

pub enum TabAction {
    Select(usize),
    Close(usize),
}

const TAB_MIN_WIDTH: f32 = 140.0;
const TAB_HEIGHT: f32 = 32.0;

pub fn show(ui: &mut egui::Ui, tabs: &[Tab], active: usize) -> Option<TabAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding = egui::vec2(16.0, 8.0);

        for (index, tab) in tabs.iter().enumerate() {
            let is_active = index == active;

            let label = match &tab.state {
                LoadState::Loading { .. } => format!("⏳ {}", tab.title),
                LoadState::Failed(_) => format!("⚠ {}", tab.title),
                LoadState::Ready(_) => tab.title.clone(),
            };

            let mut response = ui.add(
                egui::Button::selectable(is_active, label)
                    .min_size(egui::vec2(TAB_MIN_WIDTH, TAB_HEIGHT)),
            );
            if let Some(path) = &tab.path {
                response = response.on_hover_text(path.display().to_string());
            }
            if response.clicked() {
                action = Some(TabAction::Select(index));
            }
            if response.middle_clicked() {
                action = Some(TabAction::Close(index));
            }
        }

        if tabs.is_empty() {
            ui.weak(crate::i18n::tr().no_file_loaded);
        }
    });

    action
}
