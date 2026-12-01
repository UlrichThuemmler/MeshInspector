//! Lädt die DLL eines Plugins und prüft, ob sie zur ABI passt. Zusammen mit
//! `host_api.rs` die einzige Stelle, an der Plugin-Code aufgerufen wird — und damit eine
//! der wenigen `unsafe`-Stellen des Projekts (die anderen: ufbx-FFI, Speicher-Mapping
//! beim Import, Abfrage der Monitor-Frequenz).
//!
//! Wird erst aufgerufen, wenn der Nutzer ein Plugin in der Liste startet, und dann aus
//! einem Hintergrund-Thread: `LoadLibrary` ist Datei-I/O.

use std::ffi::c_void;
use std::path::Path;

use libloading::Library;

use crate::i18n::tr;

use super::abi::{MiEntryFn, MiJob, MiPluginApi, MiUi, ABI_VERSION, ENTRY_SYMBOL};

/// Eine geladene DLL mit erzeugter Plugin-Instanz.
pub struct LoadedPlugin {
    api: &'static MiPluginApi,
    instance: *mut c_void,
}

// SAFETY: Die Instanz ist ein Zeiger auf Zustand, der dem Plugin gehört. Der Host ruft
// `ui` (Main-Thread) und `run` (Job-Thread) nie gleichzeitig auf — `PluginHost` zeigt
// kein Panel, solange ein Job der Instanz läuft — und `destroy` erst, wenn kein Job
// mehr läuft. Damit gibt es zu jedem Zeitpunkt höchstens einen Aufrufer; das ist der
// Vertrag der ABI (abi.rs), den Plugins voraussetzen dürfen.
unsafe impl Send for LoadedPlugin {}
unsafe impl Sync for LoadedPlugin {}

impl LoadedPlugin {
    pub fn load(library: &Path) -> Result<Self, String> {
        if !library.is_file() {
            return Err(tr().dll_missing(&library.display().to_string()));
        }
        // SAFETY: Das Laden führt den Initialisierungscode der DLL aus. Das ist die
        // bewusste Entscheidung des Nutzers, der dieses Plugin in der Liste gestartet
        // hat; der Pfad stammt aus dem Manifest und liegt im Plugin-Ordner.
        let lib =
            unsafe { Library::new(library) }.map_err(|e| tr().dll_not_loadable(&e.to_string()))?;

        // SAFETY: Das Symbol hat laut ABI die Signatur `MiEntryFn`. Der zurückgegebene
        // Zeiger wird vor jeder Verwendung auf null und auf die ABI-Version geprüft;
        // `size` schützt davor, hinter das Ende einer älteren, kürzeren Tabelle zu lesen.
        let api: &'static MiPluginApi = unsafe {
            let entry = lib
                .get::<MiEntryFn>(ENTRY_SYMBOL)
                .map_err(|_| tr().no_entry_symbol.to_owned())?;
            let api = entry(ABI_VERSION);
            if api.is_null() {
                return Err(tr().abi_rejected(ABI_VERSION));
            }
            if (*api).abi_version != ABI_VERSION {
                return Err(tr().abi_mismatch((*api).abi_version, ABI_VERSION));
            }
            if ((*api).size as usize) < std::mem::size_of::<MiPluginApi>() {
                return Err(tr().function_table_incomplete.into());
            }
            &*api
        };
        if api.ui.is_none() && api.run.is_none() {
            return Err(tr().no_panel_no_action.into());
        }

        // SAFETY: `create` stammt aus der eben geprüften Tabelle.
        let instance = unsafe { (api.create)() };
        if instance.is_null() {
            return Err(tr().init_failed.into());
        }

        // Die DLL bleibt bis zum Prozessende geladen: `api` zeigt in ihren Speicher, und
        // ein Entladen unter einem noch laufenden Job-Thread wäre ein Absturz. Bei allen
        // Fehlern oben wird `lib` dagegen gedroppt und die DLL wieder entladen.
        std::mem::forget(lib);
        Ok(Self { api, instance })
    }

    pub fn has_panel(&self) -> bool {
        self.api.ui.is_some()
    }

    pub fn has_jobs(&self) -> bool {
        self.api.run.is_some()
    }

    /// Zeichnet das Panel. Nur vom Main-Thread und nie, während ein Job läuft.
    pub fn ui(&self, ui: &MiUi) {
        if let Some(function) = self.api.ui {
            // SAFETY: Instanz und Tabelle gehören zusammen; `ui` lebt bis zur Rückkehr.
            unsafe { function(self.instance, ui) }
        }
    }

    /// Führt eine Aktion aus. Nur aus dem Job-Thread, höchstens einer je Instanz.
    pub fn run(&self, action: u32, job: &MiJob) {
        if let Some(function) = self.api.run {
            // SAFETY: wie bei `ui`.
            unsafe { function(self.instance, action, job) }
        }
    }

    /// Gibt den Plugin-Zustand frei. Der Aufrufer stellt sicher, dass kein Job läuft
    /// und danach nichts mehr aufgerufen wird (`PluginHost::drop`).
    pub fn destroy(&self) {
        // SAFETY: siehe oben; `instance` kam aus `create` derselben Tabelle.
        unsafe { (self.api.destroy)(self.instance) }
    }
}
