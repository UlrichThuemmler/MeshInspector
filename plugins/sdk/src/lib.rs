//! SDK for MeshInspector plugins written in Rust.
//!
//! A plugin is a `cdylib` crate that implements [`Plugin`] and calls
//! [`export_plugin!`]. The SDK wraps the C ABI in [`abi`] with safe types and catches
//! panics at the boundary, so a bug in a plugin becomes a message in the viewport
//! instead of taking the application down.
//!
//! ```ignore
//! use meshinspector_plugin::{export_plugin, tr, Job, Plugin, Ui};
//!
//! #[derive(Default)]
//! struct Hello { clicks: u32 }
//!
//! impl Plugin for Hello {
//!     fn ui(&mut self, ui: &Ui) {
//!         if ui.button(tr("Click", "Klick")) { self.clicks += 1; }
//!         ui.stat(tr("Clicks", "Klicks"), &self.clicks.to_string());
//!     }
//! }
//!
//! export_plugin!(Hello);
//! ```
//!
//! Language: the host offers English and German. [`tr`] picks the text for the
//! language of the current `ui`/`run` call — the SDK sets it before every call, so it
//! also works deep inside a job without passing anything around. Ask again every frame
//! (or keep the [`Language`] next to stored messages): the user can switch while the
//! panel is open.
//!
//! Threading contract (guaranteed by the host): [`Plugin::ui`] runs on the main thread
//! and must be cheap; [`Plugin::run`] runs on a background thread; the two are never
//! called at the same time for one plugin, which is why both may take `&mut self`.

pub mod abi;

use core::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU8, Ordering};

pub use abi::MiLineVertex as LineVertex;
pub use abi::MiSection as Section;
use abi::{MiJob, MiMeshData, MiMeshView, MiSceneApi, MiStr, MiUi, MiViewport};

/// Keyboard modifiers for [`Ui::key_pressed`].
pub mod modifiers {
    pub const NONE: u32 = 0;
    pub const SHIFT: u32 = super::abi::MI_MOD_SHIFT;
    pub const CTRL: u32 = super::abi::MI_MOD_CTRL;
    pub const ALT: u32 = super::abi::MI_MOD_ALT;
}

/// Key code of Escape for [`Ui::key_pressed`]; letters are passed as `b'A' as u32`.
pub const KEY_ESCAPE: u32 = abi::MI_KEY_ESCAPE;
/// Key codes of `,` and `.` for [`Ui::key_pressed`].
pub const KEY_COMMA: u32 = abi::MI_KEY_COMMA;
pub const KEY_PERIOD: u32 = abi::MI_KEY_PERIOD;

/// Interface language chosen in the host. English is the default and the fallback for
/// hosts that cannot tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    En,
    De,
}

impl Language {
    fn from_raw(raw: u32) -> Self {
        if raw == abi::MI_LANGUAGE_DE {
            Language::De
        } else {
            Language::En
        }
    }

    /// The text for this language.
    pub fn pick<'s>(self, en: &'s str, de: &'s str) -> &'s str {
        match self {
            Language::En => en,
            Language::De => de,
        }
    }
}

/// Language of the `ui`/`run` call in progress. One per DLL (the SDK is linked into
/// each plugin); `ui` and `run` of a plugin never overlap, so one value suffices.
static CURRENT_LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// Language of the current `ui` or `run` call, set by the SDK before it calls the plugin.
pub fn language() -> Language {
    match CURRENT_LANGUAGE.load(Ordering::Relaxed) {
        1 => Language::De,
        _ => Language::En,
    }
}

/// Picks `en` or `de` for the language of the current call: `tr("Start", "Starten")`.
pub fn tr<'s>(en: &'s str, de: &'s str) -> &'s str {
    language().pick(en, de)
}

/// Sets what [`language`] returns. The SDK does this before every call into the
/// plugin; tests use it to check texts of one language.
#[doc(hidden)]
pub fn set_language(language: Language) {
    CURRENT_LANGUAGE.store(language as u8, Ordering::Relaxed);
}

