//! The few userland tools a foundation needs that a Rust coreutils does not provide.
//!
//! A single multi-call binary: it inspects the name it was invoked under (normally a symlink in
//! `/bin`) and runs the matching applet - `chmod`, `chown`, `sync`, `env`, `id`, `whoami`. Each
//! applet is a thin wrapper over the corresponding syscall, which is what the original is too;
//! anything else is refused with status 127.
//!
//! It is built static so a foundation carries no C library, and the builder installs it as
//! `bin/dome-userland` with applet links. It does not aim to replace coreutils: the rest of a
//! base comes from the tools a recipe names or from a distribution base.
//!
//! # Usage
//!
//! ```text
//! ln -s dome-userland chmod && ./chmod 755 file
//! dome-userland id
//! ```

use std::io::Write;

fn main() {
    let mut arguments = std::env::args();
    let invoked = arguments.next().unwrap_or_default();
    let name = invoked
        .rsplit('/')
        .next()
        .unwrap_or("dome-userland")
        .to_owned();
    let rest: Vec<String> = arguments.collect();

    let status = match name.as_str() {
        "chmod" => chmod(&rest),
        "chown" => chown(&rest),
        "sync" => {
            sync();
            0
        }
        "env" => env(&rest),
        "id" => id(&rest),
        "whoami" => whoami(),
        other => {
            eprintln!("{other}: not an applet this binary provides");
            127
        }
    };

    std::process::exit(status);
}

/// Change permission bits, parsed the way the manual page describes them.
fn chmod(arguments: &[String]) -> i32 {
    let mut recursive = false;
    let mut mode: Option<u32> = None;
    let mut paths: Vec<&str> = Vec::new();

    for argument in arguments {
        match argument.as_str() {
            "-R" | "--recursive" => recursive = true,
            other if mode.is_none() && other.chars().all(|c| c.is_ascii_digit()) => {
                match u32::from_str_radix(other, 8) {
                    Ok(value) => mode = Some(value),
                    Err(_) => {
                        eprintln!("chmod: invalid mode: {other}");
                        return 1;
                    }
                }
            }
            other if other.starts_with('-') => {}
            other => paths.push(other),
        }
    }

    let Some(mode) = mode else {
        eprintln!("chmod: missing mode");
        return 1;
    };

    if paths.is_empty() {
        eprintln!("chmod: missing operand");
        return 1;
    }

    let mut status = 0;

    for path in paths {
        if let Err(error) = set_mode(path, mode, recursive) {
            eprintln!("chmod: {path}: {error}");
            status = 1;
        }
    }

    status
}

fn set_mode(path: &str, mode: u32, recursive: bool) -> std::io::Result<()> {
    let c_path = std::ffi::CString::new(path)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;

    #[allow(unsafe_code)]
    // SAFETY: the path is a valid NUL-terminated string for the duration of the call.
    let result = unsafe { libc::chmod(c_path.as_ptr(), mode as libc::mode_t) };

    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }

    if recursive {
        for entry in std::fs::read_dir(path)?.flatten() {
            let child = entry.path();
            let child = child.to_string_lossy().into_owned();

            if child == path {
                continue;
            }

            let _ = set_mode(&child, mode, true);
        }
    }

    Ok(())
}

