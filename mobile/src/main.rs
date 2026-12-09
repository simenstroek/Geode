// Desktop runner, to try the spike without a device.
fn main() -> eframe::Result {
    eframe::run_native("Geode Mobile", geode_mobile::options(), Box::new(|cc| Ok(Box::new(geode_mobile::Spike::new(cc)))))
}
