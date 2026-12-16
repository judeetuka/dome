//! Foundation recipes: what an image contains, and what that costs.
//!
//! There is no base image. A foundation is the **dependency closure of what the recipe names**,
//! and a recipe that names nothing produces a kernel plus an init and nothing else.
//!
//! The recipe is sectioned rather than one list, because the sections answer different
//! questions: what the release keeps, what only the build needs, and what the interactive shell
//! is. Each package may be pinned.
//!
//! Static linking is the default and is not a style preference. Any dynamically linked binary
//! needs a C library and the dynamic loader: glibc measured 50.7 MiB on an Arch host, and the
//! kernel's own list of init failures includes missing library dependencies. Turning it off is
//! supported, and does the bookkeeping rather than leaving it to be discovered.

use crate::ConfigError;
use std::path::{Path, PathBuf};

/// Which package manager fetches a package.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PackageSource {
    /// Whatever the recipe's builder uses.
    #[default]
    Default,
    /// apk.
    Apk,
    /// pacman, official repositories.
    Pacman,
    /// yay, the AUR through pacman's interface.
    Yay,
    /// mise, which installs self-contained toolchains with no root and no distribution.
    Mise,
    /// One of mise's backends: cargo, npm, pipx, go, github, gitlab, aqua, http.
    ///
    /// These are still mise packages. Naming the backend is how a user says *where* the tool
    /// comes from, exactly as they would in a mise.toml, and the image still needs mise to
    /// install it.
    MiseBackend(String),
}

/// The backends mise can install from.
pub const MISE_BACKENDS: [&str; 8] = [
    "cargo", "npm", "pipx", "go", "github", "gitlab", "aqua", "http",
];

impl PackageSource {
    /// Whether this package is installed by mise.
    pub fn is_mise(&self) -> bool {
        matches!(self, Self::Default | Self::Mise | Self::MiseBackend(_))
    }
}

impl PackageSource {
    /// Parse a prefix.
    ///
    /// The managers Dome drives itself are named explicitly. Anything else that looks like a
    /// word is a mise backend, because mise owns that vocabulary and adds to it: a whitelist here
    /// would quietly turn a new backend into part of a package name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "" => Some(Self::Default),
            "apk" => Some(Self::Apk),
            "pacman" => Some(Self::Pacman),
            "yay" | "aur" => Some(Self::Yay),
            "mise" => Some(Self::Mise),
            other
                if !other.is_empty()
                    && other
                        .chars()
                        .all(|character| character.is_ascii_alphanumeric() || character == '-') =>
            {
                Some(Self::MiseBackend(other.to_owned()))
            }
            _ => None,
        }
    }

    /// The prefix as written.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Default => "",
            Self::Apk => "apk",
            Self::Pacman => "pacman",
            Self::Yay => "yay",
            Self::Mise => "mise",
            Self::MiseBackend(backend) => backend,
        }
    }
}

/// A package manager an image needs.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Manager {
    /// mise, which installs self-contained tool directories.
    Mise,
    /// apk.
    Apk,
    /// pacman.
    Pacman,
    /// yay, for the AUR.
    Yay,
}

impl Manager {
    /// The name a user writes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mise => "mise",
            Self::Apk => "apk",
            Self::Pacman => "pacman",
            Self::Yay => "yay",
        }
    }

    /// Where the chamber fetches it from, when it has to fetch it at all.
    ///
    /// mise publishes a single install entry point; the others come from their distributions.
    pub fn bootstrap_url(self) -> Option<&'static str> {
        match self {
            Self::Mise => Some("https://mise.run"),
            _ => None,
        }
    }

    /// The release this manager can be installed from, without running a script.
    ///
    /// A script is code from the network that assumes a userland a foundation does not have. A
    /// release archive is data: resolve the version, check the digest, unpack it. mise is a single
    /// static binary, so it is the one manager that can be installed from nothing.
    pub fn release_api(self) -> Option<&'static str> {
        match self {
            Self::Mise => Some("https://api.github.com/repos/jdx/mise/releases/latest"),
            _ => None,
        }
    }
}

/// A package, optionally pinned and optionally sourced from a named manager.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageSpec {
    /// Which package manager fetches it.
    pub source: PackageSource,
    /// Tool options, passed through as written: components, targets, asset_pattern, npm_args.
    ///
    /// These are mise's own vocabulary, and copying them verbatim is deliberate. Inventing a
    /// Dome dialect for them would mean every user translating their mise.toml twice.
    pub options: std::collections::BTreeMap<String, toml::Value>,
    /// Package name.
    pub name: String,
    /// Version to pin to, if any.
    pub version: Option<String>,
}

