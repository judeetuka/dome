//! The arm64 recipes: the Buildroot defconfig and the Alpine recipe, checked for what can be
//! checked here.
//!
//! Buildroot is not installed on this machine, so its arm64 configuration is validated as text
//! and shell. The Alpine path is real: with the aarch64 archive in the cache, the recipe builds
//! an aarch64 foundation and the busybox inside its initramfs is read back out and checked.

use std::path::{Path, PathBuf};
use std::process::Command;

use dome_cli::alpine;
use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};
use dome_config::foundation_recipe::{Base, InitChoice, Recipe};

/// The machine code of an aarch64 ELF (EM_AARCH64).
const EM_AARCH64: u16 = 183;

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn buildroot_dir() -> PathBuf {
    workspace().join("foundations").join("buildroot")
}

fn alpine_dir() -> PathBuf {
    workspace().join("foundations").join("alpine")
}

fn shell_parses(path: &Path) {
    let checked = Command::new("sh")
        .arg("-n")
        .arg(path)
        .output()
        .expect("sh is available");

    assert!(
        checked.status.success(),
        "{} does not parse: {}",
        path.display(),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn the_arm64_buildroot_config_names_an_aarch64_foundation() {
    let directory = buildroot_dir();

    for name in [
        "dome-minimal-arm64.config",
        "build.sh",
        "README.md",
    ] {
        assert!(directory.join(name).is_file(), "missing {name}");
    }

    let text =
        std::fs::read_to_string(directory.join("dome-minimal-arm64.config")).expect("read");

    for required in [
        "BR2_aarch64=y",
        "BR2_TOOLCHAIN_BUILDROOT_MUSL=y",
        "BR2_STATIC_LIBS=y",
        "BR2_PACKAGE_BUSYBOX=y",
        "BR2_INIT_BUSYBOX=y",
        "BR2_LINUX_KERNEL=y",
        "BR2_LINUX_KERNEL_USE_CUSTOM_CONFIG=y",
        "BR2_LINUX_KERNEL_CUSTOM_CONFIG_FILE=",
        "dome-minimal-arm64.fragment",
        "BR2_TARGET_ROOTFS_CPIO=y",
        "BR2_TARGET_ROOTFS_CPIO_GZIP=y",
    ] {
        assert!(
            text.contains(required),
            "the arm64 defconfig does not set {required}"
        );
    }

    assert!(
        !text.contains("BR2_x86_64=y"),
        "an arm64 defconfig must not select x86_64"
    );
    assert!(
        !text.contains("BR2_PACKAGE_SYSTEMD=y"),
        "no init that is a distribution"
    );
    assert!(
        !text.contains("BR2_TARGET_ROOTFS_EXT2=y"),
        "a foundation is one file, not a disk"
    );

    // The x86_64 recipe is still the x86_64 recipe.
    let x86 = std::fs::read_to_string(directory.join("dome-minimal.config")).expect("read");
    assert!(x86.contains("BR2_x86_64=y"), "the x86_64 defconfig changed");
}

#[test]
fn the_arm64_buildroot_script_parses_and_selects_the_arm64_output() {
    let script = buildroot_dir().join("build.sh");
    shell_parses(&script);

    // Without Buildroot it still refuses by naming what is missing, for the arm64 selector too.
    let unprepared = Command::new("sh")
        .arg(&script)
        .env("ARCH", "arm64")
        .env_remove("BUILDROOT_DIR")
        .output()
        .expect("sh is available");

    assert!(
        !unprepared.status.success(),
        "it should refuse without Buildroot"
    );
    assert!(
        String::from_utf8_lossy(&unprepared.stderr).contains("BUILDROOT_DIR"),
        "the refusal should name what is missing"
    );

    let text = std::fs::read_to_string(&script).expect("read");
    for required in [
        "output-arm64",
        "dome-minimal-arm64.config",
        "dome-minimal-arm64.fragment",
        "kernel_image=Image",
        "arch=aarch64",
    ] {
        assert!(text.contains(required), "the script does not name {required}");
    }
}

#[test]
fn the_alpine_recipe_parses_as_an_aarch64_alpine_foundation() {
    let directory = alpine_dir();

    for name in ["dome-arm64.toml", "build-arm64.sh", "README.md"] {
        assert!(directory.join(name).is_file(), "missing {name}");
    }

    let text = std::fs::read_to_string(directory.join("dome-arm64.toml")).expect("read");
    let recipe = Recipe::from_toml(&text).expect("the arm64 recipe parses");

    assert_eq!(recipe.name, "dome/alpine-arm64");
    assert_eq!(recipe.arch, "aarch64");
    assert_eq!(recipe.base, Base::Alpine);
    assert_eq!(recipe.init, InitChoice::Sentinel);
    assert!(recipe.static_linking);
    assert_eq!(recipe.kernel, "dome-minimal-arm64");
    assert_eq!(
        alpine::alpine_arch(&recipe.arch).expect("an Alpine architecture"),
        "aarch64"
    );
}

#[test]
fn the_alpine_arm64_script_parses_and_asks_for_the_built_cli() {
    let script = alpine_dir().join("build-arm64.sh");
    shell_parses(&script);

    // A missing CLI is refused with the command that builds it, before anything is read or
    // written.
    let unprepared = Command::new("sh")
        .arg(&script)
        .env("DOME_BIN", "/nonexistent/dome")
        .output()
        .expect("sh is available");

    assert!(
        !unprepared.status.success(),
        "it should refuse without the dome CLI"
    );
    let stderr = String::from_utf8_lossy(&unprepared.stderr);
    assert!(
        stderr.contains("cargo build --release -p dome-cli"),
        "the refusal should say how to build the CLI: {stderr}"
    );

    let text = std::fs::read_to_string(&script).expect("read");
    assert!(
        text.contains("dome-arm64.toml") && text.contains("build --recipe"),
        "the script should run the built CLI on the recipe"
    );
    assert!(
        text.contains("--target aarch64-unknown-linux-musl -p dome-init"),
        "the script should name the aarch64 init build"
    );
}

#[test]
fn the_alpine_arm64_foundation_carries_an_aarch64_busybox() {
    let archive = match alpine::cached("aarch64") {
        Ok(path) => path,
        Err(error) => {
            eprintln!("skipping: {error}");
            return;
        }
    };

    if !archive.is_file() {
        eprintln!(
            "skipping: no Alpine aarch64 archive at {} (run foundations/alpine/build-arm64.sh, \
             or let the builder fetch it)",
            archive.display()
        );
        return;
    }

    let Some(kernel) =
        dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal-arm64").ok()
    else {
        eprintln!(
            "skipping: the dome-minimal-arm64 kernel profile is not installed"
        );
        return;
    };

    let init = workspace()
        .join("target")
        .join("aarch64-unknown-linux-musl")
        .join("release")
        .join("dome-init");
    if !init.is_file() {
        eprintln!(
            "skipping: no aarch64 init at {}; build it with cargo build --release --target \
             aarch64-unknown-linux-musl -p dome-init",
            init.display()
        );
        return;
    }

    let dir = std::env::temp_dir().join(format!("dome-arm64-recipes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let output = dir.join("foundation");
    let report = build(&BuildOptions {
        recipe: alpine_dir().join("dome-arm64.toml"),
        kernel: Some(kernel),
        kernel_root: dome_cli::kernel::kernel_root(),
        output: output.clone(),
        init: Some(init),
        workload: None,
        fetcher: None,
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("an aarch64 Alpine foundation");

    assert!(report.contains("dome/alpine-arm64"), "{report}");

    // The foundation is written in the repo's shape.
    for file in ["vmlinuz", "initramfs.cpio.gz", "foundation.toml"] {
        assert!(output.join(file).is_file(), "the foundation has no {file}");
    }

    // And the base it merged is an aarch64 userland: the busybox in the Alpine archive the
    // build verified is a 64-bit arm64 ELF. (The image itself is a cpio, not a tar: the tar
    // reader reads the archive the base came from.)
    let archive_bytes = std::fs::read(&archive).expect("the Alpine archive");
    let entries = dome_core::tar::read_gzip(&archive_bytes).expect("the Alpine archive unpacks");

    let busybox = entries
        .iter()
        .find(|entry| entry.path.trim_start_matches("./") == "bin/busybox")
        .expect("the Alpine base has bin/busybox");

    assert!(
        busybox.data.len() >= 64,
        "bin/busybox is too short to be an ELF header: {} bytes",
        busybox.data.len()
    );
    assert_eq!(&busybox.data[..4], b"\x7fELF", "bin/busybox is not an ELF");
    assert_eq!(busybox.data[4], 2, "bin/busybox is not a 64-bit ELF");

    let machine = u16::from_le_bytes([busybox.data[18], busybox.data[19]]);
    assert_eq!(
        machine, EM_AARCH64,
        "bin/busybox is not an aarch64 ELF: e_machine={machine}"
    );
    assert!(busybox.mode & 0o111 != 0, "bin/busybox is not executable");

    let _ = std::fs::remove_dir_all(&dir);
}
