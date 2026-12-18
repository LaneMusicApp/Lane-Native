// Compatibility entry point for CI and existing desktop scripts.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    oryva_ui::run()
}
