//! What a display framebuffer or backend can refuse.

use std::fmt;
use std::io;
use std::net::SocketAddr;

use crate::framebuffer::MAX_FRAMEBUFFER_BYTES;

/// Why a display operation failed.
#[derive(Debug)]
pub enum DisplayError {
    /// A framebuffer must be at least one pixel wide.
    ZeroWidth,
    /// A framebuffer must be at least one pixel tall.
    ZeroHeight,
    /// The framebuffer would exceed the crate's memory bound.
    FramebufferTooLarge {
        /// Requested width in pixels.
        width: u16,
        /// Requested height in pixels.
        height: u16,
    },
    /// The framebuffer allocation failed.
    FramebufferAllocation {
        /// Requested width in pixels.
        width: u16,
        /// Requested height in pixels.
        height: u16,
    },
    /// A pixel coordinate is outside the framebuffer.
    OutOfBounds {
        /// Requested x coordinate.
        x: u16,
        /// Requested y coordinate.
        y: u16,
        /// Framebuffer width in pixels.
        width: u16,
        /// Framebuffer height in pixels.
        height: u16,
    },
    /// Another thread panicked while holding the shared framebuffer lock.
    FramebufferPoisoned,
    /// A display backend was started while it was already running.
    AlreadyRunning,
    /// The loopback listener could not be bound.
    Bind {
        /// Address the backend tried to bind.
        addr: SocketAddr,
        /// The OS error that refused it.
        source: io::Error,
    },
    /// An I/O operation on a display listener or connection failed.
    Io(io::Error),
    /// The peer sent something outside the RFB 3.8 subset this server implements.
    Protocol(&'static str),
}

impl fmt::Display for DisplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroWidth => formatter.write_str("framebuffer width must be greater than zero"),
            Self::ZeroHeight => formatter.write_str("framebuffer height must be greater than zero"),
            Self::FramebufferTooLarge { width, height } => write!(
                formatter,
                "framebuffer {width}x{height} exceeds the {MAX_FRAMEBUFFER_BYTES} byte limit"
            ),
            Self::FramebufferAllocation { width, height } => {
                write!(
                    formatter,
                    "could not allocate a {width}x{height} framebuffer"
                )
            }
            Self::OutOfBounds {
                x,
                y,
                width,
                height,
            } => write!(
                formatter,
                "pixel ({x}, {y}) is outside the {width}x{height} framebuffer"
            ),
            Self::FramebufferPoisoned => {
                formatter.write_str("the shared framebuffer lock is poisoned")
            }
            Self::AlreadyRunning => formatter.write_str("the display backend is already running"),
            Self::Bind { addr, source } => write!(formatter, "cannot bind {addr}: {source}"),
            Self::Io(source) => write!(formatter, "display I/O failed: {source}"),
            Self::Protocol(reason) => write!(formatter, "RFB protocol error: {reason}"),
        }
    }
}

impl std::error::Error for DisplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bind { source, .. } => Some(source),
            Self::Io(source) => Some(source),
            Self::ZeroWidth
            | Self::ZeroHeight
            | Self::FramebufferTooLarge { .. }
            | Self::FramebufferAllocation { .. }
            | Self::OutOfBounds { .. }
            | Self::FramebufferPoisoned
            | Self::AlreadyRunning
            | Self::Protocol(_) => None,
        }
    }
}

impl From<io::Error> for DisplayError {
    fn from(source: io::Error) -> Self {
        Self::Io(source)
    }
}
