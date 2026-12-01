# Erzeugt das Download-Paket für ein GitHub-Release:
#   target\release-pkg\MeshInspector-<Version>-win-x64.zip
# Inhalt: meshinspector.exe, plugins\<name>\ (Manifest, DLL, README), hdri\, LICENSE,
# README.txt/LIESMICH.txt. Kein Quellcode. Die Version steht in Cargo.toml.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

$cargo = Get-Content 'Cargo.toml' -Raw
if ($cargo -notmatch '(?m)^\[package\][^\[]*?^version\s*=\s*"([^"]+)"') { throw 'Version in Cargo.toml nicht gefunden' }
$version = $Matches[1]
$name = "MeshInspector-$version-win-x64"

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build --release fehlgeschlagen' }
cmd /c "plugins\build.bat nopause"
if ($LASTEXITCODE -ne 0) { throw 'plugins\build.bat fehlgeschlagen' }

$out = Join-Path $PSScriptRoot 'target\release-pkg'
$pkg = Join-Path $out $name
$zip = Join-Path $out "$name.zip"
if (Test-Path $pkg) { Remove-Item $pkg -Recurse -Force }
if (Test-Path $zip) { Remove-Item $zip -Force }
New-Item -ItemType Directory -Force $pkg | Out-Null

Copy-Item 'target\release\meshinspector.exe', 'LICENSE' $pkg
Copy-Item 'packaging\README.txt', 'packaging\LIESMICH.txt' $pkg

# Plugins: nur, was zur Laufzeit gebraucht wird. Die DLL steht im Manifest unter `library`;
# ein Manifest ohne gebaute DLL bricht ab, statt ein Plugin auszuliefern, das nicht startet.
foreach ($dir in Get-ChildItem 'plugins' -Directory) {
    $manifest = Join-Path $dir.FullName 'plugin.toml'
    if (-not (Test-Path $manifest)) { continue }
    $library = Select-String -Path $manifest -Pattern '^\s*library\s*=\s*"([^"]+)"' |
        Select-Object -First 1 | ForEach-Object { $_.Matches[0].Groups[1].Value }
    if (-not $library) { throw "$manifest nennt keine library" }
    $dll = Join-Path $dir.FullName $library
    if (-not (Test-Path $dll)) { throw "$dll fehlt" }
    $target = Join-Path $pkg "plugins\$($dir.Name)"
    New-Item -ItemType Directory -Force $target | Out-Null
    Copy-Item $manifest, $dll $target
    $readme = Join-Path $dir.FullName 'README.md'
    if (Test-Path $readme) { Copy-Item $readme $target }
}

if (Test-Path 'hdri') {
    $hdri = Join-Path $pkg 'hdri'
    New-Item -ItemType Directory -Force $hdri | Out-Null
    Get-ChildItem 'hdri' -File | Where-Object { $_.Extension -in '.hdr', '.exr', '.md', '.txt' } |
        Copy-Item -Destination $hdri
}

# Einträge von Hand statt Compress-Archive/CreateFromDirectory: Unter Windows PowerShell 5.1
# schreiben beide Backslashes in die Eintragsnamen, die andere Entpacker als Teil des
# Dateinamens lesen.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($file in Get-ChildItem $pkg -Recurse -File) {
        $entry = $file.FullName.Substring($pkg.Length + 1).Replace('\', '/')
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
            $archive, $file.FullName, $entry, [IO.Compression.CompressionLevel]::Optimal) | Out-Null
    }
} finally {
    $archive.Dispose()
}
Remove-Item $pkg -Recurse -Force

$file = Get-Item $zip
'{0}  {1:N1} MB' -f $file.Name, ($file.Length / 1MB)
'SHA256  {0}' -f (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
