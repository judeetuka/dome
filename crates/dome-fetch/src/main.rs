//! Fetch, unpack and install from inside a chamber, with no host binaries.
//!
//! This is the static binary a foundation carries so a chamber can install software without
//! borrowing anything from the host: it reaches a name through the user-mode network, opens a
//! TCP connection and a TLS session (`ureq` with `rustls`), and either saves the bytes or
//! unpacks a release archive with Dome's own tar/gzip reader. `--install` resolves the latest
//! mise release, reads the publisher's SHA-256 and verifies the archive before unpacking it
//! under a prefix; no vendor install script is executed.
//!
//! It is static by construction: a dynamically linked fetcher would need the host's C library
//! inside the chamber, which is the dependency this arrangement exists to avoid. Diagnostics go
//! to stderr and to `/tmp/dome-fetch.trace`, because a chamber cannot rely on having a console.
//!
//! # Usage
//!
//! ```text
//! dome-fetch <url> <destination>          save what the URL returns
//! dome-fetch --unpack <url> <directory>   fetch and unpack a release archive
//! dome-fetch --install <prefix>           install the latest mise release, digest-verified
//! dome-fetch --get <url>                  fetch and print the size and SHA-256
//! dome-fetch --dns-probe                  ask the resolver one raw question
//! ```

mod install;
use dome_core::tar;

use std::io::Write;

fn main() {
    eprintln!("dome-fetch: starting");

    // A raw question to the resolver, so a network that does not work and a resolver library that
    // does not work cannot be confused for one another.
    if std::env::args().any(|argument| argument == "--dns-probe") {
        probe_dns();
        std::process::exit(0);
    }

    let arguments: Vec<String> = std::env::args().skip(1).collect();

    // --unpack turns a downloaded release archive into installed files. It is the whole of an
    // installation for a manager that ships a tarball: no script, no toolbox.
    let unpacking = arguments.iter().any(|argument| argument == "--unpack");
    let args: Vec<String> = arguments
        .into_iter()
        .filter(|argument| argument != "--unpack")
        .collect();

    let (Some(url), Some(destination)) = (args.first().cloned(), args.get(1).cloned()) else {
        eprintln!("usage: dome-fetch [--unpack] <url> <destination>");
        std::process::exit(2);
    };

    // The whole network stack in one request: name resolution, a TCP connection through the
    // user-mode network, a TLS exchange, and bytes that came from somewhere real.
    if let Some(at) = std::env::args().position(|argument| argument == "--get") {
        let url = std::env::args().nth(at + 1).unwrap_or_else(|| {
            eprintln!("usage: dome-fetch --get <url>");
            std::process::exit(2);
        });

        trace_to_file(&format!("get: {url}"));

        match get_bytes(&url) {
            Ok(body) => {
                use sha2::Digest as _;
                let mut hasher = sha2::Sha256::new();
                hasher.update(&body);
                let digest = hasher.finalize();
                let short: String = digest
                    .iter()
                    .take(8)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();

                // The body is kept, so a caller can look at it without another request.
                let _ = std::fs::write("/tmp/fetched", &body);

                trace_to_file(&format!("get: {} bytes sha256={short}", body.len()));
                eprintln!("get: {} bytes sha256={short}", body.len());
            }
            Err(error) => {
                trace_to_file(&format!("get failed: {error}"));
                eprintln!("get failed: {error}");
                std::process::exit(1);
            }
        }

        return;
    }

    let installing = std::env::args().any(|argument| argument == "--install");

    if installing {
        let arguments: Vec<String> = std::env::args()
            .skip(1)
            .filter(|argument| argument != "--install")
            .collect();

        let Some(destination) = arguments.first() else {
            eprintln!("usage: dome-fetch --install <prefix>");
            std::process::exit(2);
        };

        match install_manager(destination) {
            Ok(what) => {
                eprintln!("dome-fetch: installed {what} into {destination}");
                trace_to_file(&format!("installed {what} into {destination}"));
                std::process::exit(0);
            }
            Err(error) => {
                eprintln!("dome-fetch: {error}");
                trace_to_file(&format!("install failed: {error}"));
                std::process::exit(1);
            }
        }
    }

    if unpacking {
        match unpack(&url, &destination) {
            Ok(count) => {
                eprintln!("dome-fetch: unpacked {count} files into {destination}");
                trace_to_file(&format!("unpacked {count} files into {destination}"));
                std::process::exit(0);
            }
            Err(error) => {
                eprintln!("dome-fetch: {error}");
                trace_to_file(&format!("unpack failed: {error}"));
                std::process::exit(1);
            }
        }
    }

    // A failure is recorded as well as printed: a chamber cannot be relied on to have a console.
    match fetch(&url, &destination) {
        Ok(bytes) => {
            eprintln!("dome-fetch: wrote {bytes} bytes to {destination}");
            trace_to_file(&format!("wrote {bytes} bytes to {destination}"));
        }
        Err(error) => {
            eprintln!("dome-fetch: {error}");
            trace_to_file(&format!("fetch failed: {error}"));
            std::process::exit(1);
        }
    }
}

