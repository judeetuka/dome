//! The guest-side sentinel: announces itself, heartbeats, freezes the data mount on request, and
//! exits after a shutdown request.
//!
//! The wire protocol is framed and transport-agnostic (see `docs/sentinel.md`). By default the
//! binary connects to the host over virtio-vsock (CID 2, port 1025 or `--vsock-port` /
//! `DOME_SENTINEL_VSOCK_PORT`). `--transport stdio` uses stdin as the host's direction and stdout
//! as the sentinel's, which is what the tests and a virtio-serial fallback use. Nothing else is
//! ever written to stdout: diagnostics go to stderr.

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use dome_guest_agent::freeze::DataFilesystems;
use dome_guest_agent::sentinel::{DEFAULT_INTERVAL_MS, DEFAULT_VSOCK_PORT, Outcome, Sentinel};
use dome_guest_agent::vsock;

const USAGE: &str = "\
usage: dome-sentinel [--transport vsock|stdio] [--vsock-port PORT] [--interval-ms MS]

Runs the guest side of the sentinel protocol.

  --transport vsock|stdio   how to reach the host (default: vsock)
  --vsock-port PORT         host vsock port (default: 1025; env DOME_SENTINEL_VSOCK_PORT)
  --interval-ms MS          milliseconds between heartbeats (default: 1000)
  -h, --help                show this help
";

const VSOCK_PORT_ENV: &str = "DOME_SENTINEL_VSOCK_PORT";
const MAX_INTERVAL_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Vsock,
    Stdio,
}

struct Options {
    transport: Transport,
    vsock_port: u32,
    interval: Duration,
}

enum Command {
    Run(Options),
    Help,
}

fn main() -> ExitCode {
    let command = match parse_command(std::env::args().skip(1), std::env::var(VSOCK_PORT_ENV).ok())
    {
        Ok(command) => command,
        Err(error) => {
            eprintln!("dome-sentinel: {error}");
            return ExitCode::FAILURE;
        }
    };

    match command {
        Command::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Command::Run(options) => match serve(options) {
            Ok(_) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dome-sentinel: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

fn serve(options: Options) -> Result<Outcome, String> {
    let mut filesystems = DataFilesystems;
    let sentinel = Sentinel::new(options.interval);

    match options.transport {
        Transport::Vsock => {
            let stream = vsock::connect(vsock::HOST_CID, options.vsock_port).map_err(|error| {
                format!(
                    "cannot connect to the host on vsock (CID {}, port {}): {error}",
                    vsock::HOST_CID,
                    options.vsock_port
                )
            })?;
            let writer = stream
                .try_clone()
                .map_err(|error| format!("cannot duplicate the vsock connection: {error}"))?;
            sentinel
                .run(stream, writer, &mut filesystems)
                .map_err(|error| error.to_string())
        }
        Transport::Stdio => sentinel
            .run(io::stdin(), io::stdout(), &mut filesystems)
            .map_err(|error| error.to_string()),
    }
}

fn parse_command(
    mut args: impl Iterator<Item = String>,
    env_port: Option<String>,
) -> Result<Command, String> {
    let mut transport = Transport::Vsock;
    let mut port_flag = None;
    let mut interval_ms = DEFAULT_INTERVAL_MS;

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--transport" => {
                let value = value_of(&mut args, "--transport")?;
                transport = match value.as_str() {
                    "vsock" => Transport::Vsock,
                    "stdio" => Transport::Stdio,
                    other => {
                        return Err(format!(
                            "unknown transport `{other}`: expected vsock or stdio"
                        ));
                    }
                };
            }
            "--vsock-port" => {
                let value = value_of(&mut args, "--vsock-port")?;
                port_flag = Some(parse_port(&value, "--vsock-port")?);
            }
            "--interval-ms" => {
                let value = value_of(&mut args, "--interval-ms")?;
                interval_ms = parse_interval(&value)?;
            }
            other => return Err(format!("unknown argument `{other}`\n\n{USAGE}")),
        }
    }

    let vsock_port = match port_flag {
        Some(port) => port,
        None => match env_port {
            Some(value) => parse_port(&value, VSOCK_PORT_ENV)?,
            None => DEFAULT_VSOCK_PORT,
        },
    };

    Ok(Command::Run(Options {
        transport,
        vsock_port,
        interval: Duration::from_millis(interval_ms),
    }))
}

fn value_of(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_port(value: &str, name: &str) -> Result<u32, String> {
    let port: u32 = value
        .parse()
        .map_err(|_| format!("{name} must be a port number and `{value}` is not"))?;
    if port == 0 {
        return Err(format!("{name} must be at least 1"));
    }
    Ok(port)
}

fn parse_interval(value: &str) -> Result<u64, String> {
    let ms: u64 = value.parse().map_err(|_| {
        format!("--interval-ms must be a number of milliseconds and `{value}` is not")
    })?;
    if ms == 0 || ms > MAX_INTERVAL_MS {
        return Err(format!(
            "--interval-ms must be between 1 and {MAX_INTERVAL_MS}, and {ms} is not"
        ));
    }
    Ok(ms)
}
