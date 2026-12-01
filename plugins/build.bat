@echo off
rem Baut das Plugin-SDK und alle Beispiel-Plugins und legt jede DLL neben ihr Manifest
rem (plugins\<name>\<name>.dll). Dort sucht MeshInspector sie, wenn das Plugin gestartet
rem wird. Aufruf mit "nopause" aus anderen Skripten.
setlocal
cd /d "%~dp0"
cargo build --release
if errorlevel 1 (
    echo.
    echo *** Plugin-Build fehlgeschlagen ***
    if /i not "%~1"=="nopause" pause
    exit /b 1
)
for /d %%D in (*) do (
    if exist "%%D\plugin.toml" if exist "target\release\%%D.dll" (
        copy /y "target\release\%%D.dll" "%%D\%%D.dll" >nul
        echo   %%D\%%D.dll
    )
)
echo.
echo Plugins gebaut. MeshInspector neu starten, falls ein Plugin schon geladen war.
if /i not "%~1"=="nopause" pause
