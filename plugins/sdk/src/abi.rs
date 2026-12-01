//! Stable C ABI between MeshInspector (host) and native plugins.
//!
//! This file is the single source of truth: the plugin SDK exports it, and the host
//! compiles the very same file (`#[path]` include in `src/plugin/mod.rs`). Everything
//! here is `#[repr(C)]` and expressible in a C header — plugins need not be written in
//! Rust.
//!
//! Rules that hold for every function in here:
//! - Strings are UTF-8, **not** NUL-terminated, passed as [`MiStr`].
//! - Pointers handed out by the host are valid only until the plugin callback that
//!   received them returns. Copy what must live longer.
//! - `ctx` is always the `ctx` field of the struct the function pointer came from.
//! - The host never calls `ui` and `run` of the same instance at the same time.
//!
//! Compatibility: `ABI_VERSION` changes only for breaking changes. New host functions
//! are appended to the end of `MiUi` / `MiJob`; a plugin that wants to use one checks
//! `size` first.

use core::ffi::c_void;

pub const ABI_VERSION: u32 = 1;

/// Name of the one symbol a plugin DLL exports, with the signature [`MiEntryFn`].
pub const ENTRY_SYMBOL: &[u8] = b"meshinspector_plugin_entry\0";

/// Returns the plugin's function table, or null if it cannot work with `host_abi`.
/// The table must stay valid for as long as the library is loaded (a `static`).
pub type MiEntryFn = unsafe extern "C" fn(host_abi: u32) -> *const MiPluginApi;

/// Borrowed UTF-8 text. `ptr` may be null when `len` is 0.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiStr {
    pub ptr: *const u8,
    pub len: usize,
}

/// A contiguous index range of a mesh that uses one material.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MiSection {
    pub material: u32,
    pub first_index: u32,
    pub index_count: u32,
}

/// Read-only view of one mesh of the scene (host → plugin).
/// Coordinates are Y-up, right-handed, meters; UV origin is top-left.
#[repr(C)]
pub struct MiMeshView {
    /// Index of the mesh in the scene; use it for `replace_mesh` / `remove_mesh`.
    pub index: u32,
    pub name: MiStr,
    pub vertex_count: u32,
    pub index_count: u32,
    /// `vertex_count * 3` floats.
    pub positions: *const f32,
    /// `vertex_count * 3` floats.
    pub normals: *const f32,
    /// `vertex_count * 2` floats.
    pub uvs: *const f32,
    /// `vertex_count * 4` floats, MikkTSpace, w = bitangent sign.
    pub tangents: *const f32,
    /// `index_count` indices, three per triangle.
    pub indices: *const u32,
    pub sections: *const MiSection,
    pub section_count: u32,
    /// Polygons in the source file (quads, n-gons); equals the triangle count if unknown.
    pub polygons: u32,
    /// One byte per triangle: bit 0 = edge (v0,v1), bit 1 = (v1,v2), bit 2 = (v2,v0)
    /// is an edge of the original polygon; unset = triangulation diagonal.
    pub edge_flags: *const u8,
}

/// A mesh produced by a plugin (plugin → host). The host copies everything during the
/// call, validates it and computes tangents itself.
#[repr(C)]
pub struct MiMeshData {
    pub name: MiStr,
    pub vertex_count: u32,
    pub index_count: u32,
    /// Required: `vertex_count * 3` floats.
    pub positions: *const f32,
    /// Optional (null = flat normals per triangle): `vertex_count * 3` floats.
    pub normals: *const f32,
    /// Optional (null = all zero): `vertex_count * 2` floats.
    pub uvs: *const f32,
    /// Required: `index_count` indices, a multiple of three.
    pub indices: *const u32,
    /// Optional (null = one section with material 0). Sections must cover the index
    /// range without gaps, in order, each a multiple of three.
    pub sections: *const MiSection,
    pub section_count: u32,
    /// Optional (0 = triangle count).
    pub polygons: u32,
    /// Optional (null = every edge is a polygon edge): one byte per triangle.
    pub edge_flags: *const u8,
}

/// The 3D viewport as the panel sees it this frame: camera, size and pointer.
/// Positions are in points relative to the viewport's top-left corner.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiViewport {
    pub width: f32,
    pub height: f32,
    /// World → clip space, column-major, depth 0..1 (as the renderer uses it).
    pub view_proj: [f32; 16],
    pub eye: [f32; 3],
    pub pointer: [f32; 2],
    /// Bits: see the `MI_POINTER_*` and `MI_MOD_*` constants.
    pub flags: u32,
}

