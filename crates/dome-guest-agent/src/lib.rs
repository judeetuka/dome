//! The guest side of the sentinel: protocol, session, freeze and vsock transport.
//!
//! `SentinelContract` announces a protocol version and the capabilities this guest implements
//! (`SentinelCapability`, one bit each). The `protocol` module defines the framed messages a
//! chamber and its host exchange: a little-endian `u16` type, `u32` length and payload; no
//! transport is named in the encoding. `sentinel` runs the guest session over any
//! `Read + Write`: announce, heartbeat, answer freeze requests, stop on shutdown. `freeze` is
//! the `/data` flush-and-`FIFREEZE` helper, and `vsock` connects to the host over virtio-vsock
//! (CID 2).
//!
//! The binary is `dome-sentinel` (see `bin/dome-sentinel.rs`): vsock by default, `--transport
//! stdio` for tests and virtio-serial fallbacks. The host side lives in
//! `dome_supervisor::sentinel`. Telemetry is advisory: a compromised chamber can lie, so the
//! host treats every message as a hint (see `docs/sentinel.md`).
//!
//! # Example
//!
//! ```text
//! dome-sentinel --transport stdio --interval-ms 1000
//! ```

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SentinelCapability {
    FilesystemFreeze,
    DisplayResize,
    ClipboardSync,
    SeamlessWindowMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentinelContract {
    protocol_version: u16,
    capabilities: Vec<SentinelCapability>,
}

impl SentinelContract {
    pub fn new(protocol_version: u16, capabilities: Vec<SentinelCapability>) -> Self {
        Self {
            protocol_version,
            capabilities,
        }
    }

    pub fn protocol_version(&self) -> u16 {
        self.protocol_version
    }

    pub fn capabilities(&self) -> &[SentinelCapability] {
        &self.capabilities
    }
}

pub mod freeze;
pub mod protocol;
pub mod sentinel;
pub mod vsock;

impl SentinelCapability {
    /// The bit this capability is announced with.
    ///
    /// A wire announcement is a number, not a list of names: one bit per capability, so a guest
    /// that can do more than this host understands still says something usable.
    pub fn bit(self) -> u32 {
        match self {
            Self::FilesystemFreeze => 1 << 0,
            Self::DisplayResize => 1 << 1,
            Self::ClipboardSync => 1 << 2,
            Self::SeamlessWindowMetadata => 1 << 3,
        }
    }

    /// Every capability, in bit order.
    pub const ALL: [Self; 4] = [
        Self::FilesystemFreeze,
        Self::DisplayResize,
        Self::ClipboardSync,
        Self::SeamlessWindowMetadata,
    ];
}

impl SentinelContract {
    /// The bits this contract announces.
    pub fn mask(&self) -> u32 {
        self.capabilities
            .iter()
            .fold(0u32, |mask, capability| mask | capability.bit())
    }
}
