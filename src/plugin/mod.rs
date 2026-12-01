//! Plugin-System. Beim Programmstart passiert hier **nichts**: `PluginHost::default()`
//! ist eine leere Struktur. Erst ein Klick auf das Plugin-Icon liest den Ordner
//! `plugins` ein (Thread), erst der Start eines Listeneintrags lädt dessen DLL (Thread),
//! und jede Aktion eines Plugins läuft in einem eigenen Job-Thread. Der Main-Thread
//! holt Ergebnisse einmal pro Frame über Channels ab (`poll`) und ruft höchstens das
//! `ui` des gerade offenen Panels auf.
//!
//! Aufbau: `abi` ist die C-Schnittstelle (dieselbe Datei wie im Plugin-SDK),
//! `manifest` liest `plugin.toml`, `loader` lädt die DLL, `host_api` stellt die
//! Host-Funktionen bereit, `mesh` prüft, was ein Plugin an Geometrie liefert.

// Die ABI-Datei gehört dem SDK-Crate; der Host kompiliert dieselbe Quelle, damit beide
// Seiten nie auseinanderlaufen können.
#[path = "../../plugins/sdk/src/abi.rs"]
pub mod abi;
mod host_api;
mod loader;
pub mod manifest;
mod mesh;

use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;

use crate::i18n::tr;

pub use host_api::ViewportInfo;
use host_api::{JobEvent, JobShared, SceneSnapshot};
use loader::LoadedPlugin;
use manifest::{Localized, PluginInfo, ScanResult};

use crate::tab::Tab;

/// Eine Meldung des Plugin-Systems für `Notices`.
pub enum PluginNotice {
    /// Etwas ist schiefgegangen.
    Warn(String),
    /// Etwas ist fertig geworden (neue Variante).
    Info(String),
}

struct RunningJob {
    /// `Tab::uid` des Tabs, dessen Szene der Job bearbeitet.
    tab_uid: u64,
    shared: Arc<JobShared>,
    events: mpsc::Receiver<JobEvent>,
}

/// Ein geladenes Plugin. Bleibt bis zum Programmende bestehen, damit sein Zustand
/// (Parameter, Ergebnisse) das Schließen des Panels überlebt.
struct Instance {
    dir: PathBuf,
    /// Anzeigename je Sprache, gewählt bei jeder Verwendung (`Localized::get`).
    name: Localized,
    plugin: Arc<LoadedPlugin>,
    job: Option<RunningJob>,
}

struct Loading {
    info: PluginInfo,
    result: mpsc::Receiver<Result<LoadedPlugin, String>>,
}

/// Zustand der Plugin-Liste für die Oberfläche.
pub enum Listing<'a> {
    Scanning,
    Ready(&'a ScanResult),
}

/// Fortschritt eines laufenden Jobs für die Oberfläche.
pub struct JobStatus {
    pub plugin: String,
    pub fraction: f32,
    pub text: String,
}

#[derive(Default)]
pub struct PluginHost {
    list_open: bool,
    scan: Option<mpsc::Receiver<ScanResult>>,
    listing: Option<ScanResult>,
    loading: Vec<Loading>,
    instances: Vec<Instance>,
    /// Index in `instances` des Plugins, dessen Panel rechts offen ist.
    panel: Option<usize>,
    notices: Vec<PluginNotice>,
    /// Viewport-Stand des letzten Frames für das Panel (`Ui::viewport`).
    view: Option<ViewportInfo>,
    /// Das offene Panel hat in seinem letzten `ui` die Linksklicks im Viewport verlangt.
    pointer_captured: bool,
}

impl PluginHost {
    pub fn list_open(&self) -> bool {
        self.list_open
    }

