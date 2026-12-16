//! Viewer input in the protocol's own terms.
//!
//! RFB carries X11 keysyms (not key codes) and framebuffer coordinates with a button
//! mask. Nothing here translates them: delivery stays raw so the guest-facing half can
//! decide how a keysym maps to its keyboard layout. Coordinates are client-supplied and
//! may lie outside the framebuffer; a consumer validates before acting on them.

/// A key press or release.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    /// True while the key is held down, false when it is released.
    pub pressed: bool,
    /// The X11 keysym the viewer sent.
    pub keysym: u32,
}

/// A pointer move or button change.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct PointerEvent {
    /// RFB button mask: bit 0 left, bit 1 middle, bit 2 right, bits 3 and 4 wheel.
    pub button_mask: u8,
    /// Horizontal framebuffer coordinate in pixels.
    pub x: u16,
    /// Vertical framebuffer coordinate in pixels.
    pub y: u16,
}

/// Everything a plain RFB viewer can tell the host.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// A key transition.
    Key(KeyEvent),
    /// A pointer position or button transition.
    Pointer(PointerEvent),
}

/// Where a display backend delivers viewer input.
///
/// Implementations must be cheap to share: every connection thread calls `handle`, so
/// it takes `&self` and must be `Send + Sync`.
pub trait InputSink: Send + Sync {
    /// Deliver one event.
    fn handle(&self, event: InputEvent);
}
