/*
FbxDefaultAttributeFix — Startskript für 3ds Max (2023 und 2026 geprüfte Zielversionen)

Problem: Manche Programme schreiben ASCII-FBX, in denen dem Model-Knoten die Eigenschaft
"DefaultAttributeIndex" fehlt. Der FBX-Importer von 3ds Max hängt die Geometrie dann nicht
an den Knoten: Statt des Meshes erscheint nur ein Dummy mit dem Namen des Objekts.

Was das Skript tut: Es hängt sich an jeden Import (Callbacks #preImport / #postImport).
Kommen aus einer .fbx-Datei neue Dummys an UND enthält die Datei Mesh-Knoten ohne
"DefaultAttributeIndex", dann
  1. schreibt es eine reparierte Kopie in den Temp-Ordner (die Originaldatei bleibt, wie sie ist),
  2. löscht die Knoten, die der fehlgeschlagene Import angelegt hat,
  3. importiert die reparierte Kopie mit denselben Importer-Einstellungen ohne Dialog,
  4. löscht die Kopie wieder und meldet im Listener, was es getan hat.
Bei allen anderen Importen passiert nichts; die Datei wird nur gelesen, wenn Dummys ankamen.

Installation: diese Datei in den Startordner der Nutzerskripte kopieren und 3ds Max neu
starten. Welcher Ordner das ist, sagt Max selbst:  getDir #userStartupScripts
(auf diesem Rechner  Dokumente\3ds Max <Version>\scripts\startup ; der Ordner unter
%LOCALAPPDATA%\Autodesk\3dsMax\<Version> - 64bit\ENU\scripts\startup wird hier von
Max 2026 nicht gelesen). Abschalten: Datei dort löschen, oder für die laufende
Sitzung  callbacks.removeScripts id:#fbxDefaultAttributeFix

Grenzen: nur ASCII-FBX ab Version 7 (binäre Dateien werden gemeldet und nicht angefasst).
*/

global FbxDefaultAttributeFix
-- Übergabe zwischen MAXScript und Python (Pfade mit Backslashes gehen so ohne Maskierung).
global FbxDefaultAttributeFix_src = ""
global FbxDefaultAttributeFix_dst = ""
global FbxDefaultAttributeFix_result = -1

