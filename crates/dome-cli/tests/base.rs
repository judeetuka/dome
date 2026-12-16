//! A base names a userland; the one that is not built here is refused with a reason.

use std::path::PathBuf;

use dome_cli::foundation_build::{BuildOptions, build};

#[test]
fn a_distribution_base_is_refused_until_it_can_be_merged() {
    let dir = std::env::temp_dir().join(format!("dome-base-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/base\"\nbase = \"debian\"\ninit = \"sentinel\"\n",
    )
    .expect("recipe");

    let error = build(&BuildOptions {
        recipe,
        kernel: None,
        kernel_root: dir.join("kernels"),
        output: dir.join("output"),
        init: None,
        workload: None,
        fetcher: None,
        shell_root: PathBuf::from("/nonexistent"),
    })
    .expect_err("a distribution base cannot be merged yet");

    assert!(error.contains("debian"), "{error}");
    assert!(error.contains("not"), "{error}");

    let _ = std::fs::remove_dir_all(&dir);
}
