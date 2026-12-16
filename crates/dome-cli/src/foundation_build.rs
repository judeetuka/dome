//! Building a foundation from a recipe.
//!
//! A foundation is a kernel, an initramfs, and metadata. There is no base image and no
//! distribution: the archive holds the kernel's first filesystem, which for a minimal image is
//! one static binary.
//!
//! What this does not do yet is install packages. That needs a package manager on the host
//! writing into a staging root, which is the next piece of M5; a recipe that asks for packages is
//! refused rather than silently producing an image without them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dome_config::foundation_recipe::Recipe;
use dome_config::include::load_merged;
use dome_image::initramfs::{Entry, Initramfs};

/// The file a foundation ships as its kernel.
pub const FOUNDATION_KERNEL: &str = "vmlinuz";
/// The file a foundation ships as its initramfs.
/// The resolver a chamber is told about; the user-mode network answers DNS there.
const RESOLVER: std::net::Ipv4Addr = std::net::Ipv4Addr::new(10, 0, 2, 3);

/// The name of the initramfs inside a foundation.
pub const FOUNDATION_INITRAMFS: &str = "initramfs.cpio.gz";

/// Where a workload embedded in an image is placed.
pub const EMBEDDED_WORKLOAD: &str = "workload";
/// Where the static sentinel is placed when the workspace has built one.
pub const SENTINEL: &str = "usr/bin/dome-sentinel";

/// What to build.
/// A number no other build in this process has used.
fn next_scratch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// The recipe, which may include others.
    pub recipe: PathBuf,
    /// A kernel image to use instead of the recipe's profile. A development override.
    pub kernel: Option<PathBuf>,
    /// Where kernel profiles live. Overridable so tests do not touch the real store.
    pub kernel_root: PathBuf,
    /// Where the foundation directory goes.
    pub output: PathBuf,
    /// The static init to run as pid 1. Defaults to the musl build in the workspace.
    pub init: Option<PathBuf>,
    /// A program to embed and run, if the image exists to run one.
    pub workload: Option<PathBuf>,
    /// A statically linked fetcher, which is how the chamber reaches the network itself.
    pub fetcher: Option<PathBuf>,
    /// Where shell profiles live. Overridable so tests do not touch the real store.
    pub shell_root: PathBuf,
}

/// Resolve a path a recipe wrote: against the recipe's directory, with "~" as the home directory.
///
/// The same rule as a share's, in one place, so a recipe never means two things.
fn resolve_named(value: &str, recipe: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let expanded = if let Some(rest) = value.strip_prefix("~/") {
        std::path::PathBuf::from(
            std::env::var("HOME")
                .map_err(|_| "cannot expand ~ because HOME is not set".to_owned())?,
        )
        .join(rest)
    } else {
        std::path::PathBuf::from(value)
    };

    let candidate = if expanded.is_absolute() {
        expanded
    } else {
        recipe
            .parent()
            .map(|parent| parent.join(&expanded))
            .unwrap_or(expanded)
    };

    candidate
        .canonicalize()
        .map_err(|error| format!("cannot find {value}: {error}"))
}

