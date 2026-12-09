// Desktop runner, to try the spike without a device.
fn main() -> eframe::Result {
    eframe::run_native("Geode Mobile", Default::default(), Box::new(|_| Ok(Box::new(geode_mobile::Spike::default()))))
}
