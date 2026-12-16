//! The Raspberry Pi OS foundation recipe: scripts parse, checksum mismatches are refused, and
//! the documented limits (no board emulation, GPIO is brokered) are present.

use std::path::PathBuf;

fn recipe_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../foundations/raspberry-pi")
}

#[test]
fn the_script_parses_and_names_the_foundation_it_assembles() {
    let script = recipe_dir().join("build.sh");
    assert!(script.is_file(), "missing {}", script.display());

    let checked = std::process::Command::new("sh")
        .arg("-n")
        .arg(&script)
        .output()
        .expect("sh");
    assert!(checked.status.success(), "build.sh does not parse");

    let text = std::fs::read_to_string(&script).expect("script");
    for expected in ["vmlinuz", "initramfs.cpio.gz", "foundation.toml", "sha256"] {
        assert!(text.contains(expected), "build.sh does not mention {expected}");
    }
}

#[test]
fn a_mismatched_checksum_is_refused() {
    let dir = std::env::temp_dir().join(format!("dome-rpi-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let fake = dir.join("fake.img.xz");
    std::fs::write(&fake, b"not a raspberry pi image").expect("write");

    let output = std::process::Command::new("sh")
        .arg(recipe_dir().join("build.sh"))
        .env("RPI_OS_IMAGE", &fake)
        .env("RPI_OS_SHA256", "0".repeat(64))
        .env("OUT", dir.join("out"))
        .output()
        .expect("sh runs");

    assert!(!output.status.success(), "a digest mismatch must refuse the build");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("checksum mismatch"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_readme_says_no_board_emulation_and_gpio_is_proxied() {
    let readme = std::fs::read_to_string(recipe_dir().join("README.md")).expect("README");
    assert!(readme.contains("No full board emulation"));
    assert!(readme.contains("GPIO"));
    assert!(readme.to_lowercase().contains("proxying") || readme.contains("broker"));
    assert!(readme.contains("Built"), "the status must record the measured build");
    assert!(readme.contains("Not booted here"), "the status must stay honest about the boot gap");
}