/// Camera and pointer of the 3D viewport in the current frame.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    /// Size in points.
    pub size: [f32; 2],
    /// World → clip space, column-major, depth 0..1.
    pub view_proj: [f32; 16],
    pub eye: [f32; 3],
    /// Pointer position in points from the viewport's top-left corner.
    pub pointer: [f32; 2],
    /// The pointer is over the viewport and not over a button or panel.
    pub over: bool,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// A MeshInspector plugin. `Default` creates the state when the user starts the plugin
/// for the first time; it lives until the application exits.
pub trait Plugin: Default + Send + 'static {
    /// `false` = no panel: starting the plugin runs action 0 right away.
    const HAS_PANEL: bool = true;

    /// Draws the panel, every frame while it is visible. Main thread — no file access,
    /// no loops over large meshes here; start a job for that.
    fn ui(&mut self, _ui: &Ui) {}

    /// Background work, started by [`Ui::start_job`] (or directly for plugins without
    /// a panel). Check [`Job::cancelled`] regularly.
    fn run(&mut self, _action: u32, _job: &Job) {}
}

fn mi_str(text: &str) -> MiStr {
    MiStr {
        ptr: text.as_ptr(),
        len: text.len(),
    }
}

/// # Safety
/// `text` must come from the host and be valid for `'a`.
unsafe fn host_str<'a>(text: MiStr) -> &'a str {
    if text.ptr.is_null() || text.len == 0 {
        return "";
    }
    // SAFETY: the host hands out UTF-8 that lives until the current callback returns.
    let bytes = unsafe { core::slice::from_raw_parts(text.ptr, text.len) };
    core::str::from_utf8(bytes).unwrap_or("")
}

/// # Safety
/// `ptr` must point to `len * N` floats that live for `'a`.
unsafe fn vectors<'a, const N: usize>(ptr: *const f32, len: u32) -> &'a [[f32; N]] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: `[f32; N]` has the layout of N consecutive floats.
    unsafe { core::slice::from_raw_parts(ptr.cast::<[f32; N]>(), len as usize) }
}

/// # Safety
/// `ptr` must point to `len` elements that live for `'a`.
unsafe fn items<'a, T>(ptr: *const T, len: u32) -> &'a [T] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: promised by the caller.
    unsafe { core::slice::from_raw_parts(ptr, len as usize) }
}

/// Read access to the scene the user is looking at (in a job: the snapshot taken when
/// the job started). Y-up, right-handed, meters; UV origin top-left.
#[derive(Clone, Copy)]
pub struct Scene<'a> {
    api: &'a MiSceneApi,
    ctx: *mut c_void,
    /// Per-mesh state; `None` on a host that predates these functions.
    mesh_visible: Option<MeshStateFn>,
    mesh_selected: Option<MeshStateFn>,
}

type MeshStateFn = unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool;

/// One mesh of the scene, borrowed from the host.
#[derive(Clone, Copy)]
pub struct MeshView<'a> {
    /// Index in the scene, for [`Job::replace_mesh`] and [`Job::remove_mesh`].
    pub index: u32,
    pub name: &'a str,
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub uvs: &'a [[f32; 2]],
    /// MikkTSpace, w = bitangent sign. Read-only: the host always recomputes tangents.
    pub tangents: &'a [[f32; 4]],
    /// Three per triangle.
    pub indices: &'a [u32],
    pub sections: &'a [Section],
    /// Polygons in the source file; equals the triangle count if unknown.
    pub polygons: u32,
    /// Per triangle: bit 0 = edge (v0,v1), bit 1 = (v1,v2), bit 2 = (v2,v0) is an edge
    /// of the original polygon.
    pub edge_flags: &'a [u8],
}

impl MeshView<'_> {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

