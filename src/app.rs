//! Anwendungszustand und Layout. Hier laufen Tabs, Panels und Viewport zusammen.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Sense};

use crate::i18n::{self, tr};
use crate::input;
use crate::plugin::{PluginHost, PluginNotice};
use crate::render::environment::EnvironmentSource;
use crate::render::ViewportRenderer;
use crate::scene::primitives;
use crate::settings::Settings;
use crate::tab::{LoadState, Tab};
use crate::texture::auto::is_image_path;
use crate::ui::hdri_picker::HdriPicker;
use crate::ui::notices::Notices;
use crate::ui::{material_panel, outliner, plugin_ui, settings_ui, tab_bar, viewport_overlay};

/// Wie lange der Zoom-Geschwindigkeits-HUD nach einer Änderung sichtbar bleibt.
const ZOOM_HUD_SECONDS: f64 = 1.5;
/// So lange nach der letzten Änderung von Fensterposition oder -größe wird die 3D-Szene
/// nicht neu gerendert. Windows zieht das Fenster in einer modalen Schleife; jedes
/// Present mit VSync blockiert dort und lässt den Rahmen hinter dem Cursor herruckeln.
const GEOMETRY_SETTLE_SECONDS: f64 = 0.15;

const MODEL_EXTENSIONS: [&str; 3] = ["fbx", "gltf", "glb"];

/// Begrenzt die Bildrate auf die Monitor-Frequenz, weil ohne VSync präsentiert wird
/// (siehe `GraphicsFlags` in `main.rs`). egui zeichnet nur auf Anforderung, im Leerlauf
/// kostet das nichts; beim Orbiten würden sonst so viele Frames entstehen, wie Mausereignisse
/// eintreffen. `std::thread::sleep` nutzt unter Windows 10+ hochauflösende Timer.
struct FramePacer {
    interval: Duration,
    last_frame: Instant,
}

impl FramePacer {
    fn new() -> Self {
        let hz = primary_refresh_hz().unwrap_or(60.0);
        log::info!("Bildrate begrenzt auf {hz:.0} Hz (Monitor)");
        Self {
            interval: Duration::from_secs_f64(1.0 / hz),
            last_frame: Instant::now(),
        }
    }

    /// Wartet den Rest des Frame-Intervalls ab. Beim Verschieben des Fensters nicht — dort
    /// zählt jede Millisekunde, die Windows' Verschiebe-Schleife nicht blockiert wird.
    fn pace(&mut self, window_moving: bool) {
        let elapsed = self.last_frame.elapsed();
        if !window_moving && elapsed < self.interval {
            std::thread::sleep(self.interval - elapsed);
        }
        self.last_frame = Instant::now();
    }
}

/// Bildwiederholrate des primären Monitors über GDI (`GetDeviceCaps(VREFRESH)`).
#[cfg(windows)]
fn primary_refresh_hz() -> Option<f64> {
    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn ReleaseDC(hwnd: *mut core::ffi::c_void, hdc: *mut core::ffi::c_void) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn GetDeviceCaps(hdc: *mut core::ffi::c_void, index: i32) -> i32;
    }
    const VREFRESH: i32 = 116;
    // SAFETY: reine Win32-Abfragen ohne Zeiger auf eigene Daten; der DC wird wieder
    // freigegeben.
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let hz = GetDeviceCaps(hdc, VREFRESH);
        ReleaseDC(std::ptr::null_mut(), hdc);
        // 0 und 1 bedeuten laut Dokumentation „Standardrate der Hardware".
        (hz > 1).then_some(hz as f64)
    }
}

#[cfg(not(windows))]
fn primary_refresh_hz() -> Option<f64> {
    None
}

/// Viewport-Hintergrund: Verlauf von oben nach unten.
const BACKGROUND_TOP: Color32 = Color32::from_rgb(0x16, 0x16, 0x16);
const BACKGROUND_BOTTOM: Color32 = Color32::from_rgb(0x4b, 0x4b, 0x4b);

