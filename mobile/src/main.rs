// Desktop runner, to try the spike without a device.
fn main() -> eframe::Result {
    // Tablet-shaped (the Tab S7 FE is 1280x800 points).
    let options = eframe::NativeOptions { viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]), ..geode_mobile::options() };
    eframe::run_native("Geode Mobile", options, Box::new(|cc| Ok(Box::new(geode_mobile::Spike::new(cc)))))
}
