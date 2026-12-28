#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg_attr(not(windows), allow(dead_code))]
mod audio;
mod config;
#[cfg_attr(not(windows), allow(dead_code))]
mod h264;
mod hotkeys;
mod lang;
mod media;
#[cfg(windows)]
mod mp4;
#[cfg(windows)]
mod native;
#[cfg_attr(not(windows), allow(dead_code))]
mod rtmp;
mod scene;
mod stream;
mod sync;
mod theme;
mod twitch;
mod update;

fn main() -> eframe::Result {
    update::on_launch();
    update::look_in_background();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Direct Cast")
            .with_icon(eframe::egui::IconData {
                rgba: include_bytes!("../logo/icon-64.rgba").to_vec(),
                width: 64,
                height: 64,
            })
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
