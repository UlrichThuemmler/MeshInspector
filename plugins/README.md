# MeshInspector-Plugins

Plugins erweitern MeshInspector, ohne den Kern schwerer zu machen: Beim Programmstart wird
hier **nichts** gelesen und nichts geladen. Erst ein Klick auf das Stecker-Icon rechts oben
im Viewport liest diesen Ordner ein, und erst der Klick auf „Start" („Starten") lädt die DLL
des einen Plugins.

## Aufbau

```
plugins/
  build.bat             baut alles und legt jede DLL neben ihr Manifest
  Cargo.toml            eigener Workspace (unabhängig vom MeshInspector-Crate)
  sdk/                  Rust-SDK: C-ABI (src/abi.rs) und sichere Hülle (src/lib.rs)
  flip_normals/         Beispiel „Mesh-Skript": ohne Panel, verändert das Mesh
  mesh_stats/           Beispiel „Zusatzfunktion": eigenes Panel, Hintergrund-Job
  smart_lod_batcher/    Werkzeug: Seams malen, UVs erzeugen, UV-bewusst reduzieren
                        (eigene README.md)
```

Ein Plugin ist ein **Unterordner mit einer `plugin.toml`**. Ordner ohne Manifest (`sdk`,
`target`) übersieht MeshInspector.

```toml
name = "Flip normals"               # Pflicht, Englisch, erscheint in der Liste
name_de = "Normalen umdrehen"       # optional, deutsche Oberfläche
description = "Flips normals …"     # erscheint unter dem Namen (Englisch)
description_de = "Dreht Normalen …" # optional, deutsche Oberfläche
kind = "mesh-script"                # function | mesh-script | tool (nur Einordnung)
library = "flip_normals.dll"        # Pflicht, relativ zum Plugin-Ordner
abi = 1                             # ABI-Version, für die das Plugin gebaut ist
```

Gelesen wird eine flache TOML-Teilmenge: `schlüssel = "text"` oder `schlüssel = zahl`,
`#` für Kommentare. Unbekannte Schlüssel werden überlesen.

`name` und `description` sind Englisch und zugleich der Rückfall; `name_de` und
`description_de` zeigt die Liste, wenn MeshInspector auf Deutsch eingestellt ist (Zahnrad
rechts oben). Fehlt die deutsche Fassung, steht dort der englische Text. Die Liste wählt bei
jedem Zeichnen neu, eine Umschaltung wirkt also sofort.

## Bauen

```bat
plugins\build.bat
```

baut den Workspace im Release-Modus und kopiert `target\release\<name>.dll` nach
`<name>\<name>.dll`. Das `build.bat` im Projektverzeichnis ruft dieses Skript mit auf.
Die DLLs sind nicht eingecheckt — nach einem frischen Checkout einmal bauen.

Eine geladene DLL bleibt bis zum Programmende geladen (und ist so lange gesperrt). Wer ein
Plugin neu baut, schließt MeshInspector vorher.

## Ein Plugin schreiben (Rust)

1. Ordner `plugins/mein_plugin/` mit `Cargo.toml`, `src/lib.rs` und `plugin.toml` anlegen
   und in `plugins/Cargo.toml` unter `members` eintragen.

   ```toml
   [package]
   name = "mein_plugin"          # so heißt die DLL: mein_plugin.dll
   version.workspace = true
   edition.workspace = true

   [lib]
   crate-type = ["cdylib"]

   [dependencies]
   meshinspector-plugin = { path = "../sdk" }
   ```

2. `Plugin` implementieren und exportieren:

   ```rust
   use meshinspector_plugin::{export_plugin, Job, MeshData, Plugin, Ui};

   struct Scale {
       factor: f32,
   }

   impl Default for Scale {
       fn default() -> Self {
           Self { factor: 2.0 }
       }
   }

   impl Plugin for Scale {
       // Panel: jeden Frame, Main-Thread. Nur zeichnen, nichts rechnen.
       fn ui(&mut self, ui: &Ui) {
           ui.slider_f32("Faktor", &mut self.factor, 0.1, 10.0);
           if ui.button("Skalieren") {
               ui.start_job(0);
           }
       }

       // Arbeit: Hintergrund-Thread, mit Fortschritt und Abbruch.
       fn run(&mut self, _action: u32, job: &Job) {
           let scene = job.scene();
           for mesh in scene.meshes() {
               if job.cancelled() {
                   return;
               }
               job.progress(mesh.index as f32 / scene.mesh_count() as f32, mesh.name);
               let positions: Vec<[f32; 3]> = mesh
                   .positions
                   .iter()
                   .map(|p| p.map(|c| c * self.factor))
                   .collect();
               job.replace_mesh(
                   mesh.index,
                   &MeshData {
                       positions: &positions,
                       ..MeshData::from_view(&mesh)
                   },
               );
           }
           job.commit("Skaliert"); // erscheint als Variante neben „Original"
       }
   }

   export_plugin!(Scale);
   ```

