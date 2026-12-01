//! Die Funktionen, die der Host Plugins über die C-ABI anbietet (`MiUi`, `MiJob`).
//!
//! Hier liegt die zweite Hälfte der Plugin-FFI-Grenze (die erste ist `loader.rs`). Jede
//! `unsafe extern "C" fn` in dieser Datei wird von Plugin-Code aufgerufen, mit dem
//! `ctx`-Zeiger aus der Tabelle, die der Host dem Plugin für genau diesen Aufruf gegeben
//! hat. Daraus folgen die Invarianten, auf die sich alle `SAFETY`-Kommentare stützen:
//!
//! - `ctx` zeigt auf ein lebendes `UiCtx` bzw. `JobCtx`, das bis zur Rückkehr des
//!   Plugin-Aufrufs auf dem Stack von `run_panel` bzw. `run_job` liegt.
//! - Beide sind `repr(C)` mit `SceneCtx` als erstem Feld; die Szenen-Funktionen dürfen
//!   den Zeiger deshalb als `SceneCtx` lesen, egal aus welchem Kontext er stammt.
//! - Zeiger *vom* Plugin (Texte, Mesh-Daten, Ausgabewerte) werden auf null und
//!   Ausrichtung geprüft; ihrer Längenangabe muss der Host glauben — das ist die Grenze
//!   dessen, was sich bei nativem Code prüfen lässt: Eine DLL läuft im selben Prozess.
//!
//! Keine dieser Funktionen darf panicken: ein Panic über eine `extern "C"`-Grenze
//! beendet den Prozess. Deshalb werden Wertebereiche geprüft, bevor egui sie sieht.

use std::borrow::Cow;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use super::abi::{
    self, MiJob, MiLineVertex, MiMeshData, MiMeshView, MiSceneApi, MiSection, MiStr, MiUi,
    MiViewport,
};
use super::loader::LoadedPlugin;
use super::mesh::{self, MeshInput};
use crate::i18n::tr;
use crate::render::camera::OrbitCamera;
use crate::scene::analysis::LineVertex;
use crate::scene::{Mesh, MeshId, MeshSection, Scene};
use crate::tab::{SceneVariant, Tab};

// Plugins lesen `Mesh::sections` direkt als `MiSection`.
const _: () = assert!(
    std::mem::size_of::<MeshSection>() == std::mem::size_of::<MiSection>()
        && std::mem::align_of::<MeshSection>() == std::mem::align_of::<MiSection>()
);

// Plugins liefern Overlay-Linien direkt im Layout von `LineVertex`.
const _: () = assert!(
    std::mem::size_of::<LineVertex>() == std::mem::size_of::<MiLineVertex>()
        && std::mem::align_of::<LineVertex>() == std::mem::align_of::<MiLineVertex>()
);

/// Obergrenze für Overlay-Linien eines Plugins (Vertices). Mehr wäre kein Overlay
/// mehr, sondern ein zweites Mesh — und eine verrutschte Zahl bliebe folgenlos.
const MAX_OVERLAY_VERTICES: usize = 4_000_000;

/// Was das Panel vom Viewport wissen darf. `app.rs` hält den Stand des letzten Frames
/// fest (das Panel wird vor dem Viewport gezeichnet).
#[derive(Clone, Copy)]
pub struct ViewportInfo {
    pub rect: egui::Rect,
    /// Der Zeiger lag über dem Viewport und nicht über einem Knopf oder Panel.
    pub hovered: bool,
    /// Escape wurde in diesem Frame gedrückt (der Host verbraucht die Taste vorher).
    pub escape: bool,
}

/// Längste Zeichenkette, die der Host einem Plugin abnimmt.
const MAX_TEXT: usize = 64 * 1024;

enum NoticeSink {
    /// Panel: wird nach dem `ui`-Aufruf eingesammelt.
    Collected(Vec<String>),
    /// Job: geht sofort an den Main-Thread.
    Channel(mpsc::Sender<JobEvent>),
}

/// Was Panel und Job gemeinsam haben: die Szene zum Lesen und der Weg für Meldungen.
struct SceneCtx {
    plugin_name: String,
    scene: Option<Arc<Scene>>,
    revision: u64,
    meshes: MeshStates,
    path: String,
    notices: NoticeSink,
}

/// Selektion und Sichtbarkeit je Mesh, auf Indizes in `scene.meshes` umgerechnet —
/// Plugins kennen keine `MeshId`. Im Panel der Stand dieses Frames, im Job der Stand
/// beim Start.
#[derive(Clone, Default)]
struct MeshStates {
    /// Das zuletzt angeklickte selektierte Mesh (`Selection::primary`).
    primary: Option<u32>,
    /// Ein Eintrag je Mesh: `STATE_SELECTED`, `STATE_HIDDEN`.
    flags: Vec<u8>,
}

const STATE_SELECTED: u8 = 1;
const STATE_HIDDEN: u8 = 2;

