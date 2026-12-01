//! Ein Tab entspricht einer geladenen Datei samt allem Zustand, der zu ihr gehört:
//! Kamera, Lichtdrehung, Anzeige-Modi, Selektion, GPU-Kopie der Szene, lazy
//! berechnete Zusatzdaten der Anzeige-Modi und die Texturzuweisungen der Material-IDs.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::render::camera::OrbitCamera;
use crate::render::gpu_scene::GpuScene;
use crate::render::uv_space::UvSpace;
use crate::scene::analysis::{Lazy, LineVertex, NormalLines, WireEdges};
use crate::scene::import::{ImportError, ImportJob};
use crate::scene::{Aabb, MaterialId, MeshId, Scene};
use crate::selection::Selection;
use crate::texture::{auto, Channel, MaterialTextures, TextureJob};

/// Vergibt Tab-IDs und Szenen-Revisionen. Beides muss nur eindeutig sein, nicht dicht.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Name der Variante, die der Import liefert.
pub const ORIGINAL_VARIANT: &str = "Original";

/// Eine Fassung der Szene. Die erste ist der Import, weitere liefern Plugins
/// (z. B. LOD-Stufen); der Tab zeigt immer genau eine.
pub struct SceneVariant {
    pub name: String,
    pub scene: Arc<Scene>,
}

pub enum LoadState {
    /// Der Import läuft im Worker-Thread; `Tab::poll` holt das Ergebnis ab.
    Loading(ImportJob),
    /// Die aktive Variante. Szenen sind unveränderlich und werden mit Analyse- und
    /// Plugin-Threads geteilt.
    Ready(Arc<Scene>),
    /// Der Fehler selbst, nicht sein Text: formatiert wird beim Zeichnen, in der dann
    /// aktiven Sprache.
    Failed(ImportError),
}

/// Show Wire schaltet dreistufig durch: aus → Polygone → Triangulierung → aus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WireMode {
    #[default]
    Off,
    /// Kanten der Original-Polygone (Quads, N-Gons) wie in 3ds Max und Blender.
    Polygons,
    /// Alle Dreieckskanten.
    Triangles,
}

impl WireMode {
    pub fn next(self) -> Self {
        match self {
            WireMode::Off => WireMode::Polygons,
            WireMode::Polygons => WireMode::Triangles,
            WireMode::Triangles => WireMode::Off,
        }
    }

    pub fn is_on(self) -> bool {
        self != WireMode::Off
    }
}

/// Standard und Grenzen für die Kacheln des UV-Checkers je UV-Einheit.
pub const CHECKER_TILES_DEFAULT: u32 = 30;
pub const CHECKER_TILES_RANGE: std::ops::RangeInclusive<u32> = 1..=256;

#[derive(Clone, Copy, Debug)]
pub struct ViewModes {
    pub wire: WireMode,
    pub split_normals: bool,
    pub uv_checker: bool,
    /// Kacheln des Checkers je UV-Einheit, in 3D und in der UV-Ansicht dieselben.
    pub checker_tiles: u32,
    pub normal_map_shade: bool,
    /// Shadow Map vom Key Light, standardmäßig an.
    pub shadows: bool,
    /// Screen-Space Ambient Occlusion, standardmäßig an.
    pub ssao: bool,
}

impl Default for ViewModes {
    fn default() -> Self {
        Self {
            wire: WireMode::Off,
            split_normals: false,
            uv_checker: false,
            checker_tiles: CHECKER_TILES_DEFAULT,
            normal_map_shade: false,
            shadows: true,
            ssao: true,
        }
    }
}

/// Eine per Drag & Drop abgelegte Textur, für die der Kanal noch bestätigt wird.
pub struct PendingDrop {
    pub material: MaterialId,
    pub path: PathBuf,
    pub channel: Channel,
    pub normal_directx: bool,
}

