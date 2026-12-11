//! The Buildroot recipe: its shape, checked here; its build, checked by whoever has Buildroot.
//!
//! A recipe that has never been run is not a working recipe, and a test that pretends otherwise is
//! worse than no test. What this checks is everything that can be checked without Buildroot: the
//! files exist, the script parses as shell, the defconfig names the things a minimal foundation
//! needs, and nothing in it contradicts the kernel profile.

use std::path::PathBuf;

fn recipe() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("foundations")
        .join("buildroot")
}

#[test]
fn the_recipe_has_the_files_it_promises() {
    let directory = recipe();

    for name in ["dome-minimal.config", "build.sh", "README.md"] {
        let path = directory.join(name);
        assert!(path.is_file(), "missing {}", path.display());
    }
}

#[test]
fn the_script_is_shell_that_parses() {
    let path = recipe().join("build.sh");

    // A shell that cannot parse the script would fail before it did anything, which is the one
    // failure a reader can catch for free.
    let checked = std::process::Command::new("sh")
        .arg("-n")
        .arg(&path)
        .output()
        .expect("sh is available");

    assert!(
        checked.status.success(),
        "the script does not parse: {}",
        String::from_utf8_lossy(&checked.stderr)
    );

    // It refuses to run without Buildroot, and says so rather than failing obscurely.
    let unprepared = std::process::Command::new("sh")
        .arg(&path)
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
}

#[test]
fn the_defconfig_asks_for_the_things_a_foundation_needs() {
    let text = std::fs::read_to_string(recipe().join("dome-minimal.config")).expect("read");

    for required in [
        "BR2_x86_64=y",
        "BR2_TOOLCHAIN_BUILDROOT_MUSL=y",
        "BR2_PACKAGE_BUSYBOX=y",
        "BR2_LINUX_KERNEL=y",
        "BR2_TARGET_ROOTFS_CPIO_GZIP=y",
    ] {
        assert!(
            text.contains(required),
            "the defconfig does not set {required}"
        );
    }

    // A distribution in the image is the thing this recipe exists to avoid.
    assert!(
        !text.contains("BR2_PACKAGE_SYSTEMD=y"),
        "no init that is a distribution"
    );
    assert!(
        !text.contains("BR2_TARGET_ROOTFS_EXT2=y"),
        "a foundation is one file, not a disk"
    );
}

#[test]
fn the_build_is_skipped_with_a_reason_when_buildroot_is_absent() {
    let buildroot = std::env::var("BUILDROOT_DIR").ok();

    match buildroot {
        None => {
            // Said out loud: the acceptance criteria of this task include a boot that this
            // machine cannot perform.
            eprintln!(
                "not built: set BUILDROOT_DIR to a Buildroot checkout to exercise the recipe"
            );
        }
        Some(directory) => {
            eprintln!("Buildroot is at {directory}; a full build is a separate, deliberate run");
        }
    }
}
