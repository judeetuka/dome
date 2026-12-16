//! Drive the RFB 3.8 server over a real loopback TCP connection.
//!
//! No external VNC client is involved: the test speaks the wire protocol itself, so every
//! byte in both directions is asserted.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use dome_core::DisplayMode;
use dome_display::{
    DisplayBackend, Framebuffer, InputEvent, InputSink, KeyEvent, PointerEvent, RfbServer, Rgb,
    SharedFramebuffer,
};

const VERSION: &[u8; 12] = b"RFB 003.008\n";
const TIMEOUT: Duration = Duration::from_secs(5);

/// A 2x2 test pattern: red, green, blue, white in row-major order. The framebuffer stores
/// blue, green, red, unused, which the default RFB format sends unchanged.
const PATTERN_BGRX: [u8; 16] = [
    0, 0, 255, 0, // red
    0, 255, 0, 0, // green
    255, 0, 0, 0, // blue
    255, 255, 255, 0, // white
];

/// What ServerInit says about the default wire format.
const SERVER_PIXEL_FORMAT: [u8; 16] = [
    32, 24, 0, 1, // bpp, depth, little-endian, true-colour
    0, 255, 0, 255, 0, 255, // red, green, blue max
    0, 16, 0, 8, 0, 0, // red, green, blue shift
];

struct ChannelSink(Mutex<mpsc::Sender<InputEvent>>);

impl InputSink for ChannelSink {
    fn handle(&self, event: InputEvent) {
        if let Ok(sender) = self.0.lock() {
            let _ = sender.send(event);
        }
    }
}

struct Fixture {
    server: RfbServer,
    addr: SocketAddr,
    framebuffer: SharedFramebuffer,
    events: mpsc::Receiver<InputEvent>,
}

fn start_server(width: u16, height: u16, draw: impl FnOnce(&mut Framebuffer)) -> Fixture {
    let mut framebuffer = Framebuffer::new(width, height).expect("framebuffer");
    draw(&mut framebuffer);
    let framebuffer = SharedFramebuffer::new(framebuffer);
    let (sender, events) = mpsc::channel();
    let sink: Arc<dyn InputSink> = Arc::new(ChannelSink(Mutex::new(sender)));
    let server = RfbServer::bind(0, framebuffer.clone(), sink).expect("bind server");
    let addr = server.local_addr().expect("running server has an address");
    Fixture {
        server,
        addr,
        framebuffer,
        events,
    }
}

fn pattern_framebuffer() -> impl FnOnce(&mut Framebuffer) {
    |framebuffer| {
        framebuffer
            .set_pixel(0, 0, Rgb::new(255, 0, 0))
            .expect("red pixel");
        framebuffer
            .set_pixel(1, 0, Rgb::new(0, 255, 0))
            .expect("green pixel");
        framebuffer
            .set_pixel(0, 1, Rgb::new(0, 0, 255))
            .expect("blue pixel");
        framebuffer
            .set_pixel(1, 1, Rgb::new(255, 255, 255))
            .expect("white pixel");
    }
}

fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(addr).expect("connect to RFB server");
    stream
        .set_read_timeout(Some(TIMEOUT))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(TIMEOUT))
        .expect("write timeout");
    stream
}

fn read_array<const N: usize>(stream: &mut TcpStream) -> [u8; N] {
    let mut bytes = [0u8; N];
    stream.read_exact(&mut bytes).expect("read server bytes");
    bytes
}

fn read_bytes(stream: &mut TcpStream, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    stream.read_exact(&mut bytes).expect("read server bytes");
    bytes
}

fn write(stream: &mut TcpStream, bytes: &[u8]) {
    stream.write_all(bytes).expect("write client bytes");
}

#[derive(Debug)]
struct ServerInit {
    width: u16,
    height: u16,
    pixel_format: [u8; 16],
    name: String,
}

/// Perform the server-first 3.8 handshake up to the end of ServerInit.
fn handshake(stream: &mut TcpStream, shared: bool) -> ServerInit {
    assert_eq!(read_array::<12>(stream), *VERSION);
    write(stream, VERSION);

    // One security type offered: None (1).
    assert_eq!(read_array::<2>(stream), [1, 1]);
    write(stream, &[1]);

    // 3.8 still sends SecurityResult for None, and it is OK.
    assert_eq!(read_array::<4>(stream), [0, 0, 0, 0]);

    write(stream, &[u8::from(shared)]);
    let width = u16::from_be_bytes(read_array(stream));
    let height = u16::from_be_bytes(read_array(stream));
    let pixel_format = read_array(stream);
    let name_len = u32::from_be_bytes(read_array(stream));
    let name = String::from_utf8(read_bytes(stream, name_len as usize)).expect("utf-8 name");
    ServerInit {
        width,
        height,
        pixel_format,
        name,
    }
}