pub struct Tab {
    /// Eindeutig über die Laufzeit; Plugin-Jobs finden damit ihren Tab wieder, auch wenn
    /// inzwischen Tabs geschlossen oder gewechselt wurden.
    pub uid: u64,
    pub title: String,
    pub path: Option<PathBuf>,
    pub state: LoadState,
    pub camera: OrbitCamera,
    /// Drehung von Licht-Rig und Environment um die Y-Achse, in Radiant.
    pub light_yaw: f32,
    pub view_modes: ViewModes,
    pub selection: Selection,
    /// Versteckte Meshes (Hotkey H): nicht gezeichnet und im Viewport nicht anklickbar,
    /// im Outliner grau. Nur über `hide_selection` / `unhide_all` ändern, damit
    /// `visibility_version` mitläuft.
    hidden: BTreeSet<MeshId>,
    /// Zählt jede Änderung an `hidden`; der Renderer fragt dann das Picking neu an,
    /// auch wenn Cursor und Kamera ruhen.
    pub visibility_version: u64,
    pub hovered: Option<MeshId>,
    /// Wird vom Renderer beim ersten Frame befüllt und bleibt dann auf der GPU,
    /// damit der Tab-Wechsel nichts neu hochladen muss.
    pub gpu: Option<GpuScene>,
    /// Kanten für Show Wire (Polygone und Triangulierung), berechnet beim ersten Einschalten.
    pub wire_edges: Lazy<WireEdges>,
    /// Normalen-Linien für Show Splitted Vertex Normals, ebenso lazy.
    pub normal_lines: Lazy<NormalLines>,
    /// Texturzuweisung je Material-ID, indiziert über `MaterialId.0`.
    pub materials: Vec<MaterialTextures>,
    /// Zählt jede Änderung an `materials`; der Renderer baut dann die Bind-Groups neu.
    pub materials_version: u64,
    pub texture_jobs: Vec<TextureJob>,
    /// Fehlermeldungen aus Hintergrundarbeit (Texturen, Drops), die `app.rs` als
    /// Meldungen im Viewport zeigt und dabei leert.
    pub notices: Vec<String>,
    pub pending_drop: Option<PendingDrop>,
    /// Alle Fassungen der Szene; `[0]` ist der Import. Leer, solange nichts geladen ist.
    pub variants: Vec<SceneVariant>,
    pub active_variant: usize,
    /// Ändert sich mit jeder sichtbaren Szene (Import, Variantenwechsel). Plugins
    /// erkennen daran, dass ihre Auswertung veraltet ist.
    pub scene_revision: u64,
    /// Linien-Overlay des offenen Plugins (Line-List, tiefengetestet).
    pub plugin_lines: Vec<LineVertex>,
    /// Zählt jede Änderung an `plugin_lines`; der Renderer lädt dann neu hoch.
    pub plugin_lines_version: u64,
    /// 2D-Ansicht der UV-Fläche statt der Szene in 3D (Reiter „UV-Space").
    pub uv_space: UvSpace,
}

impl Tab {
    fn new(title: String, path: Option<PathBuf>, state: LoadState, camera: OrbitCamera) -> Self {
        Self {
            uid: next_id(),
            title,
            path,
            state,
            camera,
            light_yaw: 0.0,
            view_modes: ViewModes::default(),
            selection: Selection::default(),
            hidden: BTreeSet::new(),
            visibility_version: 0,
            hovered: None,
            gpu: None,
            wire_edges: Lazy::NotStarted,
            normal_lines: Lazy::NotStarted,
            materials: Vec::new(),
            materials_version: 0,
            texture_jobs: Vec::new(),
            notices: Vec::new(),
            pending_drop: None,
            variants: Vec::new(),
            active_variant: 0,
            scene_revision: 0,
            plugin_lines: Vec::new(),
            plugin_lines_version: 0,
            uv_space: UvSpace::default(),
        }
    }

    /// Ersetzt das Linien-Overlay des Plugins; eine leere Liste entfernt es.
    pub fn set_plugin_lines(&mut self, lines: Vec<LineVertex>) {
        if lines.is_empty() && self.plugin_lines.is_empty() {
            return;
        }
        self.plugin_lines = lines;
        self.plugin_lines_version += 1;
    }

