//! RFB 3.8 (RFC 6143) over loopback TCP, Raw encoding only.
//!
//! One protocol version is spoken: 3.8. A connection runs:
//!
//! ```text
//! server -> client  "RFB 003.008\n"
//! client -> server  "RFB 003.008\n"
//! server -> client  0x01 0x01           one security type: None
//! client -> server  0x01                choose None
//! server -> client  0x00000000          SecurityResult OK
//! client -> server  0x01                ClientInit shared flag
//! server -> client  ServerInit          width, height, 32bpp format, "Dome"
//! ```
//!
//! After ServerInit the server reads SetPixelFormat, SetEncodings,
//! FramebufferUpdateRequest, KeyEvent and PointerEvent. Every update request is answered
//! with one Raw rectangle covering the whole framebuffer; the incremental flag and the
//! requested rectangle are consumed but not honoured. SetEncodings is consumed and every
//! encoding other than Raw (0) is ignored, because Raw is the only one ever sent.
//! SetPixelFormat accepts 32bpp true-colour formats with 8-bit channels and
//! non-overlapping shifts (both endiannesses); any other format closes the connection.
//!
//! The listener always binds 127.0.0.1. Port 0 lets the OS pick a free port and
//! `local_addr` reports the one actually bound.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use dome_core::DisplayMode;

use crate::{
    DisplayBackend, DisplayError, InputEvent, InputSink, KeyEvent, PointerEvent, SharedFramebuffer,
};

/// The only RFB version this server speaks.
const PROTOCOL_VERSION: &[u8; 12] = b"RFB 003.008\n";
const SERVER_NAME: &str = "Dome";
const SECURITY_NONE: u8 = 1;

const CLIENT_SET_PIXEL_FORMAT: u8 = 0;
const CLIENT_SET_ENCODINGS: u8 = 2;
const CLIENT_FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
const CLIENT_KEY_EVENT: u8 = 4;
const CLIENT_POINTER_EVENT: u8 = 5;

const SERVER_FRAMEBUFFER_UPDATE: u8 = 0;
const ENCODING_RAW: i32 = 0;

/// An RFB 3.8 server listening on `127.0.0.1`.
///
/// The server is loopback-only: `start` always binds `127.0.0.1`, and there is no
/// option for a routable address.
pub struct RfbServer {
    port: u16,
    running: Option<RunningRfb>,
}

impl RfbServer {
    /// Configure a server for loopback `port`. Port 0 asks the OS for a free port.
    pub const fn new(port: u16) -> Self {
        Self {
            port,
            running: None,
        }
    }

    /// Configure and start a server in one step.
    pub fn bind(
        port: u16,
        framebuffer: SharedFramebuffer,
        input: Arc<dyn InputSink>,
    ) -> Result<Self, DisplayError> {
        let mut server = Self::new(port);
        DisplayBackend::start(&mut server, framebuffer, input)?;
        Ok(server)
    }

    /// The loopback address actually bound, if the server is running.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.running.as_ref().map(|running| running.addr)
    }

    /// Stop accepting, close live connections, and wait for the threads to finish.
    pub fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop();
        }
    }
}

impl fmt::Debug for RfbServer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RfbServer")
            .field("port", &self.port)
            .field("local_addr", &self.local_addr())
            .finish()
    }
}

impl DisplayBackend for RfbServer {
    fn mode(&self) -> DisplayMode {
        DisplayMode::Vnc
    }

    fn start(
        &mut self,
        framebuffer: SharedFramebuffer,
        input: Arc<dyn InputSink>,
    ) -> Result<(), DisplayError> {
        if self.running.is_some() {
            return Err(DisplayError::AlreadyRunning);
        }
        let requested = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port);
        let listener = TcpListener::bind(requested).map_err(|source| DisplayError::Bind {
            addr: requested,
            source,
        })?;
        let addr = listener.local_addr().map_err(DisplayError::Io)?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let accept_shutdown = Arc::clone(&shutdown);
        let accept = thread::Builder::new()
            .name("dome-rfb-accept".to_owned())
            .spawn(move || accept_loop(listener, framebuffer, input, accept_shutdown))
            .map_err(DisplayError::Io)?;
        self.running = Some(RunningRfb {
            addr,
            shutdown,
            accept,
        });
        Ok(())
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        RfbServer::local_addr(self)
    }

    fn stop(&mut self) {
        RfbServer::stop(self);
    }
}