fn send_set_encodings(stream: &mut TcpStream, encodings: &[i32]) {
    let count = u16::try_from(encodings.len()).expect("encoding count");
    let mut message = vec![2u8, 0];
    message.extend_from_slice(&count.to_be_bytes());
    for encoding in encodings {
        message.extend_from_slice(&encoding.to_be_bytes());
    }
    write(stream, &message);
}

fn send_framebuffer_update_request(stream: &mut TcpStream, width: u16, height: u16) {
    let mut message = vec![3u8, 0]; // non-incremental
    message.extend_from_slice(&0u16.to_be_bytes()); // x
    message.extend_from_slice(&0u16.to_be_bytes()); // y
    message.extend_from_slice(&width.to_be_bytes());
    message.extend_from_slice(&height.to_be_bytes());
    write(stream, &message);
}

fn read_framebuffer_update(stream: &mut TcpStream, width: u16, height: u16) -> Vec<u8> {
    // FramebufferUpdate: type 0, padding, one rectangle.
    assert_eq!(read_array::<4>(stream), [0, 0, 0, 1]);
    // Rectangle: full framebuffer at 0,0, Raw encoding 0.
    let mut expected_rect = Vec::new();
    expected_rect.extend_from_slice(&0u16.to_be_bytes());
    expected_rect.extend_from_slice(&0u16.to_be_bytes());
    expected_rect.extend_from_slice(&width.to_be_bytes());
    expected_rect.extend_from_slice(&height.to_be_bytes());
    expected_rect.extend_from_slice(&0i32.to_be_bytes());
    let rect = read_bytes(stream, 12);
    assert_eq!(rect, expected_rect);
    read_bytes(stream, usize::from(width) * usize::from(height) * 4)
}

fn next_event(events: &mpsc::Receiver<InputEvent>) -> InputEvent {
    events.recv_timeout(TIMEOUT).expect("input event")
}

