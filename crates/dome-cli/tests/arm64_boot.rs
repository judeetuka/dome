//! An arm64 foundation, built by our own builder, booting under emulation.
//!
//! There is no arm64 machine here, so QEMU runs the kernel with TCG. That makes this slower than
//! a boot and no less real: the kernel executes, the initramfs unpacks, and our init runs as pid 1
//! on a CPU that is not the one this test was compiled for.
//!
//! Ignored by default: it needs an arm64 kernel profile, an aarch64 `dome-init`, and QEMU. Run it
//! with:
//!
//!   cargo test -p dome-cli --test arm64_boot -- --ignored --nocapture

use std::path::{Path, PathBuf};
use std::process::Command;

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, FOUNDATION_KERNEL, build};

fn arm64_kernel() -> Option<PathBuf> {
    let path = dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal-arm64");
    match path {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("no arm64 kernel profile: {error}");
            None
        }
    }
}

fn arm64_init() -> Option<PathBuf> {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let path = workspace
        .join("target")
        .join("aarch64-unknown-linux-musl")
        .join("release")
        .join("dome-init");

    if path.is_file() {
        Some(path)
    } else {
        eprintln!("no aarch64 init at {}: build it with", path.display());
        eprintln!("  cargo build --release --target aarch64-unknown-linux-musl -p dome-init");
        None
    }
}

fn qemu() -> Option<PathBuf> {
    match Command::new("qemu-system-aarch64")
        .arg("--version")
        .output()
    {
        Ok(output) if output.status.success() => Some(PathBuf::from("qemu-system-aarch64")),
        _ => {
            eprintln!("no qemu-system-aarch64: the arm64 boot cannot be emulated here");
            None
        }
    }
}

fn foundation(dir: &Path, kernel: &Path, init: &Path) -> PathBuf {
    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/arm64\"\ninit = \"sentinel\"\nstatic_linking = true\n",
    )
    .expect("recipe");

    let output = dir.join("foundation");

    build(&BuildOptions {
        recipe,
        kernel: Some(kernel.to_path_buf()),
        kernel_root: dir.join("kernels"),
        output: output.clone(),
        init: Some(init.to_path_buf()),
        workload: None,
        fetcher: None,
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("a foundation for arm64");

    output
}

#[test]
#[ignore = "boots an arm64 kernel under emulation; run with --ignored"]
fn an_arm64_foundation_boots_and_runs_our_init() {
    let (Some(kernel), Some(init), Some(qemu)) = (arm64_kernel(), arm64_init(), qemu()) else {
        eprintln!("skipping: this machine cannot run the arm64 boot");
        return;
    };

    let dir = std::env::temp_dir().join(format!("dome-arm64-boot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let built = foundation(&dir, &kernel, &init);

    // The machine, written by us rather than by the emulator: if the kernel boots with this, the
    // device tree is ours and not QEMU's.
    let dtb = dir.join("machine.dtb");
    let tree = dome_cli::devicetree::virt(512, 1, "console=ttyAMA0 panic=1");
    std::fs::write(&dtb, dome_cli::devicetree::serialize(&tree)).expect("a device tree");

    // One emulated machine: virt, 512 MiB of memory, the PL011 console, nothing else.
    //
    // The boot is capped rather than timed by luck: a chamber's init stays alive when it has
    // nothing to run, so waiting for qemu to exit means waiting forever.
    let mut child = Command::new(qemu)
        .args([
            "-M",
            "virt,gic-version=3",
            "-cpu",
            "max",
            "-smp",
            "1",
            "-m",
            "512",
        ])
        .arg("-kernel")
        .arg(built.join(FOUNDATION_KERNEL))
        .arg("-initrd")
        .arg(built.join(FOUNDATION_INITRAMFS))
        .arg("-dtb")
        .arg(&dtb)
        .args([
            "-append",
            "console=ttyAMA0 panic=1",
            "-nographic",
            "-no-reboot",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("qemu starts");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut transcript = String::new();

    loop {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            break;
        }

        std::thread::sleep(std::time::Duration::from_millis(250));

        if let Ok(Some(_)) = child.try_wait() {
            break;
        }

        // Read what has arrived so far, so the assertions run against a boot that has happened
        // rather than against whatever is left in a pipe at the end.
        if let Some(stdout) = child.stdout.as_mut() {
            use std::io::Read;
            let mut buffer = [0u8; 8192];
            if let Ok(read) = stdout.read(&mut buffer) {
                transcript.push_str(&String::from_utf8_lossy(&buffer[..read]));
            }
        }

        if transcript.contains("dome-init: starting as pid 1") {
            let _ = child.kill();
            break;
        }
    }

    // Whatever arrived after the first read, and whatever the child said on its way out.
    if let Ok(rest) = child.wait_with_output() {
        transcript.push_str(&String::from_utf8_lossy(&rest.stdout));
        transcript.push_str(&String::from_utf8_lossy(&rest.stderr));
    }

    // The kernel reached userspace: this line is printed by the kernel, not by us, when it hands
    // control to init.
    assert!(
        transcript.contains("Run /init as init process"),
        "the kernel never reached init:\n{}",
        tail(&transcript)
    );

    assert!(
        transcript.contains("dome-init: starting as pid 1"),
        "init did not run to its end:\n{}",
        tail(&transcript)
    );

    // And the thing that booted is an arm64 image, said by the image rather than by the log: the
    // banner scrolls past before a reader starts, and a fact about a file does not.
    let image = std::fs::read(&kernel).expect("the kernel profile");
    assert!(
        u32::from_le_bytes(image[56..60].try_into().expect("4 bytes")) == 0x644d_5241,
        "the image is not an arm64 kernel"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().rev().take(20).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}
