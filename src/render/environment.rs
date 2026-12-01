//! Welche Umgebung beleuchtet, und wie ein Wechsel abläuft.
//!
//! Ein einziger, langlebiger IBL-Worker-Thread mit eigenem rayon-Pool nimmt Aufträge
//! entgegen: Datei laden (oder das eingebettete Studio), auf Pipeline-Größe bringen,
//! SH9 und Specular-Mips vorberechnen. Der Renderer zeigt die alte Umgebung, bis die neue
//! fertig ist, und tauscht dann. Jeder Auftrag trägt eine Generation; was nicht mehr die
//! neueste ist, wird im Worker abgebrochen und im Renderer verworfen — schnelles
//! Weiterklicken setzt so nie eine veraltete Umgebung zuletzt.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Instant;

use super::ibl::{self, IblData};

/// Quelle der Umgebungsbeleuchtung. `Hdri` ist ein Dateiname im Ordner `hdri` —
/// genau so steht er in `settings.ini` (`hdri=<Name>`, leer = `Builtin`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum EnvironmentSource {
    /// Eingebettetes `assets/studio.hdr`, ohne `has_hdri` die prozedurale Umgebung.
    #[default]
    Builtin,
    Hdri(String),
}

impl EnvironmentSource {
    /// Für das Log (deutsch wie alle Log-Zeilen).
    pub fn label(&self) -> &str {
        match self {
            Self::Builtin => "eingebautes Studio",
            Self::Hdri(name) => name,
        }
    }

    /// Für Meldungen, in der eingestellten Sprache.
    pub fn display_name(&self) -> String {
        match self {
            Self::Builtin => crate::i18n::tr().environment_builtin.to_owned(),
            Self::Hdri(name) => name.clone(),
        }
    }

    /// Aus dem Schlüssel `hdri` der Einstellungen (`None` = eingebautes Studio).
    pub fn from_setting(hdri: Option<&str>) -> Self {
        match hdri {
            Some(name) if !name.trim().is_empty() => Self::Hdri(name.to_owned()),
            _ => Self::Builtin,
        }
    }

    /// Für den Schlüssel `hdri` der Einstellungen.
    pub fn to_setting(&self) -> Option<String> {
        match self {
            Self::Builtin => None,
            Self::Hdri(name) => Some(name.clone()),
        }
    }
}

/// Stand der Umgebung, wie ihn die Auswahl anzeigt.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EnvironmentStatus {
    /// Was gerade beleuchtet; `None`, bis die erste Vorberechnung fertig ist.
    pub shown: Option<EnvironmentSource>,
    /// Was gerade vorberechnet wird.
    pub pending: Option<EnvironmentSource>,
}

impl EnvironmentStatus {
    /// Die Auswahl, die markiert wird: die angeforderte, sonst die sichtbare.
    pub fn selected(&self) -> Option<&EnvironmentSource> {
        self.pending.as_ref().or(self.shown.as_ref())
    }
}

/// Was der Renderer mit einem Ergebnis des Workers tun soll.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Hochladen und ab sofort zeigen.
    Show,
    /// Eine neuere Anforderung läuft schon; verwerfen.
    Stale,
    /// Laden fehlgeschlagen. Die bisherige Umgebung bleibt; gab es noch keine
    /// (Start mit defektem oder fehlendem HDRI aus `settings.ini`), wird `fallback`
    /// angefordert.
    Failed { fallback: Option<EnvironmentSource> },
}

/// Generationen und Zustand, ohne Threads und GPU — damit testbar.
#[derive(Default)]
pub struct EnvironmentState {
    latest: u64,
    status: EnvironmentStatus,
}

impl EnvironmentState {
    pub fn status(&self) -> &EnvironmentStatus {
        &self.status
    }

    /// Neue Anforderung. Liefert die Generation, oder `None`, wenn genau diese Quelle
    /// schon angefordert ist bzw. ohne laufende Anforderung schon gezeigt wird.
    pub fn request(&mut self, source: EnvironmentSource) -> Option<u64> {
        let already = match &self.status.pending {
            Some(pending) => *pending == source,
            None => self.status.shown.as_ref() == Some(&source),
        };
        if already {
            return None;
        }
        self.latest += 1;
        self.status.pending = Some(source);
        Some(self.latest)
    }

    /// Ergebnis einer Generation einordnen.
    pub fn complete(&mut self, generation: u64, ok: bool) -> Outcome {
        if generation != self.latest {
            return Outcome::Stale;
        }
        let Some(source) = self.status.pending.take() else {
            return Outcome::Stale;
        };
        if ok {
            self.status.shown = Some(source);
            return Outcome::Show;
        }
        let fallback = (self.status.shown.is_none() && source != EnvironmentSource::Builtin)
            .then_some(EnvironmentSource::Builtin);
        Outcome::Failed { fallback }
    }
}

