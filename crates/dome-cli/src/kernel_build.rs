//! Building a kernel the same way, every time.
//!
//! A kernel that differs because someone ran menuconfig in a terminal is a kernel nobody can
//! reproduce. This command is the whole procedure: fetch the source, apply the checked-in
//! fragment, build, install as a profile.
//!
//! It is deliberately boring. There are no options for the toolchain, because a kernel built with
//! a different compiler is a different kernel, and a build that silently picks up whatever is on
//! PATH is a build that cannot be repeated.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::kernel;

/// Tools a kernel build needs, and the package that provides each on Arch.
pub const REQUIRED_TOOLS: [(&str, &str); 6] = [
    ("make", "base-devel"),
    ("gcc", "base-devel"),
    ("bc", "bc"),
    ("flex", "flex"),
    ("bison", "bison"),
    ("pahole", "pahole"),
];

/// What to build.
#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// Kernel version, for example 7.3.6.
    pub version: String,
    /// The profile name to install under.
    pub profile: String,
    /// Parallel jobs; defaults to the machine's core count.
    pub jobs: Option<u32>,
    /// Where sources and tarballs live.
    pub cache: PathBuf,
    /// The configuration fragment, checked in beside the code.
    pub fragment: PathBuf,
    /// The architecture: x86_64 (the default) or arm64.
    pub arch: Arch,
    /// The configuration to start from, before the fragment is applied.
    ///
    /// defconfig is a general-purpose kernel for every machine of an architecture; allnoconfig is
    /// nothing at all, and then the fragment names what a chamber needs. The second is what a
    /// minimal profile means, but a fragment cannot turn things off that the dependencies of other
    /// options insist on, so the base decides how much there is to remove.
    pub base: String,
}

/// The architectures a kernel can be built for.
///
/// Named as a person says them, and mapped here to what Kbuild calls them, because Kbuild's names
/// are a detail of Kbuild.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Arm64,
}

impl Arch {
    /// The name Kbuild knows this architecture by.
    pub fn kbuild(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
        }
    }

    /// The name a person says.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
        }
    }

    /// Read a name, refusing what is not an architecture.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "x86_64" | "amd64" | "x86" => Ok(Self::X86_64),
            "arm64" | "aarch64" => Ok(Self::Arm64),
            other => Err(format!(
                "unknown architecture {other:?}: the architectures are x86_64 and arm64"
            )),
        }
    }

    /// Where Kbuild puts the finished kernel image.
    pub fn image_path(self) -> &'static str {
        match self {
            Self::X86_64 => "arch/x86/boot/bzImage",
            Self::Arm64 => "arch/arm64/boot/Image",
        }
    }

    /// The make target that builds it.
    pub fn target(self) -> &'static str {
        match self {
            Self::X86_64 => "bzImage",
            Self::Arm64 => "Image",
        }
    }

    /// The settings every invocation of make needs for this architecture.
    ///
    /// arm64 is built with clang and lld: a cross compiler is a download and a version to pin,
    /// while LLVM is one toolchain that already targets every architecture it was built with. The
    /// x86_64 build keeps gcc, because that is what built the kernel that boots today.
    pub fn settings(self) -> Vec<&'static str> {
        match self {
            Self::X86_64 => vec![],
            Self::Arm64 => vec!["ARCH=arm64", "LLVM=1"],
        }
    }
}

/// Where a version's tarball lives on kernel.org.
///
/// The directory is by major series (v7.x), which is why a version is not just a suffix.
pub fn tarball_url(version: &str) -> Result<String, String> {
    let mut parts = version.split('.');

    let major = parts.next().unwrap_or_default();
    if major.is_empty() || !major.chars().all(|character| character.is_ascii_digit()) {
        return Err(format!("{version:?} is not a kernel version"));
    }

    // A bare major ("7") names no release, and a trailing dot names no minor: both would be
    // fetched as a 404 that reads like a missing version rather than a bad input.
    if parts.next().is_none_or(str::is_empty) || version.ends_with('.') {
        return Err(format!("{version:?} is not a kernel version"));
    }

    Ok(format!(
        "https://cdn.kernel.org/pub/linux/kernel/v{major}.x/linux-{version}.tar.xz"
    ))
}

