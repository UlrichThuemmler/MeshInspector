@echo off
rem Baut MeshInspector im Release-Modus. Die fertige Exe liegt danach in
rem target\release\meshinspector.exe.
rem Aufruf ohne Argument = Release, "build.bat debug" = Debug-Build.
setlocal
cd /d "%~dp0"
if /i "%~1"=="debug" (
    cargo build
) else (
    cargo build --release
)
if errorlevel 1 (
    echo.
    echo *** Build fehlgeschlagen ***
    pause
    exit /b 1
)
rem Beispiel-Plugins mitbauen, damit die Plugin-Liste nach einem frischen Checkout
rem nicht nur Manifeste ohne DLL zeigt. Ein Fehler dort haelt den Hauptbuild nicht auf.
call "%~dp0plugins\build.bat" nopause
cd /d "%~dp0"
echo.
echo Fertig: %~dp0target\release\meshinspector.exe
pause
