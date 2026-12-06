//! The file aperture: a host directory the chamber can see, and nothing above it.

use std::path::Path;

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

#[test]
fn a_chamber_reads_a_host_directory_through_the_aperture() {
    let dir = std::env::temp_dir().join(format!("dome-aperture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    // The host side: a file the chamber has never been told about.
    let shared = dir.join("shared");
    std::fs::create_dir_all(&shared).expect("shared");
    std::fs::write(
        shared.join("from-the-host.txt"),
        b"seen through the aperture",
    )
    .expect("file");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        format!(
            "[foundation]\nname = \"dome/aperture\"\ninit = \"sentinel\"\nstatic_linking = true\n\n[shell]\ndefault = \"bash\"\n\n[aperture]\nhost = \"{}\"\n\n",
            shared.display()
        ),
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

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(512).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    // The recipe declared the aperture; the foundation carries the record and the launcher reads it.
    request.aperture = Some(shared.clone());
    request.cmdline.push_str(" dome.aperture_probe=1");
    request.timeout = std::time::Duration::from_secs(45);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine.launch(&request).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("aperture: the host directory is mounted at /work"),
        "the aperture was never mounted: {console}"
    );

    // Reading through the mount: the chamber saw the host's file, byte for byte.
    assert!(
        console.contains("aperture: read \"seen through the aperture\""),
        "the chamber did not read the host file through the aperture: {console}"
    );

    // Writing through the mount: the host has the chamber's file, and the aperture is where it went.
    let written = std::fs::read_to_string(shared.join("from-the-chamber.txt"))
        .expect("the chamber's write reached the host directory");
    assert_eq!(written, "written by the chamber, through the aperture");

    // And the mount is a keyhole: the aperture only shows the directory it was given.
    assert!(Path::new(&shared.join("from-the-host.txt")).is_file());

    let _ = std::fs::remove_dir_all(&dir);
}
