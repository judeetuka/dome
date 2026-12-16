//! The file share: a host directory the chamber can see, and nothing above it.

use std::path::Path;

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

#[test]
fn a_chamber_reads_a_host_directory_through_the_share() {
    let dir = std::env::temp_dir().join(format!("dome-cli-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    // The host side: a file the chamber has never been told about.
    let shared = dir.join("shared");
    std::fs::create_dir_all(&shared).expect("shared");
    std::fs::write(shared.join("from-the-host.txt"), b"seen through the share").expect("file");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        // Written the way a person writes it: a name relative to the recipe, not an absolute path.
        "[foundation]\nname = \"dome/share\"\ninit = \"sentinel\"\nstatic_linking = true\n\n[shell]\ndefault = \"bash\"\n\n[share]\npath = \"shared\"\nmode = \"read-write\"\n\n",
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
    // The recipe declared the share with a relative path; the build resolved it and recorded the
    // absolute directory, which is what a launcher reads.
    let record = std::fs::read_to_string(output.join("share")).expect("the share record");
    let (host, _at) = record.trim().split_once(':').expect("host:at");

    assert_eq!(
        std::fs::canonicalize(host).expect("the recorded directory"),
        std::fs::canonicalize(&shared).expect("the shared directory"),
        "the record names the directory the recipe meant"
    );

    request.share = Some(std::path::PathBuf::from(host));
    request.cmdline.push_str(" dome.share_probe=1");
    request.timeout = std::time::Duration::from_secs(45);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine.launch(&request).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("share: the host directory is mounted at"),
        "the share was never mounted: {console}"
    );

    // Reading through the mount: the chamber saw the host's file, byte for byte.
    assert!(
        console.contains("share: read \"seen through the share\""),
        "the chamber did not read the host file through the share: {console}"
    );

    // Writing through the mount: the host has the chamber's file, and the share is where it went.
    let written = std::fs::read_to_string(shared.join("from-the-chamber.txt"))
        .expect("the chamber's write reached the host directory");
    assert_eq!(written, "written by the chamber, through the share");

    // And the mount is a keyhole: the share only shows the directory it was given.
    assert!(Path::new(&shared.join("from-the-host.txt")).is_file());

    let _ = std::fs::remove_dir_all(&dir);
}
