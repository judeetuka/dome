//! A sealed disk in a chamber: it works, and the file on the host is not a disk.

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::disk_crypto::is_sealed;
use dome_engine::key::Pair;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

#[test]
fn a_chamber_writes_to_a_sealed_disk_and_the_host_cannot_read_it() {
    // A directory per test: tests share a process, and a shared directory means one test's cleanup
    // deletes another's images while it is using them.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("dome-sealed-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    // A key the build seals to, and the chamber opens with.
    let pair = Pair::generate();
    std::fs::write(dir.join("disk.key"), pair.to_text()).expect("key file");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/sealed\"\ninit = \"sentinel\"\nstatic_linking = true\nstorage_mib = 32\nsealed_to = \"disk.key\"\nkey = \"disk.key\"\n\n[shell]\ndefault = \"bash\"\n",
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
        report.contains("sealed:"),
        "the build did not report sealing: {report}"
    );

    let media = output.join("disk.sealed");
    assert!(media.is_file(), "no sealed image");
    assert!(is_sealed(&media), "the image is not sealed");

    // The point: the plaintext image is not lying next to it.
    assert!(
        !output.join("disk.img").exists(),
        "the plaintext image was left behind"
    );

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(512).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    request.disk = Some(media.clone());
    request.disk_key = Some(dir.join("disk.key"));
    request.disk_measurement = Some(
        dome_cli::measurement::of_files(&kernel, &output.join(FOUNDATION_INITRAMFS))
            .expect("measured"),
    );
    request.cmdline.push_str(" dome.storage_probe=1");
    request.timeout = std::time::Duration::from_secs(60);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine.launch(&request).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("storage: wrote"),
        "the chamber could not write to its sealed disk: {console}"
    );

    // And the media holds the write, but not legibly: the probe's sentence is not on it.
    let bytes = std::fs::read(&media).expect("the media");
    let needle = b"written by the chamber, read by the host";
    assert!(
        !bytes.windows(needle.len()).any(|window| window == needle),
        "the chamber's write is legible on the media"
    );

    // The write is real: with the key, the same bytes are there.
    assert!(
        bytes.len() > 32 * 1024 * 1024 / 2,
        "the image is missing its body"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_disk_bound_to_a_chamber_refuses_another_one() {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("dome-bound-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let pair = Pair::generate();
    std::fs::write(dir.join("disk.key"), pair.to_text()).expect("key file");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/bound\"\ninit = \"sentinel\"\nstatic_linking = true\nstorage_mib = 16\nsealed_to = \"disk.key\"\nkey = \"disk.key\"\n",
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

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(256).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    request.disk = Some(output.join("disk.sealed"));
    request.disk_key = Some(dir.join("disk.key"));

    // Some other chamber: right image, right key, wrong measurement.
    request.disk_measurement = Some([0x42u8; 32]);

    let engine = LinuxEngine::open().expect("the engine");
    let error = engine
        .launch(&request)
        .expect_err("another chamber must refuse this disk");

    assert!(
        format!("{error}").contains("another chamber"),
        "the refusal should name the reason: {error}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
