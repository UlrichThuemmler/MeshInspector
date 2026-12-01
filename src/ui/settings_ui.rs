//! Zahnrad rechts oben im Viewport, direkt links neben dem Plugin-Icon, und das
//! Einstellungs-Popup darunter: Sprache, Anzeige und HDRI.
//!
//! Das Popup öffnet ohne jede Arbeit — kein Datei-Zugriff, kein Scan; was ein Abschnitt
//! an Daten braucht, besorgt er sich selbst nebenläufig. Gespeichert wird nur nach einer
//! Änderung und nie auf dem Main-Thread (`Settings::save_in_background`).

use egui::{pos2, vec2, Align2, Color32, Rect, Sense};

use crate::i18n::{self, tr, Language};
use crate::render::environment::{EnvironmentSource, EnvironmentStatus};
use crate::settings::{Settings, DEFAULT_WIRE_COLOR, FOV_RANGE, NORMAL_LENGTH_RANGE};

use super::hdri_picker::{self, HdriPicker};

use super::plugin_ui::{icon_rect, GAP, ICON_WIDTH};
use super::viewport_overlay::{paint_glyph, Glyph};

/// Zwei Spalten HDRI-Thumbnails (je 160 pt) samt Abstand; die Anzeige-Regler passen hinein.
const POPUP_WIDTH: f32 = 2.0 * crate::hdri::THUMB_WIDTH as f32 + 8.0;
/// Höhe über der Thumbnail-Liste (Überschrift, Sprache, Anzeige, Ordnerzeile) und unter
/// dem Popup (Material-Leiste, soll frei bleiben). Was übrig ist, bekommt die Liste; sie
/// rollt, statt das Popup über den Viewport hinaus wachsen zu lassen.
const POPUP_RESERVED_HEIGHT: f32 = 330.0;

/// Was die HDRI-Auswahl im Popup braucht: ihren Zustand und den des Renderers.
pub struct EnvironmentPicker<'a> {
    pub picker: &'a mut HdriPicker,
    pub status: &'a EnvironmentStatus,
}

/// Was die Rechts-oben-Kette in `app.rs` vom Zahnrad wissen muss.
pub struct SettingsOverlay {
    /// Linke Kante des Zahnrads samt Hintergrund; links davon zeigt `plugin_ui` laufende
    /// Plugin-Jobs.
    pub left: f32,
    /// Unterkante des Zahnrads bzw. des offenen Popups samt Abstand: Meldungen beginnen
    /// frühestens hier.
    pub bottom: f32,
    /// Das Popup wurde in diesem Frame per Klick geöffnet; `app.rs` schließt dann die
    /// Plugin-Liste, damit nie zwei Popups übereinanderliegen.
    pub opened: bool,
    /// In der HDRI-Auswahl angeklickt; `app.rs` reicht sie an den Renderer weiter.
    /// `settings.hdri` ist dann schon gesetzt und wird gespeichert.
    pub environment: Option<EnvironmentSource>,
}

/// Zeichnet das Zahnrad und, solange `open` gilt, das Popup. Ein Klick auf das Zahnrad
/// schaltet um; Escape schließt es (`app.rs`, `handle_global_input`).
pub fn overlay(
    ui: &mut egui::Ui,
    viewport: Rect,
    open: &mut bool,
    settings: &mut Settings,
    saved: &mut Settings,
    environment: EnvironmentPicker<'_>,
) -> SettingsOverlay {
    let t = tr();
    let plugin_icon = icon_rect(viewport);
    // Gleich groß wie das Plugin-Icon; zwischen den beiden Hintergründen (je 3 px Rand)
    // liegt derselbe Abstand wie überall rechts oben.
    let icon = plugin_icon.translate(vec2(-(ICON_WIDTH + 6.0 + GAP), 0.0));
    ui.painter()
        .rect_filled(icon.expand(3.0), 6.0, Color32::from_black_alpha(140));

    let response = ui.interact(icon, ui.id().with("settings"), Sense::click());
    let visuals = ui.style().interact_selectable(&response, *open);
    let fill = if *open {
        visuals.bg_fill
    } else if response.hovered() {
        visuals.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(icon, 4.0, fill);
    let color = if *open {
        visuals.fg_stroke.color
    } else {
        Color32::from_white_alpha(170)
    };
    // Quadratisches Feld in der Mitte: Das Zahnrad ist rund, das Icon-Feld breiter als hoch.
    let glyph = Rect::from_center_size(
        icon.center(),
        vec2(icon.height() - 8.0, icon.height() - 8.0),
    );
    paint_glyph(ui.painter(), glyph, Glyph::Gear, color);

    let mut opened = false;
    if response.on_hover_text(t.settings_tooltip).clicked() {
        *open = !*open;
        opened = *open;
    }

    let mut bottom = icon.max.y + 3.0 + GAP;
    let mut picked = None;
    if *open {
        let anchor = pos2(plugin_icon.max.x + 3.0, icon.max.y + 3.0 + GAP);
        let list_height = (viewport.max.y - anchor.y - POPUP_RESERVED_HEIGHT).max(140.0);
        let (rect, environment) = popup(ui, anchor, settings, environment, list_height);
        bottom = rect.max.y + GAP;
        picked = environment;
    }

    // Gespeichert wird, sobald die Maus losgelassen ist: Ein Farbwähler ändert die Farbe
    // in jedem Frame des Ziehens, geschrieben wird erst das Ergebnis. Auch eine Änderung,
    // bei der das Popup inzwischen zu ist, kommt so noch auf die Platte.
    if *settings != *saved && !ui.input(|i| i.pointer.any_down()) {
        settings.save_in_background();
        *saved = settings.clone();
    }

    SettingsOverlay {
        left: icon.min.x - 3.0,
        bottom,
        opened,
        environment: picked,
    }
}

/// Das Popup, rechtsbündig unter den Icons wie die Plugin-Liste. Gibt sein Rechteck zurück
/// und die angeklickte Umgebung.
fn popup(
    ui: &mut egui::Ui,
    anchor: egui::Pos2,
    settings: &mut Settings,
    environment: EnvironmentPicker<'_>,
    list_height: f32,
) -> (Rect, Option<EnvironmentSource>) {
    let mut picked = None;
    let area = egui::Area::new(egui::Id::new("settings_popup"))
        .order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(anchor)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(POPUP_WIDTH);
                ui.strong(tr().settings_heading);
                ui.separator();

                ui.label(tr().language_heading);
                ui.horizontal(|ui| {
                    for language in Language::ALL {
                        // Jede Sprache in ihr selbst beschriftet, damit man sie auch findet,
                        // wenn man die eingestellte nicht lesen kann.
                        let selected = settings.language == language;
                        if ui.radio(selected, language.native_name()).clicked() && !selected {
                            settings.language = language;
                            // Wirkt ab sofort, auch auf den Rest dieses Frames.
                            i18n::set_language(language);
                        }
                    }
                });

                ui.add_space(8.0);
                display_section(ui, settings);

                ui.add_space(8.0);
                ui.label(tr().environment_heading);
                // Gespeichert wird in `overlay` jede Änderung an `settings`.
                picked = environment_section(ui, settings, environment, list_height);
            });
        });
    (area.response.rect, picked)
}