impl<'a> Scene<'a> {
    /// Changes whenever the visible scene changes (tab, variant, reload); 0 = no scene.
    /// Compare it with the value from the last computation to detect stale results.
    pub fn revision(&self) -> u64 {
        // SAFETY: table and ctx come from the host and belong together.
        unsafe { (self.api.revision)(self.ctx) }
    }

    pub fn mesh_count(&self) -> u32 {
        // SAFETY: see `revision`.
        unsafe { (self.api.mesh_count)(self.ctx) }
    }

    pub fn mesh(&self, index: u32) -> Option<MeshView<'a>> {
        let mut view = core::mem::MaybeUninit::<MiMeshView>::uninit();
        // SAFETY: see `revision`; the host fills `view` completely when it returns true,
        // and the pointers in it live as long as the callback (`'a`).
        unsafe {
            if !(self.api.mesh)(self.ctx, index, view.as_mut_ptr()) {
                return None;
            }
            let view = view.assume_init();
            Some(MeshView {
                index: view.index,
                name: host_str(view.name),
                positions: vectors(view.positions, view.vertex_count),
                normals: vectors(view.normals, view.vertex_count),
                uvs: vectors(view.uvs, view.vertex_count),
                tangents: vectors(view.tangents, view.vertex_count),
                indices: items(view.indices, view.index_count),
                sections: items(view.sections, view.section_count),
                polygons: view.polygons,
                edge_flags: items(view.edge_flags, view.index_count / 3),
            })
        }
    }

    pub fn meshes(&self) -> impl Iterator<Item = MeshView<'a>> + '_ {
        (0..self.mesh_count()).filter_map(|i| self.mesh(i))
    }

    pub fn material_count(&self) -> u32 {
        // SAFETY: see `revision`.
        unsafe { (self.api.material_count)(self.ctx) }
    }

    pub fn material_name(&self, index: u32) -> &'a str {
        // SAFETY: see `revision`.
        unsafe { host_str((self.api.material_name)(self.ctx, index)) }
    }

    /// Index of the mesh selected in the viewport or outliner. With several meshes
    /// selected this is the one clicked last; see [`selected_meshes`](Self::selected_meshes).
    pub fn selected_mesh(&self) -> Option<u32> {
        // SAFETY: see `revision`.
        let index = unsafe { (self.api.selected_mesh)(self.ctx) };
        u32::try_from(index).ok()
    }

    /// True if mesh `index` is part of the selection. On a host without multi-selection
    /// that is the one selected mesh.
    pub fn mesh_selected(&self, index: u32) -> bool {
        match self.mesh_selected {
            // SAFETY: see `revision`; the function exists because the host table is
            // large enough (checked in `Ui::scene` / `Job::scene`).
            Some(selected) => unsafe { selected(self.ctx, index) },
            None => self.selected_mesh() == Some(index),
        }
    }

    /// Indices of all selected meshes, ascending.
    pub fn selected_meshes(&self) -> Vec<u32> {
        (0..self.mesh_count())
            .filter(|index| self.mesh_selected(*index))
            .collect()
    }

    /// False if the user has hidden mesh `index` (hotkey H). Hidden meshes stay part of
    /// the scene — [`meshes`](Self::meshes) lists them; use
    /// [`visible_meshes`](Self::visible_meshes) to work on what the viewport shows.
    /// On a host that cannot hide meshes every mesh is visible.
    pub fn mesh_visible(&self, index: u32) -> bool {
        match self.mesh_visible {
            // SAFETY: as in `mesh_selected`.
            Some(visible) => unsafe { visible(self.ctx, index) },
            None => index < self.mesh_count(),
        }
    }

    pub fn visible_meshes(&self) -> impl Iterator<Item = MeshView<'a>> + '_ {
        (0..self.mesh_count())
            .filter(|index| self.mesh_visible(*index))
            .filter_map(|index| self.mesh(index))
    }

    /// Path of the loaded file; empty for built-in scenes.
    pub fn source_path(&self) -> &'a str {
        // SAFETY: see `revision`.
        unsafe { host_str((self.api.source_path)(self.ctx)) }
    }
}

