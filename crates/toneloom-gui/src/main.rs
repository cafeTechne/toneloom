mod app;
mod theme;
mod waveform;
mod worker;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Toneloom Studio")
            .with_inner_size([1240.0, 800.0])
            .with_min_inner_size([920.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Toneloom Studio",
        options,
        Box::new(|cc| Ok(Box::new(app::ToneloomApp::new(cc)))),
    )
}