impl PackageSpec {
    /// An unpinned package with no manager override, for packages the recipe adds itself.
    pub fn named(name: &str) -> Self {
        Self {
            source: PackageSource::Default,
            options: std::collections::BTreeMap::new(),
            name: name.to_owned(),
            version: None,
        }
    }

    /// Build a package from a mise-style entry: a version string, or a table of options.
    ///
    /// `"npm:prettier" = "latest"` and `rust = { version = "stable", components = ["clippy"] }`
    /// are both valid, because both are valid in a mise.toml.
    pub fn from_entry(spec: &str, entry: Option<&toml::Value>) -> Result<Self, ConfigError> {
        let mut package = Self::parse(spec)?;

        match entry {
            None => {}
            Some(toml::Value::String(version)) => {
                if version != "latest" {
                    package.version = Some(version.clone());
                }
            }
            Some(toml::Value::Table(table)) => {
                for (key, value) in table {
                    if key == "version" {
                        if let Some(version) = value.as_str()
                            && version != "latest"
                        {
                            package.version = Some(version.to_owned());
                        }
                        continue;
                    }
                    package.options.insert(key.clone(), value.clone());
                }
            }
            Some(other) => {
                return Err(ConfigError::InvalidValue {
                    field: "packages",
                    reason: format!(
                        "{spec:?} has a {other:?} entry; expected a version or a table"
                    ),
                });
            }
        }

        Ok(package)
    }

    /// The package manager that installs this package.
    pub fn manager(&self) -> Manager {
        match &self.source {
            PackageSource::Default | PackageSource::Mise | PackageSource::MiseBackend(_) => {
                Manager::Mise
            }
            PackageSource::Apk => Manager::Apk,
            PackageSource::Pacman => Manager::Pacman,
            PackageSource::Yay => Manager::Yay,
        }
    }

    /// Parse "name", "name@version", or "manager:name@version".
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "packages",
                reason: "contains an empty name".to_owned(),
            });
        }

        // A prefix names the manager. Without one, the recipe's builder decides.
        let (source, body) = match trimmed.split_once(':') {
            Some((prefix, rest)) if PackageSource::parse(prefix).is_some() => {
                (PackageSource::parse(prefix).expect("checked"), rest.trim())
            }
            _ => (PackageSource::Default, trimmed),
        };

        if body.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "packages",
                reason: format!("package {trimmed:?} names a manager but no package"),
            });
        }

        // A leading @ is a scope ("@openai/codex"), not a version separator, so the version is
        // taken from the last @ that is not the first character.
        let separator = body
            .char_indices()
            .filter(|(index, character)| *character == '@' && *index > 0)
            .map(|(index, _)| index)
            .next_back();

        let (name, version) = match separator.map(|index| body.split_at(index)) {
            Some((name, version)) => {
                let version = version.trim_start_matches('@');
                if version.trim().is_empty() {
                    return Err(ConfigError::InvalidValue {
                        field: "packages",
                        reason: format!("package {name:?} pins an empty version"),
                    });
                }
                (name.trim(), Some(version.trim().to_owned()))
            }
            // The body, not the original: the manager prefix was already stripped.
            None => (body, None),
        };

        if name.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "packages",
                reason: "contains an empty name".to_owned(),
            });
        }

        Ok(Self {
            source,
            options: std::collections::BTreeMap::new(),
            name: name.to_owned(),
            version,
        })
    }

    /// How it is written in a plan or a report.
    pub fn label(&self) -> String {
        let prefix = match &self.source {
            PackageSource::Default => String::new(),
            other => format!("{}:", other.as_str()),
        };

        match &self.version {
            Some(version) => format!("{prefix}{}@{version}", self.name),
            None => format!("{prefix}{}", self.name),
        }
    }
}

/// One section of packages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Packages {
    /// The packages in this section.
    pub packages: Vec<PackageSpec>,
}

impl Packages {
    /// Parse a list of package strings.
    pub fn parse(values: &[String]) -> Result<Self, ConfigError> {
        let mut packages = Vec::with_capacity(values.len());
        for value in values {
            packages.push(PackageSpec::parse(value)?);
        }
        Ok(Self { packages })
    }

