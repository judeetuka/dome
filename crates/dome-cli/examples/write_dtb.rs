//! Write the default arm64 device tree to a file, for looking at and for booting.
//!
//!   cargo run -p dome-cli --example write_dtb -- /tmp/machine.dtb
fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "machine.dtb".to_owned());
    let gic = match std::env::args().nth(2).as_deref() {
        Some("v2") => dome_cli::devicetree::Gic::V2,
        _ => dome_cli::devicetree::Gic::V3,
    };

    let tree = dome_cli::devicetree::virt_with(512, 1, "console=ttyAMA0 panic=1", gic);
    let bytes = dome_cli::devicetree::serialize(&tree);
    std::fs::write(&path, &bytes).expect("written");
    eprintln!("wrote {path}: {} bytes", bytes.len());
}