struct FbxDefaultAttributeFixStruct
(
	-- Knoten, die es vor dem Import gab (Handles).
	before = #(),
	-- Der Import der reparierten Kopie läuft gerade: nicht noch einmal eingreifen.
	busy = false,

	-- Python-Teil: sucht Model-Knoten vom Typ "Mesh" ohne DefaultAttributeIndex und
	-- schreibt die reparierte Kopie. Ergebnis: Zahl der reparierten Knoten, -2 = binäre
	-- Datei, -1 = Fehler. Nur einfache Anführungszeichen, damit der Text in einem
	-- MAXScript-String stehen kann; Q ist das doppelte Anführungszeichen.
	pyCode = @"
import re
import pymxs

def _fbx_default_attribute_fix(src, dst):
    Q = chr(34)
    with open(src, 'rb') as handle:
        data = handle.read()
    if b'Kaydara FBX Binary' in data[:32]:
        return -2
    # latin-1 bildet jedes Byte auf ein Zeichen ab: Die Datei kommt unverändert zurück.
    text = data.decode('latin-1')
    header = re.compile(r'Model:\s*-?\d+\s*,\s*' + Q + '[^' + Q + ']*' + Q + r'\s*,\s*' + Q + 'Mesh' + Q + r'\s*\{')
    props = re.compile(r'Properties70:\s*\{')
    line = 'P: ' + Q + 'DefaultAttributeIndex' + Q + ', ' + Q + 'int' + Q + ', ' + Q + 'Integer' + Q + ', ' + Q + Q + ',0'
    out = []
    pos = 0
    fixed = 0
    for match in header.finditer(text):
        if match.start() < pos:
            continue
        # Ende des Blocks: die schliessende Klammer zur öffnenden des Kopfes.
        depth = 1
        i = match.end()
        quoted = False
        while i < len(text) and depth > 0:
            c = text[i]
            if c == Q:
                quoted = not quoted
            elif not quoted:
                if c == '{':
                    depth += 1
                elif c == '}':
                    depth -= 1
            i += 1
        block = text[match.start():i]
        if 'DefaultAttributeIndex' in block:
            continue
        newline = '\r\n' if '\r\n' in block else '\n'
        found = props.search(block)
        if found:
            cut = found.end()
            block = block[:cut] + newline + '\t\t\t' + line + block[cut:]
        else:
            cut = match.end() - match.start()
            block = (block[:cut] + newline + '\t\tProperties70:  {' + newline + '\t\t\t' + line
                     + newline + '\t\t}' + block[cut:])
        out.append(text[pos:match.start()])
        out.append(block)
        pos = i
        fixed += 1
    if fixed:
        out.append(text[pos:])
        with open(dst, 'wb') as handle:
            handle.write(''.join(out).encode('latin-1'))
    return fixed

try:
    pymxs.runtime.FbxDefaultAttributeFix_result = _fbx_default_attribute_fix(
        pymxs.runtime.FbxDefaultAttributeFix_src, pymxs.runtime.FbxDefaultAttributeFix_dst)
except Exception as error:
    print('FbxDefaultAttributeFix: ' + str(error))
    pymxs.runtime.FbxDefaultAttributeFix_result = -1
",

	fn isFbx file =
	(
		file != undefined and (classOf file == String) and (toLower (getFilenameType file)) == ".fbx"
	),

	-- Schreibt die reparierte Kopie nach `dst`. Rückgabe wie im Python-Teil beschrieben.
	fn repair src dst =
	(
		FbxDefaultAttributeFix_src = src
		FbxDefaultAttributeFix_dst = dst
		FbxDefaultAttributeFix_result = -1
		try (python.Execute pyCode) catch (format "FbxDefaultAttributeFix: Python nicht verfügbar (%)\n" (getCurrentException()))
		FbxDefaultAttributeFix_result
	),

	fn pre =
	(
		if not busy do
			before = for o in objects collect (getHandleByAnim o)
	),

	fn post =
	(
		local file = callbacks.notificationParam()
		if busy or not (isFbx file) do return false
		local created = for o in objects where (findItem before (getHandleByAnim o)) == 0 collect o
		before = #()
		local dummies = for o in created where classOf o == Dummy collect o
		-- Der Normalfall: kein Dummy, also nichts zu tun — die Datei wird nicht einmal gelesen.
		if dummies.count == 0 do return false

		local copyFile = (sysInfo.tempdir) + (getFilenameFile file) + "_DefaultAttributeFix.fbx"
		local fixed = repair file copyFile
		if fixed == -2 do
		(
			format "FbxDefaultAttributeFix: % ist eine binäre FBX mit % Dummy(s) — nicht repariert.\n" (filenameFromPath file) dummies.count
			return false
		)
		-- Dummys, die zur Datei gehören (echte Hilfsobjekte), bleiben unangetastet.
		if fixed <= 0 do return false

		format "FbxDefaultAttributeFix: % — % Mesh-Knoten ohne DefaultAttributeIndex, Import wird mit reparierter Kopie wiederholt.\n" (filenameFromPath file) fixed
		busy = true
		local ok = false
		try
		(
			delete created
			ok = importFile copyFile #noPrompt using:FBXIMP
		)
		catch (format "FbxDefaultAttributeFix: Wiederholung fehlgeschlagen (%)\n" (getCurrentException()))
		busy = false
		deleteFile copyFile
		if ok then
			format "FbxDefaultAttributeFix: fertig, die Meshes sind importiert.\n"
		else
			format "FbxDefaultAttributeFix: Der Import der reparierten Kopie ist fehlgeschlagen.\n"
		ok
	),

	fn install =
	(
		callbacks.removeScripts id:#fbxDefaultAttributeFix
		callbacks.addScript #preImport "FbxDefaultAttributeFix.pre()" id:#fbxDefaultAttributeFix
		callbacks.addScript #postImport "FbxDefaultAttributeFix.post()" id:#fbxDefaultAttributeFix
	)
)

FbxDefaultAttributeFix = FbxDefaultAttributeFixStruct()
FbxDefaultAttributeFix.install()