impl MeshStates {
    fn of(tab: &Tab, scene: &Scene) -> Self {
        let primary = tab.selection.primary();
        Self {
            primary: primary
                .and_then(|id| scene.meshes.iter().position(|m| m.id == id))
                .map(|i| i as u32),
            flags: scene
                .meshes
                .iter()
                .map(|m| {
                    let selected = u8::from(tab.selection.contains(m.id)) * STATE_SELECTED;
                    selected | (u8::from(tab.is_hidden(m.id)) * STATE_HIDDEN)
                })
                .collect(),
        }
    }

    fn has(&self, index: u32, state: u8) -> Option<bool> {
        self.flags.get(index as usize).map(|f| f & state != 0)
    }
}

/// Der Stand eines Tabs, den ein Job mitnimmt. Wird auf dem Main-Thread gezogen und
/// bleibt gültig, egal was danach mit dem Tab geschieht (Szenen sind unveränderlich).
pub struct SceneSnapshot {
    scene: Arc<Scene>,
    revision: u64,
    meshes: MeshStates,
    path: String,
}

impl SceneSnapshot {
    pub fn of(tab: &Tab) -> Option<Self> {
        let scene = tab.scene_arc()?;
        let meshes = MeshStates::of(tab, &scene);
        Some(Self {
            scene,
            revision: tab.scene_revision,
            meshes,
            path: path_text(tab),
        })
    }
}

fn path_text(tab: &Tab) -> String {
    tab.path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn mi_str(text: &str) -> MiStr {
    MiStr {
        ptr: text.as_ptr(),
        len: text.len(),
    }
}

/// Liest einen Text vom Plugin. Ungültiges UTF-8 wird ersetzt statt abgelehnt.
///
/// # Safety
/// `text.ptr` muss auf `text.len` lesbare Bytes zeigen oder null sein.
unsafe fn text<'a>(text: MiStr) -> Cow<'a, str> {
    if text.ptr.is_null() || text.len == 0 {
        return Cow::Borrowed("");
    }
    // SAFETY: Zusage des Aufrufers; die Länge wird gedeckelt, nie verlängert.
    let bytes = unsafe { std::slice::from_raw_parts(text.ptr, text.len.min(MAX_TEXT)) };
    String::from_utf8_lossy(bytes)
}

/// # Safety
/// `ctx` muss aus einer Tabelle dieses Moduls stammen (siehe Modul-Kommentar).
unsafe fn scene_ctx<'a>(ctx: *mut c_void) -> &'a mut SceneCtx {
    // SAFETY: `UiCtx` und `JobCtx` sind `repr(C)` mit `SceneCtx` an Offset 0.
    unsafe { &mut *ctx.cast::<SceneCtx>() }
}

// --- Szene lesen und Meldungen: in Panel und Job gleich ---------------------------

unsafe extern "C" fn scene_notice(ctx: *mut c_void, message: MiStr) {
    // SAFETY: siehe Modul-Kommentar.
    let (base, message) = unsafe { (scene_ctx(ctx), text(message)) };
    let message = format!("{}: {message}", base.plugin_name);
    match &mut base.notices {
        NoticeSink::Collected(list) => list.push(message),
        NoticeSink::Channel(sender) => {
            let _ = sender.send(JobEvent::Notice(message));
        }
    }
}

unsafe extern "C" fn scene_revision(ctx: *mut c_void) -> u64 {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.scene.as_ref().map_or(0, |_| base.revision)
}

unsafe extern "C" fn scene_mesh_count(ctx: *mut c_void) -> u32 {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.scene.as_ref().map_or(0, |s| s.meshes.len() as u32)
}

unsafe extern "C" fn scene_mesh(ctx: *mut c_void, index: u32, out: *mut MiMeshView) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    let Some(mesh) = base
        .scene
        .as_ref()
        .and_then(|s| s.meshes.get(index as usize))
    else {
        return false;
    };
    if out.is_null() || !out.is_aligned() {
        return false;
    }
    let view = MiMeshView {
        index,
        name: mi_str(&mesh.name),
        vertex_count: mesh.positions.len() as u32,
        index_count: mesh.indices.len() as u32,
        // glam-Vektoren sind `Pod`; die Slices sind flache Float-Arrays.
        positions: bytemuck::cast_slice::<_, f32>(&mesh.positions).as_ptr(),
        normals: bytemuck::cast_slice::<_, f32>(&mesh.normals).as_ptr(),
        uvs: bytemuck::cast_slice::<_, f32>(&mesh.uvs).as_ptr(),
        tangents: bytemuck::cast_slice::<_, f32>(&mesh.tangents).as_ptr(),
        indices: mesh.indices.as_ptr(),
        // Gleiches Layout, oben per `assert!` festgehalten.
        sections: mesh.sections.as_ptr().cast::<MiSection>(),
        section_count: mesh.sections.len() as u32,
        polygons: mesh.polygons,
        edge_flags: mesh.edge_flags.as_ptr(),
    };
    // SAFETY: `out` ist nicht null und ausgerichtet; das Plugin stellt den Speicher.
    unsafe { out.write(view) };
    true
}

