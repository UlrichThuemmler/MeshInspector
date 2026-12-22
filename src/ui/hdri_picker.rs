//! HDRI-Auswahl in den Einstellungen: Thumbnails aller Umgebungen im Ordner `hdri`, erster
//! Eintrag ist das eingebaute Studio. Ein Klick wählt die Umgebung, die Vorberechnung
//! läuft im IBL-Worker des Renderers.
//!
//! Bis `show` zum ersten Mal gezeichnet wird, kostet die Auswahl nichts: kein Scan, kein
//! Decode. Danach liest ein Thread den Ordner, und je Datei rechnet ein Job im rayon-Pool
//! das Thumbnail; `HdriPicker::poll` holt die Ergebnisse einmal pro Frame ab (Muster wie
//! `PluginHost::poll`), jedes Thumbnail erscheint, sobald es fertig ist. Thumbnails leben
//! nur im Speicher, es gibt kein Cache-Verzeichnis.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

use egui::{vec2, Color32, Rect, Sense, Stroke};

use crate::hdri::{self, HdriFile, THUMB_HEIGHT, THUMB_WIDTH};
use crate::i18n::tr;
use crate::render::environment::{EnvironmentSource, EnvironmentStatus};

enum Message {
    Scanned {
        dir: Option<PathBuf>,
        expected: PathBuf,
        files: Vec<HdriFile>,
    },
    Thumbnail {
        index: usize,
        result: Result<Thumbnail, String>,
    },
}

struct Thumbnail {
    rgba: Vec<u8>,
    /// Auflösung der Quelle, für den Tooltip.
    source_size: (usize, usize),
}

enum ThumbState {
    Pending,
    Ready {
        texture: egui::TextureHandle,
        source_size: (usize, usize),
    },
    Failed(String),
}

struct Entry {
    source: EnvironmentSource,
    /// `None` = eingebautes Studio.
    file: Option<HdriFile>,
    thumb: ThumbState,
}

enum Listing {
    Idle,
    Scanning,
    Ready {
        dir: Option<PathBuf>,
        expected: PathBuf,
    },
}

/// Zustand der Auswahl. `Default` ist leer und tut nichts.
pub struct HdriPicker {
    listing: Listing,
    entries: Vec<Entry>,
    receiver: Option<mpsc::Receiver<Message>>,
    /// Ausstehende Thumbnails; solange > 0, muss weitergezeichnet werden.
    outstanding: usize,
    notices: Vec<String>,
}

impl Default for HdriPicker {
    fn default() -> Self {
        Self {
            listing: Listing::Idle,
            entries: Vec::new(),
            receiver: None,
            outstanding: 0,
            notices: Vec::new(),
        }
    }
}

impl HdriPicker {
    /// Ordner lesen und Thumbnails rechnen, beim ersten Aufruf. Jeder weitere Aufruf
    /// kostet nichts — die Liste bleibt bis zum Programmende, wie die Plugin-Liste.
    fn ensure_scanned(&mut self) {
        if !matches!(self.listing, Listing::Idle) {
            return;
        }
        self.listing = Listing::Scanning;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        let spawned = std::thread::Builder::new()
            .name("hdri-scan".to_owned())
            .spawn(move || scan(sender));
        if spawned.is_err() {
            self.notices
                .push("HDRI-Ordner: Thread konnte nicht gestartet werden".to_owned());
            self.listing = Listing::Ready {
                dir: None,
                expected: PathBuf::from(hdri::DIR_NAME),
            };
        }
    }

