# MeshInspector

<img src="assets/icon.png" alt="MeshInspector" width="96" align="right">

**Deutsch** · [English](README.md)

Ein schneller Windows-Viewer, um **3D-Modelle schnell anzuschauen und zu prüfen**. FBX- oder
glTF-Datei ins Fenster ziehen oder doppelklicken: Das Fenster ist sofort da, das Modell lädt im
Hintergrund, und man kann es gleich drehen, heranzoomen und prüfen. Kein Projekt, kein
Import-Dialog, keine Installation.

Gemessen mit dem Release-Build unter Windows 11 (Ryzen 7 9700X, GeForce RTX 5060 Ti), Zeiten
aus dem Log der Anwendung:

| | Zeit |
|---|---|
| Erstes Bild auf dem Schirm nach Prozessstart | 0,58–0,75 s |
| FBX laden, 1.106 Tris | 2–35 ms |
| FBX laden, 11.385 Tris in 30 Meshes | 22–69 ms |
| FBX laden, 383.314 Tris (10 MB) | 0,21–0,34 s |
| FBX laden, 5.053.442 Tris (136 MB) | 5,7–6,1 s |

Das Laden blockiert das Fenster nie; während eine große Datei lädt, kann man in anderen Tabs
weiterarbeiten.

![MeshInspector](docs/screenshot.png)

## Viewport-Steuerung

| Maus / Taste | Aktion |
|---|---|
| Alt + linke Maustaste | Kamera drehen |
| Mittlere Maustaste | Verschieben |
| Mausrad | Zoom (Strg + Mausrad: Zoom-Geschwindigkeit) |
| F | Selektion einpassen, sonst alles |
| Alt + mittlere Maustaste | Licht und Umgebung drehen |
| Linksklick | Mesh selektieren (Strg: hinzufügen/abwählen) |
| H / Alt + H | Selektion verstecken / alles einblenden |
| F1 … F6 | Drahtgitter / Normalen / UV-Checker / Normal Map / Schatten / SSAO |
| Strg + O, Strg + W | Datei öffnen, Tab schließen |
| F10 oder `?` | Alle Befehle im Viewport anzeigen |

## Was man prüfen kann

- **Tris und Meshes:** Zahlen der Szene im Viewport, je Mesh im Outliner – mit Suche,
  Sortierung, Mehrfachselektion und Verstecken.
- **Topologie:** Drahtgitter in zwei Stufen – Polygone (Quads und N-Gons wie in der
  DCC-Anwendung) und die Triangulierung.
- **Normalen:** Vertex-Normalen als Linien, aufgespaltene Normalen (harte Kanten) hervorgehoben.
- **UVs:** Checker auf dem Modell mit einstellbarer Kachelzahl und die Ansicht **UV-Space**, die
  die UV-Belegung in 2D zeigt wie ein UV-Editor.
- **Material-IDs:** eine Karte je Material-ID am unteren Rand des Viewports.
- **Texturen:** Textur auf eine Material-Karte ziehen und den Kanal wählen – Base Color (sRGB),
  Normal Map (linear, DirectX- oder OpenGL-Konvention) oder Mask (R = Roughness, G = Metallic,
  B = Ambient Occlusion). PNG, JPEG, TGA und DDS; DDS-Blöcke (BCn) gehen undekodiert an die GPU,
  man sieht also genau das, was die Engine sieht. Texturen, die nach dem Modell benannt sind,
  werden automatisch zugewiesen.
- **Normal Maps:** ein Shading-Modus, der nur die Normal Map auf neutralem Grau zeigt; Tangenten
  aus MikkTSpace, wie in Engines und Bakern.
- **Aussehen:** PBR (Metallic/Roughness) mit Studiolicht und HDRI-Beleuchtung, Schatten und SSAO,
  farbtreu.

FBX (binär und ASCII) über [ufbx](https://github.com/ufbx/ufbx), glTF und GLB. Jede Datei öffnet
einen eigenen Tab; mehrere Dateien laden parallel, und eine defekte Datei zeigt eine
Fehlermeldung im Tab, statt das Programm zu beenden.

## Download

Fertige Version unter **[Releases](https://github.com/UlrichThuemmler/MeshInspector/releases/latest)**:
`MeshInspector-<Version>-win-x64.zip`. Beliebig entpacken und `meshinspector.exe` starten; die
Ordner `plugins` und `hdri` bleiben daneben. Für Doppelklick bei einer `.fbx`/`.glb`-Datei
„Öffnen mit“ → `meshinspector.exe` wählen.

Da das Programm nicht signiert ist, kann Windows SmartScreen beim ersten Start warnen:
„Weitere Informationen“ → „Trotzdem ausführen“.

Voraussetzung: Windows 10/11 (64 Bit) und eine Grafikkarte mit DirectX 12.

## Einstellungen und HDRIs

Zahnrad rechts oben im Viewport: Sprache (Standard Englisch, oder Deutsch; wirkt sofort) und
das HDRI für die Beleuchtung. Gespeichert in `settings.ini` neben der Exe; löschen setzt zurück. Eigene
`.hdr`/`.exr`-Dateien (Equirect) kommen in den Ordner `hdri`. Die mitgelieferten HDRIs stammen
von [Poly Haven](https://polyhaven.com) (CC0).

## Plugins

Stecker-Icon rechts oben im Viewport. Plugins sind DLLs im Ordner `plugins` und werden erst
beim Anklicken gelesen und geladen, kosten beim Start also nichts. Ihre Ergebnisse erscheinen
als Varianten des Tabs neben dem unveränderten Original. Mitgeliefert: **Normalen umdrehen**,
**Mesh-Statistik** (Fläche, UV-Fläche, offene Kanten, degenerierte Dreiecke) und
**SmartLodBatcher** (UV-Seams malen, abwickeln und einen dichten Sculpt zu einem Lowpoly
reduzieren, Export als FBX/OBJ). Eigene Plugins: [plugins/README.md](plugins/README.md).

## Aus dem Quellcode bauen

Benötigt [Rust](https://rustup.rs) (stable, MSVC) und die Visual Studio Build Tools mit der
C++-Workload (ufbx wird aus C kompiliert).

```powershell
cargo build --release      # target\release\meshinspector.exe
plugins\build.bat          # Plugin-SDK und mitgelieferte Plugins
```

`build.bat` erledigt beides. Tests und Lints: `cargo test`, `cargo clippy -- -D warnings`, im
Projektordner und gesondert in `plugins` (eigener Workspace). Startargumente zum Testen:
`--test-scene`, `--light-yaw=<Grad>`, `--vsync`, `--backend=dx12|vulkan|gl`; `RUST_LOG=info`
loggt Start- und Ladezeiten. `release.ps1` baut das Download-ZIP nach `target\release-pkg\`.

Gebaut mit Rust, [egui](https://github.com/emilk/egui), [wgpu](https://wgpu.rs) (DirectX 12),
[ufbx](https://github.com/ufbx/ufbx), [gltf](https://crates.io/crates/gltf),
[mikktspace](https://crates.io/crates/mikktspace) und [rayon](https://crates.io/crates/rayon).

## Lizenz

[MIT](LICENSE) © 2026 Ulrich Thümmler

Drittanbieter: [ufbx](https://github.com/ufbx/ufbx) (MIT oder gemeinfrei/Unlicense), HDRIs von
[Poly Haven](https://polyhaven.com) (CC0). Die Rust-Crates stehen unter ihren eigenen Lizenzen
(überwiegend MIT/Apache-2.0).