unsafe extern "C" fn scene_material_count(ctx: *mut c_void) -> u32 {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.scene.as_ref().map_or(0, |s| s.materials.len() as u32)
}

unsafe extern "C" fn scene_material_name(ctx: *mut c_void, index: u32) -> MiStr {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.scene
        .as_ref()
        .and_then(|s| s.materials.get(index as usize))
        .map_or(mi_str(""), |m| mi_str(&m.name))
}

unsafe extern "C" fn scene_selected_mesh(ctx: *mut c_void) -> i32 {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.meshes.primary.map_or(-1, |i| i as i32)
}

// Diese beiden stehen nicht in `MiSceneApi` (die Struktur hat kein Größenfeld und darf
// nicht wachsen), sondern am Ende von `MiUi` und `MiJob`. Sie lesen nur `SceneCtx` und
// sind deshalb für beide Tabellen dieselben.

unsafe extern "C" fn scene_mesh_visible(ctx: *mut c_void, index: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.meshes
        .has(index, STATE_HIDDEN)
        .is_some_and(|hidden| !hidden)
}

unsafe extern "C" fn scene_mesh_selected(ctx: *mut c_void, index: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let base = unsafe { scene_ctx(ctx) };
    base.meshes.has(index, STATE_SELECTED).unwrap_or(false)
}

/// Sprache der Oberfläche. Liest nur das prozessweite Atomic und braucht deshalb keinen
/// Kontext — in Panel und Job dieselbe Funktion.
unsafe extern "C" fn host_language(_ctx: *mut c_void) -> u32 {
    match crate::i18n::language() {
        crate::i18n::Language::En => super::abi::MI_LANGUAGE_EN,
        crate::i18n::Language::De => super::abi::MI_LANGUAGE_DE,
    }
}

unsafe extern "C" fn scene_source_path(ctx: *mut c_void) -> MiStr {
    // SAFETY: siehe Modul-Kommentar.
    mi_str(&unsafe { scene_ctx(ctx) }.path)
}

const SCENE_API: MiSceneApi = MiSceneApi {
    notice: scene_notice,
    revision: scene_revision,
    mesh_count: scene_mesh_count,
    mesh: scene_mesh,
    material_count: scene_material_count,
    material_name: scene_material_name,
    selected_mesh: scene_selected_mesh,
    source_path: scene_source_path,
};

// --- Panel -------------------------------------------------------------------------

#[repr(C)]
struct UiCtx<'a> {
    base: SceneCtx,
    ui: &'a mut egui::Ui,
    variants: &'a [SceneVariant],
    active_variant: usize,
    start_job: Option<u32>,
    set_variant: Option<usize>,
    view: Option<ViewportInfo>,
    camera: Option<OrbitCamera>,
    capture_pointer: bool,
    overlay: Option<Vec<LineVertex>>,
}

/// Was ein `ui`-Aufruf vom Host verlangt hat; `PluginHost` führt es danach aus.
#[derive(Default)]
pub struct PanelOutcome {
    pub notices: Vec<String>,
    pub start_job: Option<u32>,
    pub set_variant: Option<usize>,
    /// Das Plugin beansprucht Linksklicks im Viewport (aktives Werkzeug).
    pub capture_pointer: bool,
    /// Neue Overlay-Linien; `None` = das bisherige Overlay bleibt.
    pub overlay: Option<Vec<LineVertex>>,
}

/// Lässt das Plugin sein Panel in `ui` zeichnen. Main-Thread; der Aufrufer stellt sicher,
/// dass kein Job dieser Instanz läuft.
pub fn run_panel(
    plugin: &LoadedPlugin,
    plugin_name: &str,
    ui: &mut egui::Ui,
    tab: Option<&Tab>,
    view: Option<ViewportInfo>,
) -> PanelOutcome {
    let scene = tab.and_then(Tab::scene_arc);
    let mut ctx = UiCtx {
        base: SceneCtx {
            plugin_name: plugin_name.to_owned(),
            meshes: tab
                .zip(scene.as_deref())
                .map(|(tab, scene)| MeshStates::of(tab, scene))
                .unwrap_or_default(),
            revision: tab.map_or(0, |t| t.scene_revision),
            path: tab.map(path_text).unwrap_or_default(),
            scene,
            notices: NoticeSink::Collected(Vec::new()),
        },
        ui,
        variants: tab.map_or(&[], |t| t.variants.as_slice()),
        active_variant: tab.map_or(0, |t| t.active_variant),
        start_job: None,
        set_variant: None,
        view,
        camera: tab.map(|t| t.camera),
        capture_pointer: false,
        overlay: None,
    };
    let table = MiUi {
        size: std::mem::size_of::<MiUi>() as u32,
        ctx: (&raw mut ctx).cast::<c_void>(),
        scene: SCENE_API,
        heading: ui_heading,
        label: ui_label,
        separator: ui_separator,
        stat: ui_stat,
        button: ui_button,
        checkbox: ui_checkbox,
        slider_f32: ui_slider_f32,
        slider_i32: ui_slider_i32,
        combo: ui_combo,
        start_job: ui_start_job,
        variant_count: ui_variant_count,
        variant_name: ui_variant_name,
        active_variant: ui_active_variant,
        set_active_variant: ui_set_active_variant,
        save_dialog: ui_save_dialog,
        input_i32: ui_input_i32,
        viewport: ui_viewport,
        capture_pointer: ui_capture_pointer,
        key_pressed: ui_key_pressed,
        overlay_lines: ui_overlay_lines,
        mesh_visible: scene_mesh_visible,
        mesh_selected: scene_mesh_selected,
        language: host_language,
    };
    plugin.ui(&table);

    let notices = match ctx.base.notices {
        NoticeSink::Collected(list) => list,
        NoticeSink::Channel(_) => Vec::new(),
    };
    PanelOutcome {
        notices,
        start_job: ctx.start_job,
        set_variant: ctx.set_variant,
        capture_pointer: ctx.capture_pointer,
        overlay: ctx.overlay,
    }
}

