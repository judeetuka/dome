//! What a foundation that installs packages has to contain.
//!
//! Every item here was missing once, and every one of them failed silently: a shell with no
//! userland, a library with no loader, a script whose #! names a path that does not exist. The
//! archive is the contract, so it is checked directly.

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, build};

#[test]
fn a_foundation_that_installs_carries_a_userland_and_a_runtime() {
    let dir = std::env::temp_dir().join(format!("dome-contents-installs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe = dir.join("dome.toml");
    std::fs::write(
        &recipe,
        "[foundation]\nname = \"dome/contents\"\ninit = \"sentinel\"\nstatic_linking = true\n\n[runtime]\npackages = [\"mise:node@20\"]\n\n[shell]\ndefault = \"bash\"\n",
    )
    .expect("recipe");

    let Ok(kernel) = dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal")
    else {
        eprintln!("skipping: no kernel profile");
        return;
    };

    let output = dir.join("foundation");
    build(&BuildOptions {
        recipe,
        kernel: Some(kernel),
        kernel_root: dir.join("kernels"),
        output: output.clone(),
        init: dome_cli::foundation_build::default_init(),
        workload: None,
        fetcher: dome_cli::foundation_build::default_fetcher(),
        shell_root: dome_cli::shell::shell_root(),
    })
    .expect("build");

    let archive = std::fs::read(output.join(FOUNDATION_INITRAMFS)).expect("archive");

    // The archive is gzip'd cpio. Its names are stored as text, so the names are what is read here;
    // that is enough to prove what is inside without a second parser.
    let mut decoder = flate2::read::GzDecoder::new(&archive[..]);
    let mut plain = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut plain).expect("decompress");
    let text = String::from_utf8_lossy(&plain);

    for entry in [
        // a shell, because installers are scripts
        "bin/bash",
        "bin/sh",
        // the userland
        "bin/coreutils",
        "bin/chmod",
        "bin/dome-userland",
        // the runtime a dynamically linked binary needs
        "lib/ld-musl-x86_64.so.1",
        "lib/libstdc++.so.6",
        "lib/libgcc_s.so.1",
        // the path a shebang names
        "usr/bin/env",
        // the tools, in the format the manager reads
        "etc/dome/mise.toml",
        // who the chamber runs as
        "etc/dome/user",
        // and what it trusts when it speaks TLS
        "etc/ssl/certs/ca-certificates.crt",
        // and the fetcher, which is how the chamber installs anything at all
        "usr/bin/dome-fetch",
    ] {
        assert!(text.contains(entry), "the foundation is missing {entry}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