/// The panel, passed to [`Plugin::ui`]. Immediate mode: call the widgets in the order
/// they should appear; keep the values in your plugin struct.
pub struct Ui<'a> {
    raw: &'a MiUi,
}

impl<'a> Ui<'a> {
    pub fn scene(&self) -> Scene<'a> {
        let offered = |offset| self.offers(offset);
        Scene {
            api: &self.raw.scene,
            ctx: self.raw.ctx,
            mesh_visible: offered(core::mem::offset_of!(MiUi, mesh_visible))
                .then_some(self.raw.mesh_visible),
            mesh_selected: offered(core::mem::offset_of!(MiUi, mesh_selected))
                .then_some(self.raw.mesh_selected),
        }
    }

    /// Shorthand for `scene().mesh_visible(index)`.
    pub fn mesh_visible(&self, index: u32) -> bool {
        self.scene().mesh_visible(index)
    }

    /// Shorthand for `scene().mesh_selected(index)`.
    pub fn mesh_selected(&self, index: u32) -> bool {
        self.scene().mesh_selected(index)
    }

    /// Shows a message in the viewport.
    pub fn notice(&self, text: &str) {
        // SAFETY: table and ctx come from the host and belong together.
        unsafe { (self.raw.scene.notice)(self.raw.ctx, mi_str(text)) }
    }

    pub fn heading(&self, text: &str) {
        // SAFETY: see `notice`.
        unsafe { (self.raw.heading)(self.raw.ctx, mi_str(text)) }
    }

    pub fn label(&self, text: &str) {
        // SAFETY: see `notice`.
        unsafe { (self.raw.label)(self.raw.ctx, mi_str(text)) }
    }

    pub fn separator(&self) {
        // SAFETY: see `notice`.
        unsafe { (self.raw.separator)(self.raw.ctx) }
    }

    /// A row with a name on the left and a value on the right.
    pub fn stat(&self, name: &str, value: &str) {
        // SAFETY: see `notice`.
        unsafe { (self.raw.stat)(self.raw.ctx, mi_str(name), mi_str(value)) }
    }

    /// True in the frame the button was clicked.
    pub fn button(&self, text: &str) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.button)(self.raw.ctx, mi_str(text)) }
    }

    /// True when the user changed the value.
    pub fn checkbox(&self, text: &str, value: &mut bool) -> bool {
        // SAFETY: see `notice`; `value` is a valid bool for the duration of the call.
        unsafe { (self.raw.checkbox)(self.raw.ctx, mi_str(text), value) }
    }

    pub fn slider_f32(&self, text: &str, value: &mut f32, min: f32, max: f32) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.slider_f32)(self.raw.ctx, mi_str(text), value, min, max) }
    }

    pub fn slider_i32(&self, text: &str, value: &mut i32, min: i32, max: i32) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.slider_i32)(self.raw.ctx, mi_str(text), value, min, max) }
    }

    /// Drop-down list; `selected` is an index into `items`.
    pub fn combo(&self, text: &str, selected: &mut u32, items: &[&str]) -> bool {
        let items: Vec<MiStr> = items.iter().map(|item| mi_str(item)).collect();
        // SAFETY: see `notice`; `items` lives until the call returns.
        unsafe {
            (self.raw.combo)(
                self.raw.ctx,
                mi_str(text),
                selected,
                items.as_ptr(),
                items.len() as u32,
            )
        }
    }

    /// Asks the host to call [`Plugin::run`] with `action` on a background thread once
    /// this `ui` call has returned. While the job runs the host shows progress and a
    /// cancel button instead of the panel. False if there is no scene.
    pub fn start_job(&self, action: u32) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.start_job)(self.raw.ctx, action) }
    }

    /// Names of all variants of the scene; index 0 is the imported original.
    pub fn variants(&self) -> Vec<&'a str> {
        // SAFETY: see `notice`.
        unsafe {
            (0..(self.raw.variant_count)(self.raw.ctx))
                .map(|i| host_str((self.raw.variant_name)(self.raw.ctx, i)))
                .collect()
        }
    }

    pub fn active_variant(&self) -> u32 {
        // SAFETY: see `notice`.
        unsafe { (self.raw.active_variant)(self.raw.ctx) }
    }

    /// Shows another variant; takes effect after this `ui` call.
    pub fn set_active_variant(&self, index: u32) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.set_active_variant)(self.raw.ctx, index) }
    }

    /// True if the host is new enough to offer the function at `offset` in `MiUi`.
    fn offers(&self, offset: usize) -> bool {
        offset + core::mem::size_of::<usize>() <= self.raw.size as usize
    }

    /// Interface language the user chose in the host; English on a host that predates
    /// the language setting. [`tr`] uses the same value for the current call.
    pub fn language(&self) -> Language {
        if !self.offers(core::mem::offset_of!(MiUi, language)) {
            return Language::En;
        }
        // SAFETY: see `input_i32`.
        Language::from_raw(unsafe { (self.raw.language)(self.raw.ctx) })
    }

    /// Number field with drag and keyboard entry. True when the user changed the value.
    /// On an older host this falls back to a slider.
    pub fn input_i32(&self, text: &str, value: &mut i32, min: i32, max: i32) -> bool {
        if !self.offers(core::mem::offset_of!(MiUi, input_i32)) {
            return self.slider_i32(text, value, min, max);
        }
        // SAFETY: see `notice`; the function exists because the host table is large enough.
        unsafe { (self.raw.input_i32)(self.raw.ctx, mi_str(text), value, min, max) }
    }

    /// Camera and pointer state of the 3D viewport; `None` without a scene (or on a
    /// host that predates viewport access).
    pub fn viewport(&self) -> Option<Viewport> {
        if !self.offers(core::mem::offset_of!(MiUi, viewport)) {
            return None;
        }
        let mut raw = core::mem::MaybeUninit::<MiViewport>::uninit();
        // SAFETY: see `input_i32`; the host fills `raw` completely when it returns true.
        let raw = unsafe {
            if !(self.raw.viewport)(self.raw.ctx, raw.as_mut_ptr()) {
                return None;
            }
            raw.assume_init()
        };
        let flag = |bit: u32| raw.flags & bit != 0;
        Some(Viewport {
            size: [raw.width, raw.height],
            view_proj: raw.view_proj,
            eye: raw.eye,
            pointer: raw.pointer,
            over: flag(abi::MI_POINTER_OVER),
            down: flag(abi::MI_POINTER_DOWN),
            pressed: flag(abi::MI_POINTER_PRESSED),
            released: flag(abi::MI_POINTER_RELEASED),
            shift: flag(abi::MI_MOD_SHIFT),
            ctrl: flag(abi::MI_MOD_CTRL),
            alt: flag(abi::MI_MOD_ALT),
        })
    }

    /// Claims primary clicks in the viewport for this frame, so the host does not
    /// select or highlight meshes while the plugin's tool is active. Call every frame.
    pub fn capture_pointer(&self, capture: bool) {
        if self.offers(core::mem::offset_of!(MiUi, capture_pointer)) {
            // SAFETY: see `input_i32`.
            unsafe { (self.raw.capture_pointer)(self.raw.ctx, capture) }
        }
    }

    /// True in the frame `key` was pressed with exactly `modifiers` (see
    /// [`modifiers`]). `key` is an upper-case ASCII letter, [`KEY_ESCAPE`],
    /// [`KEY_COMMA`] or [`KEY_PERIOD`].
    pub fn key_pressed(&self, key: u32, modifiers: u32) -> bool {
        self.offers(core::mem::offset_of!(MiUi, key_pressed))
            // SAFETY: see `input_i32`.
            && unsafe { (self.raw.key_pressed)(self.raw.ctx, key, modifiers) }
    }

    /// Replaces the plugin's line overlay in the viewport: every two vertices are one
    /// line, hidden where the scene is in front. Stays until replaced; an empty slice
    /// clears it. The host drops it when the panel is closed.
    pub fn overlay_lines(&self, vertices: &[LineVertex]) {
        if self.offers(core::mem::offset_of!(MiUi, overlay_lines)) {
            // SAFETY: see `input_i32`; `vertices` lives until the call returns.
            unsafe {
                (self.raw.overlay_lines)(self.raw.ctx, vertices.as_ptr(), vertices.len() as u32)
            }
        }
    }

    /// Opens the host's save dialog. `None` if the user cancelled.
    pub fn save_dialog(&self, default_name: &str, extension: &str) -> Option<String> {
        let mut buffer = vec![0u8; 4096];
        // SAFETY: see `notice`; the host writes at most `buffer.len()` bytes.
        let len = unsafe {
            (self.raw.save_dialog)(
                self.raw.ctx,
                mi_str(default_name),
                mi_str(extension),
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        buffer.truncate(len.min(buffer.len()));
        String::from_utf8(buffer)
            .ok()
            .filter(|path| !path.is_empty())
    }
}

/// A mesh handed to the host. Only `positions` and `indices` are required; the host
/// validates everything and computes tangents (and missing normals) itself.
#[derive(Clone, Copy, Default)]
pub struct MeshData<'a> {
    pub name: &'a str,
    pub positions: &'a [[f32; 3]],
    /// `None` = flat normals per triangle.
    pub normals: Option<&'a [[f32; 3]]>,
    /// `None` = all zero.
    pub uvs: Option<&'a [[f32; 2]]>,
    /// Three per triangle.
    pub indices: &'a [u32],
    /// `None` = one section with material 0. Must cover all indices in order.
    pub sections: Option<&'a [Section]>,
    /// 0 = triangle count.
    pub polygons: u32,
    /// One byte per triangle; `None` = every edge is a polygon edge.
    pub edge_flags: Option<&'a [u8]>,
}

