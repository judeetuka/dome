//! M6 integration tests: the sentinel protocol across processes, RFB display, and the seal
//! pipeline.
//!
//! Each test is an integration in the literal sense: a real `dome-sentinel` child process, a real
//! loopback TCP connection, and a real sealed container. When a workspace artifact has not been
//! built the test says so and returns; nothing is faked.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dome_cli::foundation_build::{BuildOptions, FOUNDATION_INITRAMFS, SENTINEL, build};
use dome_core::{FoundationName, StorageSize};
use dome_crypto::pq::suite2_generate_mldsa_key;
use dome_crypto::{generate_file_key, generate_signing_keypair, signing_key_from_pkcs8};
use dome_display::{Framebuffer, InputEvent, InputSink, RfbServer, SharedFramebuffer};
use dome_guest_agent::SentinelCapability;
use dome_guest_agent::protocol::Message;
use dome_image::reader::ContainerVerifier;
use dome_image::seal::{
    SECTION_CHAMBER, SECTION_FOUNDATION, Seal, read_seal, seal_is_degraded, seal_protection,
    write_seal,
};
use dome_image::tier::HostProtection;
use dome_image::{FoundationFormat, FoundationManifest};
use dome_supervisor::sentinel::{SentinelEvent, SentinelHost, SentinelState};

const WAIT: Duration = Duration::from_secs(5);

const RECIPE: &str =
    "[foundation]\nname = \"dome/fixture:test\"\ninit = \"sentinel\"\nstatic_linking = true\n";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sentinel_binary() -> Option<PathBuf> {
    let path = workspace_root().join("target/x86_64-unknown-linux-musl/release/dome-sentinel");
    path.is_file().then_some(path)
}

fn init_binary() -> Option<PathBuf> {
    let path = workspace_root().join("target/x86_64-unknown-linux-musl/release/dome-init");
    path.is_file().then_some(path)
}

fn fixture_kernel() -> Option<PathBuf> {
    let path = workspace_root().join("tests/fixtures/kernel/vmlinuz-virt");
    path.is_file().then_some(path)
}

