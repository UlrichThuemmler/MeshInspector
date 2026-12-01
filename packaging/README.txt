MeshInspector - fast viewer for FBX and glTF assets
===================================================
(Deutsch: siehe LIESMICH.txt)

Opens .fbx, .gltf and .glb files in a fraction of a second and shows what
matters when checking an asset: tris per mesh, wireframe, normals, UVs,
normal maps, material IDs and textures under PBR lighting.

START
  Run meshinspector.exe. Nothing to install.
  Keep the folders "plugins" and "hdri" next to the exe.
  Open files by drag and drop into the window, with Ctrl+O, or via
  "Open with" -> meshinspector.exe on an .fbx/.glb file.
  F10 (or the ? in the viewport) shows all mouse and keyboard controls.

SETTINGS
  Gear icon in the viewport: language (English/German) and environment HDRI.
  Stored in settings.ini next to the exe (delete it to reset).
  Your own HDRIs: put .hdr or .exr files into the "hdri" folder.

PLUGINS
  Plug icon in the top right of the viewport. Plugins are only loaded when
  you start them. Larger plugins come with their own README.md.

WINDOWS WARNING
  The program is not digitally signed. On first start Windows may show
  "Windows protected your PC".
  -> "More info" -> "Run anyway".

REQUIREMENTS
  Windows 10/11 (64-bit), graphics card with DirectX 12.

Source code, documentation and license (MIT):
  https://github.com/UlrichThuemmler/MeshInspector
