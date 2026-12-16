//! Framebuffers, headless RFB, and the display aperture.
//!
//! The display path is deliberately one backend: RFB 3.8 (RFC 6143) over loopback TCP with Raw
//! encoding only. `RfbServer` implements the `DisplayBackend` trait; `Framebuffer` holds
//! BGRA bytes and `SharedFramebuffer` shares one frame between a producer and connections;
//! `InputEvent` (with `KeyEvent` and `PointerEvent`) travels to an `InputSink`. X11 keysyms and
//! pointer coordinates are passed through raw, as RFB carries them.
//!
//! `DisplayAperture` is the declared mode and listen address a cell/blueprint carries; the
//! default VNC aperture binds `127.0.0.1`. SPICE and Wayland seamless display are named in
//! `dome_core::DisplayMode` but are not implemented.
//!
//! # Example
//!
//! ```no_run
//! use dome_display::DisplayAperture;
//!
//! let aperture = DisplayAperture::vnc_localhost();
//! assert_eq!(aperture.listen_addr(), "127.0.0.1");
//! ```

use dome_core::DisplayMode;

mod backend;
mod error;
mod framebuffer;
mod input;
mod rfb;

pub use backend::DisplayBackend;
pub use error::DisplayError;
pub use framebuffer::{Framebuffer, Rgb, SharedFramebuffer};
pub use input::{InputEvent, InputSink, KeyEvent, PointerEvent};
pub use rfb::RfbServer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayAperture {
    mode: DisplayMode,
    listen_addr: String,
}

impl DisplayAperture {
    pub fn disabled() -> Self {
        Self {
            mode: DisplayMode::None,
            listen_addr: "127.0.0.1".to_owned(),
        }
    }

    pub fn vnc_localhost() -> Self {
        Self {
            mode: DisplayMode::Vnc,
            listen_addr: "127.0.0.1".to_owned(),
        }
    }

    pub fn mode(&self) -> DisplayMode {
        self.mode
    }

    pub fn listen_addr(&self) -> &str {
        &self.listen_addr
    }
}