struct Request {
    generation: u64,
    source: EnvironmentSource,
}

pub struct Finished {
    pub generation: u64,
    pub source: EnvironmentSource,
    pub result: Result<IblData, String>,
}

/// Der IBL-Worker. Startet mit dem Renderer einen Thread, der bis zum ersten Auftrag
/// schläft; der rayon-Pool entsteht im Thread, nicht im Startpfad.
pub struct IblWorker {
    requests: mpsc::Sender<Request>,
    results: mpsc::Receiver<Finished>,
    /// Neueste Generation, für den Abbruch veralteter Aufträge im Worker.
    latest: Arc<AtomicU64>,
}

impl IblWorker {
    pub fn spawn() -> Self {
        let (request_tx, request_rx) = mpsc::channel::<Request>();
        let (result_tx, result_rx) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let worker_latest = latest.clone();
        let spawned = thread::Builder::new()
            .name("ibl".to_owned())
            .spawn(move || run(request_rx, result_tx, worker_latest));
        if spawned.is_err() {
            log::error!("IBL-Thread konnte nicht gestartet werden, Umgebung bleibt dunkel");
        }
        Self {
            requests: request_tx,
            results: result_rx,
            latest,
        }
    }

    pub fn request(&self, generation: u64, source: EnvironmentSource) {
        self.latest.store(generation, Ordering::Relaxed);
        // Fehlschlag heißt: Worker-Thread gibt es nicht; dann bleibt das Rig allein.
        let _ = self.requests.send(Request { generation, source });
    }

    pub fn poll(&self) -> Option<Finished> {
        self.results.try_recv().ok()
    }
}