impl<'a> MeshData<'a> {
    /// A copy of a scene mesh, to change a few fields with struct update syntax.
    pub fn from_view(view: &MeshView<'a>) -> Self {
        Self {
            name: view.name,
            positions: view.positions,
            normals: Some(view.normals),
            uvs: Some(view.uvs),
            indices: view.indices,
            sections: Some(view.sections),
            polygons: view.polygons,
            edge_flags: Some(view.edge_flags),
        }
    }

    fn to_raw(self) -> MiMeshData {
        let floats = |v: Option<*const f32>| v.unwrap_or(core::ptr::null());
        MiMeshData {
            name: mi_str(self.name),
            vertex_count: self.positions.len() as u32,
            index_count: self.indices.len() as u32,
            positions: self.positions.as_ptr().cast(),
            normals: floats(self.normals.map(|n| n.as_ptr().cast())),
            uvs: floats(self.uvs.map(|uv| uv.as_ptr().cast())),
            indices: self.indices.as_ptr(),
            sections: self.sections.map_or(core::ptr::null(), <[Section]>::as_ptr),
            section_count: self.sections.map_or(0, |s| s.len() as u32),
            polygons: self.polygons,
            edge_flags: self.edge_flags.map_or(core::ptr::null(), <[u8]>::as_ptr),
        }
    }

