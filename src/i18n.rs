//! Alle Texte, die die Exe selbst zeichnet, in Englisch und Deutsch.
//! Englisch ist Standard und Fallback für jeden unbekannten Sprachwert.
//!
//! Feste Texte sind Felder von [`Texts`], Texte mit Platzhaltern Methoden mit einem
//! `match` über die Sprache. `EN` und `DE` sind `const`: Fehlt einer Sprache ein Feld oder
//! ein Zweig, baut das Projekt nicht — eine vergessene Übersetzung fällt beim Kompilieren
//! auf, nicht beim Nutzer.
//!
//! Die aktive Sprache ist ein prozessweites Atomic und kein UI-Zustand, weil auch
//! Hintergrund-Threads (Import, Texturen, Plugin-Jobs) Meldungen formulieren. Gelesen wird
//! über [`tr`] jedes Mal neu, damit eine Umschaltung sofort wirkt.
//!
//! Nicht hier: `log::`-Zeilen (Entwickler-Log, Messpunkte für Skripte) und die Panels der
//! Plugins, die ihre Texte selbst zeichnen.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// Standard und Fallback für jeden unbekannten Wert.
    #[default]
    En,
    De,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::En, Language::De];

    /// Schlüssel in `settings.ini`.
    pub fn code(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::De => "de",
        }
    }

    /// Unbekannte Codes ergeben `None`; der Aufrufer fällt dann auf Englisch zurück.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    /// Name der Sprache in ihr selbst — so findet man sie auch, wenn man die gerade
    /// eingestellte Sprache nicht lesen kann.
    pub fn native_name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::De => "Deutsch",
        }
    }
}

static ACTIVE: AtomicU8 = AtomicU8::new(Language::En as u8);

pub fn set_language(language: Language) {
    ACTIVE.store(language as u8, Ordering::Relaxed);
}

pub fn language() -> Language {
    match ACTIVE.load(Ordering::Relaxed) {
        x if x == Language::De as u8 => Language::De,
        _ => Language::En,
    }
}

/// Die Texte der aktiven Sprache. Nicht über Frames hinweg festhalten.
pub fn tr() -> &'static Texts {
    texts(language())
}

pub fn texts(language: Language) -> &'static Texts {
    match language {
        Language::En => &EN,
        Language::De => &DE,
    }
}

