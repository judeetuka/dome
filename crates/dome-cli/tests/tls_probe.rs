//! The network stack, end to end, in a chamber: a name, a connection, a TLS exchange, and bytes.
//!
//! One small request: the proof is that the stack carries a real conversation with a real host, not
//! that it carries a lot of them.

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::devices::ChamberIo;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;
use dome_supervisor::user_net::{SocketRelay, UserNetBackend};

#[test]
fn a_chamber_fetches_over_tls() {
    let dir = std::env::temp_dir().join(format!("dome-tls-fetch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/tls\"\ninit = \"sentinel\"\nstatic_linking = true\n",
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

    // A small page over HTTPS: the smallest complete test of the whole stack.
    // The address the user-mode network hands out; without it the chamber has no interface and
    // every lookup fails with "try again" - which says nothing about the stack being wrong.
    request.cmdline.push_str(
        " ip=10.0.2.15::10.0.2.2:255.255.255.0::eth0:off dome.fetch_probe=https://example.com/",
    );
    request.timeout = std::time::Duration::from_secs(60);

    let engine = LinuxEngine::open().expect("the engine");

    // A chamber needs its network device: the console-only path boots a machine with no interface,
    // where every lookup fails for a reason that has nothing to do with the stack.
    let io = ChamberIo::with_console_and_network(UserNetBackend::new(SocketRelay::permitting()));
    let outcome = engine.launch_with(&request, io).expect("the chamber boots");
    let console = &outcome.console;

    assert!(
        console.contains("fetch probe: get: https://example.com/"),
        "the probe never started: {console}"
    );

    // A digest over the body means bytes arrived, and arrived whole: a half-read page hashes
    // differently, and an empty one has no length at all.
    assert!(
        console.contains("fetch probe: get:") && console.contains("bytes sha256="),
        "no body came back: {console}"
    );

    assert!(
        console.contains("fetch probe: succeeded"),
        "the exchange did not finish: {console}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