/// Abschnitt „Display" / „Anzeige": Drahtgitterfarbe, Sichtfeld, Länge der
/// Normalen. Alles ändert nur `settings`; was davon wann wirkt, entscheidet `app.rs`
/// (alles sofort, auch beim Ziehen; gespeichert wird beim Loslassen).
fn display_section(ui: &mut egui::Ui, settings: &mut Settings) {
    let t = tr();
    ui.label(t.display_heading);
    egui::Grid::new("settings_display")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label(t.wire_color_heading);
            wire_color(ui, &mut settings.wire_color);
            ui.end_row();

            ui.spacing_mut().slider_width = 110.0;
            ui.label(t.fov_label).on_hover_text(t.fov_tooltip);
            ui.add(
                egui::Slider::new(&mut settings.fov, FOV_RANGE)
                    .suffix("°")
                    .fixed_decimals(0)
                    .step_by(1.0),
            )
            .on_hover_text(t.fov_tooltip);
            ui.end_row();

            ui.label(t.normal_length_label)
                .on_hover_text(t.normal_length_tooltip);
            ui.add(
                egui::Slider::new(&mut settings.normal_length, NORMAL_LENGTH_RANGE)
                    .logarithmic(true)
                    .prefix("× ")
                    .max_decimals(2),
            )
            .on_hover_text(t.normal_length_tooltip);
            ui.end_row();
        });
}

/// Farbwähler für die Kanten von Show Wire, mit Deckkraft, und „Zurücksetzen". Die Farbe
/// wirkt sofort: `app.rs` reicht sie jedes Bild an den Renderer weiter.
fn wire_color(ui: &mut egui::Ui, color: &mut [u8; 4]) {
    ui.horizontal(|ui| {
        let [r, g, b, a] = *color;
        let mut picked = Color32::from_rgba_unmultiplied(r, g, b, a);
        let response = egui::color_picker::color_edit_button_srgba(
            ui,
            &mut picked,
            egui::color_picker::Alpha::OnlyBlend,
        )
        .on_hover_text(tr().wire_color_tooltip);
        // Nur bei echter Änderung zurückschreiben: Color32 ist vormultipliziert, der Weg
        // hin und zurück wäre bei halber Deckkraft nicht verlustfrei.
        if response.changed() {
            *color = picked.to_srgba_unmultiplied();
        }
        let is_default = *color == DEFAULT_WIRE_COLOR;
        if ui
            .add_enabled(!is_default, egui::Button::new(tr().reset))
            .on_hover_text(tr().wire_color_reset_tooltip)
            .clicked()
        {
            *color = DEFAULT_WIRE_COLOR;
        }
    });
}

/// HDRI-Auswahl: Thumbnails des Ordners `hdri`, ein Klick setzt `settings.hdri`
/// (`None` = eingebautes Studio) und gibt die neue Umgebung zurück. Ordner und Thumbnails
/// liest die Auswahl beim ersten Zeichnen nebenläufig.
fn environment_section(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    environment: EnvironmentPicker<'_>,
    list_height: f32,
) -> Option<EnvironmentSource> {
    let picked = hdri_picker::show(ui, environment.picker, environment.status, list_height)?;
    settings.hdri = picked.to_setting();
    Some(picked)
}
