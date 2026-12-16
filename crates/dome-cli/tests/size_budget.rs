//! The artifact size budget: a minimal foundation stays under 25 MiB.
//!
//! `PLAN.md` Revision 2 section 4 budgets a minimal `.foundation.dome` at 10-20 MiB and
//! T66 makes it a hard limit: a minimal foundation over 25 MiB fails. The test builds the
//! smallest recipe the format allows - the default base, one init, no packages, no share - and
//! sums what the build wrote: `vmlinuz`, `initramfs.cpio.gz` and the report total.

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, FOUNDATION_KERNEL, build};

/// The documented minimal-foundation budget: 25 MiB.
const MINIMAL_FOUNDATION_BUDGET: u64 = 25 * 1024 * 1024;

/// A minimal recipe: name, init and static linking only. Default base, no packages, no share.
const MINIMAL_RECIPE: &str =
    "[foundation]\nname = \"dome/minimal\"\ninit = \"sentinel\"\nstatic_linking = true\n";

/// Read a size in bytes from a line of the build report, e.g. `  total:     1234 bytes`.
fn report_bytes(report: &str, field: &str) -> Option<u64> {
    report.lines().find_map(|line| {
        let rest = line.trim().strip_prefix(field)?.trim();
        rest.strip_suffix(" bytes")?.trim().parse().ok()
    })
}

#[test]
fn a_minimal_foundation_is_under_the_size_budget() {
    let kernel = match dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal") {
        Ok(kernel) => kernel,
        Err(error) => {
            eprintln!("skipping: no dome-minimal kernel profile installed: {error}");
            return;
        }
    };
    let Some(init) = dome_cli::foundation_build::default_init() else {
        eprintln!(
            "skipping: no static dome-init at target/x86_64-unknown-linux-musl/release/dome-init"
        );
        return;
    };

    let dir = std::env::temp_dir().join(format!("dome-size-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe = dir.join("dome.toml");
    std::fs::write(&recipe, MINIMAL_RECIPE).expect("recipe");

    let output = dir.join("foundation");
    let report = build(&BuildOptions {
        recipe,
        kernel: Some(kernel),
        kernel_root: dir.join("kernels"),
        output: output.clone(),
        init: Some(init),
        workload: None,
        fetcher: dome_cli::foundation_build::default_fetcher(),
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("the minimal foundation builds");

    let kernel_bytes = std::fs::metadata(output.join(FOUNDATION_KERNEL))
        .expect("the kernel was written")
        .len();
    let initramfs_bytes = std::fs::metadata(output.join(FOUNDATION_INITRAMFS))
        .expect("the initramfs was written")
        .len();
    let total = kernel_bytes + initramfs_bytes;

    eprintln!(
        "minimal foundation: vmlinuz={kernel_bytes} bytes, initramfs={initramfs_bytes} bytes, \
         total={total} bytes ({:.2} MiB), budget={MINIMAL_FOUNDATION_BUDGET} bytes (25 MiB)",
        total as f64 / (1024.0 * 1024.0)
    );

    assert_eq!(
        report_bytes(&report, "kernel:"),
        Some(kernel_bytes),
        "report kernel line disagrees with vmlinuz: {report}"
    );
    assert_eq!(
        report_bytes(&report, "initramfs:"),
        Some(initramfs_bytes),
        "report initramfs line disagrees with initramfs.cpio.gz: {report}"
    );
    let report_total = report_bytes(&report, "total:")
        .unwrap_or_else(|| panic!("the build report has no total line: {report}"));
    assert_eq!(
        report_total, total,
        "report total disagrees with the two files it describes: {report}"
    );

    assert!(
        total < MINIMAL_FOUNDATION_BUDGET,
        "a minimal foundation is {total} bytes ({:.2} MiB), over the 25 MiB budget",
        total as f64 / (1024.0 * 1024.0)
    );

    let _ = std::fs::remove_dir_all(&dir);
}