    /// The host trusts the lengths in `MiMeshData`, so mismatched slices must not
    /// reach it.
    fn consistent(&self) -> bool {
        let vertices = self.positions.len();
        self.normals.is_none_or(|n| n.len() == vertices)
            && self.uvs.is_none_or(|uv| uv.len() == vertices)
            && self
                .edge_flags
                .is_none_or(|f| f.len() == self.indices.len() / 3)
            && u32::try_from(vertices).is_ok()
            && u32::try_from(self.indices.len()).is_ok()
    }
}

/// A background job, passed to [`Plugin::run`].
///
/// Mesh output works on a working copy of the scene snapshot: change it with
/// [`replace_mesh`](Self::replace_mesh), [`add_mesh`](Self::add_mesh) and
/// [`remove_mesh`](Self::remove_mesh), then publish it with [`commit`](Self::commit).
/// After a commit the working copy starts from the snapshot again, so one job can
/// publish several variants (LOD1, LOD2, …).
pub struct Job<'a> {
    raw: &'a MiJob,
}

impl<'a> Job<'a> {
    /// The snapshot taken when the job started — including which meshes were visible
    /// and selected at that moment.
    /// True if the host is new enough to offer the function at `offset` in `MiJob`.
    fn offers(&self, offset: usize) -> bool {
        offset + core::mem::size_of::<usize>() <= self.raw.size as usize
    }

