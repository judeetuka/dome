//! Fetch a file over HTTPS, from inside a chamber.
//!
//! This exists so a chamber can install software without the host: it downloads its own package
//! manager, and that manager then installs what the recipe asked for. The host contributes no
//! binaries at all past the kernel and the init.
//!
//! Static by construction. A dynamically linked fetcher would need the host's C library inside
//! the chamber, which is the dependency this whole arrangement exists to avoid.

use std::io::Write;

fn main() {
    eprintln!("dome-fetch: starting");

    // A raw question to the resolver, so a network that does not work and a resolver library that
    // does not work cannot be confused for one another.
    if std::env::args().any(|argument| argument == "--dns-probe") {
        probe_dns();
        std::process::exit(0);
    }

    let mut args = std::env::args().skip(1);
    let (Some(url), Some(destination)) = (args.next(), args.next()) else {
        eprintln!("usage: dome-fetch <url> <destination>");
        std::process::exit(2);
    };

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