    /// Labels, for reports.
    pub fn labels(&self) -> Vec<String> {
        self.packages
            .iter()
            .map(|package| package.label())
            .collect()
    }

    /// Whether a package of this name is present, pinned or not.
    pub fn contains(&self, name: &str) -> bool {
        self.packages.iter().any(|package| package.name == name)
    }
}

/// What runs as PID 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitChoice {
    /// No separate init: the kernel's init= names the workload binary directly.
    None,
    /// Dome's own minimal init.
    Sentinel,
    /// BusyBox's init applet.
    BusyBox,
    /// A full service manager, chosen by the user.
    ServiceManager(ServiceManager),
    /// Any binary at this path inside the image.
    Path(String),
}

/// The service managers a recipe may ask for.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ServiceManager {
    /// systemd.
    Systemd,
    /// OpenRC.
    OpenRc,
    /// runit.
    Runit,
    /// s6.
    S6,
    /// dinit.
    Dinit,
}

impl ServiceManager {
    /// Stable name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::OpenRc => "openrc",
            Self::Runit => "runit",
            Self::S6 => "s6",
            Self::Dinit => "dinit",
        }
    }

    /// Parse a name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "systemd" => Self::Systemd,
            "openrc" => Self::OpenRc,
            "runit" => Self::Runit,
            "s6" => Self::S6,
            "dinit" => Self::Dinit,
            _ => return None,
        })
    }

    /// Measured installed size in MiB, where it was measured.
    pub fn measured_mib(self) -> Option<u64> {
        match self {
            Self::Systemd => Some(41),
            _ => None,
        }
    }

    /// Packages this manager drags in.
    pub fn extra_packages(self) -> &'static [&'static str] {
        match self {
            Self::Systemd => &["systemd-libs", "dbus"],
            _ => &[],
        }
    }
}

impl InitChoice {
    /// Parse the init field.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let trimmed = value.trim();

        if let Some(path) = trimmed.strip_prefix("path:") {
            if path.is_empty() || !path.starts_with('/') {
                return Err(ConfigError::InvalidValue {
                    field: "init",
                    reason: format!("path {path:?} must be absolute"),
                });
            }
            return Ok(Self::Path(path.to_owned()));
        }

        Ok(match trimmed {
            "none" => Self::None,
            "sentinel" => Self::Sentinel,
            "busybox" => Self::BusyBox,
            other => match ServiceManager::parse(other) {
                Some(manager) => Self::ServiceManager(manager),
                None => {
                    return Err(ConfigError::Unknown {
                        kind: "init",
                        value: other.to_owned(),
                    });
                }
            },
        })
    }

    /// A short name for reports.
    pub fn as_str(&self) -> &str {
        match self {
            Self::None => "none",
            Self::Sentinel => "sentinel",
            Self::BusyBox => "busybox",
            Self::ServiceManager(manager) => manager.as_str(),
            Self::Path(path) => path,
        }
    }
}

/// Whether the image carries a package manager.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PackageManager {
    /// None: the builder fetches packages and writes them in.
    None,
    /// apk.
    Apk,
    /// pacman.
    Pacman,
}

impl PackageManager {
    /// Parse a name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.trim() {
            "" | "none" => Self::None,
            "apk" => Self::Apk,
            "pacman" => Self::Pacman,
            _ => return None,
        })
    }

    /// The package this puts in the image.
    pub fn package(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Apk => Some("apk-tools"),
            Self::Pacman => Some("pacman"),
        }
    }
}

/// The C library when linking dynamically.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CcLibrary {
    /// glibc.
    Glibc,
    /// musl.
    Musl,
}

impl CcLibrary {
    /// Parse a name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.trim() {
            "" | "glibc" => Self::Glibc,
            "musl" => Self::Musl,
            _ => return None,
        })
    }

    /// The package that provides it.
    pub fn package(self) -> &'static str {
        match self {
            Self::Glibc => "glibc",
            Self::Musl => "musl",
        }
    }
}

/// Who the chamber runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserSpec {
    /// Root, which is the default and the smallest image.
    Root,
    /// A user copied from the host: same name, uid and gid.
    ///
    /// This is what makes a chamber feel like the host on Linux, and what lets Windows and
    /// macOS behave the same way: the engine maps the host identity to a numeric uid inside,
    /// so a bind-mounted project keeps its ownership instead of turning into root-owned files.
    Host,
    /// A user the recipe describes explicitly.
    Custom {
        /// Login name.
        name: String,
        /// Numeric uid.
        uid: u32,
        /// Numeric gid.
        gid: Option<u32>,
        /// Home directory, absolute.
        home: Option<String>,
    },
}

