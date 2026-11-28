//! The identity a chamber runs as, resolved from the host.
//!
//! A chamber is not a separate machine with its own accounts: it is the host's user, inside a
//! cage. Files a project writes keep their owner instead of becoming root-owned, which is the whole
//! reason this exists. The identity is resolved at build time, because that is where the host is.

use std::path::PathBuf;

/// The identity a chamber runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Login name, which is also the home directory's name.
    pub name: String,
    /// Numeric user id.
    pub uid: u32,
    /// Numeric group id.
    pub gid: u32,
    /// Home directory inside the chamber.
    pub home: String,
}

impl Identity {
    /// The identity of the process building an image: the host user.
    pub fn of_this_process() -> Self {
        // Read from the process itself rather than calling getuid: this crate forbids unsafe, and
        // a forbidden unsafe block is a better trade than a lint exception for two numbers.
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();

        let read = |key: &str| -> u32 {
            status
                .lines()
                .find(|line| line.starts_with(key))
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse().ok())
                .unwrap_or(0)
        };

        let (uid, gid) = (read("Uid:"), read("Gid:"));

        let name = std::fs::read_to_string("/etc/passwd")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find(|line| line.split(':').nth(2) == Some(uid.to_string().as_str()))
                    .and_then(|line| line.split(':').next().map(str::to_owned))
            })
            .unwrap_or_else(|| uid.to_string());

        Self {
            home: format!("/home/{name}"),
            name,
            uid,
            gid,
        }
    }

    /// Where the identity is recorded in the image, so the init does not have to guess.
    pub const PATH: &'static str = "etc/dome/user";

    /// The file the init reads.
    pub fn contents(&self) -> String {
        format!("{}:{}:{}:{}\n", self.name, self.uid, self.gid, self.home)
    }

    /// Parse what the image recorded.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split(':');
        Some(Self {
            name: parts.next()?.to_owned(),
            uid: parts.next()?.parse().ok()?,
            gid: parts.next()?.parse().ok()?,
            home: parts.next()?.to_owned(),
        })
    }
}

/// The identity a recipe asks for, given what the host is.
pub fn resolve(spec: &dome_config::foundation_recipe::UserSpec) -> Option<Identity> {
    use dome_config::foundation_recipe::UserSpec;

    match spec {
        UserSpec::Root => None,
        UserSpec::Host => Some(Identity::of_this_process()),
        UserSpec::Custom {
            name,
            uid,
            gid,
            home,
        } => Some(Identity {
            name: name.clone(),
            uid: *uid,
            gid: gid.unwrap_or(*uid),
            home: home.clone().unwrap_or_else(|| format!("/home/{name}")),
        }),
    }
}

/// The path a user's home lives at inside the image.
pub fn home_dir(identity: &Identity) -> PathBuf {
    PathBuf::from(&identity.home)
}
