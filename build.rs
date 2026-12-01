// Setzt `cfg(has_hdri)`, wenn `assets/studio.hdr` vorliegt. Dann wird das HDRI per
// `include_bytes!` eingebettet; sonst fällt der Renderer auf die prozedurale
// Studio-Umgebung zurück. So baut das Projekt auch ohne die Datei.

use std::path::Path;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_hdri)");
    println!("cargo:rerun-if-changed=assets/studio.hdr");
    if Path::new("assets/studio.hdr").exists() {
        println!("cargo:rustc-cfg=has_hdri");
    }
    embed_windows_resources();
}

/// Exe-Icon und Versionsinfo für den Explorer. Braucht `rc.exe` aus dem Windows SDK;
/// fehlt es, baut das Projekt trotzdem — nur ohne Icon.
#[cfg(windows)]
fn embed_windows_resources() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if !Path::new("assets/icon.ico").exists() {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/icon.ico");
    resource.set("ProductName", "MeshInspector");
    resource.set("FileDescription", "MeshInspector — FBX/glTF-Viewer");
    if let Err(error) = resource.compile() {
        println!("cargo:warning=Windows-Ressourcen nicht eingebettet: {error}");
    }
}

#[cfg(not(windows))]
fn embed_windows_resources() {}
