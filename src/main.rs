// Im Release-Build kein Konsolenfenster neben der Anwendung.
// Im Debug-Build bleibt die Konsole für Log-Ausgaben sichtbar.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod hdri;
mod i18n;
mod input;
mod plugin;
mod render;
mod scene;
mod selection;
mod settings;
mod tab;
mod texture;
mod ui;

use std::sync::Arc;

/// Startschalter für Grafik-Experimente, damit sich Präsentationsprobleme ohne Neubau
/// vergleichen lassen (`--vsync`, `--latency=2`, `--backend=vulkan|dx12|gl`).
///
/// Standard ist **kein VSync**: Mit VSync blockiert jedes Present in der modalen
/// Verschiebe-Schleife von Windows bis zum Vertikal-Rücklauf, das Fenster ruckelt hinter dem
/// Cursor her (Vergleich der drei Varianten am 2026-09-18, Vulkan wie DX12). Die Bildrate
/// begrenzt stattdessen `app.rs` selbst auf die Monitor-Frequenz (`FramePacer`).
/// Die übrigen Argumente wertet `app.rs` aus (Dateien, `--test-scene`, `--light-yaw`).
struct GraphicsFlags {
    backends: wgpu::Backends,
    present_mode: wgpu::PresentMode,
    latency: u32,
}

impl GraphicsFlags {
    fn from_args() -> Self {
        let mut flags = Self {
            backends: wgpu::Backends::from_env()
                .unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::GL),
            present_mode: wgpu::PresentMode::AutoNoVsync,
            latency: 1,
        };
        for arg in std::env::args().skip(1) {
            if arg == "--vsync" {
                flags.present_mode = wgpu::PresentMode::AutoVsync;
            } else if let Some(value) = arg.strip_prefix("--latency=") {
                flags.latency = value.parse().unwrap_or(1).clamp(1, 3);
            } else if let Some(value) = arg.strip_prefix("--backend=") {
                flags.backends = match value {
                    "vulkan" => wgpu::Backends::VULKAN,
                    "gl" => wgpu::Backends::GL,
                    _ => wgpu::Backends::DX12,
                };
            }
        }
        flags
    }
}

/// Fenster- und Taskleisten-Icon aus `assets/icon.png` (die Exe-Ressource setzt `build.rs`).
fn window_icon() -> Option<egui::IconData> {
    let png = include_bytes!("../assets/icon.png");
    let image = image::load_from_memory(png).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}

/// Prozessstart für die Startzeitmessung; `app.rs` loggt beim ersten Frame die Differenz.
pub static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() -> eframe::Result {
    PROCESS_START.get_or_init(std::time::Instant::now);
    env_logger::init();
    let flags = GraphicsFlags::from_args();

    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    // DX12 statt Vulkan: Vulkan-Swapchains präsentieren unter Windows am Compositor
    // vorbei, beim Verschieben des Fensters ruckelt der Rahmen deutlich. DX12 nutzt das
    // DXGI-Flip-Modell und bewegt sich glatt. wgpu wählt bei mehreren Backends in fester
    // Reihenfolge (Vulkan zuerst), deshalb bleibt nur DX12 übrig; GL als Notnagel.
    // `WGPU_BACKEND=vulkan` überstimmt das zum Vergleichen.
    setup.instance_descriptor.backends = flags.backends;
    // eframe erzeugt das Device, nicht wir. Alle Features, die wir später brauchen,
    // müssen deshalb hier angefordert werden — nach der Erzeugung ist es zu spät.
    setup.device_descriptor = Arc::new(|adapter| {
        // BC-Kompression für DDS-Texturen (Phase 6). Nur anfordern, was der
        // Adapter auch kann, sonst schlägt die Device-Erzeugung fehl.
        let wanted = wgpu::Features::TEXTURE_COMPRESSION_BC;
        let required_features = adapter.features() & wanted;
        if !required_features.contains(wanted) {
            log::warn!(
                "Adapter {:?} unterstützt keine BC-Texturkompression, DDS wird nicht verfügbar sein",
                adapter.get_info().name
            );
        }

        wgpu::DeviceDescriptor {
            label: Some("meshinspector device"),
            required_features,
            required_limits: wgpu::Limits {
                // 4k-Displays plus Offscreen-Viewport in voller Auflösung.
                max_texture_dimension_2d: 8192,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }
    });

    let mut viewport = egui::ViewportBuilder::default().with_title("MeshInspector");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        wgpu_options: egui_wgpu::WgpuConfiguration {
            wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(setup),
            // Ohne VSync (siehe `GraphicsFlags`); die Bildrate deckelt `FramePacer`.
            // Frame-Latenz 1 hält die Eingabe knackig — für ein Werkzeug wichtiger als
            // Durchsatz.
            surface: egui_wgpu::SurfaceConfig {
                present_mode: flags.present_mode,
                desired_maximum_frame_latency: Some(flags.latency),
            },
            ..Default::default()
        },
        ..Default::default()
    };

    eframe::run_native(
        "MeshInspector",
        options,
        Box::new(|cc| Ok(Box::new(app::MeshInspectorApp::new(cc)))),
    )
}