/// The pointer is over the viewport and nothing of the host's interface covers it.
pub const MI_POINTER_OVER: u32 = 1;
/// The primary button is held down.
pub const MI_POINTER_DOWN: u32 = 1 << 1;
/// The primary button went down / up in this frame.
pub const MI_POINTER_PRESSED: u32 = 1 << 2;
pub const MI_POINTER_RELEASED: u32 = 1 << 3;
pub const MI_MOD_SHIFT: u32 = 1 << 4;
pub const MI_MOD_CTRL: u32 = 1 << 5;
pub const MI_MOD_ALT: u32 = 1 << 6;

/// Key code of Escape for `MiUi::key_pressed`; letters are their upper-case ASCII code.
pub const MI_KEY_ESCAPE: u32 = 27;
/// Comma and period, also their ASCII code. Hosts older than this addition answer
/// false for them, like for any key they do not know.
pub const MI_KEY_COMMA: u32 = 44;
pub const MI_KEY_PERIOD: u32 = 46;

/// Values of `MiUi::language` / `MiJob::language`. Plugins treat anything else, and a
/// host too old to offer the function, as English.
pub const MI_LANGUAGE_EN: u32 = 0;
pub const MI_LANGUAGE_DE: u32 = 1;

/// One end of a line of a viewport overlay; two consecutive vertices form a line.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiLineVertex {
    pub position: [f32; 3],
    /// Linear RGBA, 0..1.
    pub color: [f32; 4],
}

/// Scene access and notices, available in the panel and in a job. In a job the scene is
/// the snapshot taken when the job started.
#[repr(C)]
pub struct MiSceneApi {
    /// Shows a message in the viewport (and the log).
    pub notice: unsafe extern "C" fn(ctx: *mut c_void, text: MiStr),
    /// Changes whenever the visible scene changes (tab, variant, reload). 0 = no scene.
    pub revision: unsafe extern "C" fn(ctx: *mut c_void) -> u64,
    pub mesh_count: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// Fills `out`; false if `index` is out of range.
    pub mesh: unsafe extern "C" fn(ctx: *mut c_void, index: u32, out: *mut MiMeshView) -> bool,
    pub material_count: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    pub material_name: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> MiStr,
    /// Index of the selected mesh, -1 if none. With several meshes selected: the one
    /// clicked last (see `mesh_selected` in `MiUi` / `MiJob` for the whole selection).
    pub selected_mesh: unsafe extern "C" fn(ctx: *mut c_void) -> i32,
    /// Path of the loaded file, empty for built-in scenes.
    pub source_path: unsafe extern "C" fn(ctx: *mut c_void) -> MiStr,
}

/// Panel context, passed to `MiPluginApi::ui` on the main thread. Immediate mode: call
/// the widget functions in the order they should appear, every frame.
#[repr(C)]
pub struct MiUi {
    /// `size_of::<MiUi>()` of the host.
    pub size: u32,
    pub ctx: *mut c_void,
    pub scene: MiSceneApi,

    pub heading: unsafe extern "C" fn(ctx: *mut c_void, text: MiStr),
    pub label: unsafe extern "C" fn(ctx: *mut c_void, text: MiStr),
    pub separator: unsafe extern "C" fn(ctx: *mut c_void),
    /// Two-column row: name on the left, value on the right.
    pub stat: unsafe extern "C" fn(ctx: *mut c_void, name: MiStr, value: MiStr),
    /// True in the frame the button was clicked.
    pub button: unsafe extern "C" fn(ctx: *mut c_void, text: MiStr) -> bool,
    /// The following return true when the value was changed by the user.
    pub checkbox: unsafe extern "C" fn(ctx: *mut c_void, text: MiStr, value: *mut bool) -> bool,
    pub slider_f32: unsafe extern "C" fn(
        ctx: *mut c_void,
        text: MiStr,
        value: *mut f32,
        min: f32,
        max: f32,
    ) -> bool,
    pub slider_i32: unsafe extern "C" fn(
        ctx: *mut c_void,
        text: MiStr,
        value: *mut i32,
        min: i32,
        max: i32,
    ) -> bool,
    pub combo: unsafe extern "C" fn(
        ctx: *mut c_void,
        text: MiStr,
        selected: *mut u32,
        items: *const MiStr,
        item_count: u32,
    ) -> bool,

    /// Asks the host to call `run(action)` on a background thread after this `ui` call
    /// returns. False if there is no scene or a job of this plugin is already running.
    pub start_job: unsafe extern "C" fn(ctx: *mut c_void, action: u32) -> bool,

    pub variant_count: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    pub variant_name: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> MiStr,
    pub active_variant: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
    /// Takes effect after this `ui` call returns.
    pub set_active_variant: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool,

    /// Opens the host's save dialog. Writes the chosen path as UTF-8 into `buffer` and
    /// returns its length; 0 = cancelled or `capacity` too small.
    pub save_dialog: unsafe extern "C" fn(
        ctx: *mut c_void,
        default_name: MiStr,
        extension: MiStr,
        buffer: *mut u8,
        capacity: usize,
    ) -> usize,