/// Record a line where it cannot be lost.
///
/// A tty write needs a transmitter interrupt, and a kernel-log write is rate limited; a file is
/// neither. The parent reads this and reports it once, so diagnostics survive both.
fn trace_to_file(line: &str) {
    use std::io::Write;

    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/dome-fetch.trace")
    {
        let _ = writeln!(file, "{line}");
    }
}

/// One short line about a raw UDP question to the resolver.
fn probe_dns_line() {
    use std::net::{SocketAddr, UdpSocket};

    let mut query = vec![
        0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    for label in "mise.run".split('.') {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x01]);

    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        eprintln!("dns-probe: cannot bind");
        return;
    };
    let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let resolver: SocketAddr = "10.0.2.3:53".parse().expect("resolver");

    let outcome = match socket.send_to(&query, resolver) {
        Ok(_) => {
            let mut answer = [0u8; 512];
            match socket.recv_from(&mut answer) {
                Ok((read, _)) => format!("answer {read} bytes"),
                Err(error) => format!("no answer ({error})"),
            }
        }
        Err(error) => format!("send failed ({error})"),
    };

    // One line, because the kernel log is rate limited and a dropped diagnostic is worse than none.
    eprintln!("dns-probe: {outcome}");
    trace_to_file(&format!("dns-probe: {outcome}"));
}
fn fetch(url: &str, destination: &str) -> Result<usize, String> {
    trace_to_file("fetch: entered");

    // Does a timed sleep come back? A blocking call with a deadline is only meaningful if the
    // guest's timers advance, and that is worth knowing before blaming the network for a hang.
    {
        let started = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(200));
        trace_to_file(&format!(
            "sleep-probe: returned after {:?}",
            started.elapsed()
        ));
    }
    // Staged reporting on stderr: when this runs inside a chamber, "it failed" is not enough to
    // tell a name that did not resolve from a connection that was refused.
    eprintln!("dome-fetch: url {url}");
    probe_dns_line();

    let host = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split(['/', ':']).next())
        .unwrap_or(url);

    match std::net::ToSocketAddrs::to_socket_addrs(&(host, 443)) {
        Ok(addresses) => {
            let resolved: Vec<String> = addresses.map(|address| address.to_string()).collect();
            eprintln!("dome-fetch: resolved {host} to {}", resolved.join(", "));
            trace_to_file(&format!("resolved: {}", resolved.join(", ")));

            // Does a plain connection to the resolved address work? Answering that separately
            // keeps a name problem and a transport problem from being confused for one another.
            let first = resolved.first().and_then(|address| address.parse().ok());
            if let Some(address) = first {
                match std::net::TcpStream::connect_timeout(
                    &address,
                    std::time::Duration::from_secs(5),
                ) {
                    Ok(_) => {
                        eprintln!("tcp-probe: connected");
                        trace_to_file("tcp-probe: connected");
                    }
                    Err(error) => {
                        eprintln!("tcp-probe: {error}");
                        trace_to_file(&format!("tcp-probe: {error}"));
                    }
                }
            }
        }
        Err(error) => {
            eprintln!("dome-fetch: cannot resolve {host}: {error}");
            trace_to_file(&format!("resolve failed: {error}"));
            return Err(format!("cannot resolve {host}: {error}"));
        }
    }

    eprintln!("dome-fetch: requesting");

    let response = ureq::get(url).call().map_err(|error| {
        eprintln!("dome-fetch: request failed: {error}");
        error.to_string()
    })?;

    eprintln!("dome-fetch: response received");

    let mut body = response.into_body();
    let mut reader = body.as_reader();

    // "-" means standard output, which is how a script pipes an installer into a shell.
    let bytes = if destination == "-" {
        let mut out = std::io::stdout().lock();
        std::io::copy(&mut reader, &mut out)
            .map_err(|error| format!("cannot write stdout: {error}"))?
    } else {
        let mut file = std::fs::File::create(destination)
            .map_err(|error| format!("cannot create {destination}: {error}"))?;

        let bytes = std::io::copy(&mut reader, &mut file)
            .map_err(|error| format!("cannot write {destination}: {error}"))?;

        file.flush()
            .map_err(|error| format!("cannot flush {destination}: {error}"))?;

        bytes
    };

    Ok(bytes as usize)
}