/// # Safety
/// `ctx` muss aus einer `MiUi`-Tabelle von `run_panel` stammen.
unsafe fn ui_ctx<'a>(ctx: *mut c_void) -> &'a mut UiCtx<'a> {
    // SAFETY: Zusage des Aufrufers; `run_panel` hält das `UiCtx` bis zur Rückkehr.
    unsafe { &mut *ctx.cast::<UiCtx<'a>>() }
}

unsafe extern "C" fn ui_heading(ctx: *mut c_void, label: MiStr) {
    // SAFETY: siehe Modul-Kommentar.
    let (c, label) = unsafe { (ui_ctx(ctx), text(label)) };
    c.ui.strong(label);
}

unsafe extern "C" fn ui_label(ctx: *mut c_void, label: MiStr) {
    // SAFETY: siehe Modul-Kommentar.
    let (c, label) = unsafe { (ui_ctx(ctx), text(label)) };
    c.ui.label(label);
}

unsafe extern "C" fn ui_separator(ctx: *mut c_void) {
    // SAFETY: siehe Modul-Kommentar.
    unsafe { ui_ctx(ctx) }.ui.separator();
}

unsafe extern "C" fn ui_stat(ctx: *mut c_void, name: MiStr, value: MiStr) {
    // SAFETY: siehe Modul-Kommentar.
    let (c, name, value) = unsafe { (ui_ctx(ctx), text(name), text(value)) };
    c.ui.horizontal(|ui| {
        ui.weak(name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(value);
        });
    });
}

unsafe extern "C" fn ui_button(ctx: *mut c_void, label: MiStr) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let (c, label) = unsafe { (ui_ctx(ctx), text(label)) };
    c.ui.button(label).clicked()
}

unsafe extern "C" fn ui_checkbox(ctx: *mut c_void, label: MiStr, value: *mut bool) -> bool {
    if value.is_null() {
        return false;
    }
    // SAFETY: siehe Modul-Kommentar. Der Wert wird als Byte gelesen: Ein C-Plugin
    // könnte etwas anderes als 0/1 hineingeschrieben haben, was als `bool` UB wäre.
    let (c, label, byte) = unsafe { (ui_ctx(ctx), text(label), value.cast::<u8>()) };
    let mut checked = unsafe { byte.read() } != 0;
    let changed = c.ui.checkbox(&mut checked, label).changed();
    // SAFETY: `value` ist nicht null und gehört für die Dauer des Aufrufs dem Plugin.
    unsafe { byte.write(u8::from(checked)) };
    changed
}

unsafe extern "C" fn ui_slider_f32(
    ctx: *mut c_void,
    label: MiStr,
    value: *mut f32,
    min: f32,
    max: f32,
) -> bool {
    // Ein leerer oder NaN-Bereich würde egui in eine Division durch null führen.
    let valid_range = min.is_finite() && max.is_finite() && min < max;
    if value.is_null() || !value.is_aligned() || !valid_range {
        return false;
    }
    // SAFETY: siehe Modul-Kommentar; `value` ist geprüft.
    let (c, label, current) = unsafe { (ui_ctx(ctx), text(label), value.read()) };
    let mut edited = if current.is_finite() {
        current.clamp(min, max)
    } else {
        min
    };
    let changed =
        c.ui.add(egui::Slider::new(&mut edited, min..=max).text(label))
            .changed();
    // SAFETY: wie oben.
    unsafe { value.write(edited) };
    changed
}

unsafe extern "C" fn ui_slider_i32(
    ctx: *mut c_void,
    label: MiStr,
    value: *mut i32,
    min: i32,
    max: i32,
) -> bool {
    if value.is_null() || !value.is_aligned() || min >= max {
        return false;
    }
    // SAFETY: siehe Modul-Kommentar; `value` ist geprüft.
    let (c, label, current) = unsafe { (ui_ctx(ctx), text(label), value.read()) };
    let mut edited = current.clamp(min, max);
    let changed =
        c.ui.add(egui::Slider::new(&mut edited, min..=max).text(label))
            .changed();
    // SAFETY: wie oben.
    unsafe { value.write(edited) };
    changed
}

