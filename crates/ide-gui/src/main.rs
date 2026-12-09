#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backup;
mod crash;
mod editor;
mod highlight;
mod icons;
mod logbuf;
mod lsp;
mod markdown;
mod memory_view;
mod onboarding;
mod review_apply;
mod theme;

use app::RushApp;

/// Process start time, set at the top of `main`, used to log the first-frame
/// startup time (a §3 release gate).
pub static BOOT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() -> eframe::Result<()> {
    BOOT.set(std::time::Instant::now()).ok();
    crash::install_hook();

    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("rush {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    logbuf::install(500);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_writer(logbuf::make_writer())
        .init();

    let make_options = || eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title("Rush IDE")
            .with_decorations(false),
        // Fewer buffered frames lowers the swapchain memory (§3 idle-memory gate).
        wgpu_options: egui_wgpu::WgpuConfiguration {
            desired_maximum_frame_latency: Some(1),
            ..Default::default()
        },
        ..Default::default()
    };

    let initial: Option<std::path::PathBuf> = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .map(std::path::PathBuf::from);

    eframe::run_native(
        "Rush IDE",
        make_options(),
        Box::new(move |cc| Ok(Box::new(RushApp::new(cc, initial.clone())))),
    )
}
