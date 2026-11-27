//! The userlands an image can start from.
//!
//! A base is a compatibility choice, not a size one: the default foundation is smaller than every
//! distribution base measured here and installs a package manager and a toolchain on its own. What
//! a distribution base buys is its package ecosystem, and what it costs is written down beside it,
//! so choosing one is an informed decision rather than a shibboleth.

use dome_config::foundation_recipe::Base;

/// One entry in the catalogue.
pub struct Catalogue {
    /// The name a recipe writes.
    pub base: Base,
    /// What it weighs, as published.
    pub size: &'static str,
    /// Where the root filesystem comes from.
    pub source: &'static str,
    /// What choosing it buys.
    pub buys: &'static str,
}

/// Every base, with what it costs and what it buys.
pub const CATALOGUE: &[Catalogue] = &[
    Catalogue {
        base: Base::Default,
        size: "20.5 MiB (kernel 10.8 + initramfs 9.7)",
        source: "built here: kernel, static bash, Rust userland, musl runtime",
        buys: "the smallest surface; nothing inherited from a distribution",
    },
    Catalogue {
        base: Base::Alpine,
        size: "3.3 MiB archive (~9 MiB unpacked), plus the kernel",
        source: "alpine minirootfs, signed by Alpine",
        buys: "apk packages, musl-native, the smallest distribution base",
    },
    Catalogue {
        base: Base::Debian,
        size: "~30 MiB archive (~120 MiB unpacked), plus the kernel",
        source: "debian rootfs, signed by the archive",
        buys: "apt, glibc, the widest set of prebuilt binaries",
    },
    Catalogue {
        base: Base::Arch,
        size: "121.7 MiB archive (~700 MiB unpacked), plus the kernel",
        source: "archlinux bootstrap, signed by Arch",
        buys: "pacman and the AUR",
    },
];

/// The catalogue as a report.
pub fn report() -> String {
    let mut text = String::new();

    for entry in CATALOGUE {
        text.push_str(&format!(
            "{:<9} {}\n          buys:   {}\n          source: {}\n",
            entry.base.as_str(),
            entry.size,
            entry.buys,
            entry.source
        ));
    }

    text
}