unsafe extern "C" fn ui_combo(
    ctx: *mut c_void,
    label: MiStr,
    selected: *mut u32,
    items: *const MiStr,
    item_count: u32,
) -> bool {
    if selected.is_null() || !selected.is_aligned() || items.is_null() || !items.is_aligned() {
        return false;
    }
    // SAFETY: siehe Modul-Kommentar; die Zeiger sind geprüft, `item_count` kommt vom
    // Plugin und wird auf eine vernünftige Listenlänge gedeckelt.
    let (c, label, items, current) = unsafe {
        let items = std::slice::from_raw_parts(items, (item_count as usize).min(4096));
        let items: Vec<Cow<'_, str>> = items.iter().map(|item| text(*item)).collect();
        (ui_ctx(ctx), text(label), items, selected.read() as usize)
    };
    if items.is_empty() {
        return false;
    }
    let mut choice = current.min(items.len() - 1);
    let before = choice;
    egui::ComboBox::from_label(label)
        .selected_text(items[choice].as_ref())
        .show_ui(c.ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                if ui
                    .add(egui::Button::selectable(choice == i, item.as_ref()))
                    .clicked()
                {
                    choice = i;
                }
            }
        });
    // SAFETY: wie oben.
    unsafe { selected.write(choice as u32) };
    choice != before
}

unsafe extern "C" fn ui_start_job(ctx: *mut c_void, action: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    // Während `ui` läuft, läuft nach dem Aufrufvertrag kein Job dieser Instanz; es
    // fehlt also höchstens die Szene. Mehrere Anfragen in einem Frame: die erste zählt.
    if c.base.scene.is_none() || c.start_job.is_some() {
        return false;
    }
    c.start_job = Some(action);
    true
}

unsafe extern "C" fn ui_variant_count(ctx: *mut c_void) -> u32 {
    // SAFETY: siehe Modul-Kommentar.
    unsafe { ui_ctx(ctx) }.variants.len() as u32
}

unsafe extern "C" fn ui_variant_name(ctx: *mut c_void, index: u32) -> MiStr {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    c.variants
        .get(index as usize)
        .map_or(mi_str(""), |v| mi_str(&v.name))
}

unsafe extern "C" fn ui_active_variant(ctx: *mut c_void) -> u32 {
    // SAFETY: siehe Modul-Kommentar.
    unsafe { ui_ctx(ctx) }.active_variant as u32
}

unsafe extern "C" fn ui_set_active_variant(ctx: *mut c_void, index: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    if index as usize >= c.variants.len() {
        return false;
    }
    c.set_variant = Some(index as usize);
    true
}

unsafe extern "C" fn ui_save_dialog(
    _ctx: *mut c_void,
    default_name: MiStr,
    extension: MiStr,
    buffer: *mut u8,
    capacity: usize,
) -> usize {
    if buffer.is_null() {
        return 0;
    }
    // SAFETY: siehe Modul-Kommentar.
    let (default_name, extension) = unsafe { (text(default_name), text(extension)) };
    // Wie Ctrl+O: ein modaler Systemdialog auf ausdrücklichen Klick des Nutzers.
    let mut dialog = rfd::FileDialog::new().set_file_name(default_name.as_ref());
    if !extension.is_empty() {
        dialog = dialog.add_filter(extension.as_ref(), &[extension.as_ref()]);
    }
    let Some(path) = dialog.save_file() else {
        return 0;
    };
    let path = path.to_string_lossy();
    if path.len() > capacity {
        return 0;
    }
    // SAFETY: `buffer` ist nicht null und fasst laut Plugin `capacity` Bytes; die
    // Quelle ist ein eigener String und überlappt nicht.
    unsafe { std::ptr::copy_nonoverlapping(path.as_ptr(), buffer, path.len()) };
    path.len()
}

unsafe extern "C" fn ui_input_i32(
    ctx: *mut c_void,
    label: MiStr,
    value: *mut i32,
    min: i32,
    max: i32,
) -> bool {
    if value.is_null() || !value.is_aligned() || min > max {
        return false;
    }
    // SAFETY: siehe Modul-Kommentar; `value` ist geprüft.
    let (c, label, current) = unsafe { (ui_ctx(ctx), text(label), value.read()) };
    let mut edited = current.clamp(min, max);
    let changed =
        c.ui.horizontal(|ui| {
            // Schrittweite relativ zum Wert: Ein Zielwert von 500 und einer von 500 000
            // sollen sich beide in vernünftiger Zeit ziehen lassen.
            let speed = (f64::from(edited.unsigned_abs()) * 0.01).max(1.0);
            let changed = ui
                .add(
                    egui::DragValue::new(&mut edited)
                        .range(min..=max)
                        .speed(speed),
                )
                .changed();
            ui.label(label);
            changed
        })
        .inner;
    // SAFETY: wie oben.
    unsafe { value.write(edited) };
    changed
}

