//! The Alpine base: checked against Alpine's own digest, merged into an image, and booted.
//!
//! The archive is a download, so nothing here fetches it: with no archive in the cache the tests
//! say so and stop. Fetching is what the builder does, behind the digest check.

use std::path::PathBuf;

use dome_cli::alpine;
use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_core::MemorySize;
use dome_engine::devices::ChamberIo;
use dome_engine::launch::LaunchRequest;
use dome_engine::linux::LinuxEngine;

fn archive_present() -> bool {
    alpine::cached("x86_64")
        .map(|path| path.is_file())
        .unwrap_or(false)
}

#[test]
fn a_digest_that_does_not_match_is_refused() {
    let dir = std::env::temp_dir().join(format!("dome-alpine-digest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let archive = dir.join("base.tar.gz");
    std::fs::write(&archive, b"not the archive Alpine published").expect("write");
    std::fs::write(
        dir.join("base.tar.gz.sha256"),
        "2ca566adec81d9e0002c2a50366c3a139236bfc9b5763165fd02809613bab568  base.tar.gz\n",
    )
    .expect("write");

    let error = alpine::verify(&archive, "x86_64").expect_err("a wrong digest must be refused");
    assert!(error.contains("does not match"), "{error}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_alpine_base_brings_a_shell_and_busybox() {
    if !archive_present() {
        eprintln!("skipping: no Alpine archive in the cache (the builder fetches it)");
        return;
    }

    let entries = alpine::entries("x86_64").expect("the base unpacks");
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();

    for expected in [
        "bin/busybox",
        "bin/sh",
        "usr/bin/env",
        "lib/ld-musl-x86_64.so.1",
    ] {
        assert!(paths.contains(&expected), "the base has no {expected}");
    }

    let busybox = entries
        .iter()
        .find(|entry| entry.path == "bin/busybox")
        .expect("busybox");
    assert!(busybox.mode & 0o111 != 0, "busybox is not executable");

    let sh = entries
        .iter()
        .find(|entry| entry.path == "bin/sh")
        .expect("sh");
    assert_eq!(sh.mode & 0o170000, 0o120000, "/bin/sh is a symlink");
}

#[test]
fn an_alpine_foundation_boots_and_runs_busybox() {
    if !archive_present() {
        eprintln!("skipping: no Alpine archive in the cache (the builder fetches it)");
        return;
    }

    let Some(kernel) =
        dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal").ok()
    else {
        eprintln!("skipping: no dome-minimal kernel profile installed");
        return;
    };

    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let init = workspace.join("target/x86_64-unknown-linux-musl/release/dome-init");
    if !init.is_file() {
        eprintln!("skipping: no static init at {}", init.display());
        return;
    }

    let dir = std::env::temp_dir().join(format!("dome-alpine-boot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    // The proof is a side effect the host can read: the base's own shell writes through the share,
    // then sleeps so the chamber stays up. Output on a console proves less - it can be a log line
    // from anywhere - while a file with the right contents in a directory of ours cannot be.
    let workload = dir.join("workload");
    std::fs::write(
        &workload,
        "#!/bin/sh\n\
         echo alpine-busybox-ran > /work/busybox.txt\n\
         busybox --list > /work/applets.txt\n\
         sleep 300\n",
    )
    .expect("workload");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\n\
         name = \"dome/alpine\"\n\
         init = \"sentinel\"\n\
         static_linking = true\n\
         base = \"alpine\"\n\
         \n\
         [share]\n\
         path = \".\"\n\
         at = \"/work\"\n",
    )
    .expect("recipe");

    let output = dir.join("foundation");
    build(&BuildOptions {
        recipe,
        kernel: Some(kernel.clone()),
        kernel_root: dir.join("kernels"),
        output: output.clone(),
        init: Some(init),
        workload: Some(workload),
        fetcher: None,
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("an alpine foundation");

    let mut request = LaunchRequest::new(&kernel, MemorySize::from_mib(256).expect("memory"));
    request = request.with_initramfs(output.join(FOUNDATION_INITRAMFS));
    // The door the script writes through: the same host directory the recipe shared.
    request.share = Some(dir.clone());
    request.timeout = std::time::Duration::from_secs(45);

    let engine = LinuxEngine::open().expect("the engine");
    let outcome = engine
        .launch_with(&request, ChamberIo::with_console())
        .expect("the chamber boots");

    assert!(
        outcome.console.contains("dome-init"),
        "our init did not run"
    );

    // What the distribution's shell left behind.
    let written = dir.join("busybox.txt");
    let contents = std::fs::read_to_string(&written).unwrap_or_else(|_| {
        let tail: Vec<&str> = outcome.console.lines().rev().take(20).collect();
        panic!(
            "the base's shell wrote nothing to the share; console ended with:\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        )
    });

    assert_eq!(contents.trim(), "alpine-busybox-ran");

    let applets = std::fs::read_to_string(dir.join("applets.txt")).unwrap_or_default();
    assert!(
        applets.contains("sh") && applets.contains("mount"),
        "busybox listed no applets: {applets}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