    // --- Appended after the first release: check `size` before calling. -------------
    /// Number field for values a slider cannot hit precisely. True when changed.
    pub input_i32: unsafe extern "C" fn(
        ctx: *mut c_void,
        text: MiStr,
        value: *mut i32,
        min: i32,
        max: i32,
    ) -> bool,
    /// Fills `out` with camera and pointer state; false if no scene is shown.
    pub viewport: unsafe extern "C" fn(ctx: *mut c_void, out: *mut MiViewport) -> bool,
    /// While captured, a primary click in the viewport belongs to the plugin: the host
    /// neither selects nor highlights meshes. Must be requested every frame.
    pub capture_pointer: unsafe extern "C" fn(ctx: *mut c_void, capture: bool),
    /// True in the frame `key` (upper-case ASCII letter or one of `MI_KEY_*`) was pressed
    /// with exactly `modifiers` (`MI_MOD_*`); the key press is consumed. Never true
    /// while a text field has the keyboard.
    pub key_pressed: unsafe extern "C" fn(ctx: *mut c_void, key: u32, modifiers: u32) -> bool,
    /// Replaces the plugin's line overlay in the viewport (depth-tested against the
    /// scene). It stays until replaced or until the panel is closed; `count` 0 clears.
    pub overlay_lines:
        unsafe extern "C" fn(ctx: *mut c_void, vertices: *const MiLineVertex, count: u32),
    /// False if the user has hidden mesh `index` (hotkey H) or `index` is out of range.
    /// Hidden meshes are still part of the scene: `mesh_count` and `mesh` include them.
    pub mesh_visible: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool,
    /// True if mesh `index` is part of the selection (any number of meshes).
    pub mesh_selected: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool,
    /// Interface language the user chose in the host (`MI_LANGUAGE_*`). Ask every
    /// frame: it can change while the panel is open.
    pub language: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
}

/// Job context, passed to `MiPluginApi::run` on a background thread.
///
/// Mesh output works on a working copy of the snapshot: `replace_mesh`, `add_mesh` and
/// `remove_mesh` change it, `commit` publishes it as a variant of the tab and resets
/// the working copy to the snapshot, so one job can publish several variants.
#[repr(C)]
pub struct MiJob {
    /// `size_of::<MiJob>()` of the host.
    pub size: u32,
    pub ctx: *mut c_void,
    pub scene: MiSceneApi,

    /// `fraction` in 0..=1, `text` is shown next to the progress bar.
    pub progress: unsafe extern "C" fn(ctx: *mut c_void, fraction: f32, text: MiStr),
    /// True once the user asked to cancel; return from `run` soon.
    pub cancelled: unsafe extern "C" fn(ctx: *mut c_void) -> bool,

    /// `mesh_index` refers to the snapshot. False (plus a notice) if the data is invalid.
    pub replace_mesh:
        unsafe extern "C" fn(ctx: *mut c_void, mesh_index: u32, mesh: *const MiMeshData) -> bool,
    pub add_mesh: unsafe extern "C" fn(ctx: *mut c_void, mesh: *const MiMeshData) -> bool,
    pub remove_mesh: unsafe extern "C" fn(ctx: *mut c_void, mesh_index: u32) -> bool,
    /// Publishes the working copy as variant `variant_name` (empty = plugin name).
    /// An existing variant of that name is overwritten. False if nothing is left.
    pub commit: unsafe extern "C" fn(ctx: *mut c_void, variant_name: MiStr) -> bool,

    // --- Appended after the first release: check `size` before calling. -------------
    /// As in `MiUi`, for the snapshot: visibility and selection at the moment the job
    /// started. What the user hides or selects while the job runs does not show here.
    pub mesh_visible: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool,
    pub mesh_selected: unsafe extern "C" fn(ctx: *mut c_void, index: u32) -> bool,
    /// As in `MiUi`: the interface language at the moment of the call.
    pub language: unsafe extern "C" fn(ctx: *mut c_void) -> u32,
}

/// What a plugin offers to the host. Returned by the entry function.
#[repr(C)]
pub struct MiPluginApi {
    /// Must equal [`ABI_VERSION`] of the host.
    pub abi_version: u32,
    /// `size_of::<MiPluginApi>()` of the plugin.
    pub size: u32,
    /// Creates the plugin state. Null = failed.
    pub create: unsafe extern "C" fn() -> *mut c_void,
    /// Called once at shutdown, never while a job is running.
    pub destroy: unsafe extern "C" fn(instance: *mut c_void),
    /// Draws the panel. `None` = no panel; starting the plugin runs action 0 directly.
    pub ui: Option<unsafe extern "C" fn(instance: *mut c_void, ui: *const MiUi)>,
    /// Background work. `None` = the plugin has no jobs.
    pub run: Option<unsafe extern "C" fn(instance: *mut c_void, action: u32, job: *const MiJob)>,
}
