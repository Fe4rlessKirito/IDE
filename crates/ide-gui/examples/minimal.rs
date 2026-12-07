//! Diagnostic: a bare eframe/egui window, used to measure the wgpu/eframe
//! baseline idle memory against the full app (§3 memory gate).
//!
//! Run: `cargo run --release -p ide-gui --example minimal`

struct Minimal;

impl eframe::App for Minimal {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label("minimal eframe app");
        });
    }
}

fn main() -> eframe::Result<()> {
    eframe::run_native(
        "minimal",
        eframe::NativeOptions::default(),
        Box::new(|_cc| Ok(Box::new(Minimal))),
    )
}