/// Build a foundation directory and report what it contains.
pub fn build(options: &BuildOptions) -> Result<String, String> {
    let merged = load_merged(&options.recipe).map_err(|error| error.to_string())?;
    let recipe = Recipe::from_toml(&merged).map_err(|error| error.to_string())?;

    // The default base is built here, from our own kernel and userland. A distribution base is a
    // userland somebody else built: Alpine's is fetched, checked against the digest Alpine
    // publishes, and unpacked into the image. The others are named in the catalogue and not wired
    // in yet - saying which is better than building something that quietly is not what was asked.
    use dome_config::foundation_recipe::Base;

    let distribution_base = match recipe.base {
        Base::Default => None,
        Base::Alpine => Some(crate::alpine::entries(&recipe.arch)?),
        other => {
            return Err(format!(
                "the {} base is listed in dome base list and is not wired in yet; the default base \
                 and alpine build today",
                other.as_str()
            ));
        }
    };
    let plan = recipe.plan();

    // The managers are implied by the packages: naming a mise backend says the image needs mise.
    // No user ever writes an installer field, because their package list already answered it.
    let managers = recipe.managers();

    let bootstrap = if managers.is_empty() {
        // No packages, but the chamber still reaches the network: a fetcher is how it does that, and
        // a chamber that cannot fetch is a chamber that cannot be told to do anything.
        match options.fetcher.clone().or_else(default_fetcher) {
            Some(path) => match fs::read(&path) {
                Ok(bytes) if dome_config::installer::is_static_elf(&bytes).unwrap_or(false) => {
                    Some((path, bytes))
                }
                _ => None,
            },
            None => None,
        }
    } else {
        let fetcher = match options.fetcher.clone().or_else(default_fetcher) {
            Some(path) => path,
            None => {
                return Err(
                    "this recipe names packages, so the chamber installs them itself and needs a \
                     statically linked fetcher in the image. Build one with: cargo build --release \
                     --target x86_64-unknown-linux-musl -p dome-fetch"
                        .to_owned(),
                );
            }
        };

        let bytes = fs::read(&fetcher)
            .map_err(|error| format!("cannot read the fetcher {}: {error}", fetcher.display()))?;

        // A dynamic fetcher would need the host's C library inside the chamber, which is the
        // dependency this arrangement exists to avoid.
        if !dome_config::installer::is_static_elf(&bytes).map_err(|error| error.to_string())? {
            return Err(format!(
                "the fetcher at {} is dynamically linked; it must be static or the image would \
                 depend on the host's C library",
                fetcher.display()
            ));
        }

        Some((fetcher, bytes))
    };

    let init = match options.init.clone() {
        Some(path) => path,
        None => default_init().ok_or_else(|| {
            "no static init found. Build one with: cargo build --release --target \
             x86_64-unknown-linux-musl -p dome-init"
                .to_owned()
        })?,
    };

    // The recipe names a profile, not a path: a user should no more pass a kernel than they
    // should pass a C library.
    let kernel = match options.kernel.clone() {
        Some(path) => path,
        None => crate::kernel::resolve(&options.kernel_root, &recipe.kernel)?,
    };

    let init_bytes = fs::read(&init)
        .map_err(|error| format!("cannot read the init at {}: {error}", init.display()))?;

    let mut image = Initramfs::new();

    // The base first: everything the builder adds after this overrides it, which is what makes
    // the init, the trust store and the user record ours even in somebody else's userland.
    if let Some(entries) = distribution_base {
        for entry in entries {
            image.add(entry).map_err(|error| error.to_string())?;
        }
    }

    for directory in ["dev", "proc", "sys", "tmp"] {
        image
            .add(Entry::directory(directory))
            .map_err(|error| error.to_string())?;
    }

    image
        .add(Entry::executable("init", init_bytes))
        .map_err(|error| error.to_string())?;

    // A chamber that installs packages needs a shell first, because installers are scripts. The
    // shell is resolved from a profile, exactly like the kernel, so no path is ever passed in.
    if let Some(shell) = recipe.shell.as_ref() {
        let profile = if shell.default.trim().is_empty() {
            "bash"
        } else {
            shell.default.as_str()
        };

        let binary = crate::shell::resolve(&options.shell_root, profile)?;
        let bytes = fs::read(&binary)
            .map_err(|error| format!("cannot read the shell {}: {error}", binary.display()))?;

        if !dome_config::installer::is_static_elf(&bytes).map_err(|error| error.to_string())? {
            return Err(format!(
                "the shell at {} is dynamically linked; it must be static or the image would \
                 depend on the host's C library",
                binary.display()
            ));
        }

        // The directory before the file it holds: the kernel's initramfs unpacker writes each
        // entry where the archive says and does not invent the directory above it, so a shell at
        // bin/bash without an entry for bin is a shell that does not exist when the image boots.
        image
            .add(Entry::directory("bin"))
            .map_err(|error| error.to_string())?;

        let name = format!("bin/{}", profile.rsplit('/').next().unwrap_or(profile));
        image
            .add(Entry::executable(&name, bytes.clone()))
            .map_err(|error| error.to_string())?;

        // /bin/sh always exists: scripts say #!/bin/sh, and a shell that is present but unnamed is
        // a shell no script can find.
        let target = name.trim_start_matches("bin/");
        if target != "sh" {
            image
                .add(Entry::symlink("bin/sh", target))
                .map_err(|error| error.to_string())?;
        }
    }

    if let Some((_, bytes)) = bootstrap.as_ref() {
        // Parents first: the kernel's initramfs unpacker writes a file where the archive says,
        // and does not invent the directories above it.
        for directory in ["usr", "usr/bin", "etc", "etc/dome"] {
            image
                .add(Entry::directory(directory))
                .map_err(|error| error.to_string())?;
        }

        image
            .add(Entry::executable("usr/bin/dome-fetch", bytes.clone()))
            .map_err(|error| error.to_string())?;

        // The chamber reads this at boot to install what the recipe asked for.
        let mut manifest = String::new();
        for manager in &managers {
            manifest.push_str(&format!("manager={}\n", manager.as_str()));
            if let Some(source) = manager.bootstrap_url() {
                manifest.push_str(&format!("source={}\n", manager.as_str()));
                manifest.push_str(&format!("url={source}\n"));
            }

            // A release is installed as data rather than as a script.
            if let Some(api) = manager.release_api() {
                manifest.push_str(&format!("release={api}\n"));
            }
        }
        for package in &plan.runtime_packages {
            manifest.push_str(&format!("package={package}\n"));
        }

        // The userland an installation can rely on: a multi-call coreutils written in Rust, plus the
        // few tools it does not provide. A shell alone cannot run an installer, and a distribution's
        // userland is what this project exists to avoid.
        if let Ok(userland) = crate::userland::resolve(
            &crate::userland::userland_root(),
            crate::userland::COREUTILS,
        ) {
            let bytes = fs::read(&userland)
                .map_err(|error| format!("cannot read {}: {error}", userland.display()))?;

            image
                .add(Entry::executable("bin/coreutils", bytes))
                .map_err(|error| error.to_string())?;

            for applet in crate::userland::APPLETS {
                image
                    .add(Entry::symlink(&format!("bin/{applet}"), "/bin/coreutils"))
                    .map_err(|error| error.to_string())?;
            }
        }

        // The runtime libraries a dynamically linked binary needs: a loader, a C++ runtime and
        // the unwinder. Without them, execve fails with 'No such file or directory', which reads
        // like a missing program rather than a missing interpreter.
        let runtime = runtime_libraries()?;

        if !runtime.is_empty() {
            // The directory before its files: the unpacker writes what the archive says and does
            // not invent parents, so libraries without this entry exist in the archive and not in
            // the boot - which reads as "No such file or directory" when a binary is executed.
            image
                .add(Entry::directory("lib"))
                .map_err(|error| error.to_string())?;
        }

        for (name, bytes) in runtime {
            image
                .add(Entry::executable(&format!("lib/{name}"), bytes))
                .map_err(|error| error.to_string())?;
        }
        if let Some(own) = default_userland() {
            let bytes = fs::read(&own)
                .map_err(|error| format!("cannot read {}: {error}", own.display()))?;

            image
                .add(Entry::executable("bin/dome-userland", bytes))
                .map_err(|error| error.to_string())?;

            for applet in crate::userland::OWN {
                image
                    .add(Entry::symlink(
                        &format!("bin/{applet}"),
                        "/bin/dome-userland",
                    ))
                    .map_err(|error| error.to_string())?;
            }
        }

        image
            .add(Entry::file("etc/dome/bootstrap", manifest.into_bytes()))
            .map_err(|error| error.to_string())?;

        // The tools, written in mise's own format. A manager that is handed its configuration
        // supports its own backends and options; one that is handed command-line arguments supports
        // the subset somebody remembered to translate.
        if let Some(config) = crate::mise_config::config(&plan.runtime_specs) {
            image
                .add(Entry::file("etc/dome/mise.toml", config.into_bytes()))
                .map_err(|error| error.to_string())?;
        }

        // Scripts say #!/usr/bin/env, which is the one path a shebang cannot be talked out of.
        // Without it a program that exists is reported as "No such file or directory", because the
        // kernel looks for the interpreter, not the program.
        for (link, target) in [("usr/bin/env", "/bin/env"), ("usr/bin/sh", "/bin/sh")] {
            image
                .add(Entry::symlink(link, target))
                .map_err(|error| error.to_string())?;
        }

        // Without a resolver the guest sends its DNS question to 127.0.0.1, which is nobody, and
        // the only symptom is a five second pause and "cannot resolve" - no packet ever leaves the
        // machine, so the network looks broken when only this file was missing.
        image
            .add(Entry::file(
                "etc/resolv.conf",
                format!("nameserver {RESOLVER}\n").into_bytes(),
            ))
            .map_err(|error| error.to_string())?;
    }

    // The sentinel a chamber runs to answer its host: a heartbeat, a filesystem freeze and a
    // clean shutdown. It is optional - a foundation is still buildable and bootable without it -
    // so a missing binary is skipped rather than failing the build, and a file that is not a
    // static ELF is not shipped as if it were one.
    let mut embedded_sentinel = None;
    if let Some(sentinel) = default_sentinel()
        && let Ok(bytes) = fs::read(&sentinel)
        && dome_config::installer::is_static_elf(&bytes).unwrap_or(false)
    {
        for directory in ["usr", "usr/bin"] {
            if !image.contains(directory) {
                image
                    .add(Entry::directory(directory))
                    .map_err(|error| error.to_string())?;
            }
        }

        let size = bytes.len();
        image
            .add(Entry::executable(SENTINEL, bytes))
            .map_err(|error| error.to_string())?;
        embedded_sentinel = Some(size);
    }
    // A share of the host, if the recipe asks for one. Resolved here, once, against the recipe:
    // ".", "~/work" and "/srv/project" all become one absolute directory, which the launch records.
    // The image itself only learns where to mount.
    if let Some(share) = &recipe.share {
        let directory = share.directory(&options.recipe)?;

        image
            .add(Entry::file(
                "etc/dome/share",
                format!("{}\n", share.at).into_bytes(),
            ))
            .map_err(|error| error.to_string())?;

        // The directory may not exist yet: the image is written later in the build, and a record is
        // no reason to depend on that order.
        std::fs::create_dir_all(&options.output)
            .map_err(|error| format!("cannot create {}: {error}", options.output.display()))?;

        std::fs::write(
            options.output.join("share"),
            format!(
                "{}:{}\n{}\n",
                directory.display(),
                share.at,
                if share.read_only() {
                    "read-only"
                } else {
                    "read-write"
                }
            ),
        )
        .map_err(|error| format!("cannot record the share: {error}"))?;
    }

    // Who the chamber runs as. A chamber is the host's user inside a cage, so a project's files keep
    // their owner instead of becoming root-owned.
    if let Some(identity) = crate::identity::resolve(&recipe.user) {
        image
            .add(Entry::file(
                crate::identity::Identity::PATH,
                identity.contents().into_bytes(),
            ))
            .map_err(|error| error.to_string())?;

        image
            .add(Entry::directory(
                crate::identity::home_dir(&identity)
                    .to_string_lossy()
                    .trim_start_matches('/'),
            ))
            .map_err(|error| error.to_string())?;
    }

    // The trust store, so a tool that speaks TLS does not have to trust its own bundled roots.
    if let Some(bundle) = crate::trust::bundle() {
        let bytes = fs::read(&bundle)
            .map_err(|error| format!("cannot read {}: {error}", bundle.display()))?;

        for directory in ["etc", "etc/ssl", "etc/ssl/certs"] {
            image
                .add(Entry::directory(directory))
                .map_err(|error| error.to_string())?;
        }

        image
            .add(Entry::file("etc/ssl/certs/ca-certificates.crt", bytes))
            .map_err(|error| error.to_string())?;
    }

    if let Some(workload) = options.workload.as_ref() {
        let bytes = fs::read(workload)
            .map_err(|error| format!("cannot read the workload {}: {error}", workload.display()))?;
        image
            .add(Entry::executable(EMBEDDED_WORKLOAD, bytes))
            .map_err(|error| error.to_string())?;
    }

    let archive = image.to_gzip().map_err(|error| error.to_string())?;

    fs::create_dir_all(&options.output)
        .map_err(|error| format!("cannot create {}: {error}", options.output.display()))?;

    let kernel_bytes = fs::read(&kernel)
        .map_err(|error| format!("cannot read the kernel {}: {error}", kernel.display()))?;

    let kernel_path = options.output.join(FOUNDATION_KERNEL);
    let initramfs_path = options.output.join(FOUNDATION_INITRAMFS);

    fs::write(&kernel_path, &kernel_bytes)
        .map_err(|error| format!("cannot write {}: {error}", kernel_path.display()))?;
    fs::write(&initramfs_path, &archive)
        .map_err(|error| format!("cannot write {}: {error}", initramfs_path.display()))?;

    // A small manifest so the directory explains itself without a database.
    let meta = format!(
        "name={}\narch={}\ninit={}\nkernel={}\ncreated={}\nstatic_linking={}\n",
        recipe.name,
        recipe.arch,
        plan.kernel_cmdline,
        recipe.kernel,
        created_unix(),
        recipe.static_linking
    );
    fs::write(options.output.join("foundation.toml"), meta)
        .map_err(|error| format!("cannot write the manifest: {error}"))?;

    let mut report = String::new();
    report.push_str(&format!(
        "built {} into {}\n",
        recipe.name,
        options.output.display()
    ));
    // The disk, if the recipe asked for one. It is created after the image so a build that fails
    // earlier does not leave a formatter's output behind as if it were finished.
    if recipe.storage_mib > 0 {
        // A disk that will be sealed is formatted in memory: the plaintext never reaches a disk,
        // which is the difference between "we deleted it" and "it was never there".
        let scratch = match recipe.sealed_to.as_deref() {
            None => None,
            Some(_) => crate::disk::scratch_dir(),
        };

        let plain = match &scratch {
            Some(base) => {
                // A directory of this build's own: two builds in one process share a memory file
                // system, and a shared image name is a race that deletes somebody else's disk.
                let directory =
                    base.join(format!("dome-{}-{}", std::process::id(), next_scratch()));
                std::fs::create_dir_all(&directory)
                    .map_err(|error| format!("cannot use {}: {error}", directory.display()))?;

                let image = crate::disk::create(&directory, recipe.storage_mib)?;
                report.push_str(
                    "  scratch:   a memory file system (the plaintext is never on disk)\n",
                );
                image
            }
            None => crate::disk::create(&options.output, recipe.storage_mib)?,
        };

        // Sealed, if the recipe named a recipient. Sealing removes the plaintext image: a build that
        // leaves both behind has produced the thing it was meant to prevent.
        let path = match recipe.sealed_to.as_deref() {
            None => plain,
            Some(recipient) => {
                let recipient = resolve_named(recipient, &options.recipe)?;
                let sealed = options.output.join("disk.sealed");

                // The disk belongs to this chamber: bound to a measurement of the kernel and the
                // image being written, so a copy of it elsewhere opens only in the same chamber.
                let measurement = crate::measurement::of_files(
                    &options.output.join(FOUNDATION_KERNEL),
                    &options.output.join(FOUNDATION_INITRAMFS),
                )?;

                let summary = crate::disk::seal(&plain, &recipient, &sealed, Some(measurement))?;
                report.push_str(&format!(
                    "  chamber:   {} (the disk opens only here)\n",
                    crate::measurement::short(&measurement)
                ));

                std::fs::write(options.output.join("measurement"), measurement)
                    .map_err(|error| format!("cannot record the measurement: {error}"))?;
                report.push_str(&format!(
                    "  sealed:    {} (suite {})\n",
                    summary.0.display(),
                    summary.1
                ));

                if let Some(key) = recipe.disk_key.as_deref() {
                    let key = resolve_named(key, &options.recipe)?;
                    std::fs::write(
                        options.output.join("disk.key"),
                        key.to_string_lossy().as_bytes(),
                    )
                    .map_err(|error| format!("cannot record the key: {error}"))?;
                }

                sealed
            }
        };

        report.push_str(&format!(
            "  disk:      {} ({} MiB)\n",
            path.display(),
            recipe.storage_mib
        ));
    }

    report.push_str(&format!("  kernel:    {} bytes\n", kernel_bytes.len()));
    report.push_str(&format!("  initramfs: {} bytes\n", archive.len()));
    report.push_str(&format!("  init:      {}\n", init.display()));
    if let Some(bytes) = embedded_sentinel {
        report.push_str(&format!("  sentinel:  {SENTINEL} ({bytes} bytes)\n"));
    }
    report.push_str(&format!("  profile:   {}\n", recipe.kernel));
    report.push_str(&format!(
        "  total:     {} bytes\n",
        kernel_bytes.len() + archive.len()
    ));
    for note in plan.notes {
        report.push_str(&format!("  note: {note}\n"));
    }

    Ok(report)
}