3. `plugins\build.bat` ausführen, MeshInspector starten, Stecker-Icon, „Starten".

Ein Plugin **ohne Panel** setzt `const HAS_PANEL: bool = false;` — dann führt „Start"
sofort `run(0, …)` aus (siehe `flip_normals`).

## Was der Host anbietet

| Bereich | SDK | Hinweise |
|---|---|---|
| Szene lesen | `ui.scene()`, `job.scene()` → `Scene`, `MeshView` | Positionen, Normalen, UVs, Tangenten, Indizes, Material-Abschnitte, Polygonkanten-Flags, Polygonzahl; Materialnamen; selektiertes Mesh; Dateipfad; `revision()` |
| Selektion und Sichtbarkeit | `Scene::mesh_selected`, `selected_meshes`, `mesh_visible`, `visible_meshes` (Kurzformen `Ui::mesh_selected`, `Ui::mesh_visible`, ebenso an `Job`) | Der Nutzer kann mehrere Meshes selektieren (Ctrl+Klick, Shift+Klick, Ctrl+A) und Meshes verstecken (H, Alt+H). `selected_mesh()` liefert weiterhin **ein** Mesh — das zuletzt angeklickte. Versteckte Meshes bleiben Teil der Szene: `mesh_count()`, `mesh()` und `meshes()` enthalten sie, die Indizes verschieben sich nicht. Wer nur verarbeiten will, was der Viewport zeigt, nimmt `visible_meshes()` |
| Meshes schreiben | `Job::replace_mesh`, `add_mesh`, `remove_mesh`, `commit` | Nur `positions` und `indices` sind Pflicht. Tangenten berechnet immer der Host (MikkTSpace). Ein Job darf mehrfach committen (`LOD1`, `LOD2`, …) |
| Panel | `Ui::heading`, `label`, `separator`, `stat`, `button`, `checkbox`, `slider_f32`, `slider_i32`, `input_i32`, `combo` | Immediate Mode: Werte hält das Plugin selbst. `input_i32` ist ein Zahlenfeld zum Ziehen und Tippen, für Werte, die ein Schieberegler nicht trifft |
| Viewport lesen | `Ui::viewport` → `Viewport` | Kamera (`view_proj`, `eye`), Größe und Zeiger des 3D-Viewports im aktuellen Frame: Position, über dem Viewport, Taste gedrückt / gerade gedrückt / gerade losgelassen, Shift/Ctrl/Alt. Daraus rechnet das Plugin seine Strahlen selbst |
| Werkzeug im Viewport | `Ui::capture_pointer`, `Ui::key_pressed` | `capture_pointer(true)` (jeden Frame) reserviert Linksklicks für das Plugin: Der Host selektiert und hebt dann nichts hervor; Kamera per Alt+Links, Mitte und Scroll bleibt. `key_pressed` fragt Buchstaben, Escape, Komma und Punkt (`KEY_ESCAPE`, `KEY_COMMA`, `KEY_PERIOD`) mit genauen Modifikatoren ab und verbraucht die Taste |
| Overlay | `Ui::overlay_lines` | Linienliste (je zwei `LineVertex` eine Linie, RGBA), tiefengetestet gegen die Szene. Bleibt stehen, bis sie ersetzt wird; der Host entfernt sie, wenn das Panel geschlossen wird. Nur senden, wenn sich etwas geändert hat |
| Hintergrundarbeit | `Ui::start_job`, `Job::progress`, `Job::cancelled` | Fortschrittsbalken und „Abbrechen" zeichnet der Host |
| Varianten | `Ui::variants`, `active_variant`, `set_active_variant` | Index 0 ist immer das unveränderte Original |
| Meldungen | `Ui::notice`, `Job::notice` | Erscheinen rechts oben im Viewport |
| Export | `Ui::save_dialog` | Liefert nur den Pfad; die Datei schreibt das Plugin im Job |
| Sprache | `tr(en, de)`, `language()`, `Ui::language`, `Job::language` → `Language` | Die Oberflächensprache des Hosts (Englisch oder Deutsch). Siehe „Zweisprachige Plugins" |

Die Funktionen ab `input_i32` sind nach der ersten Fassung ans Ende von `MiUi` angehängt
worden. Die ABI-Version ist dieselbe geblieben: Ältere Plugins laufen unverändert, und das
SDK prüft vor jedem Aufruf über `MiUi::size`, ob der Host die Funktion schon anbietet
(`viewport` liefert sonst `None`, `input_i32` fällt auf den Schieberegler zurück).

Zuletzt angehängt ist `language` (`MI_LANGUAGE_EN` = 0, `MI_LANGUAGE_DE` = 1), ebenfalls am
Ende von `MiUi` **und** `MiJob`. Ein älterer Host bietet sie nicht an; das SDK meldet dann
Englisch.

