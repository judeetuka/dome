//! The display seam. VNC is the backend implemented here; SPICE and Wayland can
//! implement this trait later without touching the framebuffer or input types.

use std::net::SocketAddr;
use std::sync::Arc;

use dome_core::DisplayMode;

use crate::{DisplayError, InputSink, SharedFramebuffer};

/// A way to show a shared framebuffer and return input.
///
/// Concrete backends own their transport. `start` begins serving and `stop` ends it;
/// backends that do not listen on a socket (for example a future Wayland backend) return
/// `None` from `local_addr`.
pub trait DisplayBackend: Send {
    /// Which [`DisplayMode`] this backend serves.
    fn mode(&self) -> DisplayMode;

    /// Begin serving `framebuffer` and delivering viewer input to `input`.
    fn start(
        &mut self,
        framebuffer: SharedFramebuffer,
        input: Arc<dyn InputSink>,
    ) -> Result<(), DisplayError>;

    /// The local address actually bound, if the backend is running and listening.
    fn local_addr(&self) -> Option<SocketAddr>;

    /// Stop serving and close live connections. Calling it twice is harmless.
    fn stop(&mut self);
}
