//! Kurzlebige Meldungen rechts oben im Viewport, unter dem Plugin-Icon bzw. unter der
//! geöffneten Plugin-Liste (unten liegt die Material-Leiste): nicht unterstützte Dateien, Texturen,
//! die sich nicht laden lassen, GPU-Fehler. Kein Dialog, kein Klick nötig — die Meldung
//! erscheint, bleibt ein paar Sekunden lesbar und verschwindet. Was im Log steht, soll
//! der Nutzer auch sehen, sonst wirkt ein fehlgeschlagener Drop wie ein Nichts.

use egui::{pos2, vec2, Color32, FontId, Rect};

const LIFETIME_SECONDS: f64 = 7.0;
const MAX_VISIBLE: usize = 5;
const MARGIN: f32 = 10.0;

struct Notice {
    text: String,
    expires_at: f64,
    /// Hinweis statt Warnung: ohne Warnzeichen, in neutraler Farbe.
    info: bool,
}

#[derive(Default)]
pub struct Notices {
    items: Vec<Notice>,
}

impl Notices {
    /// Meldung anzeigen und ins Log schreiben. Dieselbe Meldung zweimal in Folge wird
    /// nicht gestapelt, sondern verlängert.
    pub fn warn(&mut self, text: impl Into<String>, now: f64) {
        let text = text.into();
        log::warn!("{text}");
        self.push(text, false, now);
    }

    /// Hinweis auf etwas, das geklappt hat und sonst unbemerkt bliebe (ein Plugin hat
    /// eine Variante erzeugt).
    pub fn info(&mut self, text: impl Into<String>, now: f64) {
        let text = text.into();
        log::info!("{text}");
        self.push(text, true, now);
    }

    fn push(&mut self, text: String, info: bool, now: f64) {
        if let Some(existing) = self.items.iter_mut().find(|n| n.text == text) {
            existing.expires_at = now + LIFETIME_SECONDS;
            return;
        }
        self.items.push(Notice {
            text,
            expires_at: now + LIFETIME_SECONDS,
            info,
        });
        if self.items.len() > MAX_VISIBLE {
            self.items.remove(0);
        }
    }

    /// Zeichnet die aktiven Meldungen ab `top` nach unten und räumt abgelaufene weg.
    /// `top` liegt unter dem Plugin-Icon bzw. der Plugin-Liste (`plugin_ui::overlay`).
    /// Gibt `true` zurück, solange etwas sichtbar ist (dann muss weitergezeichnet werden,
    /// damit die Meldungen auch ohne Eingaben wieder verschwinden).
    pub fn show(&mut self, ui: &mut egui::Ui, viewport: Rect, top: f32, now: f64) -> bool {
        self.items.retain(|n| n.expires_at > now);
        if self.items.is_empty() {
            return false;
        }
        let font = FontId::proportional(13.0);
        let padding = vec2(10.0, 6.0);
        let max_width = (viewport.width() * 0.3).max(220.0);
        let mut top = top;
        for notice in self.items.iter().rev() {
            let remaining = (notice.expires_at - now).clamp(0.0, 1.0) as f32;
            let alpha = (remaining * 255.0) as u8;
            let (text, color) = if notice.info {
                (
                    notice.text.clone(),
                    Color32::from_rgba_unmultiplied(0xe6, 0xe6, 0xe6, alpha),
                )
            } else {
                (
                    format!("⚠ {}", notice.text),
                    Color32::from_rgba_unmultiplied(0xff, 0xb0, 0x40, alpha),
                )
            };
            let galley = ui.painter().layout(text, font.clone(), color, max_width);
            let size = galley.size() + 2.0 * padding;
            let rect = Rect::from_min_max(
                pos2(viewport.max.x - MARGIN - size.x, top),
                pos2(viewport.max.x - MARGIN, top + size.y),
            );
            ui.painter().rect_filled(
                rect,
                6.0,
                Color32::from_black_alpha((180.0 * remaining) as u8),
            );
            ui.painter().galley(rect.min + padding, galley, color);
            top = rect.max.y + 6.0;
        }
        true
    }
}