/// Erzeugt `Texts` mit je einem `&'static str` pro Name und (für Tests) eine Liste aller
/// Felder, damit „kein Text ist leer" ohne Aufzählung von Hand prüfbar bleibt.
macro_rules! texts {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {
        pub struct Texts {
            pub lang: Language,
            /// Hotkey-Liste des Hilfe-Overlays: (Taste, Wirkung).
            pub controls: &'static [(&'static str, &'static str)],
            $($(#[$meta])* pub $name: &'static str,)*
        }

        impl Texts {
            #[cfg(test)]
            fn fields(&self) -> Vec<(&'static str, &'static str)> {
                vec![$((stringify!($name), self.$name),)*]
            }
        }
    };
}

texts! {
    /// Tausendertrennzeichen der Zähler (Statistik, Outliner).
    thousands_separator,

    // Viewport
    drop_hint,
    drop_overlay,
    file_filter_models,
    test_scene_title,
    untitled,
    help_tooltip,
    stat_meshes,
    stat_tris,
    stat_polys,
    stat_vertices,
    mode_wire,
    mode_split_normals,
    mode_checker,
    mode_normal_map,
    mode_shadow,
    mode_ssao,
    uv_fill,
    uv_fill_tooltip,
    tiles_fewer,
    tiles_drag,
    tiles_more,

    // Outliner und Tab-Leiste
    search_hint,
    column_name,
    column_tris,
    no_file_loaded,
    scene_loading,
    no_matches,

    // Material-Leiste und Zuweisungsdialog
    normal_convention_tooltip,
    assign_title,
    material_label,
    directx_convention,
    assign,
    cancel,

    // Plugins
    plugins_tooltip,
    jobs_cancel_tooltip,
    plugins_heading,
    reading_folder,
    no_plugin_folder,
    no_plugins_found,
    plugin_loading,
    plugin_open,
    plugin_start,
    plugin_start_tooltip,
    kind_function,
    kind_mesh_script,
    kind_tool,
    variant_tooltip,
    uv_space_tooltip,
    uv_space_no_uvs,
    close,
    close_panel_tooltip,
    working,
    plugin_folder_unreadable,
    no_mesh_loaded,
    load_aborted,
    no_entry_symbol,
    function_table_incomplete,
    no_panel_no_action,
    init_failed,
    manifest_name_missing,
    manifest_library_missing,
    manifest_library_outside,
    mesh_without_data,
    mesh_not_multiple_of_three,
    mesh_too_large,
    normals_mismatch,
    uvs_mismatch,
    edge_flags_mismatch,
    mesh_not_finite,
    sections_empty,
    sections_layout,
    sections_incomplete,
    mesh_data_missing,
    mesh_data_unaligned,
    positions_missing,
    indices_missing,
    result_without_meshes,

    // Import und Texturen
    import_empty,
    import_aborted,
    glb_without_bin,
    data_uri_without_payload,
    image_empty,
    mip_data_short,
    decode_thread_ended,

    // Einstellungen
    settings_tooltip,
    settings_heading,
    language_heading,
    environment_heading,
    wire_color_heading,
    wire_color_tooltip,
    reset,
    wire_color_reset_tooltip,
    display_heading,
    fov_label,
    fov_tooltip,
    normal_length_label,
    normal_length_tooltip,

    // HDRI-Auswahl
    environment_builtin,
    environment_builtin_hint,
    environment_scanning,
    environment_no_dir,
    environment_empty_dir,
    environment_computing,
    hdri_not_plain_name,
    hdri_dir_missing,
    hdri_missing_in_dir,
}

pub const EN: Texts = Texts {
    lang: Language::En,
    controls: &[
        ("Scroll", "Zoom"),
        ("Ctrl + Scroll", "Zoom speed"),
        ("Left mouse button", "Select mesh"),
        ("Ctrl + left mouse button", "Add to / remove from selection"),
        ("Shift + left mouse button", "Select range in the outliner"),
        ("Ctrl + A", "Select all visible meshes"),
        ("Ctrl + I", "Invert selection (visible meshes)"),
        ("H", "Hide selection"),
        ("Alt + H", "Unhide hidden meshes"),
        ("Middle mouse button", "Pan viewport"),
        ("Alt + left mouse button", "Orbit camera"),
        ("Alt + middle mouse button", "Rotate lighting"),
        ("F", "Frame selection, otherwise everything"),
        ("F1", "Wire: polygons → triangulation → off"),
        ("F2 … F6", "Nrm / UV / NMap / Shadow / SSAO"),
        ("F3, then − 30 +", "Checker tiles per UV unit"),
        ("UV-Space tab", "UV layout in 2D, again = 3D"),
        ("UV-Space: Scroll / Middle / F", "Zoom / Pan / 0–1"),
        ("Ctrl + O", "Open file"),
        ("Ctrl + W", "Close active tab"),
        ("Middle mouse button on tab", "Close tab"),
        ("F10,  ß  or  ?", "This list"),
        ("Esc", "Close list"),
    ],
    thousands_separator: ",",

    drop_hint: "Drop FBX or glTF here  ·  Ctrl+O",
    drop_overlay: "Models open a tab · drop textures onto a material card",
    file_filter_models: "3D models",
    test_scene_title: "Test scene",
    untitled: "Untitled",
    help_tooltip: "Show hotkeys (F10)",
    stat_meshes: "Meshes",
    stat_tris: "Tris",
    stat_polys: "Polys",
    stat_vertices: "Vertices",
    mode_wire: "Show Wire (F1): polygons → triangulation → off",
    mode_split_normals: "Show Splitted Vertex Normals (F2)",
    mode_checker: "Show UV, checker with adjustable tiles (F3)",
    mode_normal_map: "Show Normal Map Shade (F4)",
    mode_shadow: "Shadows from the key light (F5)",
    mode_ssao: "Screen-Space Ambient Occlusion (F6)",
    uv_fill: "Fill",
    uv_fill_tooltip: "Fill triangles semi-transparently; overlaps get denser",
    tiles_fewer: "One tile fewer",
    tiles_drag: "Checker: tiles per UV unit — drag or type a number",
    tiles_more: "One tile more",

    search_hint: "Search…",
    column_name: "Name",
    column_tris: "Tris",
    no_file_loaded: "No file loaded",
    scene_loading: "Loading scene…",
    no_matches: "No matches",

    normal_convention_tooltip: "Toggle normal map convention: DX = green down, GL = green up",
    assign_title: "Assign texture",
    material_label: "Material:",
    directx_convention: "DirectX convention (green down)",
    assign: "Assign",
    cancel: "Cancel",

    plugins_tooltip: "Plugins: read and list the \"plugins\" folder",
    jobs_cancel_tooltip: "Click to cancel",
    plugins_heading: "Plugins",
    reading_folder: "Reading folder…",
    no_plugin_folder: "There is no plugin folder yet.",
    no_plugins_found: "No plugins found.",
    plugin_loading: "Loading…",
    plugin_open: "Open",
    plugin_start: "Start",
    plugin_start_tooltip: "Loads the plugin only now and runs it",
    kind_function: "Function",
    kind_mesh_script: "Mesh script",
    kind_tool: "Tool",
    variant_tooltip: "Show variant",
    uv_space_tooltip: "UV layout of the selected variant in 2D; click again for 3D",
    uv_space_no_uvs: "This variant has no UVs",
    close: "Close",
    close_panel_tooltip: "Hide the panel; the plugin keeps its state",
    working: "Working…",
    plugin_folder_unreadable: "Plugin folder could not be read",
    no_mesh_loaded: "no mesh loaded",
    load_aborted: "Loading aborted unexpectedly",
    no_entry_symbol: "not a MeshInspector plugin (entry symbol missing)",
    function_table_incomplete: "the plugin's function table is incomplete",
    no_panel_no_action: "plugin offers neither a panel nor an action",
    init_failed: "plugin could not be initialized",
    manifest_name_missing: "name missing in manifest",
    manifest_library_missing: "library missing in manifest",
    manifest_library_outside: "library must be a relative path inside the plugin folder",
    mesh_without_data: "mesh without vertices or indices",
    mesh_not_multiple_of_three: "positions and indices must be multiples of 3",
    mesh_too_large: "mesh is too large",
    normals_mismatch: "normals do not match the vertex count",
    uvs_mismatch: "UVs do not match the vertex count",
    edge_flags_mismatch: "edge flags do not match the triangle count",
    mesh_not_finite: "mesh contains NaN or infinite values",
    sections_empty: "empty section list",
    sections_layout: "material sections must be contiguous, ordered and multiples of 3",
    sections_incomplete: "material sections do not cover all indices",
    mesh_data_missing: "no mesh data",
    mesh_data_unaligned: "mesh data is not aligned",
    positions_missing: "positions missing",
    indices_missing: "indices missing",
    result_without_meshes: "result without meshes discarded",

    import_empty: "The file contains no geometry",
    import_aborted: "The import was aborted unexpectedly",
    glb_without_bin: "GLB without BIN chunk",
    data_uri_without_payload: "data URI without payload",
    image_empty: "image is empty",
    mip_data_short: "mip data shorter than declared",
    decode_thread_ended: "decode thread ended unexpectedly",

    settings_tooltip: "Settings",
    settings_heading: "Settings",
    language_heading: "Language",
    environment_heading: "Environment (HDRI)",
    wire_color_heading: "Wire color",
    wire_color_tooltip: "Edge color of Show Wire (F1), with opacity",
    reset: "Reset",
    wire_color_reset_tooltip: "Back to the default dark gray",
    display_heading: "Display",
    fov_label: "Field of view",
    fov_tooltip: "Vertical opening angle of the camera. Smaller = longer lens, less perspective",
    normal_length_label: "Normal length",
    normal_length_tooltip:
        "Length of the lines of Show Splitted Vertex Normals (F2), as a factor of the default",

    environment_builtin: "Studio (built-in)",
    environment_builtin_hint: "Embedded studio HDRI, needs no folder",
    environment_scanning: "Reading folder…",
    environment_no_dir: "No \"hdri\" folder found. Put HDR and EXR files in:",
    environment_empty_dir: "No HDR or EXR files in:",
    environment_computing: "Computing lighting…",
    hdri_not_plain_name: "not a plain file name in the \"hdri\" folder",
    hdri_dir_missing: "\"hdri\" folder not found",
    hdri_missing_in_dir: "missing from the \"hdri\" folder",
};

pub const DE: Texts = Texts {
    lang: Language::De,
    controls: &[
        ("Scroll", "Zoom"),
        ("Ctrl + Scroll", "Zoom-Geschwindigkeit"),
        ("Linke Maustaste", "Mesh selektieren"),
        (
            "Ctrl + linke Maustaste",
            "Zur Selektion hinzufügen / abwählen",
        ),
        ("Shift + linke Maustaste", "Bereich im Outliner selektieren"),
        ("Ctrl + A", "Alle sichtbaren Meshes selektieren"),
        ("Ctrl + I", "Selektion umkehren (sichtbare Meshes)"),
        ("H", "Selektion verstecken"),
        ("Alt + H", "Versteckte Meshes einblenden"),
        ("Mittlere Maustaste", "Viewport verschieben"),
        ("Alt + linke Maustaste", "Kamera drehen"),
        ("Alt + mittlere Maustaste", "Beleuchtung drehen"),
        ("F", "Selektion framen, sonst alles"),
        ("F1", "Wire: Polygone → Triangulierung → aus"),
        ("F2 … F6", "Nrm / UV / NMap / Shadow / SSAO"),
        ("F3, dann − 30 +", "Checker-Kacheln je UV-Einheit"),
        ("Reiter UV-Space", "UV-Fläche in 2D, nochmal = 3D"),
        ("UV-Space: Scroll / Mitte / F", "Zoom / Verschieben / 0–1"),
        ("Ctrl + O", "Datei öffnen"),
        ("Ctrl + W", "Aktiven Tab schließen"),
        ("Mittlere Maustaste auf Tab", "Tab schließen"),
        ("F10,  ß  oder  ?", "Diese Liste"),
        ("Esc", "Liste schließen"),
    ],
    thousands_separator: ".",

    drop_hint: "FBX oder glTF hierher ziehen  ·  Ctrl+O",
    drop_overlay: "Modelle öffnen einen Tab · Texturen auf eine Material-Karte ziehen",
    file_filter_models: "3D-Modelle",
    test_scene_title: "Testszene",
    untitled: "Unbenannt",
    // Nicht mehr „(H)": H versteckt inzwischen die Selektion.
    help_tooltip: "Hotkeys anzeigen (F10)",
    stat_meshes: "Meshes",
    stat_tris: "Tris",
    stat_polys: "Polys",
    stat_vertices: "Vertices",
    mode_wire: "Show Wire (F1): Polygone → Triangulierung → aus",
    mode_split_normals: "Show Splitted Vertex Normals (F2)",
    mode_checker: "Show UV, Checker mit einstellbaren Kacheln (F3)",
    mode_normal_map: "Show Normal Map Shade (F4)",
    mode_shadow: "Schatten vom Key Light (F5)",
    mode_ssao: "Screen-Space Ambient Occlusion (F6)",
    uv_fill: "Füllung",
    uv_fill_tooltip: "Dreiecke halbtransparent füllen; Überlappungen werden dichter",
    tiles_fewer: "Eine Kachel weniger",
    tiles_drag: "Checker: Kacheln je UV-Einheit — ziehen oder Zahl eintippen",
    tiles_more: "Eine Kachel mehr",

    search_hint: "Suchen…",
    column_name: "Name",
    column_tris: "Tris",
    no_file_loaded: "Keine Datei geladen",
    scene_loading: "Szene wird geladen…",
    no_matches: "Keine Treffer",

    normal_convention_tooltip:
        "Normal-Map-Konvention umschalten: DX = Grün nach unten, GL = Grün nach oben",
    assign_title: "Textur zuweisen",
    material_label: "Material:",
    directx_convention: "DirectX-Konvention (Grün nach unten)",
    assign: "Zuweisen",
    cancel: "Abbrechen",

    plugins_tooltip: "Plugins: Ordner „plugins\" einlesen und anzeigen",
    jobs_cancel_tooltip: "Klicken bricht ab",
    plugins_heading: "Plugins",
    reading_folder: "Ordner wird gelesen…",
    no_plugin_folder: "Es gibt noch keinen Plugin-Ordner.",
    no_plugins_found: "Keine Plugins gefunden.",
    plugin_loading: "Lädt…",
    plugin_open: "Öffnen",
    plugin_start: "Starten",
    plugin_start_tooltip: "Lädt das Plugin erst jetzt und führt es aus",
    kind_function: "Zusatzfunktion",
    kind_mesh_script: "Mesh-Skript",
    kind_tool: "Werkzeug",
    variant_tooltip: "Variante anzeigen",
    uv_space_tooltip: "UV-Fläche der gewählten Variante in 2D; nochmal klicken zeigt wieder 3D",
    uv_space_no_uvs: "Diese Variante hat keine UVs",
    close: "Schließen",
    close_panel_tooltip: "Panel ausblenden; das Plugin behält seinen Zustand",
    working: "Arbeitet…",
    plugin_folder_unreadable: "Plugin-Ordner konnte nicht gelesen werden",
    no_mesh_loaded: "kein Mesh geladen",
    load_aborted: "Laden unerwartet abgebrochen",
    no_entry_symbol: "kein MeshInspector-Plugin (Einstiegssymbol fehlt)",
    function_table_incomplete: "Funktionstabelle des Plugins ist unvollständig",
    no_panel_no_action: "Plugin bietet weder Panel noch Aktion an",
    init_failed: "Plugin konnte nicht initialisiert werden",
    manifest_name_missing: "name fehlt im Manifest",
    manifest_library_missing: "library fehlt im Manifest",
    manifest_library_outside: "library muss ein relativer Pfad innerhalb des Plugin-Ordners sein",
    mesh_without_data: "Mesh ohne Vertices oder Indizes",
    mesh_not_multiple_of_three: "Positionen und Indizes müssen Vielfache von 3 sein",
    mesh_too_large: "Mesh ist zu groß",
    normals_mismatch: "Normalen passen nicht zur Vertexzahl",
    uvs_mismatch: "UVs passen nicht zur Vertexzahl",
    edge_flags_mismatch: "Kanten-Flags passen nicht zur Dreieckszahl",
    mesh_not_finite: "Mesh enthält NaN oder unendliche Werte",
    sections_empty: "Leere Abschnittsliste",
    sections_layout: "Material-Abschnitte müssen lückenlos, geordnet und Vielfache von 3 sein",
    sections_incomplete: "Material-Abschnitte decken nicht alle Indizes ab",
    mesh_data_missing: "keine Mesh-Daten",
    mesh_data_unaligned: "Mesh-Daten sind nicht ausgerichtet",
    positions_missing: "Positionen fehlen",
    indices_missing: "Indizes fehlen",
    result_without_meshes: "Ergebnis ohne Meshes verworfen",

    import_empty: "Die Datei enthält keine Geometrie",
    import_aborted: "Der Import wurde unerwartet abgebrochen",
    glb_without_bin: "GLB ohne BIN-Chunk",
    data_uri_without_payload: "data-URI ohne Nutzdaten",
    image_empty: "Bild ist leer",
    mip_data_short: "Mip-Daten kürzer als angegeben",
    decode_thread_ended: "Decode-Thread wurde unerwartet beendet",

    settings_tooltip: "Einstellungen",
    settings_heading: "Einstellungen",
    language_heading: "Sprache (Language)",
    environment_heading: "Umgebung (HDRI)",
    wire_color_heading: "Drahtgitterfarbe",
    wire_color_tooltip: "Kantenfarbe von Show Wire (F1), mit Deckkraft",
    reset: "Zurücksetzen",
    wire_color_reset_tooltip: "Zurück auf das Standard-Dunkelgrau",
    display_heading: "Anzeige",
    fov_label: "Sichtfeld",
    fov_tooltip:
        "Vertikaler Öffnungswinkel der Kamera. Kleiner = längere Brennweite, weniger Perspektive",
    normal_length_label: "Normalenlänge",
    normal_length_tooltip:
        "Länge der Linien von Show Splitted Vertex Normals (F2), als Faktor der Standardlänge",

    environment_builtin: "Studio (eingebaut)",
    environment_builtin_hint: "Eingebettetes Studio-HDRI, braucht keinen Ordner",
    environment_scanning: "Ordner wird gelesen…",
    environment_no_dir: "Kein Ordner „hdri\" gefunden. HDR- und EXR-Dateien gehören nach:",
    environment_empty_dir: "Keine HDR- oder EXR-Dateien in:",
    environment_computing: "Beleuchtung wird berechnet…",
    hdri_not_plain_name: "kein schlichter Dateiname im Ordner „hdri\"",
    hdri_dir_missing: "Ordner „hdri\" nicht gefunden",
    hdri_missing_in_dir: "fehlt im Ordner „hdri\"",
};

/// Texte mit Platzhaltern. Jede Methode hat einen Zweig je Sprache.
impl Texts {
    pub fn loading_file(&self, name: &str) -> String {
        match self.lang {
            Language::En => format!("Loading {name}…"),
            Language::De => format!("Lädt {name}…"),
        }
    }

    /// Datei aus der Kommandozeile, die kein Modell ist.
    pub fn unsupported_argument(&self, name: &str) -> String {
        match self.lang {
            Language::En => format!("{name}: file type not supported (FBX, glTF, GLB)"),
            Language::De => format!("{name}: Dateityp nicht unterstützt (FBX, glTF, GLB)"),
        }
    }

    /// Abgelegte Datei, die weder Modell noch Bild ist.
    pub fn unsupported_drop(&self, name: &str) -> String {
        match self.lang {
            Language::En => {
                format!("{name}: file type not supported (FBX, glTF, GLB, PNG, TGA, JPG, DDS)")
            }
            Language::De => {
                format!("{name}: Dateityp nicht unterstützt (FBX, glTF, GLB, PNG, TGA, JPG, DDS)")
            }
        }
    }

    pub fn zoom_speed(&self, speed: f32) -> String {
        match self.lang {
            Language::En => format!("Zoom speed ×{speed:.2}"),
            Language::De => format!("Zoom-Geschwindigkeit ×{speed:.2}"),
        }
    }

    pub fn channel_not_recognized(&self, file: &str) -> String {
        match self.lang {
            Language::En => format!(
                "{file}: channel not recognized — expected suffix _C, _N or _RMA, \
                 or drop the file alone and pick the channel"
            ),
            Language::De => format!(
                "{file}: Kanal nicht erkennbar — Suffix _C, _N oder _RMA erwartet, \
                 oder einzeln ablegen und den Kanal wählen"
            ),
        }
    }

    /// Tooltip eines belegten Textur-Badges.
    pub fn texture_badge(&self, channel: &str, file: &str, width: u32, height: u32) -> String {
        match self.lang {
            Language::En => {
                format!("{channel}: {file}\n{width}×{height} pixels\nClick removes the texture")
            }
            Language::De => {
                format!("{channel}: {file}\n{width}×{height} Pixel\nKlick entfernt die Textur")
            }
        }
    }

    pub fn texture_badge_empty(&self, channel: &str) -> String {
        match self.lang {
            Language::En => format!("{channel}: no texture — drag a file here"),
            Language::De => format!("{channel}: keine Textur — Datei hierher ziehen"),
        }
    }

    pub fn texture_over_gpu_limit(&self, file: &str, width: u32, height: u32, max: u32) -> String {
        match self.lang {
            Language::En => {
                format!("{file}: {width}×{height} pixels exceed the GPU limit of {max}")
            }
            Language::De => {
                format!("{file}: {width}×{height} Pixel übersteigt das GPU-Limit von {max}")
            }
        }
    }

    pub fn plugin_folder_hint(&self, dir: &str) -> String {
        match self.lang {
            Language::En => format!("Plugins are subfolders with a plugin.toml in:\n{dir}"),
            Language::De => {
                format!("Plugins liegen als Unterordner mit einer plugin.toml in:\n{dir}")
            }
        }
    }

    pub fn plugins_expected_in(&self, dir: &str) -> String {
        match self.lang {
            Language::En => format!("Expected: subfolders with a plugin.toml in:\n{dir}"),
            Language::De => {
                format!("Erwartet werden Unterordner mit einer plugin.toml in:\n{dir}")
            }
        }
    }

    pub fn plugin_folder_error(&self, error: &str) -> String {
        format!("{}: {error}", self.plugin_folder_unreadable)
    }

    /// Meldung über ein Plugin aus der Liste: `Plugin „Name": Problem`.
    pub fn plugin_problem(&self, plugin: &str, problem: &str) -> String {
        match self.lang {
            Language::En => format!("Plugin \"{plugin}\": {problem}"),
            Language::De => format!("Plugin „{plugin}\": {problem}"),
        }
    }

    pub fn plugin_still_working(&self, plugin: &str) -> String {
        match self.lang {
            Language::En => format!("Plugin \"{plugin}\" is still working"),
            Language::De => format!("Plugin „{plugin}\" arbeitet noch"),
        }
    }

    pub fn variant_created(&self, plugin: &str, variant: &str, tris: &str) -> String {
        match self.lang {
            Language::En => format!("{plugin}: variant \"{variant}\" with {tris} tris"),
            Language::De => format!("{plugin}: Variante „{variant}\" mit {tris} Tris"),
        }
    }

    pub fn dll_missing(&self, path: &str) -> String {
        match self.lang {
            Language::En => format!("{path} is missing — plugin not built yet?"),
            Language::De => format!("{path} fehlt — Plugin noch nicht gebaut?"),
        }
    }

    pub fn dll_not_loadable(&self, error: &str) -> String {
        match self.lang {
            Language::En => format!("DLL cannot be loaded: {error}"),
            Language::De => format!("DLL lässt sich nicht laden: {error}"),
        }
    }

    pub fn abi_rejected(&self, host: u32) -> String {
        match self.lang {
            Language::En => {
                format!("plugin rejects ABI version {host} of this MeshInspector version")
            }
            Language::De => {
                format!("Plugin lehnt ABI-Version {host} dieser MeshInspector-Version ab")
            }
        }
    }

    pub fn abi_mismatch(&self, plugin: u32, host: u32) -> String {
        match self.lang {
            Language::En => {
                format!("plugin is built for ABI version {plugin}, MeshInspector speaks {host}")
            }
            Language::De => {
                format!("Plugin ist für ABI-Version {plugin}, MeshInspector spricht {host}")
            }
        }
    }

    pub fn manifest_unreadable(&self, file: &str, error: &str) -> String {
        match self.lang {
            Language::En => format!("{file} not readable: {error}"),
            Language::De => format!("{file} nicht lesbar: {error}"),
        }
    }

    pub fn manifest_key_value_expected(&self, line: usize) -> String {
        match self.lang {
            Language::En => format!("line {line}: expected \"key = value\""),
            Language::De => format!("Zeile {line}: „schlüssel = wert\" erwartet"),
        }
    }

    pub fn manifest_value_unreadable(&self, line: usize) -> String {
        match self.lang {
            Language::En => format!("line {line}: value not readable"),
            Language::De => format!("Zeile {line}: Wert nicht lesbar"),
        }
    }

    pub fn manifest_kind_unknown(&self, kind: &str) -> String {
        match self.lang {
            Language::En => format!("kind = \"{kind}\" unknown (function, mesh-script, tool)"),
            Language::De => format!("kind = \"{kind}\" unbekannt (function, mesh-script, tool)"),
        }
    }

    pub fn manifest_abi_not_a_number(&self, value: &str) -> String {
        match self.lang {
            Language::En => format!("abi = \"{value}\" is not a number"),
            Language::De => format!("abi = \"{value}\" ist keine Zahl"),
        }
    }

    pub fn manifest_abi_mismatch(&self, abi: u32, host: u32) -> String {
        match self.lang {
            Language::En => {
                format!("ABI version {abi} does not match this MeshInspector version ({host})")
            }
            Language::De => {
                format!("ABI-Version {abi} passt nicht zu dieser MeshInspector-Version ({host})")
            }
        }
    }

    pub fn index_out_of_range(&self, index: u32, vertices: usize) -> String {
        match self.lang {
            Language::En => format!("index {index} points past the end ({vertices} vertices)"),
            Language::De => format!("Index {index} zeigt hinter das Ende ({vertices} Vertices)"),
        }
    }

    pub fn material_missing(&self, material: u32, count: usize) -> String {
        match self.lang {
            Language::En => format!("material {material} does not exist ({count} material IDs)"),
            Language::De => format!("Material {material} gibt es nicht ({count} Material-IDs)"),
        }
    }

    pub fn mesh_index_missing(&self, index: u32) -> String {
        match self.lang {
            Language::En => format!("mesh {index} does not exist"),
            Language::De => format!("Mesh {index} gibt es nicht"),
        }
    }

    pub fn invalid_mesh(&self, problem: &str) -> String {
        match self.lang {
            Language::En => format!("invalid mesh — {problem}"),
            Language::De => format!("ungültiges Mesh — {problem}"),
        }
    }

    /// Datei (Modell oder Textur) ließ sich nicht lesen.
    pub fn file_unreadable(&self, error: &str) -> String {
        match self.lang {
            Language::En => format!("File could not be read: {error}"),
            Language::De => format!("Datei konnte nicht gelesen werden: {error}"),
        }
    }

    pub fn unsupported_format(&self, extension: &str) -> String {
        match self.lang {
            Language::En => format!("Unsupported format: .{extension}"),
            Language::De => format!("Nicht unterstütztes Format: .{extension}"),
        }
    }

    pub fn gltf_index_out_of_range(&self, mesh: &str) -> String {
        match self.lang {
            Language::En => format!("{mesh}: index outside the vertex data"),
            Language::De => format!("{mesh}: Index außerhalb der Vertex-Daten"),
        }
    }

    pub fn buffer_too_short(&self, index: usize, actual: usize, declared: usize) -> String {
        match self.lang {
            Language::En => {
                format!("buffer {index} is shorter than declared ({actual} < {declared} bytes)")
            }
            Language::De => {
                format!("Buffer {index} ist kürzer als angegeben ({actual} < {declared} Byte)")
            }
        }
    }

    pub fn image_not_decodable(&self, error: &str) -> String {
        match self.lang {
            Language::En => format!("Image could not be decoded: {error}"),
            Language::De => format!("Bild konnte nicht dekodiert werden: {error}"),
        }
    }

    pub fn dds_unsupported_format(&self, found: &str) -> String {
        match self.lang {
            Language::En => format!("only BC1–BC7 are supported, found: {found}"),
            Language::De => format!("nur BC1–BC7 werden unterstützt, gefunden: {found}"),
        }
    }

    /// HDRI-Datei über der Größengrenze, `what` ist „123 MB" oder „20000 × 10000".
    pub fn hdri_too_large(&self, what: &str) -> String {
        match self.lang {
            Language::En => format!("too large ({what})"),
            Language::De => format!("zu groß ({what})"),
        }
    }

    pub fn hdri_unsupported_type(&self, extension: &str) -> String {
        match self.lang {
            Language::En => format!(".{extension} not supported (HDR, EXR)"),
            Language::De => format!(".{extension} nicht unterstützt (HDR, EXR)"),
        }
    }

    /// HDRI ließ sich nicht laden; die bisherige Umgebung bleibt.
    pub fn hdri_failed(&self, name: &str, error: &str) -> String {
        format!("HDRI {name}: {error}")
    }

    /// Gespeichertes HDRI ließ sich beim Start nicht laden.
    pub fn hdri_fallback(&self, name: &str, error: &str) -> String {
        match self.lang {
            Language::En => format!("HDRI {name}: {error} — using the built-in studio"),
            Language::De => format!("HDRI {name}: {error} — nutze eingebautes Studio"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_text_is_empty() {
        for texts in [&EN, &DE] {
            for (name, text) in texts.fields() {
                assert!(!text.trim().is_empty(), "{:?}: {name} ist leer", texts.lang);
            }
            for (key, action) in texts.controls {
                assert!(!key.trim().is_empty() && !action.trim().is_empty());
            }
        }
    }

    #[test]
    fn languages_have_their_own_texts() {
        assert_eq!(EN.lang, Language::En);
        assert_eq!(DE.lang, Language::De);
        assert_eq!(texts(Language::De).lang, Language::De);
        assert_eq!(
            EN.controls.len(),
            DE.controls.len(),
            "Hilfe-Liste gleich lang"
        );
        // Stichproben: eine Sprache hat nicht versehentlich die Texte der anderen.
        assert_eq!(DE.no_file_loaded, "Keine Datei geladen");
        assert_eq!(EN.no_file_loaded, "No file loaded");
        assert_ne!(EN.fields(), DE.fields());
    }

    #[test]
    fn formatted_texts_exist_in_both_languages() {
        let formatters: [fn(&Texts) -> String; 12] = [
            |t| t.loading_file("ARG"),
            |t| t.unsupported_argument("ARG"),
            |t| t.unsupported_drop("ARG"),
            |t| t.channel_not_recognized("ARG"),
            |t| t.texture_badge("ARG", "ARG", 1, 1),
            |t| t.plugin_problem("ARG", "ARG"),
            |t| t.variant_created("ARG", "ARG", "ARG"),
            |t| t.dll_missing("ARG"),
            |t| t.manifest_kind_unknown("ARG"),
            |t| t.invalid_mesh("ARG"),
            |t| t.file_unreadable("ARG"),
            |t| t.dds_unsupported_format("ARG"),
        ];
        for format in formatters {
            let (en, de) = (format(&EN), format(&DE));
            assert!(en.contains("ARG") && de.contains("ARG"), "{en} / {de}");
            assert_ne!(en, de);
        }
        assert!(EN.zoom_speed(1.5).contains("1.50"));
        assert!(DE.zoom_speed(1.5).contains("1.50"));
        assert!(EN.buffer_too_short(1, 2, 3).contains("2 < 3"));
        assert!(DE.buffer_too_short(1, 2, 3).contains("2 < 3"));
    }

    #[test]
    fn language_codes_round_trip_and_fall_back() {
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
        assert_eq!(Language::from_code(" DE "), Some(Language::De));
        assert_eq!(Language::from_code("fr"), None);
        assert_eq!(Language::default(), Language::En);
    }
}
