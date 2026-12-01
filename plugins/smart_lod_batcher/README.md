# SmartLodBatcher

Plugin für MeshInspector: aus einem hochaufgelösten, triangulierten Sculpt (ZBrush-Decimation,
in der Regel ohne UVs) wird **ein** Lowpoly mit fertiger UV-Map — in der Reihenfolge
**Seams malen → UVs auf dem Highpoly → UV-bewusste Reduktion**.

Grundlage ist `MeshInspector_UV_First_LOD_System_Spezifikation.md`. LOD-Ketten (LOD1, LOD2 …)
erzeugt dieses Plugin bewusst **nicht**; das ist Aufgabe des späteren Unreal-Plugins, das das
hier exportierte Lowpoly als Quelle nimmt.

## Bedienung

Stecker-Icon → „SmartLodBatcher" → „Start" („Starten"). Das Panel hat vier Abschnitte in
Arbeitsreihenfolge. Es folgt der Sprache von MeshInspector (Zahnrad rechts oben): Englisch oder
Deutsch, umgeschaltet ab dem nächsten Frame; Statuszeilen und Prüfergebnisse eines Jobs bleiben in
der Sprache, in der der Job lief. Die Namen unten sind die deutschen:

| Abschnitt | Was man tut |
|---|---|
| **1 · Seams malen** | „Seam-Pinsel (B)" wählen und auf dem Highpoly malen. **Ziehen** = Freihand, **Klick** = Anker setzen, **Shift+Klick** = Linie vom letzten Anker zur Klickposition (gerade im Bild, auf die sichtbare Oberfläche projiziert, mit Vorschau). Liegt der Shift+Klick am Anfang oder Ende einer vorhandenen Seam (innerhalb des Pinselrings), rastet die Linie dort ein und schließt sie an — so entsteht z. B. eine geschlossene Schleife. **`,`** verkleinert, **`.`** vergrößert den Pinsel. „Radierer (E)" löscht berührte Teilstücke. „Slice (S)" legt mit einer gezogenen Linie eine Seam rund um das Mesh (siehe unten). Ctrl+Z / Ctrl+Y (auch Ctrl+Shift+Z), Esc legt das Werkzeug ab. Alt+Ziehen dreht weiter die Kamera |
| **2 · UV-Erzeugung** | „UVs erzeugen": Die Striche werden zu Schnittkanten, daraus entstehen die UV-Inseln, die entfaltet und gepackt werden. Ergebnis ist die Variante **UV** (Highpoly mit UV-Map) |
| **3 · Lowpoly** | Ziel-Dreiecke und Schutzregeln einstellen, bei symmetrischen Meshes „Mirror" einschalten (siehe unten), „Lowpoly erzeugen". Ergebnis ist die Variante **Lowpoly**, darunter steht die Prüfung gegen das Highpoly |
| **4 · Vorschau & Export** | Varianten umschalten, Lowpoly als ASCII-FBX oder OBJ speichern; daneben entsteht `<Name>_report.json` mit allen Messwerten. Mit „Neben dem Highpoly speichern" (Standard) ohne Dialog in den Ordner des Highpoly |

„Alles erzeugen" führt 2 und 3 nacheinander aus. Jeder Schritt läuft im Hintergrund mit
Fortschritt und „Abbrechen"; ein abgebrochener Schritt lässt das vorherige Ergebnis stehen.

**Glatte Seams:** Die Naht folgt nicht den zufälligen Kanten des Decimation-Meshes. Bei der
UV-Erzeugung werden die Dreiecke entlang des gemalten Strichs geteilt (in einer Arbeitskopie,
das Quellmesh bleibt unverändert), sodass der Inselrand exakt auf der Linie liegt — so glatt
wie der Strich. Die Variante `UV` hat deshalb etwas mehr Dreiecke als das Original. Eine
glatte Naht lässt sich bei der Reduktion gut ausdünnen, das Lowpoly übernimmt sie als glatte
Linie. Das gilt für gemalte Seams (auch Achsen-Seams und gespiegelte Striche); automatisch
ergänzte Schnitte folgen weiterhin den vorhandenen Kanten und sind entsprechend gezackt.

**Nur sichtbare Meshes:** Jeder Schritt (UVs, Lowpoly, Export) arbeitet nur auf den Meshes,
die im Viewport sichtbar sind; mit H ausgeblendete bleiben unangetastet. So lassen sich
einzelne Meshes getrennt bearbeiten: Die Ergebnisse werden je Mesh geführt, ein späterer Lauf
für andere Meshes lässt die schon erzeugten UVs und Lowpolys stehen, solange deren Seams und
die Einstellungen unverändert sind. In den Varianten `UV` und `Lowpoly` behält ein Mesh ohne
Ergebnis seine Originalgeometrie. Das Dreiecksziel gilt für das, was der Lauf bearbeitet:
Ist nur ein Mesh sichtbar, bekommt es das ganze Ziel; mehrere sichtbare teilen es sich
nach ihrer Größe.

Das gilt auch für die Werkzeuge: Pinsel, Radierer und Slice treffen nur sichtbare Meshes, ein
ausgeblendetes Mesh davor oder darum herum lässt den Strahl durch (sonst ließe sich eine Seam
unter einem ausgeblendeten Teil weder malen noch löschen). Seams ausgeblendeter Meshes werden
nicht gezeichnet, nicht gezählt und von „Alle Seams löschen" nicht entfernt.

**Tasten B, E und S** wirken wie die Knöpfe, sobald das Panel offen ist — auch bevor zum ersten
Mal gemalt wurde und nach einem Lauf: Fehlt die Struktur für die Treffer auf dem Mesh noch
(z. B. nach „Seam auf der Spiegelebene" und „UVs erzeugen" ohne Pinsel), wird sie beim
Tastendruck vorbereitet. Wie alle Tasten des Plugins greifen sie nicht, solange ein Zahlenfeld
des Panels die Tastatur hat.

**Seams (Grün)** zeichnet der Viewport drei Pixel breit, unabhängig vom Zoom — Orange ginge
im Umriss und in der Tönung eines selektierten Meshes unter. Ein Strich in Arbeit ist gelb,
der Radierer rot.

**Inselränder (Cyan)** zeigt der Viewport je Mesh nur, solange dessen UVs zu den Seams passen.
Wird eine Seam gelöscht, geändert oder ergänzt, verschwinden die Inselränder dieses Meshes
bis zum nächsten „UVs erzeugen"; Rückgängig bringt Seam und Inselränder gemeinsam zurück.

**Veraltet-Anzeige:** Wer nach der UV-Erzeugung Seams ändert, sieht „UVs veraltet" und
„Lowpoly veraltet". Die alten Varianten bleiben zum Ansehen, der Export ist bis zum
Neuerzeugen gesperrt. Rückgängig bis zum Stand, aus dem die UVs entstanden, macht sie wieder
aktuell.

**Ohne ausreichende Seams** erzeugt das Plugin nichts und nennt die Inseln, die noch Schnitte
brauchen (geschlossene Fläche, Überlappung, zu hohe Verzerrung). Wer das nicht von Hand lösen
will, schaltet „Fehlende Schnitte automatisch ergänzen" ein: Dann werden nur die betroffenen
Inseln zusätzlich nach Blickrichtung unterteilt; der Bericht zählt gemalte und automatische
Seams getrennt.

### Mirror Mode und Seam auf der Spiegelebene

Unter den Pinselreglern stehen „Spiegeln (Mirror Mode)", „Spiegelachse" (X, Y, Z) und
„Spiegelebene durch". Vorausgewählt ist überall, wo es eine Spiegelachse gibt, **Z** — hier
und beim Mirror des Lowpoly.

- **Wo die Ebene liegt:** senkrecht zur gewählten Achse, standardmäßig durch die **Mitte der
  Bounding-Box des Meshes**, auf dem gemalt wird — Sculpts liegen selten im Ursprung.
  Alternativ durch die Mitte der ganzen Szene oder durch den Ursprung; nur bei diesen beiden
  darf das Spiegelbild auf einem anderen Mesh landen (linkes und rechtes Teil als zwei Meshes).
  Bei aktivem Werkzeug zeigt ein blassgrünes Rechteck die Ebene am Mesh unter dem Zeiger.
- **Spiegeln:** Jeder Freihandstrich und jede Shift-Linie entsteht zusätzlich gespiegelt. Das
  Spiegelbild wird auf die Oberfläche zurückprojiziert (nächster Punkt), weil Sculpts nicht
  exakt symmetrisch sind. Beide Seiten sind **eine** Undo-Aktion, der Anker bleibt auf der
  gemalten Seite. Vorschau, Pinselring und Radierer wirken ebenfalls beidseitig. Ein Strich
  auf der Ebene selbst wird nicht verdoppelt.
- **„Seam auf der Spiegelebene (selektiertes Mesh)":** legt die Schnittlinie des selektierten
  Meshes mit der Ebene als Striche an (eine Undo-Aktion) — die Naht, die man sonst von Hand
  entlang der Mitte malen müsste. Ohne Selektion passiert nichts außer einem Hinweis. Mesh im
  Outliner oder vor dem Griff zum Pinsel im Viewport selektieren.

### Slice (S)

„Slice (S)" wählen und mit **gedrückter linker Maustaste eine gerade Linie** über das Mesh
ziehen. Solange die Taste gehalten wird, folgt das Ende dem Zeiger; die Linie ist gelb, der
Schnitt, der daraus entsteht, grün. **Beim Loslassen** wird der Schnitt zur Seam — eine
Undo-Aktion.

Die Vorschau zeigt den Teil des Schnitts, der unter der Linie **sichtbar** ist; sie entsteht
aus höchstens 257 Strahlen und folgt dem Zeiger deshalb auch auf Meshes mit Millionen von
Dreiecken ohne Ruckeln. Der Umlauf um das Mesh, für den jedes Dreieck angesehen wird, wird
erst beim Loslassen berechnet — einmal.

- **Welche Ebene:** die Ebene, die die Linie zusammen mit der Blickrichtung aufspannt. Im
  Bild ist die Seam deshalb genau die gezogene Gerade, sie läuft aber auf der Rückseite
  weiter: **rund um das Mesh**, nicht nur über die gezogene Strecke.
- **Was geschnitten wird:** die sichtbaren Meshes, über die die Linie läuft — sie darf im
  Leeren anfangen und enden, es muss nichts selektiert sein. Von jedem dieser Meshes werden
  die Schnittschleifen genommen, die die Linie auf der sichtbaren Oberfläche berührt.
  Schneidet die (unendliche) Ebene das Mesh noch an anderer, getrennter Stelle — ein zweiter
  Zinken hinter dem ersten, ein Teil jenseits der Linienenden —, bleibt diese Stelle
  unberührt: Dort hat man nicht hingezeigt, und die Linie so weit zu ziehen, dass sie beide
  Stellen überstreicht, schneidet beide. Ausgeblendete Meshes werden nie geschnitten und
  lassen die Linie durch.
- **Esc** bricht eine laufende Linie ab (ein zweites Esc legt das Werkzeug ab), **Alt+Ziehen**
  dreht weiter die Kamera. Eine Linie kürzer als sechs Bildpunkte gilt als Klick und schneidet
  nichts.
- **Mirror Mode:** Zu jeder Schnittschleife entsteht das Spiegelbild mit, in derselben
  Undo-Aktion; eine Schleife, die auf der Spiegelebene selbst liegt, wird nicht verdoppelt.

### Mirror beim Lowpoly

Im Abschnitt „3 · Lowpoly" steht „Mirror: eine Hälfte reduzieren und spiegeln", darunter
„Mirror-Achse" (Standard Z), „Mirror-Ebene durch" (Mitte des Meshes, Mitte der Szene,
Ursprung — wie beim Malen), „Gespiegelt wird" (positive oder negative Seite) und
„Mirror-Toleranz". Vor „Lowpoly erzeugen" einschalten; eine Änderung markiert das Lowpoly als
veraltet.

- **Was passiert:** Das Highpoly mit UVs wird an der Ebene geteilt (Dreiecke, die sie
  kreuzen, werden dort geschnitten; liegt schon eine „Seam auf der Spiegelebene", entsteht
  dabei nichts Neues). Nur die gewählte Seite wird reduziert — die Schnittkante ist dabei ein
  offener Rand, den die Reduktion als Linie hält, alle ihre Punkte bleiben auf der Ebene.
  Dann wird die Hälfte gespiegelt und an der Ebene verschweißt: ein geschlossenes Mesh, links
  und rechts Punkt für Punkt gleich, Windung und Normalen der Spiegelhälfte passend, über die
  Ebene hinweg weich schattiert.
- **Dreiecksziel:** gilt weiter für das ganze Mesh; die Hälfte bekommt die Hälfte.
- **UVs:** Die Spiegelhälfte bekommt eigene Inseln, nichts überlappt. Jede Insel der Hälfte
  wird ein zweites Mal gespiegelt dazugelegt, und alle Inseln werden mit dem eingestellten
  Padding neu gepackt (gleiche Texeldichte für alle). Inseln, die über die Ebene reichen,
  werden an ihr geteilt. Die UV-Map des Lowpoly ist damit **nicht mehr** die der Variante
  `UV`: Lage und Drehung der Inseln ändern sich, ihre Form nicht.
- **Prüfung:** Verglichen wird mit dem gespiegelten Highpoly in derselben UV-Anordnung
  (Inseln, Seams, Ränder, Inselrand-Abweichung); „Oberfläche max / RMS" misst gegen das
  echte, ungespiegelte Highpoly — dort zeigt sich, wie weit die ersetzte Seite vom
  Spiegelbild abwich.
- **Nicht symmetrisch oder nicht geschnitten:** Weichen die beiden Seiten des Highpoly
  stärker voneinander ab als die Mirror-Toleranz (Standard 2 % der Szenengröße), oder
  schneidet die Ebene ein sichtbares Mesh gar nicht, wird nichts erzeugt; die Meldung nennt
  Mesh, Ebene und die gemessene Abweichung, das vorherige Lowpoly bleibt stehen.

### Export neben das Highpoly

Ist „Neben dem Highpoly speichern (ohne Dialog)" an (Standard), heißt die Datei wie das
Highpoly mit `_LP`: `Fish2_MP_ZB.fbx` → `Fish2_MP_ZB_LP.fbx`. Gibt es sie schon, wird
nummeriert: `_LP01`, `_LP02` … — die erste freie Nummer, es wird nie etwas überschrieben. Der
Report heißt wie die Datei (`Fish2_MP_ZB_LP01_report.json`). Ohne Häkchen kommt der
Speichern-Dialog wie bisher. Eingebaute Szenen ohne Datei haben nur den Dialog.

## Parameter

| Parameter | Bedeutung |
|---|---|
| Breite / Dicke | Pinselbreite (Band um die Mittellinie, Radius des Radierers, Fangweite am Seam-Ende und beim Schließen kleiner Lücken; Tasten `,` / `.` in Schritten von 25 %) und Toleranz senkrecht zur Fläche: Eine Stufe, die tiefer ist als die Dicke und hinter einer Kante verborgen liegt, gilt als Sprung, und die Linie wird nicht gezogen — unabhängig vom Zoom. In % der Szenengröße, daneben in Szeneneinheiten. Die Seam ist immer nur die Mittellinie |
| Glättung | Beruhigt Freihandstriche (0 = nur ausdünnen) |
| Max. Verzerrung | Größte mittlere Winkel-/Flächenverzerrung, mit der eine Insel angenommen wird |
| Texturgröße, Padding | Abstand der Inseln in Texeln; alle Inseln bekommen dieselbe Texeldichte |
| Ziel-Dreiecke | Wunschwert für die sichtbaren Meshes zusammen, verteilt nach ihrer Größe. Wird früher gestoppt, steht „Ziel nicht erreicht" dabei |
| Max. Fehler | Größter Fehler eines einzelnen Collapse in % der Szenengröße |
| Silhouette | Hält stark gekrümmte Bereiche länger |
| Normalen | Wie wenig sich eine Flächennormale in einem Schritt drehen darf (0 = nur Umklappen verboten) |
| UV-Gewicht | Gewicht der UV-Verzerrung gegenüber dem Geometriefehler |
| Seams weich / hart | weich: Seam-Vertices dürfen entlang ihrer Naht zusammenfallen; hart: sie bleiben alle stehen |
| Inselrand-Toleranz | Wie weit ein Inselrand im UV-Raum wandern darf (Texel). Standard: halbes Padding |
| Seam- / Rand-Gewicht | Stärke, mit der Nähte und offene Ränder ihre Lage halten |
| Materialgrenzen schützen | Materialgrenzen wie Nähte behandeln |
| Mirror, Mirror-Achse, Mirror-Ebene durch | Eine Hälfte reduzieren und spiegeln; Ebene senkrecht zur Achse (Standard Z) durch Mesh-Mitte, Szenen-Mitte oder Ursprung |
| Gespiegelt wird | Die Seite, aus der das Ergebnis entsteht: positive (größere Koordinate) oder negative |
| Mirror-Toleranz | Wie weit die beiden Seiten des Highpoly voneinander abweichen dürfen, in % der Szenengröße; darüber wird nicht gespiegelt |

## Aufbau

Reines Rust ohne weitere Abhängigkeiten als das Plugin-SDK. Die Algorithmus-Module kennen
den Host nicht und sind einzeln getestet (`cargo test -p smart_lod_batcher`).

| Modul | Aufgabe |
|---|---|
| `mesh` | Punkte (verschweißte Positionen) und Wedges (Punkt + Normale + UV), Kantenarten |
| `bvh` | Strahl- und Nächster-Punkt-Abfragen |
| `cut` | Schneidet eine Kopie des Meshes entlang der Striche: Jede gekreuzte Kante bekommt einen Vertex genau auf der Linie, die Naht wird zu Mesh-Kanten |
| `paint` | Striche als Oberflächenkurven, Shift-Linie (verfeinernde Abtastung), Fangen am Seam-Ende, Spiegelung, Schnitt mit einer beliebigen Ebene (`plane_section`, auch für Slice), Glättung, Radierer, Undo/Redo, Backen der Striche zu Mesh-Kanten |
| `charts` | Inseln aus Seams und offenen Rändern, Zusatzschnitte nach Blickrichtung, Halbieren als letzter Ausweg |
| `unwrap` | Projektion, LSCM (konforme Entfaltung, vorkonditioniertes CGLS), Qualitätsmaße, Überlappungstest |
| `pack` | Kleinste Hüllrechtecke, Skyline-Packing mit gemeinsamer Skalierung |
| `uvgen` | Ablauf der UV-Erzeugung |
| `simplify` | QEM-Reduktion mit Half-Edge-Collapses, Kanten- und UV-Attribut-Quadriken |
| `mirror` | Gespiegeltes Lowpoly: Teilen an der Ebene, Spiegeln und Verschweißen, UV-Inseln der Spiegelhälfte, Symmetrie-Messung |
| `validate` | Vorher/Nachher-Messung, unabhängig vom Reduzierer |
| `export` | ASCII-FBX 7.4 (Aufbau wie ein ASCII-Export aus 3ds Max), OBJ |
| `workspace`, `plugin` | Arbeitsstand je Datei, Veraltet-Logik, Panel und Jobs |

**Wie eine Linie auf die Fläche kommt:** Die gerade Bildschirmlinie wird in Schritten von
4 Punkten abgetastet, und jeder Schritt wird auf dem Bildschirm so lange halbiert, bis seine
beiden Enden im Raum höchstens eine Viertel Pinselbreite auseinanderliegen. Auf einer
durchgehenden Fläche endet das immer; an einer Tiefenkante bleiben die Enden auseinander, so
klein der Schritt auch wird — genau das ist ein Sprung, und er wird nur bis zur „Dicke"
hingenommen. Vorher hing die Sprungtoleranz am Bildschirmschritt (sechsfacher Schritt): Wer für
eine lange Linie herauszoomte, bekam Sehnen durch die Luft, etwa von der Kante der Rückenflosse
zum Körper dahinter (am Fisch gemessen: 58,7 cm Sehne bei 59,7 cm Toleranz). Freihandstriche
laufen zwischen zwei Mauspositionen über dieselbe Abtastung.

**Warum Half-Edge-Collapses:** Ein Punkt fällt immer auf einen vorhandenen Nachbarn. Jeder
verbleibende Vertex behält damit Position, UV und Insel aus dem Highpoly — die UV-Map des
Lowpoly ist eine Teilmenge der Highpoly-UV-Map, es wird nichts neu entfaltet oder interpoliert.
Das ist derselbe Ansatz wie in meshoptimizer; Nanite baut seine Cluster-Hierarchie auf einem
vergleichbaren Reduzierer auf, die Hierarchie selbst (Cluster, Streaming) gibt es hier nicht.

**Was wo zusammenfallen darf:** Offene Ränder, UV-Seams, harte Kanten und (optional)
Materialgrenzen sind Linien. Ein Punkt abseits aller Linien darf überallhin, ein Punkt auf
genau einer Linie nur entlang dieser Linie, Linienenden und Kreuzungen gar nicht. Das letzte
Dreieck einer Insel bleibt stehen. So bleibt jede Linie als (gröbere) Linie und jede Insel als
Insel erhalten.

## Gemessen (Release-Build, eigene Testmodelle)

Ablauf je Datei: Panel öffnen, Pinsel aktivieren, eine Seam malen (Shift-Linie bzw.
Freihand), „Fehlende Schnitte automatisch ergänzen" an, „Alles erzeugen"; Standardwerte
(Texturgröße 2048, Padding 4 px, Inselrand-Toleranz 2 px, Max. Fehler 1 %).

| | Fish2_MP_ZB | StoneBlocky_Rocks_MP_ZB | W_Axt_HP |
|---|---|---|---|
| Meshes / Dreiecke | 4 / 383 314 | 12 / 2 204 705 | 9 / 5 053 442 |
| Laden (MeshInspector) | 0,25–0,3 s | 0,95 s | 6,1–6,8 s |
| Malen vorbereiten (BVH) | 0,09 s | 0,65 s | 2,6 s |
| UV-Erzeugung | 4,6 s | 17,8 s | 60,2 s |
| UV-Inseln | 324 | 297 | 215 |
| Reduktion inkl. Prüfung | 3,0 s | 20,4 s | 70,8 s |
| Lowpoly-Dreiecke (Ziel) | 22 486 (19 165) | 49 993 (50 000) | 53 776 (50 000) |
| UV-Inseln nachher | 324 | 297 | 215 |
| Inselrand-Abweichung (UV) | 2,00 px | nicht abgelesen | 2,00 px |
| Seams, größte Abweichung | 6,1 mm | 5,0 mm | 1,1 mm |
| Offene Ränder / Materialgrenzen | keine | 0,6 mm / 0 | keine |
| Materialien vorher / nachher | 4 / 4 | 12 / 12 | 9 / 9 |
| Oberfläche max / RMS | 45,6 mm / 8,4 mm | 5,1 mm / 1,1 mm | 2,6 mm / 0,7 mm |
| UV gespiegelt / Fehler der Prüfung | 0 / 0 | 0 / 0 | 0 / 0 |

Szenengröße (Diagonale): Fisch 8,99 m, Felsen 13,77 m. Wo das Ziel nicht erreicht wird,
hält die Inselrand-Toleranz Vertices an den Nähten fest; mit größerer Toleranz oder größerem
Padding sinkt die Zahl weiter. Der Gesamtlauf dauert etwas länger als die Summe der Stufen,
weil der Host für die Variante „UV" die Tangenten des Highpoly neu berechnet (Axt: 146 s
gesamt).

