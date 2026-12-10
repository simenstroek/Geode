// Desktop runner, to try the spike without a device.
fn main() -> eframe::Result {
    // Tablet-shaped (the Tab S7 FE is 1280x800 points), or GEODE_MOBILE_SIZE=WxH (an upright phone: 384x832).
    let size = std::env::var("GEODE_MOBILE_SIZE").ok().and_then(|s| s.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?])));
    let options = eframe::NativeOptions { viewport: eframe::egui::ViewportBuilder::default().with_inner_size(size.unwrap_or([1280.0, 800.0])), ..geode_mobile::options() };
    eframe::run_native("Geode Mobile", options, Box::new(|cc| Ok(Box::new(geode_mobile::Spike::new(cc)))))
}