fn scratch(name: &str) -> PathBuf {
    let unique = format!("dome-m6-{name}-{}", std::process::id());
    let dir = std::env::temp_dir().join(unique);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

// --- a foundation carries the sentinel ---

#[test]
fn an_alpine_or_default_foundation_contains_the_sentinel() {
    let Some(init) = init_binary() else {
        eprintln!(
            "skipping: build it with cargo build --release --target x86_64-unknown-linux-musl -p dome-init"
        );
        return;
    };
    let Some(sentinel) = sentinel_binary() else {
        eprintln!(
            "skipping: build it with cargo build --release --target x86_64-unknown-linux-musl -p dome-guest-agent"
        );
        return;
    };
    let Some(kernel) = fixture_kernel() else {
        eprintln!("skipping: no fixture kernel at tests/fixtures/kernel/vmlinuz-virt");
        return;
    };

    let dir = scratch("sentinel");
    let recipe = dir.join("dome.toml");
    std::fs::write(&recipe, RECIPE).expect("recipe");

    // The recipe names the dome-minimal profile; install the fixture under that name so the
    // test never depends on the operator's kernel store.
    let kernels = dir.join("kernels");
    dome_cli::kernel::import(&kernels, "dome-minimal", &kernel).expect("import kernel profile");

    let output = dir.join("foundation");
    let report = build(&BuildOptions {
        recipe,
        kernel: None,
        kernel_root: kernels,
        output: output.clone(),
        init: Some(init),
        workload: None,
        fetcher: None,
        shell_root: dir.join("shells"),
    })
    .expect("build foundation");

    let sentinel_bytes = std::fs::read(&sentinel).expect("read sentinel");
    assert!(
        report.contains(&format!(
            "sentinel:  {SENTINEL} ({} bytes)",
            sentinel_bytes.len()
        )),
        "the build report must say the sentinel was included: {report}"
    );
    assert!(
        report.contains("profile:   dome-minimal"),
        "the recipe resolved the dome-minimal profile: {report}"
    );

    // The archive is gzip'd cpio. Entry names are stored as NUL-terminated text and the payload
    // is stored verbatim, so both the name and the built bytes are visible after decompression.
    let archive = std::fs::read(output.join(FOUNDATION_INITRAMFS)).expect("read initramfs");
    let mut decoder = flate2::read::GzDecoder::new(&archive[..]);
    let mut plain = Vec::new();
    decoder
        .read_to_end(&mut plain)
        .expect("decompress initramfs");

    let name = format!("{SENTINEL}\0");
    assert!(
        plain
            .windows(name.len())
            .any(|window| window == name.as_bytes()),
        "the initramfs has no entry named {SENTINEL}"
    );
    assert!(
        plain
            .windows(sentinel_bytes.len())
            .any(|window| window == sentinel_bytes.as_slice()),
        "the initramfs entry does not carry the built sentinel"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// --- the host handler and the real guest binary speak ---

/// A `dome-sentinel` child on its stdio transport, driven by the real host-side handler.
///
/// `SentinelHost` wraps one duplex stream while a child has two pipes. A UnixStream pair bridges
/// them, and the socket pair gives the host reader a timeout: a silent guest fails the test
/// instead of hanging it.
struct StdioSession {
    host: Option<SentinelHost<UnixStream>>,
    child: Option<Child>,
    bridges: Vec<JoinHandle<()>>,
}

impl StdioSession {
    fn start(binary: &Path) -> Self {
        let mut child = Command::new(binary)
            .args(["--transport", "stdio", "--interval-ms", "20"])
            .env_remove("DOME_SENTINEL_VSOCK_PORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn dome-sentinel");

        let child_stdin = child.stdin.take().expect("stdin pipe");
        let child_stdout = child.stdout.take().expect("stdout pipe");

        let (host_end, guest_end) = UnixStream::pair().expect("a UnixStream pair");
        host_end.set_read_timeout(Some(WAIT)).expect("read timeout");
        host_end
            .set_write_timeout(Some(WAIT))
            .expect("write timeout");

        // Host -> guest: frames written to host_end are read from guest_end and forwarded to the
        // child's stdin. Guest -> host: the child's stdout is forwarded to the other side.
        let host_to_guest = guest_end.try_clone().expect("clone the guest end");
        let bridges = vec![
            thread::spawn(move || pump(host_to_guest, child_stdin)),
            thread::spawn(move || pump(child_stdout, guest_end)),
        ];

        Self {
            host: Some(SentinelHost::new(host_end)),
            child: Some(child),
            bridges,
        }
    }

    fn host(&mut self) -> &mut SentinelHost<UnixStream> {
        self.host.as_mut().expect("the host is still attached")
    }

    fn receive(&mut self) -> SentinelEvent {
        self.host()
            .receive()
            .expect("a frame from the sentinel before the read timeout")
    }

    /// Read events until the freeze answer with `id` arrives, ignoring heartbeats in between.
    fn wait_for_freeze_complete(&mut self, id: u32) -> (bool, String) {
        loop {
            match self.receive() {
                SentinelEvent::FreezeComplete {
                    id: got,
                    ok,
                    detail,
                } if got == id => {
                    return (ok, detail);
                }
                SentinelEvent::Heartbeat { .. }
                | SentinelEvent::FreezeComplete { .. }
                | SentinelEvent::ResizeRequest { .. }
                | SentinelEvent::ShutdownRequest { .. }
                | SentinelEvent::CapabilityAnnounce { .. }
                | SentinelEvent::Unexpected { .. } => {}
            }
        }
    }

    /// Ask the guest to shut down and require a zero exit before the deadline.
    fn shutdown(mut self) {
        self.host()
            .send(&Message::ShutdownRequest { grace_seconds: 0 })
            .expect("send shutdown");

        let status = self.wait_for_exit(WAIT);
        assert!(
            status.success(),
            "a clean shutdown exits zero, got {status}"
        );

        // Close the host end so the bridges see EOF, then collect the threads.
        self.host = None;
        for bridge in self.bridges.drain(..) {
            bridge.join().expect("the stdio bridge exits");
        }
        self.child = None;
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        let child = self.child.as_mut().expect("the child is still attached");
        loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => return status,
                None if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("the sentinel did not exit within {timeout:?}");
                }
            }
        }
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.host = None;
        for bridge in self.bridges.drain(..) {
            let _ = bridge.join();
        }
    }
}