fn run(requests: mpsc::Receiver<Request>, results: mpsc::Sender<Finished>, latest: Arc<AtomicU64>) {
    // Eigener Pool mit der Hälfte der Kerne: Die Vorfilterung würde sonst den globalen
    // rayon-Pool füllen und den gleichzeitig startenden Import (3 480 Tris: 14 ms allein,
    // über 300 ms im Wettbewerb) blockieren.
    let threads = (thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        / 2)
    .max(1);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("ibl-{i}"))
        .build()
        .ok();

    while let Ok(mut request) = requests.recv() {
        // Liegen schon neuere Aufträge an, gilt nur der letzte.
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let current = || latest.load(Ordering::Relaxed) == request.generation;
        let started = Instant::now();
        let environment = match &request.source {
            EnvironmentSource::Builtin => Ok(crate::hdri::builtin()),
            EnvironmentSource::Hdri(name) => {
                crate::hdri::resolve(crate::hdri::dir().as_deref(), name)
                    .and_then(|path| crate::hdri::load(&path))
            }
        };
        let loaded_ms = started.elapsed().as_secs_f64() * 1000.0;
        let result = match environment {
            Ok(env) if current() => {
                let compute = || ibl::compute_cancellable(&env, &current);
                let data = match &pool {
                    Some(pool) => pool.install(compute),
                    None => compute(),
                };
                match data {
                    Some(data) => {
                        log::info!(
                            "IBL vorberechnet: {} ({}x{} Equirect, {} Mips), geladen in {:.0} ms, gesamt {:.0} ms",
                            request.source.label(),
                            env.width,
                            env.height,
                            ibl::CUBE_MIPS,
                            loaded_ms,
                            started.elapsed().as_secs_f64() * 1000.0
                        );
                        Ok(data)
                    }
                    None => {
                        log::info!(
                            "IBL abgebrochen: {} (neuere Umgebung angefordert)",
                            request.source.label()
                        );
                        continue;
                    }
                }
            }
            Ok(_) => {
                log::info!(
                    "IBL übersprungen: {} (neuere Umgebung angefordert)",
                    request.source.label()
                );
                continue;
            }
            Err(error) => Err(error),
        };
        if !current() {
            continue;
        }
        // Empfänger weg heißt: Anwendung wird gerade beendet.
        if results
            .send(Finished {
                generation: request.generation,
                source: request.source,
                result,
            })
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdri(name: &str) -> EnvironmentSource {
        EnvironmentSource::Hdri(name.to_owned())
    }

    #[test]
    fn setting_roundtrip() {
        assert_eq!(
            EnvironmentSource::from_setting(None),
            EnvironmentSource::Builtin
        );
        assert_eq!(
            EnvironmentSource::from_setting(Some(" ")),
            EnvironmentSource::Builtin
        );
        assert_eq!(
            EnvironmentSource::from_setting(Some("a.exr")),
            hdri("a.exr")
        );
        assert_eq!(EnvironmentSource::Builtin.to_setting(), None);
        assert_eq!(hdri("a.exr").to_setting(), Some("a.exr".to_owned()));
    }

    #[test]
    fn last_request_wins() {
        let mut state = EnvironmentState::default();
        let builtin = state.request(EnvironmentSource::Builtin).expect("Start");
        assert_eq!(state.complete(builtin, true), Outcome::Show);

        // Schnell hintereinander geklickt: a, b, c. Nur c darf gezeigt werden,
        // auch wenn a und b später eintreffen.
        let a = state.request(hdri("a.hdr")).expect("a");
        let b = state.request(hdri("b.hdr")).expect("b");
        let c = state.request(hdri("c.exr")).expect("c");
        assert!(a < b && b < c);
        assert_eq!(state.status().selected(), Some(&hdri("c.exr")));
        assert_eq!(state.complete(c, true), Outcome::Show);
        assert_eq!(state.complete(a, true), Outcome::Stale);
        assert_eq!(state.complete(b, true), Outcome::Stale);
        assert_eq!(state.status().shown, Some(hdri("c.exr")));
        assert_eq!(state.status().pending, None);
    }

    #[test]
    fn old_environment_stays_until_the_new_one_is_ready() {
        let mut state = EnvironmentState::default();
        let first = state.request(hdri("a.hdr")).expect("a");
        state.complete(first, true);
        state.request(hdri("b.hdr")).expect("b");
        assert_eq!(state.status().shown, Some(hdri("a.hdr")));
        assert_eq!(state.status().pending, Some(hdri("b.hdr")));
    }

    #[test]
    fn repeated_clicks_do_not_restart() {
        let mut state = EnvironmentState::default();
        let first = state.request(hdri("a.hdr")).expect("a");
        assert_eq!(state.request(hdri("a.hdr")), None, "läuft schon");
        state.complete(first, true);
        assert_eq!(state.request(hdri("a.hdr")), None, "wird schon gezeigt");
        // Zurück zur gezeigten Umgebung, während eine andere rechnet: neue Generation,
        // damit die laufende verworfen wird.
        let b = state.request(hdri("b.hdr")).expect("b");
        let back = state.request(hdri("a.hdr")).expect("zurück");
        assert_eq!(state.complete(b, true), Outcome::Stale);
        assert_eq!(state.complete(back, true), Outcome::Show);
        assert_eq!(state.status().shown, Some(hdri("a.hdr")));
    }

    #[test]
    fn failure_at_start_falls_back_to_builtin() {
        let mut state = EnvironmentState::default();
        let broken = state.request(hdri("kaputt.exr")).expect("Start");
        assert_eq!(
            state.complete(broken, false),
            Outcome::Failed {
                fallback: Some(EnvironmentSource::Builtin)
            }
        );
        let builtin = state.request(EnvironmentSource::Builtin).expect("Fallback");
        assert_eq!(state.complete(builtin, true), Outcome::Show);
        assert_eq!(state.status().shown, Some(EnvironmentSource::Builtin));
    }

    #[test]
    fn failure_at_runtime_keeps_the_current_environment() {
        let mut state = EnvironmentState::default();
        let a = state.request(hdri("a.hdr")).expect("a");
        state.complete(a, true);
        let broken = state.request(hdri("kaputt.exr")).expect("kaputt");
        assert_eq!(
            state.complete(broken, false),
            Outcome::Failed { fallback: None }
        );
        assert_eq!(state.status().shown, Some(hdri("a.hdr")));
        assert_eq!(state.status().pending, None);
        // Danach darf dieselbe Datei erneut versucht werden (vielleicht inzwischen repariert).
        assert!(state.request(hdri("kaputt.exr")).is_some());
    }

    #[test]
    fn worker_delivers_only_the_latest_generation() {
        let worker = IblWorker::spawn();
        let mut state = EnvironmentState::default();
        // Drei Anforderungen ohne Pause; der Worker darf ältere überspringen.
        for name in ["fehlt-a.hdr", "fehlt-b.hdr"] {
            let generation = state.request(hdri(name)).expect("neu");
            worker.request(generation, hdri(name));
        }
        let generation = state.request(EnvironmentSource::Builtin).expect("neu");
        worker.request(generation, EnvironmentSource::Builtin);

        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        let shown = loop {
            assert!(Instant::now() < deadline, "Worker antwortet nicht");
            if let Some(finished) = worker.poll() {
                if state.complete(finished.generation, finished.result.is_ok()) == Outcome::Show {
                    break finished.source;
                }
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(shown, EnvironmentSource::Builtin);
        assert_eq!(state.status().pending, None);
    }
}
