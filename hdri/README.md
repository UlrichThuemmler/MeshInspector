# HDRI-Ordner

MeshInspector liest diesen Ordner erst, wenn die HDRI-Auswahl in den Einstellungen geöffnet
wird. Gesucht wird `hdri` neben der Exe und von dort aufwärts. Unterstützt
sind `.hdr` (Radiance) und `.exr` (OpenEXR, auch DWAA/DWAB), Equirect-Projektion. Größere
Dateien als 1024 × 512 werden vor der Vorberechnung heruntergerechnet; eigene Dateien
können einfach dazugelegt werden.

Alle Dateien hier stammen von [Poly Haven](https://polyhaven.com) und stehen unter
**CC0** (gemeinfrei). Jeweils die 1k-Fassung.

| Datei | Poly Haven | Poly-Haven-ID | Herkunft |
|---|---|---|---|
| `city.exr` | Portland Landing Pad | `portland_landing_pad` | Blender Studio-Lights (DWAB) |
| `courtyard.exr` | Courtyard | `courtyard` | Blender Studio-Lights (DWAB) |
| `forest.exr` | Ninomaru Teien | `ninomaru_teien` | Blender Studio-Lights (DWAB) |
| `interior.exr` | Hotel Room | `hotel_room` | Blender Studio-Lights (DWAB) |
| `night.exr` | Moonless Golf | `moonless_golf` | Blender Studio-Lights (DWAB) |
| `studio.exr` | Studio Small 01 | `studio_small_01` | Blender Studio-Lights (DWAB) |
| `sunrise.exr` | Spruit Sunrise | `spruit_sunrise` | Blender Studio-Lights (DWAB) |
| `sunset.exr` | Venice Sunset | `venice_sunset` | Blender Studio-Lights (DWAB) |
| `meadow.hdr` | Meadow 2 | `meadow_2` | Poly Haven, 1k HDR, 2026-12-01 |
| `lounge.hdr` | Lebombo | `lebombo` | Poly Haven, 1k HDR, 2026-12-01 |
| `dusk.hdr` | The Sky Is On Fire | `the_sky_is_on_fire` | Poly Haven, 1k HDR, 2026-12-01 |

Die EXR-Dateien sind die Umgebungen, die Blender als Studio-Lights mitliefert: Poly-Haven-1k
mit `oiiotool` nach DWAB umgepackt (der Ursprungsname steht im EXR-Header). Gegen das
PIZ-Original von Poly Haven geprüft (`studio_small_01_1k.exr`): gleiche mittlere Luminanz,
2 % mittlere Pixelabweichung durch die verlustbehaftete DWAB-Kompression.

Das eingebaute Studio (erster Eintrag der Auswahl) ist `assets/studio.hdr`, fest in die Exe
eingebettet, und braucht diesen Ordner nicht.