/// Ask the resolver for a name over UDP, without the resolver library.
fn probe_dns() {
    use std::net::{SocketAddr, UdpSocket};

    // The smallest useful question: one name, type A, class IN.
    let mut query = vec![
        0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    for label in "mise.run".split('.') {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x01]);

    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("dns-probe: cannot bind: {error}");
            return;
        }
    };

    let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let resolver: SocketAddr = "10.0.2.3:53".parse().expect("resolver address");

    match socket.send_to(&query, resolver) {
        Ok(sent) => eprintln!("dns-probe: sent {sent} bytes to {resolver}"),
        Err(error) => {
            eprintln!("dns-probe: send failed: {error}");
            return;
        }
    }

    let mut answer = [0u8; 512];
    match socket.recv_from(&mut answer) {
        Ok((read, from)) => eprintln!("dns-probe: {read} bytes from {from}"),
        Err(error) => eprintln!("dns-probe: no answer: {error}"),
    }
}

/// Fetch an archive and lay its contents under `destination`.
///
/// This is what installing a release means when the vendor ships a tarball: no script runs, no
/// shell is involved, and the archive is treated as untrusted input rather than as instructions.
fn unpack(url: &str, destination: &str) -> Result<usize, String> {
    trace_to_file(&format!("unpack: {url} -> {destination}"));

    let response = ureq::get(url)
        .call()
        .map_err(|error| format!("request failed: {error}"))?;

    let mut body = response.into_body();
    let mut reader = body.as_reader();
    let mut archive = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut archive)
        .map_err(|error| format!("cannot read the response: {error}"))?;

    trace_to_file(&format!("unpack: {} bytes downloaded", archive.len()));

    let entries = tar::read_gzip(&archive)?;
    trace_to_file(&format!("unpack: {} entries", entries.len()));

    let mut written = 0;

    for entry in entries {
        let path = std::path::Path::new(destination).join(&entry.path);

        if entry.directory {
            std::fs::create_dir_all(&path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
            continue;
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }

        if let Some(target) = entry.symlink {
            let _ = std::fs::remove_file(&path);
            std::os::unix::fs::symlink(&target, &path)
                .map_err(|error| format!("cannot link {}: {error}", path.display()))?;
            continue;
        }

        std::fs::write(&path, &entry.data)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;

        // Mode bits matter: a binary that is not executable is not installed.
        let mode = if entry.mode & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        let _ = std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(mode));

        written += 1;
    }

    Ok(written)
}

/// Install a package manager from its release, verified.
///
/// The destination is a prefix: the archive is unpacked there and the binary is linked into its
/// bin directory, so a manager installed this way is reachable without a distribution's help.
fn install_manager(destination: &str) -> Result<String, String> {
    let index = get_text(install::INDEX)?;
    let version = install::newest(&index)?;
    let plan = install::plan(&version)?;
    trace_to_file(&format!("install: {} from {}", plan.version, plan.url));

    let script = get_text(&plan.checksums)?;
    let expected = install::checksum_for(&script, &plan.asset)?;
    trace_to_file(&format!("install: publisher states {expected}"));

    let started = std::time::Instant::now();
    let archive = get_bytes(&plan.url)?;
    let elapsed = started.elapsed();

    trace_to_file(&format!(
        "install: {} bytes in {:.1}s ({:.0} KiB/s)",
        archive.len(),
        elapsed.as_secs_f64(),
        archive.len() as f64 / 1024.0 / elapsed.as_secs_f64().max(0.001)
    ));

    // The check happens before anything is unpacked.
    install::verify(&archive, &expected)?;

    let entries = tar::read_gzip(&archive)?;
    let mut written = 0;

    for entry in entries {
        let path = std::path::Path::new(destination).join(&entry.path);

        if entry.directory {
            std::fs::create_dir_all(&path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
            continue;
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }

        if let Some(target) = entry.symlink {
            let _ = std::fs::remove_file(&path);
            std::os::unix::fs::symlink(&target, &path)
                .map_err(|error| format!("cannot link {}: {error}", path.display()))?;
            continue;
        }

        std::fs::write(&path, &entry.data)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;

        let mode = if entry.mode & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        let _ = std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(mode));

        written += 1;
    }

    Ok(format!("{} ({written} files)", plan.version))
}

/// Fetch a URL as text.
fn get_text(url: &str) -> Result<String, String> {
    let bytes = get_bytes(url)?;
    String::from_utf8(bytes).map_err(|error| format!("{url} is not text: {error}"))
}

/// Fetch a URL as bytes.
fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut body = ureq::get(url)
        .call()
        .map_err(|error| format!("cannot fetch {url}: {error}"))?
        .into_body();

    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut body.as_reader(), &mut bytes)
        .map_err(|error| format!("cannot read {url}: {error}"))?;

    Ok(bytes)
}
