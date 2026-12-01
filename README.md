# MeshInspector

<img src="assets/icon.png" alt="MeshInspector" width="96" align="right">

[Deutsch](README.de.md) · **English**

A fast Windows viewer for **taking a quick look at 3D models and checking them**. Drag an FBX
or glTF file into the window or double-click it: the window is there right away, the model
loads in the background, and you can turn it, zoom in and check it immediately. No project,
no import dialog, no installation.

Measured with the release build on Windows 11 (Ryzen 7 9700X, GeForce RTX 5060 Ti), times
taken from the application log:

| | Time |
|---|---|
| First frame on screen after the process starts | 0.58–0.75 s |
| Load FBX, 1,106 tris | 2–35 ms |
| Load FBX, 11,385 tris in 30 meshes | 22–69 ms |
| Load FBX, 383,314 tris (10 MB) | 0.21–0.34 s |
| Load FBX, 5,053,442 tris (136 MB) | 5.7–6.1 s |

Loading never blocks the window; you can work in other tabs while a large file loads.

![MeshInspector](docs/screenshot.png)

## Viewport controls

| Mouse / key | Action |
|---|---|
| Alt + left mouse button | Orbit |
| Middle mouse button | Pan |
| Scroll | Zoom (Ctrl + Scroll: zoom speed) |
| F | Frame the selection, otherwise everything |
| Alt + middle mouse button | Rotate lights and environment |
| Left click | Select mesh (Ctrl: add/remove) |
| H / Alt + H | Hide selection / unhide all |
| F1 … F6 | Wireframe / normals / UV checker / normal map / shadows / SSAO |
| Ctrl + O, Ctrl + W | Open file, close tab |
| F10 or `?` | Show all controls in the viewport |

## What you can check

- **Tris and meshes:** counts for the scene in the viewport, per mesh in the outliner – with
  search, sorting, multi-selection and hiding.
- **Topology:** wireframe in two steps – polygons (quads and n-gons as in the DCC app) and
  the triangulation.
- **Normals:** vertex normals as lines, split normals (hard edges) highlighted.
- **UVs:** checker on the model with adjustable tile count, and a **UV Space** view that shows
  the UV layout in 2D like a UV editor.
- **Material IDs:** one card per material ID at the bottom of the viewport.
- **Textures:** drag a texture onto a material card and pick the channel – Base Color (sRGB),
  Normal Map (linear, DirectX or OpenGL convention) or Mask (R = Roughness, G = Metallic,
  B = Ambient Occlusion). PNG, JPEG, TGA and DDS; DDS blocks (BCn) go to the GPU undecoded, so
  you see exactly what the engine sees. Textures named after the model are assigned automatically.
- **Normal maps:** a shading mode that shows only the normal map on neutral grey; tangents come
  from MikkTSpace, as in engines and bakers.
- **Look:** PBR (metallic/roughness) with studio lights and HDRI lighting, shadows and SSAO,
  with faithful colors.

FBX (binary and ASCII) via [ufbx](https://github.com/ufbx/ufbx), glTF and GLB. Every file opens
in its own tab; several files load in parallel, and a broken file shows an error in its tab
instead of crashing the program.

## Download

Get the latest version from **[Releases](https://github.com/UlrichThuemmler/MeshInspector/releases/latest)**:
`MeshInspector-<version>-win-x64.zip`. Unzip anywhere and run `meshinspector.exe`; keep the
`plugins` and `hdri` folders next to it. For double-click, choose "Open with" →
`meshinspector.exe` on an `.fbx`/`.glb` file.

The program is not code-signed, so Windows SmartScreen may warn on first start:
"More info" → "Run anyway".

Requirements: Windows 10/11 (64-bit) and a graphics card with DirectX 12.

## Settings and HDRIs

Gear icon in the top right of the viewport: language (English by default, or German; switches
immediately) and the HDRI used for lighting. Stored in `settings.ini` next to the exe; delete it
to reset. Your own `.hdr`/`.exr`
files (equirectangular) go into the `hdri` folder. The bundled HDRIs are from
[Poly Haven](https://polyhaven.com) (CC0).

## Plugins

Plug icon in the top right of the viewport. Plugins are DLLs in the `plugins` folder and are
only read and loaded when you click them, so they cost nothing at start-up. Their results
appear as variants of the tab next to the unchanged original. Bundled: **Flip Normals**,
**Mesh Statistics** (area, UV area, open edges, degenerate triangles) and **SmartLodBatcher**
(paint UV seams, unwrap and reduce a dense sculpt to a lowpoly, export as FBX/OBJ). Writing
your own: [plugins/README.md](plugins/README.md).

## Building from source

Requires [Rust](https://rustup.rs) (stable, MSVC) and the Visual Studio Build Tools with the
C++ workload (ufbx is compiled from C).

```powershell
cargo build --release      # target\release\meshinspector.exe
plugins\build.bat          # plugin SDK and bundled plugins
```

`build.bat` does both. Tests and lints: `cargo test`, `cargo clippy -- -D warnings`, in the
project folder and separately in `plugins` (its own workspace). Options for testing:
`--test-scene`, `--light-yaw=<degrees>`, `--vsync`, `--backend=dx12|vulkan|gl`; `RUST_LOG=info`
logs start-up and load times. `release.ps1` builds the download ZIP into `target\release-pkg\`.

Built with Rust, [egui](https://github.com/emilk/egui), [wgpu](https://wgpu.rs) (DirectX 12),
[ufbx](https://github.com/ufbx/ufbx), [gltf](https://crates.io/crates/gltf),
[mikktspace](https://crates.io/crates/mikktspace) and [rayon](https://crates.io/crates/rayon).

## License

[MIT](LICENSE) © 2026 Ulrich Thümmler

Third-party components: [ufbx](https://github.com/ufbx/ufbx) (MIT or public domain/Unlicense),
HDRIs from [Poly Haven](https://polyhaven.com) (CC0). The Rust crates are licensed under their
own terms (mostly MIT/Apache-2.0).
