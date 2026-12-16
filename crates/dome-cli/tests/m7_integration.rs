//! M7 integration: a share can be declared read-only, and a real chamber cannot write through it.

use std::path::Path;

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

#[test]
fn a_read_only_share_refuses_a_write_from_a_chamber() {
    let dir = std::env::temp_dir().join(format!("dome-m7-ro-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let shared = dir.join("shared");
    std::fs::create_dir_all(&shared).expect("shared");
    std::fs::write(shared.join("from-the-host.txt"), b"seen through the share").expect("file");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/ro-share\"\ninit = \"sentinel\"\nstatic_linking = true\n\n[share]\npath = \"shared\"\nmode = \"read-only\"\n\n",
    )
    .expect("recipe");

    let output = dir.join("foundation");
    let kernel = dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal")
        .expect("a kernel profile is installed");

    build(&BuildOptions {
        recipe,
        kernel: Some(kernel.clone()),
        kernel_root: dir.join("kernels"),
        output: output.clone(),
        init: dome_cli::foundation_build::default_init(),
        workload: None,
        fetcher: dome_cli::foundation_build::default_fetcher(),
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("build");

    // The record names the directory and, on the second line, the mode.
    let record = std::fs::read_to_string(output.join("share")).expect("the share record");
    let mut lines = record.trim().lines();
    let (host, _at) = lines.next().expect("host:at").split_once(':').expect("host:at");
    assert_eq!(lines.next(), Some("read-only"), "the record carries the mode");
    assert_eq!(
        std::fs::canonicalize(host).expect("recorded dir"),
        std::fs::canonicalize(&shared).expect("shared dir")
    );

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(512).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    request.share = Some(std::path::PathBuf::from(host));
    request.share_read_only = true;
    request.cmdline.push_str(" dome.share_probe=1");
    request.timeout = std::time::Duration::from_secs(45);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine.launch(&request).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("share: the host directory is mounted at"),
        "the share was never mounted: {console}"
    );
    assert!(
        console.contains("share: read \"seen through the share\""),
        "reading through the read-only share must work: {console}"
    );
    assert!(
        console.contains("share: cannot write through the mount"),
        "the chamber's write must be refused: {console}"
    );
    assert!(
        !shared.join("from-the-chamber.txt").exists(),
        "a read-only share let a chamber write to the host"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn share_mode_defaults_to_read_only_and_accepts_explicit_read_write() {
    use dome_config::foundation_recipe::Recipe;

    let base = "[foundation]\nname = \"dome/x\"\ninit = \"sentinel\"\nstatic_linking = true\n";

    let read_only = Recipe::from_toml(&format!("{base}\n[share]\npath = \"s\"\nmode = \"read-only\"\n"))
        .expect("read-only recipe parses");
    assert!(read_only.share.expect("share").read_only());

    let default = Recipe::from_toml(&format!("{base}\n[share]\npath = \"s\"\n"))
        .expect("default recipe parses");
    assert!(
        default.share.expect("share").read_only(),
        "a share is read-only unless the recipe declares read-write"
    );

    let read_write =
        Recipe::from_toml(&format!("{base}\n[share]\npath = \"s\"\nmode = \"read-write\"\n"))
            .expect("read-write recipe parses");
    assert!(!read_write.share.expect("share").read_only());

    let bad = Recipe::from_toml(&format!("{base}\n[share]\npath = \"s\"\nmode = \"sometimes\"\n"));
    assert!(bad.is_err(), "an unknown share mode must be refused");
}

#[test]
fn the_hardware_threat_model_covers_every_aperture_family_and_opt_in() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/threat-model/hardware-apertures.md");
    let text = std::fs::read_to_string(&path).expect("the threat model document exists");

    for family in ["PCI", "USB", "GPU", "GPIO"] {
        assert!(text.contains(family), "the threat model does not cover {family}");
    }
    assert!(text.contains("opt-in"), "the threat model does not require opt-in");
    assert!(text.contains("HIGH RISK"), "the threat model does not mark hardware apertures high risk");
}