    /// Klick auf das Plugin-Icon. Jedes Öffnen liest den Ordner neu ein, damit neue
    /// Plugins ohne Neustart erscheinen.
    pub fn toggle_list(&mut self) {
        self.list_open = !self.list_open;
        if !self.list_open {
            return;
        }
        self.listing = None;
        let (sender, receiver) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("plugin scan".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                let result = manifest::scan();
                log::info!(
                    "Plugins: {} in {} gefunden ({:.1} ms)",
                    result.plugins.len(),
                    result.dir.display(),
                    started.elapsed().as_secs_f64() * 1000.0
                );
                let _ = sender.send(result);
            });
        match spawned {
            Ok(_) => self.scan = Some(receiver),
            Err(error) => {
                self.list_open = false;
                self.warn(crate::i18n::tr().plugin_folder_error(&error.to_string()));
            }
        }
    }

    pub fn close_list(&mut self) {
        self.list_open = false;
    }

    pub fn listing(&self) -> Listing<'_> {
        match &self.listing {
            Some(result) => Listing::Ready(result),
            None => Listing::Scanning,
        }
    }

    /// Wahr, wenn das Plugin dieses Ordners in dieser Sitzung schon geladen wurde.
    pub fn is_loaded(&self, info: &PluginInfo) -> bool {
        self.instances.iter().any(|i| i.dir == info.dir)
    }

    pub fn is_loading(&self, info: &PluginInfo) -> bool {
        self.loading.iter().any(|l| l.info.dir == info.dir)
    }

    /// Startet einen Listeneintrag: lädt die DLL im Hintergrund oder zeigt ein bereits
    /// geladenes Plugin wieder an.
    pub fn start(&mut self, info: &PluginInfo, tab: Option<&Tab>) {
        self.list_open = false;
        if let Some(problem) = &info.problem {
            self.warn(tr().plugin_problem(info.name.get(), problem));
            return;
        }
        if let Some(index) = self.instances.iter().position(|i| i.dir == info.dir) {
            self.activate(index, tab);
            return;
        }
        if self.is_loading(info) {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let library = info.library.clone();
        let spawned = thread::Builder::new()
            .name(format!("plugin load {}", info.name.en))
            .spawn(move || {
                let started = std::time::Instant::now();
                let result = LoadedPlugin::load(&library);
                log::info!(
                    "Plugin {} geladen: {} ({:.1} ms)",
                    library.display(),
                    if result.is_ok() { "ok" } else { "Fehler" },
                    started.elapsed().as_secs_f64() * 1000.0
                );
                let _ = sender.send(result);
            });
        match spawned {
            Ok(_) => self.loading.push(Loading {
                info: info.clone(),
                result: receiver,
            }),
            Err(error) => self.warn(tr().plugin_problem(info.name.get(), &error.to_string())),
        }
    }

    /// Ein Plugin mit Panel öffnet die Seitenleiste; eines ohne führt sofort Aktion 0 aus.
    fn activate(&mut self, index: usize, tab: Option<&Tab>) {
        if self.instances[index].plugin.has_panel() {
            self.panel = Some(index);
        } else {
            self.start_job(index, 0, tab);
        }
    }

    fn start_job(&mut self, index: usize, action: u32, tab: Option<&Tab>) {
        let instance = &mut self.instances[index];
        let name = instance.name.get().to_owned();
        if instance.job.is_some() {
            self.warn(tr().plugin_still_working(&name));
            return;
        }
        if !instance.plugin.has_jobs() {
            return;
        }
        let Some((tab_uid, snapshot)) = tab.and_then(|t| Some((t.uid, SceneSnapshot::of(t)?)))
        else {
            self.warn(tr().plugin_problem(&name, tr().no_mesh_loaded));
            return;
        };

        let shared = Arc::new(JobShared::default());
        let (sender, events) = mpsc::channel();
        let plugin = Arc::clone(&instance.plugin);
        let job_shared = Arc::clone(&shared);
        let job_name = name.clone();
        let spawned = thread::Builder::new()
            .name(format!("plugin job {name}"))
            .spawn(move || {
                let started = std::time::Instant::now();
                host_api::run_job(&plugin, &job_name, action, snapshot, job_shared, sender);
                log::info!(
                    "Plugin {job_name}: Aktion {action} in {:.0} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            });
        match spawned {
            Ok(_) => {
                instance.job = Some(RunningJob {
                    tab_uid,
                    shared,
                    events,
                })
            }
            Err(error) => self.warn(tr().plugin_problem(&name, &error.to_string())),
        }
    }

    /// Holt Ergebnisse der Hintergrund-Threads ab. Einmal pro Frame, blockiert nie.
    pub fn poll(&mut self, tabs: &mut [Tab], active: usize) {
        if let Some(receiver) = &self.scan {
            match receiver.try_recv() {
                Ok(result) => {
                    self.listing = Some(result);
                    self.scan = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.scan = None;
                    self.list_open = false;
                    self.warn(tr().plugin_folder_unreadable.to_owned());
                }
            }
        }

        let mut finished = Vec::new();
        self.loading.retain(|loading| {
            let result = match loading.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => Err(tr().load_aborted.to_owned()),
            };
            finished.push((loading.info.clone(), result));
            false
        });
        for (info, result) in finished {
            match result {
                Ok(plugin) => {
                    self.instances.push(Instance {
                        dir: info.dir,
                        name: info.name,
                        plugin: Arc::new(plugin),
                        job: None,
                    });
                    self.activate(self.instances.len() - 1, tabs.get(active));
                }
                Err(problem) => self.warn(tr().plugin_problem(info.name.get(), &problem)),
            }
        }

        let mut notices = Vec::new();
        for instance in &mut self.instances {
            let Some(job) = &instance.job else {
                continue;
            };
            let done = loop {
                match job.events.try_recv() {
                    Ok(JobEvent::Notice(text)) => notices.push(PluginNotice::Warn(text)),
                    Ok(JobEvent::Commit { name, scene }) => {
                        // Der Tab kann inzwischen geschlossen sein; dann verfällt das Ergebnis.
                        if let Some(tab) = tabs.iter_mut().find(|t| t.uid == job.tab_uid) {
                            let stats = scene.stats();
                            tab.commit_variant(&name, scene);
                            notices.push(PluginNotice::Info(tr().variant_created(
                                instance.name.get(),
                                &name,
                                &crate::ui::format_count(stats.tris),
                            )));
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break false,
                    // Der Job-Thread ist fertig und hat seinen Sender fallen gelassen.
                    Err(mpsc::TryRecvError::Disconnected) => break true,
                }
            };
            if done {
                instance.job = None;
            }
        }
        self.notices.append(&mut notices);
    }

    /// Wahr, solange etwas im Hintergrund läuft, das ohne Eingaben abgeholt werden muss.
    pub fn busy(&self) -> bool {
        self.scan.is_some()
            || !self.loading.is_empty()
            || self.instances.iter().any(|i| i.job.is_some())
    }

    pub fn take_notices(&mut self) -> Vec<PluginNotice> {
        std::mem::take(&mut self.notices)
    }

    fn warn(&mut self, text: String) {
        self.notices.push(PluginNotice::Warn(text));
    }

    /// Name des Plugins, dessen Panel offen ist.
    pub fn panel_title(&self) -> Option<&str> {
        self.panel.map(|i| self.instances[i].name.get())
    }

    pub fn close_panel(&mut self) {
        self.panel = None;
        self.pointer_captured = false;
    }

    /// `app.rs` meldet nach dem Zeichnen des Viewports, wo er liegt und ob der Zeiger
    /// darüber war; das Panel des nächsten Frames rechnet damit.
    pub fn set_viewport(&mut self, view: Option<ViewportInfo>) {
        self.view = view;
    }

    /// Escape wurde in diesem Frame gedrückt. Der Host verbraucht die Taste selbst,
    /// Plugins fragen sie über `key_pressed` ab.
    pub fn set_escape(&mut self, pressed: bool) {
        if let Some(view) = &mut self.view {
            view.escape = pressed;
        }
    }

    /// Ein Plugin-Werkzeug ist aktiv: Linksklicks im Viewport selektieren nichts.
    pub fn pointer_captured(&self) -> bool {
        self.pointer_captured && self.panel.is_some()
    }

    /// Solange ein Panel offen ist, darf dessen Overlay im Viewport stehen bleiben.
    pub fn overlay_allowed(&self) -> bool {
        self.panel.is_some()
    }

    /// Fortschritt des Jobs, der zum offenen Panel gehört.
    pub fn panel_job(&self) -> Option<JobStatus> {
        self.panel.and_then(|i| self.job_status(i))
    }

    /// Laufende Jobs von Plugins **ohne** offenes Panel — die zeigt der Viewport an.
    pub fn background_jobs(&self) -> Vec<JobStatus> {
        (0..self.instances.len())
            .filter(|i| Some(*i) != self.panel)
            .filter_map(|i| self.job_status(i))
            .collect()
    }

    fn job_status(&self, index: usize) -> Option<JobStatus> {
        let instance = &self.instances[index];
        let (fraction, text) = instance.job.as_ref()?.shared.progress();
        Some(JobStatus {
            plugin: instance.name.get().to_owned(),
            fraction,
            text,
        })
    }

    pub fn cancel_panel_job(&self) {
        if let Some(job) = self.panel.and_then(|i| self.instances[i].job.as_ref()) {
            job.shared.cancel();
        }
    }

    pub fn cancel_background_jobs(&self) {
        for (i, instance) in self.instances.iter().enumerate() {
            if Some(i) != self.panel {
                if let Some(job) = &instance.job {
                    job.shared.cancel();
                }
            }
        }
    }

    /// Lässt das offene Plugin sein Panel zeichnen und führt aus, was es dabei verlangt
    /// (Job starten, Variante wechseln). Nicht aufrufen, solange `panel_job()` etwas
    /// liefert — `ui` und `run` einer Instanz laufen nie gleichzeitig.
    pub fn panel_ui(&mut self, ui: &mut egui::Ui, tab: Option<&mut Tab>) {
        let Some(index) = self.panel else {
            return;
        };
        let instance = &self.instances[index];
        if instance.job.is_some() {
            return;
        }
        let outcome = host_api::run_panel(
            &instance.plugin,
            instance.name.get(),
            ui,
            tab.as_deref(),
            self.view,
        );
        self.pointer_captured = outcome.capture_pointer;
        self.notices
            .extend(outcome.notices.into_iter().map(PluginNotice::Warn));
        if let Some(action) = outcome.start_job {
            self.start_job(index, action, tab.as_deref());
        }
        if let Some(tab) = tab {
            if let Some(lines) = outcome.overlay {
                tab.set_plugin_lines(lines);
                // Das Overlay ändert das Bild, auch wenn sonst nichts geschah.
                ui.ctx().request_repaint();
            }
            if let Some(variant) = outcome.set_variant {
                tab.set_active_variant(variant);
            }
        }
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        for instance in &self.instances {
            match &instance.job {
                // Ein laufender Job benutzt die Instanz noch. Sie wird nicht freigegeben;
                // der Prozess endet ohnehin gleich.
                Some(job) => job.shared.cancel(),
                None => instance.plugin.destroy(),
            }
        }
    }
}