/// Where the project appears inside the chamber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// Absolute path inside the image.
    pub path: String,
    /// Optional host path to show there, which is a share and subject to its rules.
    pub host: Option<String>,
}

/// What a foundation should contain.
#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    /// Foundation name.
    pub name: String,
    /// Disk to give the chamber, in MiB. Zero means the root lives in RAM and nothing survives.
    pub storage_mib: u64,
    /// The key a sealed disk is sealed to, as the recipe wrote it.
    pub sealed_to: Option<String>,
    /// The key that opens a sealed disk, as the recipe wrote it.
    pub disk_key: Option<String>,
    /// Which userland the image starts from.
    pub base: Base,
    /// Target architecture.
    pub arch: String,
    /// Kernel profile. Dome builds its own; no distribution kernel package is involved.
    pub kernel: String,
    /// What runs as PID 1.
    pub init: InitChoice,
    /// The workload, if the image exists to run one.
    pub workload: Option<String>,
    /// Whether the binaries are static.
    pub static_linking: bool,
    /// Which C library the image needs when it is not static.
    pub libc: CcLibrary,
    /// Whether the image carries a package manager.
    pub package_manager: PackageManager,
    /// Packages the release keeps.
    pub runtime: Packages,
    /// Packages used only while building.
    pub build: Packages,
    /// Files the build produced that belong in the release.
    pub artifacts: Vec<String>,
    /// The interactive shell, if the image has one.
    pub shell: Option<Shell>,
    /// The host directory shown inside the chamber, if the recipe asks for one.
    pub share: Option<Share>,
    /// Who the chamber runs as.
    pub user: UserSpec,
    /// Where the project lives inside the chamber.
    pub workspace: Option<Workspace>,
}

/// The shell an image offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Shell {
    /// Which shell starts by default.
    pub default: String,
    /// Shells to install.
    pub packages: Packages,
}

impl Recipe {
    /// A recipe that names nothing.
    pub fn bare(name: &str, arch: &str) -> Self {
        Self {
            name: name.to_owned(),
            storage_mib: 0,
            sealed_to: None,
            disk_key: None,
            base: Base::Default,
            arch: arch.to_owned(),
            kernel: "dome-minimal".to_owned(),
            init: InitChoice::Sentinel,
            workload: None,
            static_linking: true,
            libc: CcLibrary::Glibc,
            package_manager: PackageManager::None,
            runtime: Packages::default(),
            build: Packages::default(),
            artifacts: Vec::new(),
            shell: None,
            share: None,
            user: UserSpec::Host,
            workspace: None,
        }
    }

