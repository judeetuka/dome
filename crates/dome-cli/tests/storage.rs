//! A chamber with a disk: what it writes is still there afterwards.

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

#[test]
fn a_chamber_writes_to_its_disk_and_the_host_can_read_it() {
    let dir = std::env::temp_dir().join(format!("dome-storage-disk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/storage\"\ninit = \"sentinel\"\nstatic_linking = true\nstorage_mib = 32\n\n[shell]\ndefault = \"bash\"\n",
    )
    .expect("recipe");

    let output = dir.join("foundation");
    let kernel = dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal")
        .expect("a kernel profile is installed");

    let report = build(&BuildOptions {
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

    assert!(
        report.contains("disk:"),
        "the build does not report a disk: {report}"
    );

    let image = output.join("disk.img");
    assert!(image.is_file(), "no disk image was created");

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(512).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    request.disk = Some(image.clone());
    request.cmdline.push_str(" dome.storage_probe=1");
    request.timeout = std::time::Duration::from_secs(60);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine.launch(&request).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("storage: /dev/vda is mounted at /data"),
        "the disk was never mounted: {console}"
    );
    assert!(
        console.contains("storage: wrote"),
        "the chamber could not write to its disk: {console}"
    );

    // And the proof that matters: the bytes are in the host's file, not in the chamber's RAM.
    let bytes = std::fs::read(&image).expect("the image");
    let needle = b"written by the chamber, read by the host";
    let found = bytes.windows(needle.len()).any(|window| window == needle);

    assert!(found, "the chamber's write never reached the image file");

    let _ = std::fs::remove_dir_all(&dir);
}