unsafe extern "C" fn ui_viewport(ctx: *mut c_void, out: *mut MiViewport) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    let (Some(view), Some(camera)) = (c.view, c.camera) else {
        return false;
    };
    if out.is_null() || !out.is_aligned() || c.base.scene.is_none() {
        return false;
    }
    let (width, height) = (view.rect.width().max(1.0), view.rect.height().max(1.0));
    let view_proj = camera.projection(width / height) * camera.view();
    let (pointer, down, pressed, released, modifiers) = c.ui.input(|i| {
        (
            i.pointer.latest_pos(),
            i.pointer.primary_down(),
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.modifiers,
        )
    });
    let mut flags = 0;
    let inside = pointer.is_some_and(|p| view.rect.contains(p));
    for (set, bit) in [
        (view.hovered && inside, abi::MI_POINTER_OVER),
        (down, abi::MI_POINTER_DOWN),
        (pressed, abi::MI_POINTER_PRESSED),
        (released, abi::MI_POINTER_RELEASED),
        (modifiers.shift, abi::MI_MOD_SHIFT),
        (modifiers.command, abi::MI_MOD_CTRL),
        (modifiers.alt, abi::MI_MOD_ALT),
    ] {
        if set {
            flags |= bit;
        }
    }
    let pointer = pointer.map_or([0.0, 0.0], |p| {
        [p.x - view.rect.min.x, p.y - view.rect.min.y]
    });
    let viewport = MiViewport {
        width,
        height,
        view_proj: view_proj.to_cols_array(),
        eye: camera.eye().to_array(),
        pointer,
        flags,
    };
    // SAFETY: `out` ist nicht null und ausgerichtet; das Plugin stellt den Speicher.
    unsafe { out.write(viewport) };
    true
}

unsafe extern "C" fn ui_capture_pointer(ctx: *mut c_void, capture: bool) {
    // SAFETY: siehe Modul-Kommentar.
    unsafe { ui_ctx(ctx) }.capture_pointer = capture;
}

unsafe extern "C" fn ui_key_pressed(ctx: *mut c_void, key: u32, modifiers: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    if c.ui.ctx().egui_wants_keyboard_input() {
        return false;
    }
    if key == abi::MI_KEY_ESCAPE {
        // Escape hat `app.rs` am Frame-Anfang schon verbraucht (Hilfe, Plugin-Liste).
        return modifiers == 0 && c.view.is_some_and(|v| v.escape);
    }
    let key = match key {
        abi::MI_KEY_COMMA => Some(egui::Key::Comma),
        abi::MI_KEY_PERIOD => Some(egui::Key::Period),
        _ => char::from_u32(key)
            .filter(char::is_ascii_uppercase)
            .and_then(|letter| egui::Key::from_name(&letter.to_string())),
    };
    let Some(key) = key else {
        return false;
    };
    let wanted = egui::Modifiers {
        alt: modifiers & abi::MI_MOD_ALT != 0,
        shift: modifiers & abi::MI_MOD_SHIFT != 0,
        command: modifiers & abi::MI_MOD_CTRL != 0,
        ..egui::Modifiers::NONE
    };
    // `consume_key` nähme Shift+Z auch für ein gefragtes Z; Plugins unterscheiden
    // Ctrl+Z von Ctrl+Shift+Z, deshalb der genaue Vergleich.
    c.ui.input_mut(|i| i.modifiers.matches_exact(wanted) && i.consume_key(wanted, key))
}

unsafe extern "C" fn ui_overlay_lines(ctx: *mut c_void, vertices: *const MiLineVertex, count: u32) {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { ui_ctx(ctx) };
    let count = (count as usize).min(MAX_OVERLAY_VERTICES) & !1;
    if count == 0 || vertices.is_null() || !vertices.is_aligned() {
        c.overlay = Some(Vec::new());
        return;
    }
    // SAFETY: Zeiger geprüft; die Länge sagt das Plugin zu (gedeckelt). Gleiches Layout
    // wie `LineVertex`, oben per `assert!` festgehalten.
    let lines = unsafe { std::slice::from_raw_parts(vertices.cast::<LineVertex>(), count) };
    // NaN oder unendliche Koordinaten würden die ganze Linienliste unsichtbar machen.
    c.overlay = Some(
        lines
            .chunks_exact(2)
            .filter(|pair| {
                pair.iter()
                    .all(|v| v.position.iter().chain(&v.color).all(|x| x.is_finite()))
            })
            .flatten()
            .copied()
            .collect(),
    );
}

// --- Job ---------------------------------------------------------------------------

/// Zwischen Job-Thread und Main-Thread geteilt: Abbruchwunsch und Fortschritt.
#[derive(Default)]
pub struct JobShared {
    cancel: AtomicBool,
    progress: Mutex<(f32, String)>,
}