    /// Parse a recipe from TOML.
    pub fn from_toml(input: &str) -> Result<Self, ConfigError> {
        #[derive(serde::Deserialize)]
        struct File {
            foundation: FoundationTable,
            #[serde(default)]
            runtime: PackageTable,
            #[serde(default)]
            build: BuildTable,
            shell: Option<ShellTable>,
            share: Option<ShareTable>,
            user: Option<UserTable>,
            workspace: Option<WorkspaceTable>,
        }

        fn default_base() -> String {
            Base::Default.as_str().to_owned()
        }

        #[derive(serde::Deserialize)]
        struct FoundationTable {
            name: String,
            /// Disk to give the chamber, in MiB. Zero means no disk: a root in RAM only.
            #[serde(default)]
            storage_mib: u64,
            /// Seal the disk to this key file, so the image on the host is not a readable disk.
            #[serde(default)]
            sealed_to: Option<String>,
            /// The key that opens it. Named here because a chamber cannot run without one, and a
            /// build that sealed a disk nobody can open has produced an expensive brick.
            #[serde(default)]
            key: Option<String>,
            /// Which userland the image starts from. "default" is the one described in
            /// docs/foundations.md: a kernel, a shell, a Rust userland and a runtime, and nothing
            /// from a distribution.
            #[serde(default = "default_base")]
            base: String,
            #[serde(default = "default_arch")]
            arch: String,
            #[serde(default = "default_kernel")]
            kernel: String,
            #[serde(default = "default_init")]
            init: String,
            #[serde(default = "default_static")]
            static_linking: bool,
            #[serde(default)]
            libc: String,
            workload: Option<String>,
            #[serde(default)]
            package_manager: String,
            /// Shorthand for the runtime section.
            #[serde(default)]
            packages: Vec<String>,
        }

        #[derive(serde::Deserialize, Default)]
        struct PackageTable {
            /// Shorthand: a list of specs.
            #[serde(default)]
            packages: Vec<String>,
            /// mise-style tools: a spec as the key, a version or a table of options as the value.
            #[serde(default)]
            tools: std::collections::BTreeMap<String, toml::Value>,
        }

        #[derive(serde::Deserialize, Default)]
        struct BuildTable {
            #[serde(default)]
            packages: Vec<String>,
            #[serde(default)]
            tools: std::collections::BTreeMap<String, toml::Value>,
            #[serde(default)]
            artifacts: Vec<String>,
        }

        #[derive(serde::Deserialize)]
        struct ShareTable {
            /// The directory on the host: ".", "~/work", or an absolute path.
            path: String,
            /// Where it appears inside the chamber.
            at: Option<String>,
            /// "read-only" or "read-write" (the default).
            #[serde(default)]
            mode: Option<String>,
        }

        #[derive(serde::Deserialize)]
        struct UserTable {
            #[serde(default = "default_mode")]
            mode: String,
            #[serde(default)]
            name: String,
            uid: Option<u32>,
            gid: Option<u32>,
            home: Option<String>,
        }

        #[derive(serde::Deserialize)]
        struct WorkspaceTable {
            path: String,
            host: Option<String>,
        }

        fn default_mode() -> String {
            // The host's user, because a chamber is the host inside a cage: files keep the owner a
            // project expects instead of becoming root-owned. "root" stays available explicitly for
            // an image that installs packages and is then discarded.
            "host".to_owned()
        }

        #[derive(serde::Deserialize)]
        struct ShellTable {
            default: String,
            #[serde(default)]
            packages: Vec<String>,
        }

        fn default_arch() -> String {
            "x86_64".to_owned()
        }
        fn default_kernel() -> String {
            "dome-minimal".to_owned()
        }
        fn default_init() -> String {
            "sentinel".to_owned()
        }
        fn default_static() -> bool {
            true
        }

        let file: File =
            toml::from_str(input).map_err(|error| ConfigError::Parse(error.to_string()))?;

        let mut runtime = Packages::parse(&file.runtime.packages)?;
        // The shorthand merges into the runtime section rather than being a separate thing.
        runtime
            .packages
            .extend(Packages::parse(&file.foundation.packages)?.packages);
        for (spec, entry) in &file.runtime.tools {
            runtime
                .packages
                .push(PackageSpec::from_entry(spec, Some(entry))?);
        }

        let Some(base) = Base::parse(&file.foundation.base) else {
            return Err(ConfigError::Unknown {
                kind: "base",
                value: file.foundation.base,
            });
        };

        let recipe = Self {
            name: file.foundation.name,
            storage_mib: file.foundation.storage_mib,
            sealed_to: file.foundation.sealed_to,
            disk_key: file.foundation.key,
            base,
            arch: file.foundation.arch,
            kernel: file.foundation.kernel,
            init: InitChoice::parse(&file.foundation.init)?,
            workload: file.foundation.workload,
            static_linking: file.foundation.static_linking,
            libc: CcLibrary::parse(&file.foundation.libc).ok_or_else(|| ConfigError::Unknown {
                kind: "C library",
                value: file.foundation.libc.clone(),
            })?,
            package_manager: PackageManager::parse(&file.foundation.package_manager).ok_or_else(
                || ConfigError::Unknown {
                    kind: "package manager",
                    value: file.foundation.package_manager.clone(),
                },
            )?,
            runtime,
            build: {
                let mut build = Packages::parse(&file.build.packages)?;
                for (spec, entry) in &file.build.tools {
                    build
                        .packages
                        .push(PackageSpec::from_entry(spec, Some(entry))?);
                }
                build
            },
            artifacts: file.build.artifacts,
            share: match file.share {
                None => None,
                Some(share) => Some(
                    Share::checked_with_mode(&share.path, share.at.as_deref(), share.mode.as_deref())
                        .map_err(
                        |error| ConfigError::InvalidValue {
                            field: "share",
                            reason: error,
                        },
                    )?,
                ),
            },
            user: match file.user {
                None => UserSpec::Host,
                Some(user) => match user.mode.as_str() {
                    "none" | "root" => UserSpec::Root,
                    "host" => UserSpec::Host,
                    "custom" => UserSpec::Custom {
                        name: if user.name.is_empty() {
                            "dev".to_owned()
                        } else {
                            user.name
                        },
                        uid: user.uid.unwrap_or(1000),
                        gid: user.gid,
                        home: user.home,
                    },
                    other => {
                        return Err(ConfigError::Unknown {
                            kind: "user mode",
                            value: other.to_owned(),
                        });
                    }
                },
            },
            workspace: file.workspace.map(|workspace| Workspace {
                path: workspace.path,
                host: workspace.host,
            }),
            shell: match file.shell {
                Some(shell) => Some(Shell {
                    default: shell.default,
                    packages: Packages::parse(&shell.packages)?,
                }),
                None => None,
            },
        };

        recipe.validate()?;
        Ok(recipe)
    }