pub struct MeshInspectorApp {
    tabs: Vec<Tab>,
    active: usize,
    renderer: ViewportRenderer,
    outliner: outliner::OutlinerState,
    help_open: bool,
    zoom_hud_until: f64,
    /// In diesem Frame abgelegte Bilddateien, die die Material-Leiste verarbeitet.
    image_drops: Vec<PathBuf>,
    /// Zuletzt gesehene äußere Fenstergeometrie, um Verschieben/Resize zu erkennen.
    last_window_rect: Option<egui::Rect>,
    pacer: FramePacer,
    /// Bis zu diesem Zeitpunkt gilt das Fenster als „in Bewegung".
    window_settled_at: f64,
    /// Zählt Frames; beim ersten wird die Startzeit geloggt.
    frames: u64,
    /// Kurzlebige Meldungen rechts oben im Viewport.
    notices: Notices,
    /// Plugin-System. Bis zum ersten Klick auf das Plugin-Icon leer und ohne Kosten:
    /// kein Ordner-Scan, keine DLL.
    plugins: PluginHost,
    /// Inhalt von `settings.ini`, einmal beim Start gelesen.
    settings: Settings,
    /// Stand der Datei: Weicht `settings` davon ab, wird gespeichert, sobald keine
    /// Maustaste mehr gedrückt ist (`settings_ui::overlay`).
    settings_saved: Settings,
    /// Einstellungs-Popup unter dem Zahnrad offen. Schließt die Plugin-Liste und umgekehrt.
    settings_open: bool,
    /// HDRI-Auswahl. Bis sie zum ersten Mal gezeichnet wird leer: kein Scan, kein Decode.
    hdri_picker: HdriPicker,
}

/// Umgebung beim Start: `--hdri=<Dateiname im Ordner hdri>` überstimmt den Schlüssel `hdri`
/// der Einstellungen (leer = eingebautes Studio). Nur der Name wird hier gelesen; Ordner
/// suchen und Datei laden macht der IBL-Worker.
fn startup_environment(settings: &Settings) -> EnvironmentSource {
    let argument = std::env::args()
        .skip(1)
        .filter_map(|arg| arg.strip_prefix("--hdri=").map(str::to_owned))
        .next_back();
    match argument {
        Some(name) => EnvironmentSource::from_setting(Some(&name)),
        None => EnvironmentSource::from_setting(settings.hdri.as_deref()),
    }
}

fn is_model_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MODEL_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