impl JobShared {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> (f32, String) {
        // Ein vergifteter Mutex hieße, dass ein Thread beim Schreiben zweier Werte
        // panickte — der Inhalt ist trotzdem brauchbar.
        self.progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

pub enum JobEvent {
    Notice(String),
    /// Eine fertige Szene, die der Tab als Variante `name` übernimmt.
    Commit {
        name: String,
        scene: Scene,
    },
}

enum Slot {
    Keep,
    Replaced(Box<Mesh>),
    Removed,
}

#[repr(C)]
struct JobCtx {
    base: SceneCtx,
    shared: Arc<JobShared>,
    events: mpsc::Sender<JobEvent>,
    /// Arbeitskopie: ein Eintrag je Mesh des Snapshots.
    slots: Vec<Slot>,
    added: Vec<Mesh>,
}

impl JobCtx {
    fn reset(&mut self) {
        let count = self.base.scene.as_ref().map_or(0, |s| s.meshes.len());
        self.slots = (0..count).map(|_| Slot::Keep).collect();
        self.added.clear();
    }

    fn notice(&self, message: impl std::fmt::Display) {
        let _ = self.events.send(JobEvent::Notice(format!(
            "{}: {message}",
            self.base.plugin_name
        )));
    }
}

/// Führt `run(action)` des Plugins aus. Läuft im Job-Thread und kehrt zurück, wenn das
/// Plugin fertig ist; der Main-Thread erkennt das Ende am geschlossenen Channel.
pub fn run_job(
    plugin: &LoadedPlugin,
    plugin_name: &str,
    action: u32,
    snapshot: SceneSnapshot,
    shared: Arc<JobShared>,
    events: mpsc::Sender<JobEvent>,
) {
    let mut ctx = JobCtx {
        base: SceneCtx {
            plugin_name: plugin_name.to_owned(),
            scene: Some(snapshot.scene),
            revision: snapshot.revision,
            meshes: snapshot.meshes,
            path: snapshot.path,
            notices: NoticeSink::Channel(events.clone()),
        },
        shared,
        events,
        slots: Vec::new(),
        added: Vec::new(),
    };
    ctx.reset();
    let table = MiJob {
        size: std::mem::size_of::<MiJob>() as u32,
        ctx: (&raw mut ctx).cast::<c_void>(),
        scene: SCENE_API,
        progress: job_progress,
        cancelled: job_cancelled,
        replace_mesh: job_replace_mesh,
        add_mesh: job_add_mesh,
        remove_mesh: job_remove_mesh,
        commit: job_commit,
        mesh_visible: scene_mesh_visible,
        mesh_selected: scene_mesh_selected,
        language: host_language,
    };
    plugin.run(action, &table);
}

/// # Safety
/// `ctx` muss aus einer `MiJob`-Tabelle von `run_job` stammen.
unsafe fn job_ctx<'a>(ctx: *mut c_void) -> &'a mut JobCtx {
    // SAFETY: Zusage des Aufrufers; `run_job` hält das `JobCtx` bis zur Rückkehr.
    unsafe { &mut *ctx.cast::<JobCtx>() }
}

unsafe extern "C" fn job_progress(ctx: *mut c_void, fraction: f32, label: MiStr) {
    // SAFETY: siehe Modul-Kommentar.
    let (c, label) = unsafe { (job_ctx(ctx), text(label)) };
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    *c.shared
        .progress
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = (fraction, label.into_owned());
}

unsafe extern "C" fn job_cancelled(ctx: *mut c_void) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    unsafe { job_ctx(ctx) }
        .shared
        .cancel
        .load(Ordering::Relaxed)
}

/// Liest ein Plugin-Mesh und baut es über den Import-Weg.
///
/// # Safety
/// `data` muss null sein oder auf ein `MiMeshData` zeigen, dessen Zeiger die
/// angegebenen Längen abdecken.
unsafe fn read_mesh(data: *const MiMeshData, material_count: usize) -> Result<Mesh, String> {
    if data.is_null() || !data.is_aligned() {
        return Err(tr().mesh_data_missing.into());
    }
    /// # Safety
    /// `ptr` muss null sein oder auf `len` Elemente zeigen.
    unsafe fn slice<'a, T>(ptr: *const T, len: usize) -> Result<Option<&'a [T]>, String> {
        if ptr.is_null() {
            return Ok(None);
        }
        if !ptr.is_aligned() {
            return Err(tr().mesh_data_unaligned.into());
        }
        // SAFETY: Zusage des Aufrufers.
        Ok(Some(unsafe { std::slice::from_raw_parts(ptr, len) }))
    }
    // SAFETY: Zusage des Aufrufers; alle Zeiger werden in `slice` geprüft, die Inhalte
    // danach in `mesh::build`.
    unsafe {
        let data = &*data;
        let vertices = data.vertex_count as usize;
        let indices = data.index_count as usize;
        let name = text(data.name);
        let input = MeshInput {
            name: &name,
            positions: slice(data.positions, vertices * 3)?.ok_or(tr().positions_missing)?,
            normals: slice(data.normals, vertices * 3)?,
            uvs: slice(data.uvs, vertices * 2)?,
            indices: slice(data.indices, indices)?.ok_or(tr().indices_missing)?,
            sections: slice(data.sections, data.section_count as usize)?,
            polygons: data.polygons,
            edge_flags: slice(data.edge_flags, indices / 3)?,
        };
        mesh::build(&input, material_count)
    }
}

unsafe extern "C" fn job_replace_mesh(
    ctx: *mut c_void,
    mesh_index: u32,
    data: *const MiMeshData,
) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { job_ctx(ctx) };
    let materials = c.base.scene.as_ref().map_or(0, |s| s.materials.len());
    if mesh_index as usize >= c.slots.len() {
        c.notice(tr().mesh_index_missing(mesh_index));
        return false;
    }
    // SAFETY: `data` kommt vom Plugin und wird in `read_mesh` geprüft.
    match unsafe { read_mesh(data, materials) } {
        Ok(mesh) => {
            c.slots[mesh_index as usize] = Slot::Replaced(Box::new(mesh));
            true
        }
        Err(problem) => {
            c.notice(tr().invalid_mesh(&problem));
            false
        }
    }
}