    /// Interface language when the call was made; English on an older host.
    pub fn language(&self) -> Language {
        if !self.offers(core::mem::offset_of!(MiJob, language)) {
            return Language::En;
        }
        // SAFETY: table and ctx come from the host; the function exists because the
        // host table is large enough.
        Language::from_raw(unsafe { (self.raw.language)(self.raw.ctx) })
    }

    pub fn scene(&self) -> Scene<'a> {
        let offered = |offset: usize| self.offers(offset);
        Scene {
            api: &self.raw.scene,
            ctx: self.raw.ctx,
            mesh_visible: offered(core::mem::offset_of!(MiJob, mesh_visible))
                .then_some(self.raw.mesh_visible),
            mesh_selected: offered(core::mem::offset_of!(MiJob, mesh_selected))
                .then_some(self.raw.mesh_selected),
        }
    }

    /// Shorthand for `scene().mesh_visible(index)`.
    pub fn mesh_visible(&self, index: u32) -> bool {
        self.scene().mesh_visible(index)
    }

    /// Shorthand for `scene().mesh_selected(index)`.
    pub fn mesh_selected(&self, index: u32) -> bool {
        self.scene().mesh_selected(index)
    }

    /// Shows a message in the viewport.
    pub fn notice(&self, text: &str) {
        // SAFETY: table and ctx come from the host and belong together.
        unsafe { (self.raw.scene.notice)(self.raw.ctx, mi_str(text)) }
    }

    /// `fraction` in 0..=1; `text` is shown with the progress bar.
    pub fn progress(&self, fraction: f32, text: &str) {
        // SAFETY: see `notice`.
        unsafe { (self.raw.progress)(self.raw.ctx, fraction, mi_str(text)) }
    }

    /// True once the user asked to cancel; return from `run` soon and do not commit.
    pub fn cancelled(&self) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.cancelled)(self.raw.ctx) }
    }

    /// Replaces mesh `index` of the snapshot. False (and a notice from the host) if
    /// the data is invalid.
    pub fn replace_mesh(&self, index: u32, mesh: &MeshData) -> bool {
        if !mesh.consistent() {
            self.notice(MESH_LENGTHS.pick());
            return false;
        }
        // SAFETY: see `notice`; the raw struct points into `mesh`, which outlives the call.
        unsafe { (self.raw.replace_mesh)(self.raw.ctx, index, &mesh.to_raw()) }
    }

    pub fn add_mesh(&self, mesh: &MeshData) -> bool {
        if !mesh.consistent() {
            self.notice(MESH_LENGTHS.pick());
            return false;
        }
        // SAFETY: see `replace_mesh`.
        unsafe { (self.raw.add_mesh)(self.raw.ctx, &mesh.to_raw()) }
    }

    pub fn remove_mesh(&self, index: u32) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.remove_mesh)(self.raw.ctx, index) }
    }

    /// Publishes the working copy as a variant of the scene and shows it. A variant
    /// with the same name is overwritten; the original is never touched. An empty
    /// name uses the plugin's name.
    pub fn commit(&self, variant_name: &str) -> bool {
        // SAFETY: see `notice`.
        unsafe { (self.raw.commit)(self.raw.ctx, mi_str(variant_name)) }
    }
}

/// A text of the SDK itself in both languages.
struct Text(&'static str, &'static str);

