//! Network policy and the packets behind it.
//!
//! `PerimeterPolicy` is the declarative side: the egress policy (`dome_core::EgressPolicy`) and
//! the published ports a chamber may expose; `isolated()` is the default (no egress, no ports).
//! The `packets` module parses and builds Ethernet, IPv4, ICMP, UDP and TCP by hand, with
//! checksums, and refuses truncated or impossible input with an error rather than a panic.
//! The `nat` module is the user-mode network: the engine answers ARP, ICMP echo and DNS for a
//! guest on 10.0.2.0/24 (router 10.0.2.2, resolver 10.0.2.3) and relays allowed TCP flows; a
//! refused connection gets a reset rather than silence. There is no host interface and no
//! privileged operation in the path.
//!
//! The socket side lives in `dome_supervisor::user_net`, because a socket is a host resource the
//! device model does not own.
//!
//! # Example
//!
//! ```no_run
//! use dome_core::EgressPolicy;
//! use dome_net::PerimeterPolicy;
//!
//! let policy = PerimeterPolicy::isolated().with_egress(EgressPolicy::Nat);
//! assert!(policy.published_ports().is_empty());
//! ```

pub mod nat;
pub mod packets;

use dome_core::{EgressPolicy, PortMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerimeterPolicy {
    egress: EgressPolicy,
    published_ports: Vec<PortMap>,
}

impl PerimeterPolicy {
    pub fn isolated() -> Self {
        Self {
            egress: EgressPolicy::None,
            published_ports: Vec::new(),
        }
    }

    pub fn with_egress(mut self, egress: EgressPolicy) -> Self {
        self.egress = egress;
        self
    }

    pub fn publish(mut self, port: PortMap) -> Self {
        self.published_ports.push(port);
        self
    }

    pub fn egress(&self) -> EgressPolicy {
        self.egress
    }

    pub fn published_ports(&self) -> &[PortMap] {
        &self.published_ports
    }
}