/// Copy bytes one way until either side closes or fails.
fn pump<R: Read, W: Write>(mut reader: R, mut writer: W) {
    let mut buffer = [0u8; 4096];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        if writer.write_all(&buffer[..count]).is_err() || writer.flush().is_err() {
            return;
        }
    }
}

#[test]
fn host_and_guest_sentinel_speak() {
    let Some(binary) = sentinel_binary() else {
        eprintln!(
            "skipping: build it with cargo build --release --target x86_64-unknown-linux-musl -p dome-guest-agent"
        );
        return;
    };

    let mut session = StdioSession::start(&binary);

    match session.receive() {
        SentinelEvent::CapabilityAnnounce {
            protocol_version,
            capabilities,
            name,
        } => {
            assert_eq!(name, "dome-sentinel");
            assert_eq!(protocol_version, 1);
            assert_eq!(
                capabilities,
                SentinelCapability::FilesystemFreeze.bit(),
                "the binary implements exactly the one capability it announced"
            );
        }
        other => panic!("the first frame must be the capability announcement: {other:?}"),
    }

    match session.receive() {
        SentinelEvent::Heartbeat { seq } => assert!(seq >= 1, "heartbeats start at one"),
        other => panic!("the sentinel must heartbeat: {other:?}"),
    }
    assert_eq!(
        session.host().state(),
        SentinelState::Alive,
        "a heartbeat refreshes the advisory liveness state"
    );

    // A freeze request with id 7 is answered by the guest with the same id.
    session
        .host()
        .send_freeze_request(7)
        .expect("send FreezeRequest");
    let (ok, detail) = session.wait_for_freeze_complete(7);
    assert!(ok, "the guest could not freeze its filesystems: {detail}");
    assert!(
        !session.host().is_freeze_pending(7),
        "the answer retires the pending request"
    );
    assert!(
        session
            .host()
            .freeze_outcome(7)
            .is_some_and(|outcome| outcome.ok),
        "the host recorded the guest's claimed outcome"
    );

    session.shutdown();
}

// --- a freeze answer becomes a sealed artifact ---

#[test]
fn a_sentinel_freeze_reaches_a_sealed_artifact() {
    let Some(binary) = sentinel_binary() else {
        eprintln!(
            "skipping: build it with cargo build --release --target x86_64-unknown-linux-musl -p dome-guest-agent"
        );
        return;
    };

    let mut session = StdioSession::start(&binary);
    match session.receive() {
        SentinelEvent::CapabilityAnnounce { name, .. } => assert_eq!(name, "dome-sentinel"),
        other => panic!("the sentinel must announce itself first: {other:?}"),
    }
    match session.receive() {
        SentinelEvent::Heartbeat { .. } => {}
        other => panic!("expected a heartbeat before asking for a freeze: {other:?}"),
    }

    // What the guest says after flushing is what a seal records as the capture's provenance.
    session
        .host()
        .send_freeze_request(11)
        .expect("send FreezeRequest");
    let (ok, detail) = session.wait_for_freeze_complete(11);
    assert!(ok, "the guest could not freeze its filesystems: {detail}");
    assert!(!detail.is_empty(), "the guest must explain its answer");

    let mut seal = Seal::new();
    seal.set_text(SECTION_CHAMBER, "m6-integration")
        .expect("chamber section");
    seal.set_text(SECTION_FOUNDATION, "dome/fixture:test")
        .expect("foundation section");
    seal.set_text("freeze", &detail).expect("freeze section");

    let manifest = FoundationManifest::new(
        FoundationName::new("dome/fixture:test").expect("foundation name"),
        FoundationFormat::DomeFoundation,
        StorageSize::from_mib(64).expect("64 MiB"),
        "/tmp/m6-integration.foundation",
    );

    let (document, ed_public) = generate_signing_keypair().expect("ed25519 key pair");
    let (ml, ml_public) = suite2_generate_mldsa_key().expect("mldsa key pair");
    let signing = signing_key_from_pkcs8(&document).expect("signing key");
    let file_key = generate_file_key().expect("file key");

    let bytes = write_seal(
        &seal,
        &manifest,
        HostProtection::UNPROTECTED,
        &file_key,
        &signing,
        &ml,
    )
    .expect("seal the captured state");

    let verifier = ContainerVerifier::Hybrid {
        ed25519_public: &ed_public,
        mldsa_public: &ml_public,
    };
    let (recovered, _) = read_seal(&bytes, &file_key, verifier).expect("read the seal back");

    assert_eq!(
        recovered.text(SECTION_CHAMBER).as_deref(),
        Some("m6-integration")
    );
    assert_eq!(
        recovered.text("freeze").as_deref(),
        Some(detail.as_str()),
        "the sealed artifact carries the guest's own freeze answer"
    );
    assert_eq!(
        seal_protection(&recovered).expect("protection tier"),
        HostProtection::UNPROTECTED
    );
    assert!(
        seal_is_degraded(&recovered),
        "capture on unprotected hardware is recorded as degraded"
    );

    session.shutdown();
}