#[test]
fn rfb_38_handshake_raw_update_and_input_events() {
    let fixture = start_server(2, 2, pattern_framebuffer());

    assert_eq!(
        fixture.server.local_addr().expect("address").ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    );
    assert!(fixture.addr.ip().is_loopback());
    assert_eq!(fixture.addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_ne!(fixture.addr.port(), 0);
    assert_eq!(
        fixture
            .framebuffer
            .lock()
            .expect("lock framebuffer")
            .pixels(),
        PATTERN_BGRX
    );

    let mut stream = connect(fixture.addr);
    let init = handshake(&mut stream, true);
    assert_eq!(init.width, 2);
    assert_eq!(init.height, 2);
    assert_eq!(init.pixel_format, SERVER_PIXEL_FORMAT);
    assert_eq!(init.name, "Dome");

    send_set_encodings(&mut stream, &[0]);
    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(read_framebuffer_update(&mut stream, 2, 2), PATTERN_BGRX);

    // Key press: 'a' (X11 keysym 0x61), then Escape release (0xff1b).
    write(&mut stream, &[4, 1, 0, 0, 0, 0, 0, 0x61]);
    assert_eq!(
        next_event(&fixture.events),
        InputEvent::Key(KeyEvent {
            pressed: true,
            keysym: 0x61,
        })
    );
    write(&mut stream, &[4, 0, 0, 0, 0, 0, 0xff, 0x1b]);
    assert_eq!(
        next_event(&fixture.events),
        InputEvent::Key(KeyEvent {
            pressed: false,
            keysym: 0xff1b,
        })
    );

    // Pointer with left button held at (1, 2).
    write(&mut stream, &[5, 1, 0, 1, 0, 2]);
    assert_eq!(
        next_event(&fixture.events),
        InputEvent::Pointer(PointerEvent {
            button_mask: 1,
            x: 1,
            y: 2,
        })
    );
}

#[test]
fn framebuffer_update_reads_the_shared_pixels_each_time() {
    let fixture = start_server(2, 2, pattern_framebuffer());
    let mut stream = connect(fixture.addr);
    handshake(&mut stream, true);
    send_set_encodings(&mut stream, &[0]);

    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(read_framebuffer_update(&mut stream, 2, 2), PATTERN_BGRX);

    fixture
        .framebuffer
        .lock()
        .expect("lock framebuffer")
        .set_pixel(0, 0, Rgb::new(1, 2, 3))
        .expect("set pixel");

    let mut updated = PATTERN_BGRX;
    updated[..4].copy_from_slice(&[3, 2, 1, 0]);
    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(read_framebuffer_update(&mut stream, 2, 2), updated);
}

#[test]
fn set_pixel_format_reorders_channels_and_byte_order() {
    let fixture = start_server(2, 2, pattern_framebuffer());
    let mut stream = connect(fixture.addr);
    handshake(&mut stream, true);
    send_set_encodings(&mut stream, &[0]);

    // 32bpp little-endian with red at bit 0, green at 8, blue at 16: bytes are R, G, B, 0.
    let rgbx_le: [u8; 20] = [
        0, 0, 0, 0, // SetPixelFormat + 3 padding
        32, 24, 0, 1, // bpp, depth, little-endian, true-colour
        0, 255, 0, 255, 0, 255, // maxes
        0, 0, 0, 8, 0, 16, // red shift 0, green 8, blue 16
    ];
    write(&mut stream, &rgbx_le);
    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(
        read_framebuffer_update(&mut stream, 2, 2),
        [
            255, 0, 0, 0, // red
            0, 255, 0, 0, // green
            0, 0, 255, 0, // blue
            255, 255, 255, 0, // white
        ]
    );

    // Same shifts, but big-endian now.
    let mut rgbx_be = rgbx_le;
    rgbx_be[6] = 1;
    write(&mut stream, &rgbx_be);
    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(
        read_framebuffer_update(&mut stream, 2, 2),
        [
            0, 0, 0, 255, // red
            0, 0, 255, 0, // green
            0, 255, 0, 0, // blue
            0, 255, 255, 255, // white
        ]
    );
}

#[test]
fn set_encodings_other_than_raw_are_accepted_and_ignored() {
    let fixture = start_server(2, 2, pattern_framebuffer());
    let mut stream = connect(fixture.addr);
    handshake(&mut stream, true);

    // zlib (16), raw (0), tight (7): the server only ever answers Raw.
    send_set_encodings(&mut stream, &[16, 0, 7]);
    send_framebuffer_update_request(&mut stream, 2, 2);
    assert_eq!(read_framebuffer_update(&mut stream, 2, 2), PATTERN_BGRX);
}

#[test]
fn display_backend_trait_serves_a_configured_loopback_port() {
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe listener");
    let port = probe.local_addr().expect("probe address").port();
    drop(probe);

    let framebuffer = SharedFramebuffer::new(Framebuffer::new(4, 3).expect("framebuffer"));
    let (sender, _events) = mpsc::channel();
    let sink: Arc<dyn InputSink> = Arc::new(ChannelSink(Mutex::new(sender)));

    let mut backend: Box<dyn DisplayBackend> = Box::new(RfbServer::new(port));
    assert_eq!(backend.mode(), DisplayMode::Vnc);
    assert_eq!(backend.local_addr(), None);
    backend
        .start(framebuffer.clone(), Arc::clone(&sink))
        .expect("start backend");

    let addr = backend.local_addr().expect("running backend");
    assert_eq!(addr, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    assert!(addr.ip().is_loopback());

    // A second start on the same backend is refused without disturbing the running one.
    let error = backend
        .start(framebuffer, sink)
        .expect_err("second start must fail");
    assert_eq!(error.to_string(), "the display backend is already running");

    backend.stop();
    assert_eq!(backend.local_addr(), None);
}

#[test]
fn stop_closes_listener_and_live_connection() {
    let mut fixture = start_server(2, 2, pattern_framebuffer());
    let mut stream = connect(fixture.addr);
    handshake(&mut stream, true);

    fixture.server.stop();
    assert_eq!(fixture.server.local_addr(), None);

    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => {}
        Err(error)
            if error.kind() == ErrorKind::ConnectionReset
                || error.kind() == ErrorKind::BrokenPipe => {}
        other => panic!("expected the connection to close, got {other:?}"),
    }
    assert!(TcpStream::connect(fixture.addr).is_err());

    // Stopping a stopped server is harmless.
    fixture.server.stop();
}