/// Change ownership, by numeric ids.
fn chown(arguments: &[String]) -> i32 {
    let Some((owner, paths)) = arguments.split_first() else {
        eprintln!("chown: missing owner");
        return 1;
    };

    let parts: Vec<&str> = owner.split(':').collect();
    let uid = match parts.first().and_then(|value| value.parse().ok()) {
        Some(uid) => uid,
        None => {
            eprintln!("chown: only numeric ids are accepted");
            return 1;
        }
    };

    let gid = parts
        .get(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(u32::MAX);

    let mut status = 0;

    for path in paths {
        let Ok(c_path) = std::ffi::CString::new(path.as_str()) else {
            status = 1;
            continue;
        };

        #[allow(unsafe_code)]
        // SAFETY: the path is a valid NUL-terminated string for the duration of the call.
        let result = unsafe { libc::chown(c_path.as_ptr(), uid, gid as libc::gid_t) };

        if result != 0 {
            eprintln!("chown: {path}: {}", std::io::Error::last_os_error());
            status = 1;
        }
    }

    status
}

/// Flush everything.
fn sync() {
    #[allow(unsafe_code)]
    // SAFETY: sync takes no arguments and cannot fail.
    unsafe {
        libc::sync();
    }
}

/// Run a program with a modified environment.
fn env(arguments: &[String]) -> i32 {
    let mut assignments: Vec<(&str, &str)> = Vec::new();
    let mut rest: Vec<&String> = Vec::new();

    for argument in arguments {
        if rest.is_empty()
            && let Some((name, value)) = argument.split_once('=')
            && !name.is_empty()
        {
            assignments.push((name, value));
            continue;
        }

        rest.push(argument);
    }

    if rest.is_empty() {
        for (name, value) in &assignments {
            println!("{name}={value}");
        }
        return 0;
    }

    let mut command = std::process::Command::new(rest[0]);
    command.args(&rest[1..]);

    // Every script that says #!/usr/bin/env assumes the system's own directories are reachable, and
    // a caller that hands over a PATH of one tool's directory should not make "bash" unfindable. The
    // inherited PATH is kept first, so a caller's choice still wins, and the OS directories are
    // appended rather than substituted.
    let path = std::env::var("PATH").unwrap_or_default();
    let mut parts: Vec<&str> = path.split(':').filter(|part| !part.is_empty()).collect();

    for directory in ["/bin", "/usr/bin"] {
        if !parts.contains(&directory) {
            parts.push(directory);
        }
    }

    command.env("PATH", parts.join(":"));

    for (name, value) in &assignments {
        command.env(name, value);
    }

    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            // A tool's own bin directory is where its programs live, and a shebang of "env node"
            // inside that directory assumes it. Falling back to the script's directory is what
            // makes a self-contained tool runnable without a PATH.
            if error.kind() == std::io::ErrorKind::NotFound
                && !rest[0].contains('/')
                && let Some(script) = rest.get(1)
                && let Some(directory) = std::path::Path::new(script).parent()
            {
                let candidate = directory.join(rest[0]);

                if candidate.is_file() {
                    let mut retry = std::process::Command::new(&candidate);
                    retry.args(&rest[1..]);

                    for (name, value) in &assignments {
                        retry.env(name, value);
                    }

                    return match retry.status() {
                        Ok(status) => status.code().unwrap_or(1),
                        Err(error) => {
                            eprintln!("env: {error}");
                            127
                        }
                    };
                }
            }

            // Named in full: "No such file or directory" without the name and the search path is a
            // report nobody can act on.
            eprintln!(
                "env: cannot run {:?} (PATH={:?}, args={:?}): {error}",
                rest[0],
                std::env::var("PATH").unwrap_or_else(|_| "(unset)".to_owned()),
                rest.get(1)
            );
            127
        }
    }
}

/// Report the identity this process runs as.
fn id(_arguments: &[String]) -> i32 {
    #[allow(unsafe_code)]
    // SAFETY: getuid and getgid take no arguments and cannot fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };

    println!("uid={uid} gid={gid} euid={uid} egid={gid}");
    0
}

/// The name this identity has, or its number.
fn whoami() -> i32 {
    #[allow(unsafe_code)]
    // SAFETY: getuid takes no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };

    match std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.split(':').nth(2) == Some(&uid.to_string()))
                .and_then(|line| line.split(':').next().map(str::to_owned))
        }) {
        Some(name) => {
            let _ = writeln!(std::io::stdout(), "{name}");
            0
        }
        None => {
            let _ = writeln!(std::io::stdout(), "{uid}");
            0
        }
    }
}