impl Text {
    fn pick(&self) -> &'static str {
        tr(self.0, self.1)
    }
}

const MESH_LENGTHS: Text = Text(
    "mesh data lengths do not match",
    "Mesh-Daten passen in der Länge nicht zusammen",
);

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    let detail = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| tr("unknown error", "unbekannter Fehler").to_owned());
    format!("{} — {detail}", tr("internal error", "interner Fehler"))
}

/// Implementation detail of [`export_plugin!`]: the `extern "C"` functions the host
/// calls. Each one stops panics at the boundary; unwinding into the host would abort
/// the whole application.
#[doc(hidden)]
pub mod __private {
    use super::*;

    pub unsafe extern "C" fn create<P: Plugin>() -> *mut c_void {
        match catch_unwind(P::default) {
            Ok(plugin) => Box::into_raw(Box::new(plugin)).cast(),
            Err(_) => core::ptr::null_mut(),
        }
    }

    pub unsafe extern "C" fn destroy<P: Plugin>(instance: *mut c_void) {
        if instance.is_null() {
            return;
        }
        // SAFETY: `instance` came from `create::<P>` and is destroyed exactly once.
        let plugin = unsafe { Box::from_raw(instance.cast::<P>()) };
        let _ = catch_unwind(AssertUnwindSafe(move || drop(plugin)));
    }

    pub unsafe extern "C" fn ui<P: Plugin>(instance: *mut c_void, ui: *const MiUi) {
        if instance.is_null() || ui.is_null() {
            return;
        }
        // SAFETY: the host passes the instance from `create::<P>` and a table that
        // lives until this call returns; it never calls `ui` and `run` concurrently,
        // so the exclusive reference is unique.
        let (plugin, ui) = unsafe { (&mut *instance.cast::<P>(), Ui { raw: &*ui }) };
        set_language(ui.language());
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| plugin.ui(&ui))) {
            ui.notice(&panic_text(payload));
        }
    }

    pub unsafe extern "C" fn run<P: Plugin>(instance: *mut c_void, action: u32, job: *const MiJob) {
        if instance.is_null() || job.is_null() {
            return;
        }
        // SAFETY: as in `ui`.
        let (plugin, job) = unsafe { (&mut *instance.cast::<P>(), Job { raw: &*job }) };
        set_language(job.language());
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| plugin.run(action, &job))) {
            job.notice(&panic_text(payload));
        }
    }
}

/// Exports `$plugin` (a type implementing [`Plugin`]) as the plugin of this DLL.
/// Call it once per crate.
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        static MESHINSPECTOR_PLUGIN_API: $crate::abi::MiPluginApi = $crate::abi::MiPluginApi {
            abi_version: $crate::abi::ABI_VERSION,
            size: ::core::mem::size_of::<$crate::abi::MiPluginApi>() as u32,
            create: $crate::__private::create::<$plugin>,
            destroy: $crate::__private::destroy::<$plugin>,
            ui: if <$plugin as $crate::Plugin>::HAS_PANEL {
                Some($crate::__private::ui::<$plugin>)
            } else {
                None
            },
            run: Some($crate::__private::run::<$plugin>),
        };

        /// The one symbol MeshInspector looks up after loading the DLL.
        #[no_mangle]
        pub extern "C" fn meshinspector_plugin_entry(
            host_abi: u32,
        ) -> *const $crate::abi::MiPluginApi {
            if host_abi == $crate::abi::ABI_VERSION {
                &MESHINSPECTOR_PLUGIN_API
            } else {
                ::core::ptr::null()
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_language_values_mean_english() {
        assert_eq!(Language::from_raw(abi::MI_LANGUAGE_EN), Language::En);
        assert_eq!(Language::from_raw(abi::MI_LANGUAGE_DE), Language::De);
        assert_eq!(Language::from_raw(7), Language::En);
        assert_eq!(Language::De.pick("Start", "Starten"), "Starten");
        assert_eq!(Language::default().pick("Start", "Starten"), "Start");
    }
}