    fn title_from_path(path: &std::path::Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::i18n::tr().untitled.to_owned())
    }

    pub fn from_scene(title: impl Into<String>, path: Option<PathBuf>, scene: Scene) -> Self {
        let camera = OrbitCamera::framing(&scene.bounds);
        let scene = Arc::new(scene);
        let mut tab = Self::new(
            title.into(),
            path,
            LoadState::Ready(Arc::clone(&scene)),
            camera,
        );
        tab.set_original(scene);
        tab.reset_materials();
        tab
    }

    /// Startet den Import sofort im Hintergrund. Der Tab ist ab jetzt sichtbar.
    pub fn loading(path: PathBuf) -> Self {
        let title = Self::title_from_path(&path);
        let job = ImportJob::spawn(path.clone());
        Self::new(
            title,
            Some(path),
            LoadState::Loading(job),
            OrbitCamera::default(),
        )
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state, LoadState::Loading(_))
    }

    /// Wahr, solange eine Analyse für einen Anzeige-Modus im Hintergrund läuft.
    pub fn analysis_pending(&self) -> bool {
        self.wire_edges.is_pending() || self.normal_lines.is_pending()
    }

    pub fn textures_pending(&self) -> bool {
        !self.texture_jobs.is_empty()
    }

    /// Leere Zuweisungen für alle Material-IDs der Szene, danach Auto-Zuweisung
    /// nach Namenskonvention aus den Ordnern neben der Datei.
    fn reset_materials(&mut self) {
        let count = self.scene().map(|s| s.materials.len()).unwrap_or(0);
        self.materials = vec![MaterialTextures::default(); count];
        self.materials_version += 1;
        self.texture_jobs.clear();

        if let Some(path) = &self.path {
            let matches = auto::find_textures(path, count);
            if !matches.is_empty() {
                log::info!(
                    "{}: {} Texturen automatisch zugeordnet",
                    self.title,
                    matches.len()
                );
            }
            for m in matches {
                self.texture_jobs.push(TextureJob::spawn(
                    m.path,
                    MaterialId(m.material_index as u32),
                    m.channel,
                ));
            }
        }
    }

    /// Lädt eine Textur im Hintergrund und weist sie nach dem Decode zu.
    pub fn assign_texture(&mut self, material: MaterialId, channel: Channel, path: PathBuf) {
        // Eine ältere Anfrage für denselben Slot ist damit hinfällig.
        self.texture_jobs
            .retain(|j| !(j.material == material && j.channel == channel));
        self.texture_jobs
            .push(TextureJob::spawn(path, material, channel));
    }

    pub fn remove_texture(&mut self, material: MaterialId, channel: Channel) {
        if let Some(slot) = self.materials.get_mut(material.0 as usize) {
            slot.clear(channel);
            self.materials_version += 1;
        }
    }

    pub fn toggle_normal_convention(&mut self, material: MaterialId) {
        if let Some(slot) = self.materials.get_mut(material.0 as usize) {
            slot.normal_directx = !slot.normal_directx;
            self.materials_version += 1;
        }
    }

    /// Übernimmt ein fertiges Import-Ergebnis. Gibt `true` zurück, wenn sich der
    /// Zustand geändert hat.
    pub fn poll(&mut self) -> bool {
        let LoadState::Loading(job) = &self.state else {
            return false;
        };
        let Some(result) = job.poll() else {
            return false;
        };
        match result {
            Ok(scene) => {
                self.camera = OrbitCamera::framing(&scene.bounds);
                self.gpu = None;
                self.selection.clear();
                self.set_hidden(BTreeSet::new());
                self.wire_edges = Lazy::NotStarted;
                self.normal_lines = Lazy::NotStarted;
                let scene = Arc::new(scene);
                self.state = LoadState::Ready(Arc::clone(&scene));
                self.set_original(scene);
                self.reset_materials();
            }
            Err(error) => {
                log::warn!("{}: {error}", self.title);
                self.state = LoadState::Failed(error);
            }
        }
        true
    }

    fn set_original(&mut self, scene: Arc<Scene>) {
        self.variants = vec![SceneVariant {
            name: ORIGINAL_VARIANT.to_owned(),
            scene,
        }];
        self.active_variant = 0;
        self.scene_revision = next_id();
    }

    /// Zeigt eine andere Variante. Kamera, Licht und Anzeige-Modi bleiben stehen, damit
    /// man vergleichen kann; alles, was an der Geometrie hängt, wird neu aufgebaut.
    pub fn set_active_variant(&mut self, index: usize) -> bool {
        let Some(variant) = self.variants.get(index) else {
            return false;
        };
        let scene = Arc::clone(&variant.scene);
        self.active_variant = index;
        // Texturzuweisungen hängen an den Material-IDs und bleiben; nur die Geometrie
        // und ihre abgeleiteten Buffer gehören zur alten Variante.
        self.gpu = None;
        self.wire_edges = Lazy::NotStarted;
        self.normal_lines = Lazy::NotStarted;
        self.hovered = None;
        // Selektion und Verstecken überleben den Wechsel je Mesh, wenn die neue Variante
        // unter derselben ID ein Mesh gleichen Namens führt (LOD-Stufen ersetzen Meshes
        // an Ort und Stelle). Alles andere wäre ein anderes Mesh, das nur die ID erbt.
        if let Some(old) = self.scene_arc() {
            let same_mesh = |id: MeshId| {
                old.mesh(id)
                    .zip(scene.mesh(id))
                    .is_some_and(|(a, b)| a.name == b.name)
            };
            let hidden: BTreeSet<MeshId> = self
                .hidden
                .iter()
                .copied()
                .filter(|id| same_mesh(*id))
                .collect();
            self.selection.retain(same_mesh);
            self.set_hidden(hidden);
        }
        self.state = LoadState::Ready(scene);
        self.scene_revision = next_id();
        true
    }

    /// Übernimmt das Ergebnis eines Plugins als Variante und zeigt sie. Eine Variante
    /// gleichen Namens wird überschrieben; das Original (`[0]`) ist nie überschreibbar.
    pub fn commit_variant(&mut self, name: &str, scene: Scene) {
        if self.variants.is_empty() {
            return;
        }
        // Ein Plugin, das seine Variante „Original" nennt, bekommt einen Zusatz.
        let name = if name == ORIGINAL_VARIANT {
            format!("{name} (Plugin)")
        } else {
            name.to_owned()
        };
        let scene = Arc::new(scene);
        let index = match self.variants.iter().skip(1).position(|v| v.name == name) {
            Some(position) => {
                self.variants[position + 1].scene = scene;
                position + 1
            }
            None => {
                self.variants.push(SceneVariant { name, scene });
                self.variants.len() - 1
            }
        };
        self.set_active_variant(index);
    }

    pub fn is_hidden(&self, id: MeshId) -> bool {
        self.hidden.contains(&id)
    }

    pub fn any_hidden(&self) -> bool {
        !self.hidden.is_empty()
    }

    fn set_hidden(&mut self, hidden: BTreeSet<MeshId>) {
        if hidden != self.hidden {
            self.hidden = hidden;
            self.visibility_version += 1;
        }
    }

    /// Hotkey H: versteckt die selektierten Meshes und hebt die Selektion auf — sonst
    /// bliebe eine Selektion zurück, die man im Viewport nicht mehr sieht.
    pub fn hide_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        let mut hidden = self.hidden.clone();
        hidden.extend(self.selection.iter());
        self.set_hidden(hidden);
        self.selection.clear();
    }

    /// Hotkey Alt+H: blendet alles wieder ein. Die Selektion bleibt, wie sie ist.
    pub fn unhide_all(&mut self) {
        self.set_hidden(BTreeSet::new());
    }

    /// Hotkey Ctrl+A: alle **sichtbaren** Meshes. Versteckte bleiben außen vor, damit
    /// „alles" das meint, was man im Viewport sieht; im Outliner lassen sie sich
    /// weiterhin einzeln dazunehmen.
    pub fn select_all(&mut self) {
        let visible = self.visible_ids();
        self.selection.select_all(visible);
    }

    /// Hotkey Ctrl+I: kehrt die Selektion unter den **sichtbaren** Meshes um. Ein
    /// verstecktes Mesh, das über den Outliner selektiert wurde, bleibt selektiert.
    pub fn invert_selection(&mut self) {
        let visible = self.visible_ids();
        self.selection.invert(visible);
    }

    fn visible_ids(&self) -> Vec<MeshId> {
        self.scene()
            .map(|scene| {
                scene
                    .meshes
                    .iter()
                    .map(|m| m.id)
                    .filter(|id| !self.hidden.contains(id))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Bounding-Box aller selektierten Meshes (Hotkey F); `None` ohne Selektion.
    pub fn selection_bounds(&self) -> Option<Aabb> {
        let scene = self.scene()?;
        let bounds = self
            .selection
            .iter()
            .filter_map(|id| scene.mesh(id))
            .fold(Aabb::EMPTY, |b, mesh| b.union(mesh.bounds()));
        (!bounds.is_empty()).then_some(bounds)
    }

    /// Wahr, wenn der Viewport die UV-Fläche statt der Szene zeigt: Der Reiter ist
    /// gewählt **und** die gezeigte Variante hat UVs. Eine Variante ohne UVs fällt auf
    /// 3D zurück, der Reiter bleibt gemerkt und greift bei der nächsten mit UVs wieder.
    pub fn uv_space_active(&self) -> bool {
        self.uv_space.open && self.scene().is_some_and(|scene| scene.has_uvs)
    }

    pub fn scene(&self) -> Option<&Scene> {
        match &self.state {
            LoadState::Ready(scene) => Some(scene),
            _ => None,
        }
    }

    pub fn scene_arc(&self) -> Option<Arc<Scene>> {
        match &self.state {
            LoadState::Ready(scene) => Some(Arc::clone(scene)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::primitives;

    #[test]
    fn variants_keep_the_original_and_overwrite_by_name() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        assert_eq!(tab.variants.len(), 1);
        let first_revision = tab.scene_revision;

        tab.commit_variant("LOD1", primitives::test_scene());
        assert_eq!(tab.variants.len(), 2);
        assert_eq!(tab.active_variant, 1);
        assert_ne!(tab.scene_revision, first_revision);

        // Gleicher Name überschreibt, „Original" bleibt unantastbar.
        tab.commit_variant("LOD1", primitives::test_scene());
        tab.commit_variant(ORIGINAL_VARIANT, primitives::test_scene());
        tab.commit_variant(ORIGINAL_VARIANT, primitives::test_scene());
        let names: Vec<&str> = tab.variants.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Original", "LOD1", "Original (Plugin)"]);

        assert!(tab.set_active_variant(0));
        assert!(!tab.set_active_variant(9));
        assert_eq!(tab.active_variant, 0);
    }

    fn selected(tab: &Tab) -> Vec<u32> {
        tab.selection.iter().map(|id| id.0).collect()
    }

    fn mesh_ids(tab: &Tab) -> Vec<MeshId> {
        tab.scene()
            .map(|s| s.meshes.iter().map(|m| m.id).collect())
            .unwrap_or_default()
    }

    #[test]
    fn hide_takes_the_selection_out_of_view_and_unhide_brings_all_back() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        let ids = mesh_ids(&tab);
        assert!(ids.len() >= 3);

        // Ohne Selektion passiert nichts, auch kein neues Picking.
        tab.hide_selection();
        assert_eq!((tab.any_hidden(), tab.visibility_version), (false, 0));

        tab.selection.set(Some(ids[0]));
        tab.selection.toggle(ids[2]);
        tab.hide_selection();
        assert!(tab.is_hidden(ids[0]) && tab.is_hidden(ids[2]) && !tab.is_hidden(ids[1]));
        assert!(tab.selection.is_empty());
        assert_eq!(tab.visibility_version, 1);

        // Ctrl+A meint die sichtbaren Meshes.
        tab.select_all();
        assert_eq!(selected(&tab).len(), ids.len() - 2);
        assert!(!tab.selection.contains(ids[0]));

        // Ctrl+I ebenso: Aus „alle sichtbaren" wird „keins", die versteckten bleiben außen vor.
        tab.invert_selection();
        assert!(tab.selection.is_empty());
        tab.selection.set(Some(ids[1]));
        tab.invert_selection();
        assert_eq!(selected(&tab).len(), ids.len() - 3);
        assert!(!tab.selection.contains(ids[0]) && !tab.selection.contains(ids[1]));
        // Ein verstecktes, über den Outliner selektiertes Mesh bleibt selektiert.
        tab.selection.set(Some(ids[0]));
        tab.invert_selection();
        assert!(tab.selection.contains(ids[0]) && tab.selection.contains(ids[1]));

        // Ein verstecktes Mesh bleibt im Outliner selektierbar; H ändert dann nichts.
        tab.selection.set(Some(ids[0]));
        tab.hide_selection();
        assert_eq!(tab.visibility_version, 1);

        tab.selection.set(Some(ids[1]));
        tab.unhide_all();
        assert!(!tab.any_hidden());
        assert_eq!(selected(&tab), [ids[1].0]);
        assert_eq!(tab.visibility_version, 2);
        tab.unhide_all();
        assert_eq!(tab.visibility_version, 2);
    }

    #[test]
    fn selection_and_hidden_survive_a_variant_with_matching_meshes() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        let ids = mesh_ids(&tab);
        tab.selection.set(Some(ids[0]));
        tab.hide_selection();
        tab.selection.set(Some(ids[1]));
        tab.selection.toggle(ids[2]);

        // Gleiche Meshes (wie eine LOD-Stufe): beides bleibt.
        tab.commit_variant("LOD1", primitives::test_scene());
        assert!(tab.is_hidden(ids[0]));
        assert_eq!(selected(&tab), [ids[1].0, ids[2].0]);

        // Mesh 1 heißt anders, Mesh 2 fehlt: deren Zustand fällt weg, der Rest bleibt.
        let mut other = primitives::test_scene();
        other.meshes.truncate(2);
        other.meshes[1].name = "etwas anderes".to_owned();
        tab.commit_variant("Umbau", Scene::new(other.meshes, other.materials));
        assert!(tab.is_hidden(ids[0]));
        assert!(tab.selection.is_empty());

        // Zurück zum Original: Mesh 0 ist dort dasselbe und bleibt versteckt.
        assert!(tab.set_active_variant(0));
        assert!(tab.is_hidden(ids[0]));
    }

    #[test]
    fn selection_bounds_cover_all_selected_meshes() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        assert!(tab.selection_bounds().is_none());
        let ids = mesh_ids(&tab);
        tab.selection.set(Some(ids[0]));
        tab.selection.toggle(ids[1]);
        let expected = tab
            .scene()
            .map(|s| s.meshes[0].bounds().union(s.meshes[1].bounds()));
        let bounds = tab.selection_bounds();
        assert_eq!(
            bounds.map(|b| (b.min, b.max)),
            expected.map(|b| (b.min, b.max))
        );
    }

    #[test]
    fn uv_space_follows_the_variant_and_falls_back_without_uvs() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        assert!(!tab.uv_space_active(), "3D ist der Ausgangszustand");
        tab.uv_space.open = true;
        assert!(tab.uv_space_active());

        // Eine Variante ohne UVs zeigt 3D; die Wahl bleibt gemerkt.
        let mut blank = primitives::test_scene().meshes;
        for mesh in &mut blank {
            mesh.uvs.fill(glam::Vec2::ZERO);
        }
        tab.commit_variant("Ohne UV", Scene::new(blank, Vec::new()));
        assert!(tab.uv_space.open && !tab.uv_space_active());

        // Zurück zur Variante mit UVs: Ein Variantenklick ändert die Darstellung nicht.
        tab.set_active_variant(0);
        assert!(tab.uv_space_active());
    }

    #[test]
    fn plugin_overlay_changes_bump_the_version_once() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        let line = |x: f32| LineVertex {
            position: [x, 0.0, 0.0],
            color: [1.0; 4],
        };
        // Leeren eines leeren Overlays ist kein Ereignis: kein Upload, kein neues Bild.
        tab.set_plugin_lines(Vec::new());
        assert_eq!(tab.plugin_lines_version, 0);
        tab.set_plugin_lines(vec![line(0.0), line(1.0)]);
        assert_eq!((tab.plugin_lines.len(), tab.plugin_lines_version), (2, 1));
        tab.set_plugin_lines(Vec::new());
        assert_eq!((tab.plugin_lines.len(), tab.plugin_lines_version), (0, 2));
    }
}