/// Which required tools are missing.
pub fn missing_tools() -> Vec<(&'static str, &'static str)> {
    REQUIRED_TOOLS
        .iter()
        .filter(|(tool, _)| !on_path(tool))
        .copied()
        .collect()
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths).find_map(|directory| {
                let candidate = directory.join(tool);
                candidate.is_file().then_some(())
            })
        })
        .is_some()
}

/// Build a kernel and install it as a profile.
pub fn build(options: &BuildOptions) -> Result<String, String> {
    let missing = missing_tools();
    if !missing.is_empty() {
        let list: Vec<String> = missing
            .iter()
            .map(|(tool, package)| format!("{tool} ({package})"))
            .collect();

        return Err(format!(
            "missing tools for a kernel build: {}. Install them with: pacman -S --needed {}",
            list.join(", "),
            missing
                .iter()
                .map(|(_, package)| *package)
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }

    std::fs::create_dir_all(&options.cache)
        .map_err(|error| format!("cannot create {}: {error}", options.cache.display()))?;

    let tarball = options
        .cache
        .join(format!("linux-{}.tar.xz", options.version));
    let source = options.cache.join(format!("linux-{}", options.version));

    if !source.is_dir() {
        if !tarball.is_file() {
            let url = tarball_url(&options.version)?;
            fetch(&url, &tarball)?;
        }

        let status = Command::new("tar")
            .args(["xf", tarball.to_str().unwrap_or_default()])
            .current_dir(&options.cache)
            .status()
            .map_err(|error| format!("cannot run tar: {error}"))?;

        if !status.success() {
            return Err(format!("tar failed for {}", tarball.display()));
        }
    }

    // Configure once. A second run continues an existing configuration, which is what makes the
    // build resumable: a kernel build is minutes long and may be interrupted.
    let config = source.join(".config");
    if !config.is_file() {
        let arch = options.arch;
        let mut configure = arch.settings();
        configure.push(&options.base);
        run(&source, &configure, &options.base)?;

        let fragment = std::fs::read_to_string(&options.fragment)
            .map_err(|error| format!("cannot read {}: {error}", options.fragment.display()))?;
        // Appending then olddefconfig is how Kbuild's own merge script does it: the file is
        // the input, and Kbuild resolves dependencies and drops what cannot be set.
        let mut existing = std::fs::read_to_string(&config)
            .map_err(|error| format!("cannot read the generated config: {error}"))?;
        existing.push('\n');
        existing.push_str(&fragment);
        std::fs::write(&config, existing)
            .map_err(|error| format!("cannot write the config: {error}"))?;

        let mut resolve = arch.settings();
        resolve.push("olddefconfig");
        run(&source, &resolve, "olddefconfig")?;
    }

    let jobs = options.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|count| count.get() as u32)
            .unwrap_or(1)
    });

    // KCFLAGS rather than patched Makefiles: GCC 16 defaults to C23 and this kernel predates it,
    // and WERROR=0 because a warning from a newer compiler is not a reason to refuse to build.
    let arch = options.arch;
    let jobs_text = jobs.to_string();

    let mut compile = arch.settings();
    compile.extend(["-j", &jobs_text, "WERROR=0"]);

    // GCC 16 defaults to C23 and this kernel predates it; clang is told the same where it matters.
    if arch == Arch::X86_64 {
        compile.push("KCFLAGS=-std=gnu11");
    }

    compile.push(arch.target());
    run(&source, &compile, &format!("make {}", arch.target()))?;

    let image = source.join(arch.image_path());
    let size = std::fs::metadata(&image)
        .map_err(|error| format!("no kernel image at {}: {error}", image.display()))?
        .len();

    let report = kernel::import(&kernel::kernel_root(), &options.profile, &image)?;

    Ok(format!(
        "built Linux {version}\n  source: {source}\n  image:  {size} bytes\n{report}",
        version = options.version,
        source = source.display(),
        size = size,
        report = report
    ))
}

pub(crate) fn fetch(url: &str, destination: &Path) -> Result<(), String> {
    let status = Command::new("curl")
        .args([
            "-fSL",
            "--retry",
            "3",
            "-o",
            destination.to_str().unwrap_or_default(),
            url,
        ])
        .status()
        .map_err(|error| format!("cannot run curl: {error}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("cannot fetch {url}"))
    }
}

fn run(directory: &Path, arguments: &[&str], what: &str) -> Result<(), String> {
    let status = Command::new("make")
        .args(arguments)
        .current_dir(directory)
        .status()
        .map_err(|error| format!("cannot run {what}: {error}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed"))
    }
}