unsafe extern "C" fn job_add_mesh(ctx: *mut c_void, data: *const MiMeshData) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { job_ctx(ctx) };
    let materials = c.base.scene.as_ref().map_or(0, |s| s.materials.len());
    // SAFETY: `data` kommt vom Plugin und wird in `read_mesh` geprüft.
    match unsafe { read_mesh(data, materials) } {
        Ok(mesh) => {
            c.added.push(mesh);
            true
        }
        Err(problem) => {
            c.notice(tr().invalid_mesh(&problem));
            false
        }
    }
}

unsafe extern "C" fn job_remove_mesh(ctx: *mut c_void, mesh_index: u32) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let c = unsafe { job_ctx(ctx) };
    match c.slots.get_mut(mesh_index as usize) {
        Some(slot) => {
            *slot = Slot::Removed;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn job_commit(ctx: *mut c_void, variant_name: MiStr) -> bool {
    // SAFETY: siehe Modul-Kommentar.
    let (c, variant_name) = unsafe { (job_ctx(ctx), text(variant_name)) };
    let Some(source) = c.base.scene.clone() else {
        return false;
    };
    let slots = std::mem::take(&mut c.slots);
    let mut meshes: Vec<Mesh> = slots
        .into_iter()
        .zip(&source.meshes)
        .filter_map(|(slot, original)| match slot {
            Slot::Keep => Some(original.clone()),
            Slot::Replaced(mesh) => Some(*mesh),
            Slot::Removed => None,
        })
        .collect();
    meshes.append(&mut c.added);
    c.reset();
    if meshes.is_empty() {
        c.notice(tr().result_without_meshes);
        return false;
    }
    // Der ID-Buffer und der Outliner erwarten lückenlose IDs in Reihenfolge.
    for (i, mesh) in meshes.iter_mut().enumerate() {
        mesh.id = MeshId(i as u32);
    }
    let name = if variant_name.trim().is_empty() {
        c.base.plugin_name.clone()
    } else {
        variant_name.trim().to_owned()
    };
    let scene = Scene::new(meshes, source.materials.clone());
    c.events.send(JobEvent::Commit { name, scene }).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::primitives;

    #[test]
    fn plugins_see_selection_and_visibility_by_scene_index() {
        let mut tab = Tab::from_scene("t", None, primitives::test_scene());
        let ids: Vec<MeshId> = tab
            .scene()
            .map(|s| s.meshes.iter().map(|m| m.id).collect())
            .unwrap_or_default();
        tab.selection.set(Some(ids[2]));
        tab.hide_selection();
        tab.selection.set(Some(ids[0]));
        tab.selection.toggle(ids[1]);

        let Some(snapshot) = SceneSnapshot::of(&tab) else {
            panic!("die Testszene ist geladen");
        };
        // Der Snapshot gehört dem Job: Was danach im Tab geschieht, ändert ihn nicht.
        tab.unhide_all();
        tab.selection.clear();

        let mut ctx = SceneCtx {
            plugin_name: String::new(),
            scene: Some(snapshot.scene),
            revision: snapshot.revision,
            meshes: snapshot.meshes,
            path: snapshot.path,
            notices: NoticeSink::Collected(Vec::new()),
        };
        let ptr = (&raw mut ctx).cast::<c_void>();
        // SAFETY: `ptr` zeigt auf ein lebendes `SceneCtx` — genau das, was die
        // Szenen-Funktionen an Offset 0 von `UiCtx` und `JobCtx` erwarten.
        let (visible, selected, primary) = unsafe {
            (
                [0, 1, 2, 3].map(|i| scene_mesh_visible(ptr, i)),
                [0, 1, 2, 3].map(|i| scene_mesh_selected(ptr, i)),
                scene_selected_mesh(ptr),
            )
        };
        // Index 3 gibt es nicht: weder sichtbar noch selektiert.
        assert_eq!(visible, [true, true, false, false]);
        assert_eq!(selected, [true, true, false, false]);
        // Das zuletzt angeklickte Mesh, für Plugins ohne Mehrfachselektion.
        assert_eq!(primary, 1);
    }
}