Ebenso `mesh_visible` und `mesh_selected`: Sie stehen am Ende von `MiUi` **und** am Ende
von `MiJob` (`MiSceneApi` selbst hat kein Größenfeld und wächst nie), das SDK prüft
`MiUi::size` bzw. `MiJob::size`. Auf einem älteren Host gilt jedes Mesh als sichtbar, und
selektiert ist genau `selected_mesh()`.

**Selektion und Sichtbarkeit im Job:** Ein Job arbeitet auf einem Snapshot. Dazu gehört,
welche Meshes beim Start des Jobs (dem `start_job` im Panel bzw. dem Klick auf „Start")
selektiert und sichtbar waren — `job.scene().mesh_visible(i)` fragt diesen Stand ab, nicht
den aktuellen. Was der Nutzer versteckt oder selektiert, während der Job läuft, sieht erst
der nächste Job. Das Panel sieht dagegen in jedem Frame den aktuellen Stand; ein Wechsel
von Selektion oder Sichtbarkeit ändert `revision()` **nicht** — wer ein Ergebnis daran
hängt, vergleicht die Menge selbst (siehe `mesh_stats`: `selected_meshes()` im Schlüssel).

## Zweisprachige Plugins

MeshInspector hat Englisch (Standard) und Deutsch; der Nutzer schaltet über das Zahnrad rechts
oben um, auch während ein Plugin-Panel offen ist. Ein Plugin zeichnet seine Texte selbst und
folgt der Einstellung so:

```rust
use meshinspector_plugin::{tr, Language};

ui.heading(tr("Paint seams", "Seams malen"));            // feste Texte
let label = match meshinspector_plugin::language() {     // Texte mit Platzhaltern
    Language::En => format!("Show {name}"),
    Language::De => format!("{name} anzeigen"),
};
```

- `tr(en, de)` wählt nach der Sprache des laufenden `ui`- bzw. `run`-Aufrufs. Das SDK setzt
  sie vor jedem Aufruf aus `Ui::language` bzw. `Job::language`; `tr` funktioniert deshalb auch
  tief im Job-Code, ohne dass die Sprache durchgereicht wird.
- **Jeden Frame neu übersetzen**, keine fertigen Panel-Texte im Plugin-Zustand halten. Was ein
  Job als Ergebnis speichert (Statuszeilen, Fehlerlisten), entsteht in der Sprache, die beim
  Start des Jobs galt, und bleibt so stehen, bis der nächste Job läuft.
- Namen von Varianten (`commit`) sind Daten, die der Nutzer nebeneinander vergleicht: Die
  mitgelieferten Plugins übersetzen nur Varianten, die ein reines Ergebnis beschreiben
  (`flip_normals`), nicht `UV` und `Lowpoly`.

## Regeln

- **`ui` muss billig sein.** Es läuft jeden Frame auf dem Main-Thread. Kein Datei-I/O, keine
  Schleifen über große Meshes — dafür `start_job`. An `scene().revision()` erkennt das Panel,
  dass ein Ergebnis veraltet ist (siehe `mesh_stats`).
- **Zeigerarbeit im Panel bleibt klein.** Ein Werkzeug darf pro Frame einige Strahlen gegen
  eine fertige Beschleunigungsstruktur schießen; die Struktur selbst baut ein Job (siehe
  `smart_lod_batcher`: `ACTION_PREPARE`).
- **`ui` und `run` laufen nie gleichzeitig.** Solange ein Job läuft, zeigt der Host statt des
  Panels Fortschritt und „Abbrechen". Deshalb dürfen beide `&mut self` nehmen.
- **Zeiger gelten nur während des Aufrufs.** `MeshView` und alle `&str` vom Host nicht über
  das Ende von `ui`/`run` hinaus aufbewahren — kopieren, was bleiben soll.
- **Koordinaten:** Y-up, rechtshändig, Meter. UV-Ursprung oben links.
- **Kanten-Flags** hängen an der Ecken-Reihenfolge der Dreiecke. Wer Indizes umsortiert,
  zieht die Flags mit (siehe `flip_normals`).
- **Das Original bleibt.** Ein Plugin verändert nie die geladene Szene, es liefert eine neue
  Variante. Der Host prüft sie (Indizes, Längen, NaN, Material-IDs) und lehnt Ungültiges mit
  einer Meldung ab.
- **Panics** fängt das SDK ab und meldet sie im Viewport. Ein Speicherfehler in `unsafe`-Code
  eines Plugins kann MeshInspector dagegen beenden — die DLL läuft im selben Prozess.

## Andere Sprachen

Die Grenze ist reines C. `sdk/src/abi.rs` beschreibt alle Strukturen (`#[repr(C)]`,
Funktionszeiger, UTF-8-Strings mit Länge). Eine DLL ist ein Plugin, wenn sie das Symbol
`meshinspector_plugin_entry(uint32_t host_abi)` exportiert und einen Zeiger auf eine
statische `MiPluginApi` zurückgibt (oder null, wenn sie die ABI-Version nicht kennt).
