//! Chamber orchestration: cgroups, the perimeter, lifecycle, a registry and the host sentinel.
//!
//! `ChamberState` and `ChamberRecord` are the lifecycle vocabulary; the modules do the work:
//!
//! - `cgroup` writes per-chamber cgroups v2 limits in the user's delegated subtree, with no
//!   privilege;
//! - `network`, `relay`, `frame` and `user_net` are the perimeter: port validation, a framed
//!   socketpair relay into the chamber's own namespace, and the socket side of user-mode
//!   networking;
//! - `chamber` spawns the engine child with its cgroup and control channel; `lifecycle` is
//!   run/stop/health behaviour; `registry` and `state` persist chamber records and reconcile
//!   liveness and host restarts; `restart` is the restart policy;
//! - `sentinel` is the host handler for the guest protocol: heartbeats, freeze requests and
//!   advisory events, and it treats all telemetry as untrusted (see `docs/sentinel.md`).
//!
//! The supervisor never enters a chamber's namespaces itself: the chamber child owns them, and
//! every host side effect goes through the kernel or the framed relay.
//!
//! # Example
//!
//! ```text
//! dome run app.cell.toml   # chamber creation through this crate
//! dome ps                  # registry listing
//! dome stop app            # lifecycle shutdown
//! ```

pub mod cgroup;
pub mod chamber;
pub mod frame;
pub mod lifecycle;
pub mod network;
pub mod registry;
pub mod relay;
pub mod restart;
pub mod sentinel;
pub mod state;
pub mod user_net;

use dome_core::ChamberId;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ChamberState {
    Planned,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChamberRecord {
    id: ChamberId,
    state: ChamberState,
}

impl ChamberRecord {
    pub fn new(id: ChamberId) -> Self {
        Self {
            id,
            state: ChamberState::Planned,
        }
    }

    pub fn transition(&mut self, state: ChamberState) {
        self.state = state;
    }

    pub fn id(&self) -> &ChamberId {
        &self.id
    }

    pub fn state(&self) -> ChamberState {
        self.state
    }
}
