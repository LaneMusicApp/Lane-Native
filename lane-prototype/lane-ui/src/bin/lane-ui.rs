// Compatibility entry point for CI and existing desktop scripts.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    lane_ui::run()
}