    /// Check the recipe can produce a bootable image.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.name.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "foundation.name",
                reason: "must not be empty".to_owned(),
            });
        }

        if !matches!(self.arch.as_str(), "x86_64" | "aarch64") {
            return Err(ConfigError::Unknown {
                kind: "architecture",
                value: self.arch.clone(),
            });
        }

        if self.kernel.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "foundation.kernel",
                reason: "must name a kernel profile".to_owned(),
            });
        }

        for section in [&self.runtime, &self.build] {
            for (index, package) in section.packages.iter().enumerate() {
                if section.packages[..index]
                    .iter()
                    .any(|earlier| earlier.name == package.name)
                {
                    return Err(ConfigError::InvalidValue {
                        field: "packages",
                        reason: format!("package {:?} is listed twice", package.name),
                    });
                }
            }
        }

        // A package in both stages is a manifest mistake: nobody could tell which copy the
        // image ended up with.
        for package in &self.build.packages {
            if self.runtime.contains(&package.name) {
                return Err(ConfigError::InvalidValue {
                    field: "build.packages",
                    reason: format!(
                        "package {:?} is listed as both a runtime and a build package",
                        package.name
                    ),
                });
            }
        }

        for artifact in &self.artifacts {
            if !artifact.starts_with('/') {
                return Err(ConfigError::InvalidValue {
                    field: "build.artifacts",
                    reason: format!("artifact {artifact:?} must be an absolute path"),
                });
            }
        }

        if let Some(shell) = &self.shell {
            // A shell is resolved from a profile, the same way a kernel is: the name is a profile
            // the builder looks up, and the package list is what the chamber would install for a
            // shell it does not already carry. Requiring the profile to appear in that list was a
            // rule from the days when a shell could only arrive as a package.
            if shell.default.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    field: "shell.default",
                    reason: "a shell needs a name".to_owned(),
                });
            }
        }

        if let UserSpec::Custom { home, .. } = &self.user
            && let Some(home) = home
            && !home.starts_with('/')
        {
            return Err(ConfigError::InvalidValue {
                field: "user.home",
                reason: "must be an absolute path".to_owned(),
            });
        }

        if let Some(workspace) = &self.workspace
            && !workspace.path.starts_with('/')
        {
            return Err(ConfigError::InvalidValue {
                field: "workspace.path",
                reason: "must be an absolute path inside the image".to_owned(),
            });
        }

        if self.init == InitChoice::None && self.workload.is_none() {
            return Err(ConfigError::MissingField(
                "foundation.workload (required when init = none)",
            ));
        }

        Ok(())
    }

    /// The package managers this recipe needs, derived from its packages.
    ///
    /// A user never names them. `mise:node`, `cargo:ast-grep` and `npm:prettier` all need mise;
    /// `pacman:docker` needs pacman. Asking a user to declare that a second time is asking them
    /// to repeat what their package list already said.
    pub fn managers(&self) -> Vec<Manager> {
        let mut managers: Vec<Manager> = self
            .runtime
            .packages
            .iter()
            .chain(self.build.packages.iter())
            .map(|package| package.manager())
            .collect();

        managers.sort();
        managers.dedup();
        managers
    }

    /// What the image will contain, and what it will cost.
    pub fn plan(&self) -> Plan {
        let mut runtime: Vec<PackageSpec> = self.runtime.packages.clone();
        let mut notes = vec![format!(
            "kernel {} built by Dome, not a distribution package",
            self.kernel
        )];

        // Dynamic linking is not a flag that only affects the build: it decides whether the
        // release needs a C library at all. Adding it here means nobody has to remember.
        if !self.static_linking {
            let libc = self.libc.package();
            if !runtime.iter().any(|package| package.name == libc) {
                runtime.push(PackageSpec::named(libc));
            }
            notes.push(format!(
                "dynamic linking: {libc} is added to the release; glibc measured 50.7 MiB on this host"
            ));
        }

        // The interactive shell is part of the release by definition.
        if let Some(shell) = &self.shell {
            for package in &shell.packages.packages {
                if !runtime.iter().any(|existing| existing.name == package.name) {
                    runtime.push(package.clone());
                }
            }
            notes.push(format!("default shell: {}", shell.default));
        }

        if let InitChoice::ServiceManager(manager) = self.init {
            for extra in manager.extra_packages() {
                if !runtime.iter().any(|package| package.name == *extra) {
                    runtime.push(PackageSpec::named(extra));
                }
            }
            if let Some(mib) = manager.measured_mib() {
                notes.push(format!(
                    "{} was measured at {mib} MiB installed on this host",
                    manager.as_str()
                ));
            }
        }

        // The package managers are not configured; they are implied by what the packages are.
        // Naming a mise backend is enough to say the image needs mise.
        let managers = self.managers();
        if !managers.is_empty() {
            let names: Vec<&str> = managers.iter().map(|manager| manager.as_str()).collect();
            notes.push(format!(
                "the chamber installs its own packages with {}",
                names.join(", ")
            ));
        }

        if let Some(package) = self.package_manager.package() {
            if !runtime.iter().any(|existing| existing.name == package) {
                runtime.push(PackageSpec::named(package));
            }
            notes.push(format!(
                "the image carries {package} and can install at runtime"
            ));
        } else if managers.is_empty() {
            notes.push("no package manager in the image, and none needed".to_owned());
        }

        if !self.build.packages.is_empty() {
            notes.push(format!(
                "{} build package(s) are used in a separate stage and never reach the release",
                self.build.packages.len()
            ));
        }

        if !self.artifacts.is_empty() {
            notes.push(format!(
                "{} artifact(s) are copied from the build into the release",
                self.artifacts.len()
            ));
        }

        match &self.user {
            UserSpec::Root => {}
            UserSpec::Host => {
                notes.push(
                    "runs as the host user: uid and gid are mapped, so shared files keep ownership"
                        .to_owned(),
                );
            }
            UserSpec::Custom { name, uid, .. } => {
                notes.push(format!("runs as {name} (uid {uid})"));
            }
        }

        if let Some(workspace) = &self.workspace {
            match &workspace.host {
                Some(host) => notes.push(format!(
                    "workspace {} is mapped from {host}",
                    workspace.path
                )),
                None => notes.push(format!("workspace at {}", workspace.path)),
            }
        }

        let pinned = runtime
            .iter()
            .filter(|package| package.version.is_some())
            .count();
        if pinned > 0 {
            notes.push(format!("{pinned} package(s) are pinned to a version"));
        }

        Plan {
            kernel_cmdline: self.kernel_cmdline(),
            runtime_packages: runtime.iter().map(|package| package.label()).collect(),
            runtime_specs: runtime.clone(),
            build_packages: self.build.labels(),
            artifacts: self.artifacts.clone(),
            notes,
            rootfs_is_empty: runtime.is_empty() && self.artifacts.is_empty(),
            image_has_package_manager: self.package_manager.package().is_some(),
            packages_dropped_after_build: self
                .build
                .packages
                .iter()
                .map(|package| package.label())
                .collect(),
        }
    }

    /// The kernel command line that makes this init run.
    pub fn kernel_cmdline(&self) -> String {
        match &self.init {
            InitChoice::None => match &self.workload {
                Some(workload) => format!("init={workload}"),
                None => "init=/bin/sh".to_owned(),
            },
            InitChoice::Path(path) => format!("init={path}"),
            other => format!("init=/sbin/{}", other.as_str()),
        }
    }
}