impl Drop for RfbServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct RunningRfb {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept: JoinHandle<()>,
}

impl RunningRfb {
    fn stop(self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // accept() cannot see the flag while blocked; one loopback connection wakes it.
        let _ = TcpStream::connect(self.addr);
        let _ = self.accept.join();
    }
}

fn accept_loop(
    listener: TcpListener,
    framebuffer: SharedFramebuffer,
    input: Arc<dyn InputSink>,
    shutdown: Arc<AtomicBool>,
) {
    let mut clients: Vec<(JoinHandle<()>, TcpStream)> = Vec::new();
    loop {
        let (stream, _peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(_) if shutdown.load(Ordering::SeqCst) => break,
            Err(_) => continue,
        };
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(shutdown_stream) = stream.try_clone() else {
            continue;
        };
        clients.retain(|(handle, _)| !handle.is_finished());
        let client_framebuffer = framebuffer.clone();
        let client_input = Arc::clone(&input);
        let spawned = thread::Builder::new()
            .name("dome-rfb-client".to_owned())
            .spawn(move || serve_client(stream, &client_framebuffer, client_input.as_ref()));
        match spawned {
            Ok(handle) => clients.push((handle, shutdown_stream)),
            Err(_) => drop(shutdown_stream),
        }
    }
    for (_, stream) in &clients {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    for (handle, _) in clients {
        let _ = handle.join();
    }
}

fn serve_client(mut stream: TcpStream, framebuffer: &SharedFramebuffer, input: &dyn InputSink) {
    let _ = run_client(&mut stream, framebuffer, input);
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn run_client(
    stream: &mut TcpStream,
    framebuffer: &SharedFramebuffer,
    input: &dyn InputSink,
) -> Result<(), DisplayError> {
    stream.write_all(PROTOCOL_VERSION)?;
    let mut client_version = [0u8; 12];
    stream.read_exact(&mut client_version)?;
    if &client_version != PROTOCOL_VERSION {
        return Err(DisplayError::Protocol("only RFB 3.8 is supported"));
    }

    // Security handshake: one offered type (None), chosen by the client, then the
    // SecurityResult 3.8 still sends for None.
    stream.write_all(&[1, SECURITY_NONE])?;
    let mut selected = [0u8; 1];
    stream.read_exact(&mut selected)?;
    if selected[0] != SECURITY_NONE {
        return Err(DisplayError::Protocol(
            "client selected an unsupported security type",
        ));
    }
    stream.write_all(&0u32.to_be_bytes())?;

    // ClientInit: shared-flag. This server always serves shared connections; the byte is
    // consumed so the stream stays aligned, but it does not drop other viewers.
    let mut shared = [0u8; 1];
    stream.read_exact(&mut shared)?;

    let (width, height) = {
        let fb = framebuffer.lock()?;
        (fb.width(), fb.height())
    };
    write_server_init(stream, width, height)?;

    let mut client_format = PixelFormat::SERVER;
    loop {
        let mut kind = [0u8; 1];
        match stream.read_exact(&mut kind) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(DisplayError::Io(error)),
        }
        match kind[0] {
            CLIENT_SET_PIXEL_FORMAT => {
                client_format = read_set_pixel_format(stream)?;
            }
            CLIENT_SET_ENCODINGS => read_set_encodings(stream)?,
            CLIENT_FRAMEBUFFER_UPDATE_REQUEST => {
                read_framebuffer_update_request(stream)?;
                send_framebuffer_update(stream, framebuffer, client_format)?;
            }
            CLIENT_KEY_EVENT => {
                let event = read_key_event(stream)?;
                input.handle(InputEvent::Key(event));
            }
            CLIENT_POINTER_EVENT => {
                let event = read_pointer_event(stream)?;
                input.handle(InputEvent::Pointer(event));
            }
            _ => return Err(DisplayError::Protocol("unsupported client message type")),
        }
    }
}

fn write_server_init(stream: &mut TcpStream, width: u16, height: u16) -> Result<(), DisplayError> {
    let name = SERVER_NAME.as_bytes();
    let name_len =
        u32::try_from(name.len()).map_err(|_| DisplayError::Protocol("server name is too long"))?;
    let mut message = Vec::with_capacity(24 + name.len());
    message.extend_from_slice(&width.to_be_bytes());
    message.extend_from_slice(&height.to_be_bytes());
    message.extend_from_slice(&PixelFormat::SERVER.to_wire());
    message.extend_from_slice(&name_len.to_be_bytes());
    message.extend_from_slice(name);
    stream.write_all(&message)?;
    Ok(())
}

fn read_set_pixel_format(stream: &mut TcpStream) -> Result<PixelFormat, DisplayError> {
    let mut padding = [0u8; 3];
    stream.read_exact(&mut padding)?;
    let mut wire = [0u8; 16];
    stream.read_exact(&mut wire)?;
    let format = PixelFormat::from_wire(&wire);
    format.validate_client()?;
    Ok(format)
}

fn read_set_encodings(stream: &mut TcpStream) -> Result<(), DisplayError> {
    let mut header = [0u8; 3];
    stream.read_exact(&mut header)?;
    let count = u16::from_be_bytes([header[1], header[2]]);
    // Every entry is consumed. Non-Raw encodings are accepted as preferences and ignored:
    // Raw (0) is the only encoding this server ever sends.
    let mut encodings = vec![0u8; usize::from(count) * 4];
    stream.read_exact(&mut encodings)?;
    Ok(())
}

fn read_framebuffer_update_request(stream: &mut TcpStream) -> Result<(), DisplayError> {
    // incremental (1) + x (2) + y (2) + width (2) + height (2)
    let mut request = [0u8; 9];
    stream.read_exact(&mut request)?;
    Ok(())
}

fn read_key_event(stream: &mut TcpStream) -> Result<KeyEvent, DisplayError> {
    // down-flag (1) + padding (2) + keysym (4)
    let mut body = [0u8; 7];
    stream.read_exact(&mut body)?;
    Ok(KeyEvent {
        pressed: body[0] != 0,
        keysym: u32::from_be_bytes([body[3], body[4], body[5], body[6]]),
    })
}

fn read_pointer_event(stream: &mut TcpStream) -> Result<PointerEvent, DisplayError> {
    // button-mask (1) + x (2) + y (2)
    let mut body = [0u8; 5];
    stream.read_exact(&mut body)?;
    Ok(PointerEvent {
        button_mask: body[0],
        x: u16::from_be_bytes([body[1], body[2]]),
        y: u16::from_be_bytes([body[3], body[4]]),
    })
}

fn send_framebuffer_update(
    stream: &mut TcpStream,
    framebuffer: &SharedFramebuffer,
    format: PixelFormat,
) -> Result<(), DisplayError> {
    let (width, height, pixels) = {
        let fb = framebuffer.lock()?;
        (fb.width(), fb.height(), fb.pixels().to_vec())
    };
    let encoded = format.encode(&pixels);
    let mut header = [0u8; 16];
    header[0] = SERVER_FRAMEBUFFER_UPDATE;
    header[2..4].copy_from_slice(&1u16.to_be_bytes());
    header[8..10].copy_from_slice(&width.to_be_bytes());
    header[10..12].copy_from_slice(&height.to_be_bytes());
    header[12..16].copy_from_slice(&ENCODING_RAW.to_be_bytes());
    stream.write_all(&header)?;
    stream.write_all(&encoded)?;
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct PixelFormat {
    bits_per_pixel: u8,
    depth: u8,
    big_endian: bool,
    true_colour: bool,
    red_max: u16,
    green_max: u16,
    blue_max: u16,
    red_shift: u16,
    green_shift: u16,
    blue_shift: u16,
}

impl PixelFormat {
    /// The format ServerInit advertises: 32bpp, 24-bit depth, little-endian, RGBX byte
    /// order, directly matching the framebuffer.
    const SERVER: Self = Self {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_colour: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    fn to_wire(self) -> [u8; 16] {
        let mut wire = [0u8; 16];
        wire[0] = self.bits_per_pixel;
        wire[1] = self.depth;
        wire[2] = u8::from(self.big_endian);
        wire[3] = u8::from(self.true_colour);
        wire[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        wire[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        wire[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        wire[10..12].copy_from_slice(&self.red_shift.to_be_bytes());
        wire[12..14].copy_from_slice(&self.green_shift.to_be_bytes());
        wire[14..16].copy_from_slice(&self.blue_shift.to_be_bytes());
        wire
    }

    fn from_wire(wire: &[u8; 16]) -> Self {
        Self {
            bits_per_pixel: wire[0],
            depth: wire[1],
            big_endian: wire[2] != 0,
            true_colour: wire[3] != 0,
            red_max: u16::from_be_bytes([wire[4], wire[5]]),
            green_max: u16::from_be_bytes([wire[6], wire[7]]),
            blue_max: u16::from_be_bytes([wire[8], wire[9]]),
            red_shift: u16::from_be_bytes([wire[10], wire[11]]),
            green_shift: u16::from_be_bytes([wire[12], wire[13]]),
            blue_shift: u16::from_be_bytes([wire[14], wire[15]]),
        }
    }

    /// Accept only the 32bpp true-colour 8-bit-channel subset this server can render.
    fn validate_client(self) -> Result<(), DisplayError> {
        if self.bits_per_pixel != 32
            || !matches!(self.depth, 24 | 32)
            || !self.true_colour
            || self.red_max != 255
            || self.green_max != 255
            || self.blue_max != 255
            || self.red_shift > 24
            || self.green_shift > 24
            || self.blue_shift > 24
        {
            return Err(DisplayError::Protocol("unsupported pixel format"));
        }
        let red_mask = 0xffu32 << self.red_shift;
        let green_mask = 0xffu32 << self.green_shift;
        let blue_mask = 0xffu32 << self.blue_shift;
        if red_mask & green_mask != 0 || red_mask & blue_mask != 0 || green_mask & blue_mask != 0 {
            return Err(DisplayError::Protocol("overlapping pixel format channels"));
        }
        Ok(())
    }

    /// Render the framebuffer's 0x00RRGGBB bytes in this format.
    fn encode(self, pixels: &[u8]) -> Vec<u8> {
        if self == Self::SERVER {
            return pixels.to_vec();
        }
        let mut out = Vec::with_capacity(pixels.len());
        for pixel in pixels.as_chunks::<4>().0 {
            let red = u32::from(pixel[2]);
            let green = u32::from(pixel[1]);
            let blue = u32::from(pixel[0]);
            let value =
                (red << self.red_shift) | (green << self.green_shift) | (blue << self.blue_shift);
            let bytes = if self.big_endian {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            };
            out.extend_from_slice(&bytes);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_pixel_format_is_32bpp_little_endian_rgbx() {
        let wire = PixelFormat::SERVER.to_wire();
        assert_eq!(
            wire,
            [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 16, 0, 8, 0, 0]
        );
        assert_eq!(PixelFormat::from_wire(&wire), PixelFormat::SERVER);
        assert!(PixelFormat::SERVER.validate_client().is_ok());
    }

    #[test]
    fn client_pixel_format_validation_accepts_only_supported_formats() {
        let rgbx = PixelFormat {
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
            ..PixelFormat::SERVER
        };
        assert!(rgbx.validate_client().is_ok());

        let sixteen_bpp = PixelFormat {
            bits_per_pixel: 16,
            ..PixelFormat::SERVER
        };
        assert!(matches!(
            sixteen_bpp.validate_client(),
            Err(DisplayError::Protocol(_))
        ));

        let not_true_colour = PixelFormat {
            true_colour: false,
            ..PixelFormat::SERVER
        };
        assert!(matches!(
            not_true_colour.validate_client(),
            Err(DisplayError::Protocol(_))
        ));

        let narrow_channel = PixelFormat {
            green_max: 63,
            ..PixelFormat::SERVER
        };
        assert!(matches!(
            narrow_channel.validate_client(),
            Err(DisplayError::Protocol(_))
        ));

        let overlapping = PixelFormat {
            red_shift: 0,
            green_shift: 4,
            blue_shift: 16,
            ..PixelFormat::SERVER
        };
        assert!(matches!(
            overlapping.validate_client(),
            Err(DisplayError::Protocol(_))
        ));

        let too_high = PixelFormat {
            red_shift: 25,
            ..PixelFormat::SERVER
        };
        assert!(matches!(
            too_high.validate_client(),
            Err(DisplayError::Protocol(_))
        ));
    }

    #[test]
    fn pixel_format_encoding_matches_server_layout_and_endianness() {
        let pixels = [0u8, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0];
        assert_eq!(PixelFormat::SERVER.encode(&pixels), pixels);

        let rgbx_le = PixelFormat {
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
            ..PixelFormat::SERVER
        };
        assert_eq!(
            rgbx_le.encode(&pixels),
            [255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 0]
        );
        let rgbx_be = PixelFormat {
            big_endian: true,
            ..rgbx_le
        };
        assert_eq!(
            rgbx_be.encode(&pixels),
            [0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0]
        );
    }
}