// --- the display server over a real loopback connection ---

struct NullSink;

impl InputSink for NullSink {
    fn handle(&self, _event: InputEvent) {}
}

fn read_array<const N: usize>(stream: &mut TcpStream) -> [u8; N] {
    let mut bytes = [0u8; N];
    stream.read_exact(&mut bytes).expect("read server bytes");
    bytes
}

fn read_bytes(stream: &mut TcpStream, length: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; length];
    stream.read_exact(&mut bytes).expect("read server bytes");
    bytes
}

#[test]
fn vnc_rfb_handshake_integration() {
    let framebuffer = SharedFramebuffer::new(Framebuffer::new(4, 3).expect("framebuffer"));
    let mut server = RfbServer::bind(0, framebuffer, Arc::new(NullSink)).expect("bind RFB server");
    let addr = server
        .local_addr()
        .expect("the running server has an address");
    assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_ne!(addr.port(), 0, "port 0 asks the OS for a free port");

    let mut stream = TcpStream::connect(addr).expect("connect to the RFB server");
    stream.set_read_timeout(Some(WAIT)).expect("read timeout");
    stream.set_write_timeout(Some(WAIT)).expect("write timeout");

    // RFB 3.8 server-first handshake with security type None.
    assert_eq!(read_array::<12>(&mut stream), *b"RFB 003.008\n");
    stream.write_all(b"RFB 003.008\n").expect("client version");
    assert_eq!(read_array::<2>(&mut stream), [1, 1]);
    stream.write_all(&[1]).expect("choose security type None");
    assert_eq!(read_array::<4>(&mut stream), [0, 0, 0, 0]);
    stream.write_all(&[1]).expect("client shared flag");

    let width = u16::from_be_bytes(read_array(&mut stream));
    let height = u16::from_be_bytes(read_array(&mut stream));
    assert_eq!((width, height), (4, 3));
    let _pixel_format = read_array::<16>(&mut stream);
    let name_length = u32::from_be_bytes(read_array(&mut stream));
    assert_eq!(read_bytes(&mut stream, name_length as usize), b"Dome");

    // Raw is the only encoding the server sends; request the whole framebuffer non-incrementally.
    let mut encodings = vec![2u8, 0];
    encodings.extend_from_slice(&1u16.to_be_bytes());
    encodings.extend_from_slice(&0i32.to_be_bytes());
    stream.write_all(&encodings).expect("SetEncodings");

    let mut request = vec![3u8, 0];
    request.extend_from_slice(&0u16.to_be_bytes());
    request.extend_from_slice(&0u16.to_be_bytes());
    request.extend_from_slice(&width.to_be_bytes());
    request.extend_from_slice(&height.to_be_bytes());
    stream
        .write_all(&request)
        .expect("FramebufferUpdateRequest");

    // FramebufferUpdate: type 0, one rectangle covering the framebuffer, Raw encoding 0.
    assert_eq!(read_array::<4>(&mut stream), [0, 0, 0, 1]);
    let rectangle = read_array::<12>(&mut stream);
    assert_eq!(&rectangle[0..2], &0u16.to_be_bytes());
    assert_eq!(&rectangle[2..4], &0u16.to_be_bytes());
    assert_eq!(&rectangle[4..6], &width.to_be_bytes());
    assert_eq!(&rectangle[6..8], &height.to_be_bytes());
    assert_eq!(&rectangle[8..12], &0i32.to_be_bytes());
    let pixels = read_bytes(&mut stream, usize::from(width) * usize::from(height) * 4);
    assert_eq!(pixels.len(), 4 * 3 * 4);

    server.stop();
    assert_eq!(server.local_addr(), None);
}
