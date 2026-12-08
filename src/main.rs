#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod media;
mod scene;
mod stream;
mod sync;
mod twitch;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Direct Cast")
            .with_inner_size([1400.0, 820.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Direct Cast",
        options,
        Box::new(|cc| Ok(Box::new(app::DirectCastApp::new(cc)))),
    )
}