/// Which userland an image starts from.
///
/// "default" is the foundation this project builds: a kernel of our own, a shell, a Rust userland
/// and a runtime, and nothing inherited from a distribution. The others exist for the projects that
/// need a distribution's package ecosystem, and they are chosen explicitly because they are larger
/// and carry a surface the default does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// Our own foundation: kernel, shell, userland, runtime.
    Default,
    /// A small distribution base, for Alpine packages.
    Alpine,
    /// A distribution base, for apt and Debian packages.
    Debian,
    /// A distribution base, for pacman and the AUR.
    Arch,
}

impl Base {
    /// The name a recipe writes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Alpine => "alpine",
            Self::Debian => "debian",
            Self::Arch => "arch",
        }
    }

    /// Parse a name, refusing anything that is not one of these.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "default" | "" => Some(Self::Default),
            "alpine" => Some(Self::Alpine),
            "debian" | "ubuntu" => Some(Self::Debian),
            "arch" => Some(Self::Arch),
            _ => None,
        }
    }
}

/// A directory of the host, shown inside a chamber.
///
/// This is the one place a chamber can see the host's files, so it is declared rather than assumed:
/// a recipe that names none has none. The path is written the way a person writes it - ".", "~/work",
/// "../shared" - and is resolved once, at build time, against the recipe's own directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// The directory on the host, as the recipe wrote it.
    pub path: String,
    /// Where it appears inside the chamber.
    pub at: String,
    /// Whether the chamber may write through the share: "read-only" (the default) or
    /// "read-write" (an explicit opt-in).
    pub mode: String,
}