impl MeshInspectorApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // In main.rs ist das wgpu-Backend fest konfiguriert; ohne Render-State
        // gäbe es keine Anwendung, das ist eine Invariante und kein Laufzeitfehler.
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("eframe ist mit wgpu-Backend konfiguriert");

        cc.egui_ctx.set_theme(egui::Theme::Dark);

        // Vor dem Renderer und vor allem Text: Sprache und HDRI stehen fest, bevor das erste
        // Bild entsteht. Das einzige Datei-I/O auf dem Main-Thread, wenige Bytes; die
        // HDRI-Datei selbst lädt der IBL-Worker.
        let started = Instant::now();
        let settings = Settings::load();
        i18n::set_language(settings.language);
        log::info!(
            "Einstellungen gelesen in {:.2} ms: language={}, hdri={}",
            started.elapsed().as_secs_f64() * 1000.0,
            settings.language.code(),
            settings.hdri.as_deref().unwrap_or("-")
        );

        let mut renderer = ViewportRenderer::new(render_state, startup_environment(&settings));
        renderer.set_wire_color(settings.wire_color);
        renderer.set_normal_length(settings.normal_length);
        crate::render::camera::set_default_fov(settings.fov);
        let mut app = Self {
            tabs: Vec::new(),
            active: 0,
            renderer,
            outliner: outliner::OutlinerState::default(),
            help_open: false,
            zoom_hud_until: 0.0,
            image_drops: Vec::new(),
            last_window_rect: None,
            window_settled_at: 0.0,
            pacer: FramePacer::new(),
            frames: 0,
            notices: Notices::default(),
            plugins: PluginHost::default(),
            settings_saved: settings.clone(),
            settings,
            settings_open: false,
            hdri_picker: HdriPicker::default(),
        };
        log::info!(
            "App erzeugt {:.0} ms nach Prozessstart",
            crate::PROCESS_START
                .get()
                .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                .unwrap_or(0.0)
        );

        // Dateien aus der Kommandozeile (Doppelklick, "Öffnen mit") laden sofort.
        // `--light-yaw=<Grad>` dreht Rig und Umgebung vorab — für die Sichtprüfung,
        // die keine Maus-Drags ausführen kann.
        let mut light_yaw = 0.0_f32;
        for arg in std::env::args_os().skip(1) {
            let text = arg.to_string_lossy();
            if arg == "--test-scene" {
                app.tabs.push(Tab::from_scene(
                    tr().test_scene_title,
                    None,
                    primitives::test_scene(),
                ));
            } else if let Some(degrees) = text.strip_prefix("--light-yaw=") {
                light_yaw = degrees.parse::<f32>().unwrap_or(0.0).to_radians();
            } else if text.starts_with("--") {
                // Grafik-Schalter, bereits in `main.rs` ausgewertet.
            } else {
                let path = PathBuf::from(&arg);
                if is_model_path(&path) {
                    app.open_file(path);
                } else {
                    app.notices.warn(tr().unsupported_argument(&text), 0.0);
                }
            }
        }
        for tab in &mut app.tabs {
            tab.light_yaw = light_yaw;
        }

        app
    }

    fn open_file(&mut self, path: PathBuf) {
        self.tabs.push(Tab::loading(path));
        self.active = self.tabs.len() - 1;
    }

    fn open_file_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter(tr().file_filter_models, &MODEL_EXTENSIONS)
            .add_filter("FBX", &["fbx"])
            .add_filter("glTF", &["gltf", "glb"])
            .pick_files();
        for path in picked.unwrap_or_default() {
            self.open_file(path);
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active >= index && self.active > 0 {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
    }

    /// Hotkey F: alle selektierten Meshes framen, ohne Selektion die ganze Szene.
    fn focus_selection(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        // In der UV-Ansicht rahmt F das Quadrat 0–1 ein; die Kamera bleibt, wo sie ist.
        if tab.uv_space_active() {
            tab.uv_space.view.frame();
            return;
        }
        let Some(scene) = tab.scene() else {
            return;
        };
        let bounds = tab.selection_bounds().unwrap_or(scene.bounds);
        tab.camera.focus(&bounds);
    }

    /// Merkt sich Position und Größe des Fensters. Solange sich beides gerade ändert,
    /// zeigt der Viewport das letzte Bild (bei Resize gestreckt) und rendert erst nach
    /// `GEOMETRY_SETTLE_SECONDS` Ruhe wieder — Blender verhält sich beim Ziehen genauso.
    fn track_window_geometry(&mut self, ctx: &egui::Context) -> bool {
        let (rect, now) = ctx.input(|i| (i.viewport().outer_rect, i.time));
        if let Some(rect) = rect {
            if self.last_window_rect.is_some_and(|last| last != rect) {
                self.window_settled_at = now + GEOMETRY_SETTLE_SECONDS;
            }
            self.last_window_rect = Some(rect);
        }
        let moving = now < self.window_settled_at;
        if moving {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                self.window_settled_at - now,
            ));
        }
        moving
    }

    fn handle_global_input(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        // Buchstaben-Hotkeys nur, wenn kein Textfeld (Suche) die Tastatur hat.
        let typing = ctx.egui_wants_keyboard_input();
        let dialog_open = self
            .tabs
            .get(self.active)
            .is_some_and(|t| t.pending_drop.is_some());

        // `ß` und `?` kommen als Text, nicht als Taste: egui kennt `ß` nicht als `Key` und
        // meldet auf deutschem Layout stattdessen die physische Taste (Minus). Der Text
        // stimmt dagegen auf jedem Layout.
        let help_text = !typing
            && ctx.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Text(text) if text == "ß" || text == "?"))
            });

        let keys = ctx.input_mut(|i| {
            let mut consume = |m, k| i.consume_key(m, k);
            (
                consume(Modifiers::COMMAND, Key::W),
                consume(Modifiers::COMMAND, Key::O),
                !dialog_open && consume(Modifiers::NONE, Key::Escape),
                consume(Modifiers::NONE, Key::F1),
                consume(Modifiers::NONE, Key::F2),
                consume(Modifiers::NONE, Key::F3),
                consume(Modifiers::NONE, Key::F4),
                consume(Modifiers::NONE, Key::F5),
                consume(Modifiers::NONE, Key::F6),
                !typing && consume(Modifiers::NONE, Key::F),
                consume(Modifiers::NONE, Key::F10),
                // Im Suchfeld markiert Ctrl+A weiterhin den Text.
                !typing && consume(Modifiers::COMMAND, Key::A),
                // Alt+H vor H: `consume_key` nimmt für ein Muster ohne Alt auch Alt+H.
                !typing && consume(Modifiers::ALT, Key::H),
                !typing && consume(Modifiers::NONE, Key::H),
                !typing && consume(Modifiers::COMMAND, Key::I),
            )
        });
        let (close_tab, open_dialog, escape, f1, f2, f3, f4, f5, f6, focus, f10, ..) = keys;
        let (.., select_all, unhide, hide, invert) = keys;
        let help = f10 || help_text;

        if close_tab {
            self.close_tab(self.active);
        }
        if open_dialog {
            self.open_file_dialog();
        }
        if help {
            self.help_open = !self.help_open;
        }
        if escape && self.help_open {
            self.help_open = false;
        }
        if escape {
            self.plugins.close_list();
            self.settings_open = false;
        }
        // Das Panel eines Plugins darf Escape ebenfalls sehen (Werkzeug abbrechen).
        self.plugins.set_escape(escape);
        if focus {
            self.focus_selection();
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if select_all {
                tab.select_all();
            }
            if unhide {
                tab.unhide_all();
            }
            if hide {
                tab.hide_selection();
            }
            if invert {
                tab.invert_selection();
            }
            let modes = &mut tab.view_modes;
            if f1 {
                modes.wire = modes.wire.next();
            }
            if f2 {
                modes.split_normals = !modes.split_normals;
            }
            if f3 {
                modes.uv_checker = !modes.uv_checker;
            }
            if f4 {
                modes.normal_map_shade = !modes.normal_map_shade;
            }
            if f5 {
                modes.shadows = !modes.shadows;
            }
            if f6 {
                modes.ssao = !modes.ssao;
            }
        }

        // Modelle öffnen einen Tab, Bilder gehen an die Material-Leiste des aktiven Tabs.
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path().to_path_buf();
            if is_model_path(&path) {
                self.open_file(path);
            } else if is_image_path(&path) {
                self.image_drops.push(path);
            } else {
                let now = ctx.input(|i| i.time);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                self.notices.warn(tr().unsupported_drop(&name), now);
            }
        }
        // Meldungen aus den Tabs (Texturen, Kanäle) einsammeln.
        let now = ctx.input(|i| i.time);
        for tab in &mut self.tabs {
            for text in tab.notices.drain(..) {
                self.notices.warn(text, now);
            }
        }

        // Ergebnisse der Plugin-Threads (Liste, geladene DLL, Varianten, Meldungen).
        self.plugins.poll(&mut self.tabs, self.active);
        for notice in self.plugins.take_notices() {
            match notice {
                PluginNotice::Warn(text) => self.notices.warn(text, now),
                PluginNotice::Info(text) => self.notices.info(text, now),
            }
        }

        // HDRI-Auswahl (Ordner, Thumbnails) und Umgebungswechsel: Meldungen über defekte
        // oder fehlende Dateien.
        self.hdri_picker.poll(ctx);
        for text in self
            .hdri_picker
            .take_notices()
            .into_iter()
            .chain(self.renderer.take_notices())
        {
            self.notices.warn(text, now);
        }

        // Laufende Importe abholen. Solange einer läuft, regelmäßig nachsehen —
        // ohne Eingaben würde egui sonst nicht neu zeichnen.
        let mut any_loading = false;
        for tab in &mut self.tabs {
            tab.poll();
            any_loading |= tab.is_loading();
        }
        // Ebenso, solange Umgebungsbeleuchtung, Picking, Analysen oder Texturen
        // ausstehen: alles soll erscheinen, ohne dass der Nutzer die Maus bewegen muss.
        // Fertige Arbeit vorher abholen, sonst gilt sie ewig als ausstehend.
        self.renderer.poll_background();
        let any_background = self
            .tabs
            .iter()
            .any(|t| t.analysis_pending() || t.textures_pending());
        if any_loading
            || any_background
            || self.renderer.work_pending()
            || self.plugins.busy()
            || self.hdri_picker.busy()
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn paint_background(ui: &egui::Ui, rect: egui::Rect) {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(rect.left_top(), BACKGROUND_TOP);
        mesh.colored_vertex(rect.right_top(), BACKGROUND_TOP);
        mesh.colored_vertex(rect.right_bottom(), BACKGROUND_BOTTOM);
        mesh.colored_vertex(rect.left_bottom(), BACKGROUND_BOTTOM);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(mesh));
    }

    fn viewport(&mut self, ui: &mut egui::Ui, window_moving: bool) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let now = ui.input(|i| i.time);
        let pixels_per_point = ui.ctx().pixels_per_point();

        Self::paint_background(ui, rect);

        // Ohne Fokus oder minimiert wird die 3D-Szene nicht neu gerendert, sondern
        // das letzte Bild gezeigt. Die GPU bleibt dann unbelastet.
        // Eingaben zählen wie Fokus: Kommen Tasten- oder Mausereignisse an, ist das Fenster
        // faktisch aktiv, auch wenn die Fokus-Meldung des Systems hinterherhinkt.
        let has_input = ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                )
            })
        });
        let render_allowed = !window_moving
            && ui.input(|i| (i.focused || has_input) && !i.viewport().minimized.unwrap_or(false));

        let mut zoom_hud_until = self.zoom_hud_until;
        let mut zoom_speed = None;
        let mut view_modes = None;
        let mut uv_space = None;
        let mut stats = None;
        let mut gizmo = None;

        match self.tabs.get_mut(self.active) {
            Some(tab) => {
                let mut cursor = None;
                // Ein aktives Plugin-Werkzeug (Seam-Pinsel) besitzt die Linksklicks:
                // Dann wird weder selektiert noch per Picking hervorgehoben. Kamera
                // (Alt+Links, Mitte, Scroll) bleibt wie immer.
                let tool_active = self.plugins.pointer_captured();
                if render_allowed && tab.pending_drop.is_none() {
                    let input = if tab.uv_space_active() {
                        input::handle_uv_space(ui, &response, tab, rect)
                    } else {
                        input::handle(ui, &response, tab, rect.height())
                    };
                    if input.zoom_speed_changed {
                        zoom_hud_until = now + ZOOM_HUD_SECONDS;
                    }
                    if input.clicked && !tool_active {
                        if ui.input(|i| i.modifiers.command) {
                            // Ctrl+Klick schaltet um; ins Leere geklickt bleibt alles.
                            if let Some(id) = tab.hovered {
                                tab.selection.toggle(id);
                            }
                        } else {
                            // Klick übernimmt das gehoverte Mesh; ins Leere geklickt = keins.
                            tab.selection.set(tab.hovered);
                        }
                    }
                    if !tool_active {
                        cursor = input.hover_pos.map(|pos| {
                            let local = (pos - rect.min) * pixels_per_point;
                            [local.x.max(0.0) as u32, local.y.max(0.0) as u32]
                        });
                    }
                }
                // Ohne offenes Panel gehört das Overlay niemandem mehr.
                if !self.plugins.overlay_allowed() {
                    tab.set_plugin_lines(Vec::new());
                }
                zoom_speed = Some(tab.camera.zoom_speed);
                stats = tab.scene().map(|s| s.stats());

                match &tab.state {
                    LoadState::Ready(_) => {
                        // Frisch geladene Inhalte bekommen immer ein erstes Bild, auch
                        // ohne Fokus — sonst bleibt der Viewport nach einem Drop aus
                        // einem anderen Fenster leer. Ebenso, während Texturen oder die
                        // Umgebungsbeleuchtung noch eintreffen: Ein unfokussiertes Fenster
                        // würde sonst das dunkle Bild von vor der IBL-Ankunft behalten.
                        let first_frame = tab.gpu.is_none()
                            || tab.textures_pending()
                            || tab.analysis_pending()
                            || self.renderer.work_pending();
                        let texture = if render_allowed || first_frame {
                            let size = [
                                (rect.width() * pixels_per_point).round() as u32,
                                (rect.height() * pixels_per_point).round() as u32,
                            ];
                            self.renderer.render(tab, size, cursor)
                        } else {
                            self.renderer.last_texture()
                        };
                        if let Some(texture) = texture {
                            ui.painter().image(
                                texture,
                                rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        }
                    }
                    LoadState::Loading(_) => {
                        ui.put(
                            egui::Rect::from_center_size(
                                rect.center() - egui::vec2(0.0, 20.0),
                                egui::vec2(32.0, 32.0),
                            ),
                            egui::Spinner::new(),
                        );
                        ui.painter().text(
                            rect.center() + egui::vec2(0.0, 20.0),
                            Align2::CENTER_CENTER,
                            tr().loading_file(&tab.title),
                            FontId::proportional(15.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                    LoadState::Failed(error) => {
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            format!("⚠ {error}"),
                            FontId::proportional(16.0),
                            ui.visuals().warn_fg_color,
                        );
                    }
                }

                if tab.uv_space_active() {
                    uv_space = Some(&mut tab.uv_space);
                } else if tab.scene().is_some() {
                    gizmo = Some(tab.camera.screen_axes());
                }
                view_modes = Some(&mut tab.view_modes);
            }
            None => {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    tr().drop_hint,
                    FontId::proportional(18.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }

        let hud = if now < zoom_hud_until {
            zoom_speed
        } else {
            None
        };
        if hud.is_some() && render_allowed {
            ui.ctx().request_repaint();
        }

        // Für das Plugin-Panel des nächsten Frames: Lage des Viewports und ob der Zeiger
        // frei darüber lag (nicht über Icons, Karten oder einem Popup).
        // `stats` gibt es genau dann, wenn eine Szene gezeigt wird. In der UV-Ansicht
        // gibt es keine Kamera, auf die ein Viewport-Werkzeug zielen könnte.
        let scene_in_3d = stats.is_some() && uv_space.is_none();
        self.plugins
            .set_viewport(scene_in_3d.then(|| crate::plugin::ViewportInfo {
                rect,
                hovered: response.contains_pointer(),
                escape: false,
            }));

        let help_clicked = viewport_overlay::show(
            ui,
            rect,
            viewport_overlay::OverlayInput {
                view_modes,
                uv_space,
                stats,
                zoom_speed_hud: hud,
                help_open: self.help_open,
            },
        );
        if help_clicked {
            self.help_open = !self.help_open;
        }
        self.zoom_hud_until = zoom_hud_until;
        let below_variants = self
            .tabs
            .get_mut(self.active)
            .and_then(|tab| plugin_ui::variant_bar(ui, rect, tab));
        // Rechts oben, von rechts nach links: Plugin-Icon, Zahnrad, Job-Anzeige. Die Popups
        // darunter schließen sich gegenseitig; wer in diesem Frame geöffnet wurde, gewinnt.
        let list_was_open = self.plugins.list_open();
        let environment = self.renderer.environment_status().clone();
        let wire_before = self.settings.wire_color;
        let fov_before = self.settings.fov;
        let language_before = self.settings.language;
        let normal_length_before = self.settings.normal_length;
        let settings = settings_ui::overlay(
            ui,
            rect,
            &mut self.settings_open,
            &mut self.settings,
            &mut self.settings_saved,
            settings_ui::EnvironmentPicker {
                picker: &mut self.hdri_picker,
                status: &environment,
            },
        );
        if let Some(source) = settings.environment.clone() {
            self.renderer.set_environment(source);
        }
        if self.settings.wire_color != wire_before {
            // Das Bild dieses Frames ist schon gerendert; die neue Farbe zeigt das nächste.
            // Genau ein weiteres Bild, nicht mehr.
            self.renderer.set_wire_color(self.settings.wire_color);
            ui.ctx().request_repaint();
        }
        // Die Sprache steckt in Texten, die in diesem Frame schon gezeichnet sind
        // (Statistik, Overlays): ein Bild mehr, dann stimmt alles.
        if self.settings.language != language_before {
            ui.ctx().request_repaint();
        }
        // Das Sichtfeld wirkt schon beim Ziehen: Es ist nur ein Wert der Projektion, die
        // Rendern, Picking, Framing (F) und die Plugin-Kamera gemeinsam benutzen.
        if self.settings.fov != fov_before {
            crate::render::camera::set_default_fov(self.settings.fov);
            for tab in &mut self.tabs {
                tab.camera.fov_y = self.settings.fov.to_radians();
            }
            ui.ctx().request_repaint();
        }
        // Die Normalen-Länge wirkt wie das Sichtfeld schon beim Ziehen: Der Shader skaliert
        // die Linien, es wird nichts neu gebaut. Gespeichert wird trotzdem erst beim Loslassen.
        if self.settings.normal_length != normal_length_before {
            self.renderer.set_normal_length(self.settings.normal_length);
            ui.ctx().request_repaint();
        }
        if settings.opened {
            self.plugins.close_list();
        }
        let below_plugins = plugin_ui::overlay(
            ui,
            rect,
            settings.left,
            &mut self.plugins,
            self.tabs.get(self.active),
        );
        if self.plugins.list_open() && !list_was_open {
            // Das Popup steht in diesem Frame noch, ab dem nächsten nicht mehr.
            self.settings_open = false;
            ui.ctx().request_repaint();
        }
        // Meldungen beginnen unter allem, was rechts oben und oben mittig liegt.
        let notices_top = below_plugins
            .max(settings.bottom)
            .max(below_variants.unwrap_or(0.0));
        if self.notices.show(ui, rect, notices_top, now) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        let materials = material_panel::show_overlay(
            ui,
            rect,
            self.tabs.get_mut(self.active),
            &mut self.image_drops,
        );
        if let Some(axes) = gizmo {
            viewport_overlay::axis_gizmo(ui, rect, axes, materials);
        }
        // Ohne aktiven Tab gibt es kein Ziel für Bilder.
        self.image_drops.clear();

        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(90));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                tr().drop_overlay,
                FontId::proportional(20.0),
                Color32::WHITE,
            );
        }
    }
}

impl eframe::App for MeshInspectorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.frames == 0 {
            log::info!(
                "Erstes Bild {:.0} ms nach Prozessstart",
                crate::PROCESS_START
                    .get()
                    .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                    .unwrap_or(0.0)
            );
        }
        self.frames += 1;
        self.handle_global_input(ui.ctx());
        let window_moving = self.track_window_geometry(ui.ctx());
        self.pacer.pace(window_moving);

        egui::Panel::top("tabs").show(ui, |ui| {
            if let Some(action) = tab_bar::show(ui, &self.tabs, self.active) {
                match action {
                    tab_bar::TabAction::Select(i) => self.active = i,
                    tab_bar::TabAction::Close(i) => self.close_tab(i),
                }
            }
        });

        egui::Panel::left("outliner")
            .default_size(260.0)
            .min_size(160.0)
            .show(ui, |ui| {
                let tab = self.tabs.get_mut(self.active);
                outliner::show(ui, &mut self.outliner, tab);
            });

        plugin_ui::side_panel(ui, &mut self.plugins, self.tabs.get_mut(self.active));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.viewport(ui, window_moving));

        if let Some(tab) = self.tabs.get_mut(self.active) {
            material_panel::show_assign_dialog(ui.ctx(), tab);
        }
    }
}