    /// Ergebnisse der Hintergrund-Threads abholen. Einmal pro Frame aus `app.rs`, auch
    /// wenn die Auswahl gerade nicht sichtbar ist — sonst gälte sie ewig als beschäftigt.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let messages: Vec<Message> = receiver.try_iter().collect();
        for message in messages {
            match message {
                Message::Scanned {
                    dir,
                    expected,
                    files,
                } => {
                    self.entries = std::iter::once(Entry {
                        source: EnvironmentSource::Builtin,
                        file: None,
                        thumb: ThumbState::Pending,
                    })
                    .chain(files.into_iter().map(|file| Entry {
                        source: EnvironmentSource::Hdri(file.name.clone()),
                        file: Some(file),
                        thumb: ThumbState::Pending,
                    }))
                    .collect();
                    self.outstanding = self.entries.len();
                    self.listing = Listing::Ready { dir, expected };
                }
                Message::Thumbnail { index, result } => {
                    self.outstanding = self.outstanding.saturating_sub(1);
                    let Some(entry) = self.entries.get_mut(index) else {
                        continue;
                    };
                    entry.thumb = match result {
                        Ok(thumb) => {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [THUMB_WIDTH, THUMB_HEIGHT],
                                &thumb.rgba,
                            );
                            ThumbState::Ready {
                                texture: ctx.load_texture(
                                    format!("hdri-thumb-{index}"),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ),
                                source_size: thumb.source_size,
                            }
                        }
                        Err(error) => {
                            let name = entry.source.display_name();
                            self.notices.push(tr().hdri_failed(&name, &error));
                            ThumbState::Failed(error)
                        }
                    };
                }
            }
        }
    }

    /// Wahr, solange Scan oder Thumbnails laufen.
    pub fn busy(&self) -> bool {
        matches!(self.listing, Listing::Scanning) || self.outstanding > 0
    }

    /// Meldungen für `Notices` (defekte oder zu große Dateien).
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }
}

/// Liest den Ordner und startet je Eintrag einen Thumbnail-Job. Läuft im Thread
/// `hdri-scan`; die Jobs laufen im globalen rayon-Pool, weil sie erst auf Klick
/// entstehen und den Import beim Start nicht stören können.
fn scan(sender: mpsc::Sender<Message>) {
    let started = Instant::now();
    let dir = hdri::dir();
    let files = dir.as_deref().map(hdri::scan_dir).unwrap_or_default();
    let expected = dir.clone().unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join(hdri::DIR_NAME)))
            .unwrap_or_else(|| PathBuf::from(hdri::DIR_NAME))
    });
    log::info!(
        "HDRI-Ordner gelesen: {} Dateien in {:.1} ms ({})",
        files.len(),
        started.elapsed().as_secs_f64() * 1000.0,
        expected.display()
    );
    let paths: Vec<Option<PathBuf>> = std::iter::once(None)
        .chain(files.iter().map(|f| Some(f.path.clone())))
        .collect();
    if sender
        .send(Message::Scanned {
            dir,
            expected,
            files,
        })
        .is_err()
    {
        return;
    }
    for (index, path) in paths.into_iter().enumerate() {
        let sender = sender.clone();
        rayon::spawn(move || {
            let started = Instant::now();
            let env = match &path {
                None => Ok(hdri::builtin()),
                Some(path) => hdri::load(path),
            };
            let result = env.map(|env| Thumbnail {
                rgba: hdri::thumbnail(&env, crate::render::ENV_TARGET_MEAN),
                source_size: (env.width, env.height),
            });
            log::info!(
                "HDRI-Thumbnail {} in {:.0} ms",
                path.as_deref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "eingebautes Studio".to_owned()),
                started.elapsed().as_secs_f64() * 1000.0
            );
            let _ = sender.send(Message::Thumbnail { index, result });
        });
    }
}

/// Zeichnet die Auswahl (ohne Überschrift, die setzt das Einstellungs-Popup). Gibt die
/// angeklickte Umgebung zurück; der Aufrufer reicht sie an
/// `ViewportRenderer::set_environment` weiter und merkt sie in den Einstellungen.
/// Höher als `max_height` wird die Liste nicht, darüber rollt sie.
pub fn show(
    ui: &mut egui::Ui,
    picker: &mut HdriPicker,
    status: &EnvironmentStatus,
    max_height: f32,
) -> Option<EnvironmentSource> {
    picker.ensure_scanned();
    let texts = tr();
    let mut clicked = None;

    // Keine eigene Statuszeile für „Umgebung wird berechnet“: Sie stünde nur während des
    // Wechsels über dem Raster und ließe alle Bilder springen. Die gewählte Kachel zeigt das
    // Rechnen selbst (abgedunkelt mit Spinner), der Text steht in ihrem Hover (`cell`).

    match &picker.listing {
        Listing::Idle | Listing::Scanning => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(texts.environment_scanning);
            });
            return None;
        }
        Listing::Ready { .. } => {}
    }

    let selected = status.selected();
    // Feste Spalten statt `horizontal_wrapped`: In einem Popup ohne feste Breite bricht
    // egui sonst nie um, und Zeilen aus `vertical`-Zellen richten sich nicht aus.
    let spacing = 8.0;
    let columns = (((ui.available_width() + spacing) / (THUMB_WIDTH as f32 + spacing)).floor()
        as usize)
        .max(1);
    egui::ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for row in picker.entries.chunks(columns) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(spacing, spacing);
                    for entry in row {
                        let is_selected = selected == Some(&entry.source);
                        let is_pending = status.pending.as_ref() == Some(&entry.source);
                        if cell(ui, entry, is_selected, is_pending) {
                            clicked = Some(entry.source.clone());
                        }
                    }
                });
                ui.add_space(spacing * 0.5);
            }
        });

    if let Listing::Ready { dir, expected } = &picker.listing {
        let only_builtin = picker.entries.len() <= 1;
        if dir.is_none() {
            ui.weak(texts.environment_no_dir);
            ui.weak(egui::RichText::new(expected.display().to_string()).size(11.0));
        } else if only_builtin {
            ui.weak(texts.environment_empty_dir);
            ui.weak(egui::RichText::new(expected.display().to_string()).size(11.0));
        } else {
            ui.weak(egui::RichText::new(expected.display().to_string()).size(11.0));
        }
    }
    clicked
}