impl Share {
    /// Where a share appears when a recipe does not say.
    pub const DEFAULT_AT: &'static str = "/work";

    /// Whether this share refuses writes.
    pub fn read_only(&self) -> bool {
        self.mode == "read-only"
    }

    /// Check what a recipe wrote, without touching the file system.
    pub fn checked(path: &str, at: Option<&str>) -> Result<Self, String> {
        Self::checked_with_mode(path, at, None)
    }

    /// Check what a recipe wrote, with the optional mode.
    pub fn checked_with_mode(path: &str, at: Option<&str>, mode: Option<&str>) -> Result<Self, String> {
        if path.trim().is_empty() {
            return Err("a share needs a directory".to_owned());
        }

        if at.is_some_and(|at| !at.starts_with('/')) {
            return Err(
                "the mount point inside the chamber must be absolute, like /work".to_owned(),
            );
        }

        let mode = match mode.unwrap_or("read-only") {
            "read-only" | "read-write" => mode.unwrap_or("read-only"),
            other => {
                return Err(format!(
                    "a share mode is read-only or read-write, and this is {other:?}"
                ));
            }
        };

        Ok(Self {
            path: path.to_owned(),
            at: at.unwrap_or(Self::DEFAULT_AT).to_owned(),
            mode: mode.to_owned(),
        })
    }

    /// The directory this share names, resolved against the recipe that wrote it.
    ///
    /// A relative path is relative to the recipe, never to the working directory: the same recipe has
    /// to mean the same directory wherever it is run from. "~" is the user's home, because that is
    /// what it means everywhere else.
    pub fn directory(&self, recipe: &Path) -> Result<PathBuf, String> {
        let base = recipe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let expanded = if let Some(rest) = self.path.strip_prefix("~/") {
            let home = std::env::var("HOME")
                .map_err(|_| "cannot expand ~ because HOME is not set".to_owned())?;
            PathBuf::from(home).join(rest)
        } else if self.path == "~" {
            PathBuf::from(
                std::env::var("HOME")
                    .map_err(|_| "cannot expand ~ because HOME is not set".to_owned())?,
            )
        } else {
            PathBuf::from(&self.path)
        };

        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            base.join(expanded)
        };

        let resolved = candidate.canonicalize().map_err(|error| {
            format!(
                "cannot find the shared directory {}: {error}",
                candidate.display()
            )
        })?;

        if !resolved.is_dir() {
            return Err(format!("{} is not a directory", resolved.display()));
        }

        Ok(resolved)
    }
}

/// The resolved shape of an image.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Kernel command line.
    pub kernel_cmdline: String,
    /// Packages the release keeps.
    pub runtime_packages: Vec<String>,
    /// The same packages with their options, which is what a manager needs to see.
    pub runtime_specs: Vec<PackageSpec>,
    /// Packages used only while building.
    pub build_packages: Vec<String>,
    /// Files copied from the build into the release.
    pub artifacts: Vec<String>,
    /// What the operator should know.
    pub notes: Vec<String>,
    /// Whether the root filesystem holds nothing but the init.
    pub rootfs_is_empty: bool,
    /// Whether the release can install packages at runtime.
    pub image_has_package_manager: bool,
    /// What the build stage installs and the release therefore never contains.
    pub packages_dropped_after_build: Vec<String>,
}