/// The static fetcher shipped with the workspace, if it has been built.
pub fn default_fetcher() -> Option<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = workspace.join("target/x86_64-unknown-linux-musl/release/dome-fetch");
    path.is_file().then_some(path)
}

/// The static sentinel shipped with the workspace, if it has been built.
pub fn default_sentinel() -> Option<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = workspace.join("target/x86_64-unknown-linux-musl/release/dome-sentinel");
    path.is_file().then_some(path)
}

/// The static init shipped with the workspace, if it has been built.
/// The runtime libraries to embed, by name, following symlinks so the guest gets files rather
/// than links into a directory it does not have.
fn runtime_libraries() -> Result<Vec<(String, Vec<u8>)>, String> {
    let root = crate::userland::userland_root().join("lib");
    let Ok(entries) = fs::read_dir(&root) else {
        return Ok(Vec::new());
    };

    let mut libraries = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };

        // Symlinked names are how a loader finds a library ("libstdc++.so.6"), but the file behind
        // the name is what has to be in the image. Both are added: one as content, one as a link.
        let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
        let bytes = match fs::read(&resolved) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };

        let real_name = resolved
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("library")
            .to_owned();

        if !libraries
            .iter()
            .any(|(existing, _): &(String, Vec<u8>)| *existing == real_name)
        {
            libraries.push((real_name.clone(), bytes.clone()));
        }

        if name != real_name {
            libraries.push((name, bytes));
        }
    }

    Ok(libraries)
}

pub fn default_userland() -> Option<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = workspace.join("target/x86_64-unknown-linux-musl/release/dome-userland");
    path.is_file().then_some(path)
}

pub fn default_init() -> Option<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = workspace.join("target/x86_64-unknown-linux-musl/release/dome-init");

    path.is_file().then_some(path)
}

fn created_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_secs())
        .unwrap_or(0)
}