Geprüft wird je Lauf automatisch (Abschnitt „Prüfung" im Panel, `_report.json` beim Export):
Zahl der UV-Inseln vorher/nachher, größte Abweichung der Seams, offenen Ränder und
Materialgrenzen in 3D, Abweichung der Inselränder im UV-Raum, Materialflächen, gespiegelte
und entartete UV-Dreiecke, neue offene oder nicht-mannigfaltige Kanten, Abstand des Highpoly
zur Lowpoly-Oberfläche.

## Stand gegenüber der Spezifikation

**Umgesetzt**

- Reihenfolge UV zuerst, dann Reduktion; das Quellmesh bleibt unverändert (Varianten)
- Seam-Pinsel ohne PolyPaint/Vertexfarben: Freihand, Klick-Anker, Shift+Klick mit Projektion
  auf die sichtbare Fläche und Live-Vorschau, keine Brücken über Lücken, Verdeckungen oder auf
  andere Teile (ungültige Linie wird rot gezeigt und nicht übernommen)
- Linien folgen der Fläche unabhängig vom Zoom (Abstand der Stützpunkte im Raum, nicht im
  Bild); Fangen am Seam-Ende mit Vorschau; Ecken, an denen Striche aufeinandertreffen, zählen
  beim Backen nicht als freie Enden
- Mirror Mode (Achse X/Y/Z, Ebene durch Mesh-Mitte, Szenen-Mitte oder Ursprung) für Pinsel,
  Shift-Linie und Radierer; Seam auf der Spiegelebene für das selektierte Mesh
- Slice-Seams (Hotkey S): gezogene Linie → Seam rund um das Mesh, mit Vorschau
- Mirror beim Lowpoly: eine Hälfte reduziert, gespiegelt, verschweißt, eigene UV-Inseln
- Pinselgröße per `,` / `.`; Pinselring grün und auf die Oberfläche gelegt
- Teil-Radierer (optional ganze Striche), nur auf der sichtbaren Seite; Undo/Redo je Aktion
  inklusive Anker, ohne Mesh-Kopien
- Dreiecke werden entlang der Striche geteilt: Die Naht liegt exakt auf der gemalten Linie
- Ein Strich = eine Schnittlinie entlang der Mittellinie; nahe Enden werden verbunden,
  frei endende Seams gemeldet; Mikroinseln werden aufgelöst
- UV-Inseln folgen den gemalten Seams; Entfaltung, Packing mit Padding und einheitlicher
  Texeldichte; Bericht mit Inselzahl, Auslastung, Verzerrung, Überlappung
- UV-bewusste QEM-Reduktion mit harter und weicher Seam-Erhaltung, Fehlergrenze,
  Ziel als Wunschwert, Schutz von Rändern und Materialgrenzen
- Prüfung des Ergebnisses, Veraltet-Logik, Export-Sperre für veraltete Ergebnisse
- Fortschritt und Abbruch für alle rechenintensiven Schritte
- Export als FBX/OBJ mit Materialzuordnung und UVs, Messbericht als JSON; wahlweise ohne
  Dialog neben das Highpoly (`_LP`, `_LP01` …)

**Offen**

- **Speichern/Laden der Striche** (Spez. 11, Abnahme 15): Der Arbeitsstand lebt nur in der
  Sitzung (je Datei, auch über Tab-Wechsel). MeshInspector kennt bewusst keine Projektdateien
  und merkt sich keinen Sitzungszustand; ein ausdrückliches „Seams speichern/laden" braucht einen Öffnen-Dialog in
  der Host-API und eine Entscheidung des Nutzers
- **Vorschläge für Zusatzschnitte als Overlay** (Spez. 7): Problematische Inseln werden
  benannt (Mesh, Dreieckszahl, Grund), aber noch nicht im Viewport markiert
- **2D-Ansicht der UV-Inseln**: Es gibt die Inselränder im 3D-Viewport und das UV-Schachbrett
  (F3), kein eigenes UV-Fenster
- **Globaler Umschalter Inspection / LOD System**: Die Rolle übernimmt das Plugin-Panel —
  ist es geschlossen oder kein Werkzeug aktiv, verhält sich MeshInspector wie immer
- **Feature Snap, Surface Shortest Path, Achsen-Constraints**: in der Spezifikation optional
- **Mehrfachselektion für die Seam auf der Spiegelebene**: Der Host kennt bisher ein
  selektiertes Mesh; `selected_meshes` in `plugin.rs` ist die eine Stelle, die eine Liste
  aufnimmt, sobald die Host-API sie liefert
- **Band-Ränder im Overlay** (halbe Pinselbreite neben dem Strich) liegen in der
  Tangentialebene und stehen an scharfen Graten neben der Fläche; die Seam selbst (Mittellinie)
  liegt auf ihr
- **Glätten automatisch ergänzter Schnitte**: Sie folgen den Mesh-Kanten (gezackt)
- **Packing nach Inselform** statt nach Hüllrechteck (Auslastung derzeit um 45–55 %)
- **Entfaltung sehr großer Inseln**: LSCM wird iterativ mit begrenzter Schrittzahl gelöst;
  eine handgemalte Insel mit mehreren hunderttausend Dreiecken kann dabei die
  Verzerrungsgrenze verfehlen und wird dann gemeldet bzw. automatisch unterteilt
- Reimport-/Reprojection-Workflow, Presets, GoZ, Batch (Spez. Phase D)

## Annahmen, wo die Spezifikation offen ist

- **Einheit der Pinselgröße:** in Szeneneinheiten gespeichert (wie verlangt), im Panel als
  Prozent der Szenengröße eingestellt, damit die Regler von Schmuckstück bis Gebäude passen
- **Eine UV-Kachel je Mesh:** Jedes Mesh der Datei wird für sich in 0–1 gepackt
- **Normalen des Lowpoly** werden aus der reduzierten Fläche neu gemittelt (winkelgewichtet);
  harte Kanten der Quelle bleiben hart, UV-Seams erzeugen keine Shading-Naht
- **Entartete Dreiecke der Quelle** (wiederholter Punkt) gehören zu keiner Insel und fallen
  bei der Reduktion weg
- **Vorhandene UVs:** Hat die Datei UVs, kann man sie behalten („UVs der Datei behalten") und
  nur reduzieren
- **Export-Koordinaten:** Y-up, rechtshändig, Meter (FBX mit `UnitScaleFactor` 100)
- **FBX in 3ds Max:** Jeder `Model`-Knoten trägt `DefaultAttributeIndex` — ohne diese
  Eigenschaft hängt der FBX-Importer von Max die Geometrie nicht an den Knoten, und es
  erscheint nur ein Dummy mit dem Namen des Objekts (so bis zu diesem Stand). Geprüft in
  3ds Max 2026: Editable Mesh mit richtiger Dreieckszahl, UV-Kanal 1, expliziten Normalen
  und Material-IDs; Max dreht den Knoten um −90° um X (Y-up → Z-up) und rechnet Meter in
  Zentimeter um, wie bei seinen eigenen Dateien. Blender liest ASCII-FBX nur mit dem neuen
  Importer (`File → Import → FBX` ab 4.5, `wm.fbx_import`), nicht mit dem alten
  Python-Add-on
- **Slice schneidet, was die Linie berührt:** siehe „Slice (S)" — nicht das selektierte
  Mesh und nicht jede Stelle, die zufällig in derselben Ebene liegt
- **Mirror symmetrisiert:** Die ersetzte Seite wird durch das Spiegelbild der anderen
  ersetzt, auch wenn sie leicht abwich (bis zur Mirror-Toleranz)