/// Ein Eintrag: Thumbnail (oder Platzhalter), darunter der Name. Gibt `true` bei Klick.
fn cell(ui: &mut egui::Ui, entry: &Entry, selected: bool, pending: bool) -> bool {
    let texts = tr();
    let thumb_size = vec2(THUMB_WIDTH as f32, THUMB_HEIGHT as f32);
    let label = match &entry.file {
        None => texts.environment_builtin.to_owned(),
        Some(file) => std::path::Path::new(&file.name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.name.clone()),
    };
    let response = ui
        .vertical(|ui| {
            ui.set_width(thumb_size.x);
            let (rect, response) = ui.allocate_exact_size(thumb_size, Sense::click());
            paint_thumb(ui, rect, entry, selected, pending, &response);
            let text = egui::RichText::new(&label).size(12.0);
            ui.add(egui::Label::new(if selected { text.strong() } else { text }).truncate());
            response
        })
        .inner;
    let failed = matches!(entry.thumb, ThumbState::Failed(_));
    let response = response.on_hover_ui(|ui| {
        if pending {
            ui.weak(texts.environment_computing);
        }
        match &entry.file {
            None => {
                ui.label(texts.environment_builtin_hint);
            }
            Some(file) => {
                ui.label(&file.name);
                ui.weak(format!("{:.1} MB", file.bytes as f64 / (1024.0 * 1024.0)));
            }
        }
        match &entry.thumb {
            ThumbState::Ready { source_size, .. } => {
                ui.weak(format!("{} × {}", source_size.0, source_size.1));
            }
            ThumbState::Failed(error) => {
                ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {error}"));
            }
            ThumbState::Pending => {}
        }
    });
    // Defekte Dateien lassen sich nicht wählen; die Meldung kam schon beim Thumbnail.
    response.clicked() && !failed
}

fn paint_thumb(
    ui: &egui::Ui,
    rect: Rect,
    entry: &Entry,
    selected: bool,
    pending: bool,
    response: &egui::Response,
) {
    let painter = ui.painter();
    match &entry.thumb {
        ThumbState::Ready { texture, .. } => {
            painter.image(
                texture.id(),
                rect,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        ThumbState::Pending => {
            painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
            egui::Spinner::new()
                .paint_at(ui, Rect::from_center_size(rect.center(), vec2(16.0, 16.0)));
        }
        ThumbState::Failed(_) => {
            painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "⚠",
                egui::FontId::proportional(20.0),
                ui.visuals().warn_fg_color,
            );
        }
    }
    if pending {
        // Die neue Umgebung rechnet noch: abgedunkelt mit Spinner, Rahmen schon gesetzt.
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(110));
        egui::Spinner::new().paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
    }
    let stroke = if selected {
        Stroke::new(2.5, ui.visuals().selection.stroke.color)
    } else if response.hovered() {
        Stroke::new(1.5, ui.visuals().widgets.hovered.fg_stroke.color)
    } else {
        Stroke::new(1.0, Color32::from_white_alpha(30))
    };
    painter.rect_stroke(rect.expand(1.0), 4.0, stroke, egui::StrokeKind::Outside);
}
