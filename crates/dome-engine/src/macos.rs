//! macOS Apple Hypervisor engine stub (M8/T43, extended by T44).
//!
//! This module is compiled only on macOS. It probes whether Hypervisor.framework is
//! advertised by the running host and builds the platform capability report; it does
//! not implement a VMM. Every launch is refused with `EngineError::DeviceUnavailable`
//! until T44 supplies a real back end, so nothing here can pretend to boot a chamber.

use std::process::Command;

use crate::platform::{self, parse_sysctl_flag};
use crate::{Engine, EngineCapabilities, EngineError, LaunchPlan};

/// Host path of the `sysctl` binary used for capability probes.
const SYSCTL: &str = "/usr/sbin/sysctl";
/// macOS sysctl that reports Hypervisor.framework support.
const HV_SUPPORT_SYSCTL: &str = "kern.hv_support";
/// Fallback spelling from PLAN.md, queried only when `kern.hv_support` is unreadable.
const APPLEHV_SYSCTL: &str = "hw.optional.applehv";
const STUB_REFUSAL: &str = concat!(
    "macOS Apple Hypervisor engine is a capability-detection stub; ",
    "chamber launch is not implemented (T44)"
);

/// macOS Apple Hypervisor engine stub.
#[derive(Debug, Clone)]
pub struct MacOSEngine {
    capabilities: EngineCapabilities,
}

impl MacOSEngine {
    /// Probe this host and build the stub engine from the observed capabilities.
    pub fn new() -> Self {
        Self {
            capabilities: Self::detect_capabilities(),
        }
    }

    /// Probe Apple Hypervisor availability and build the capability report.
    ///
    /// A missing or unreadable sysctl is reported as `Unavailable`: capability
    /// detection never claims a hypervisor it could not observe.
    pub fn detect_capabilities() -> EngineCapabilities {
        let (host_os, host_arch) = platform::current_platform();
        platform::platform_capabilities(host_os, host_arch, apple_hypervisor_available())
    }

    /// The capability report for this host.
    pub fn capabilities(&self) -> EngineCapabilities {
        self.capabilities.clone()
    }
}

impl Default for MacOSEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for MacOSEngine {
    type Error = EngineError;

    fn capabilities(&self) -> EngineCapabilities {
        Self::capabilities(self)
    }

    fn validate(&self, _plan: &LaunchPlan) -> Result<(), Self::Error> {
        Err(EngineError::DeviceUnavailable(STUB_REFUSAL.to_owned()))
    }
}

/// Whether Hypervisor.framework reports support on this host.
///
/// `kern.hv_support` is the authoritative sysctl; `hw.optional.applehv` is tried
/// only if the first sysctl cannot be read. Both are read through `/usr/sbin/sysctl`
/// so capability detection stays in std and needs no unsafe FFI.
pub fn apple_hypervisor_available() -> bool {
    sysctl_flag(HV_SUPPORT_SYSCTL)
        .or_else(|| sysctl_flag(APPLEHV_SYSCTL))
        .unwrap_or(false)
}

fn sysctl_flag(name: &str) -> Option<bool> {
    let output = Command::new(SYSCTL).args(["-n", name]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let printed = String::from_utf8(output.stdout).ok()?;
    Some(parse_sysctl_flag(&printed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccelerationMode, HostOs};
    use dome_core::{
        CellSpec, ChamberId, CpuCount, FoundationName, MemorySize, ResourceLimits, StorageSize,
    };

    fn plan() -> LaunchPlan {
        let limits = ResourceLimits::new(
            MemorySize::from_mib(64).expect("nonzero memory"),
            StorageSize::from_mib(2048).expect("nonzero storage"),
            CpuCount::new(1).expect("nonzero cpus"),
        );
        let cell = CellSpec::new(
            FoundationName::new("dome/buildroot:minimal").expect("name"),
            limits,
        );
        LaunchPlan::new(ChamberId::new("test").expect("id"), cell)
    }

    #[test]
    fn capabilities_report_macos_and_same_arch_guests() {
        let capabilities = MacOSEngine::detect_capabilities();
        assert_eq!(capabilities.host_os, HostOs::Macos);
        assert_eq!(capabilities.name, platform::MACOS_ENGINE_NAME);
        assert_eq!(capabilities.guest_arches, vec![capabilities.host_arch]);
        assert!(matches!(
            capabilities.acceleration,
            AccelerationMode::NativeHypervisor | AccelerationMode::Unavailable
        ));
    }

    #[test]
    fn validate_refuses_launches_while_the_engine_is_a_stub() {
        let engine = MacOSEngine::new();
        let error = engine.validate(&plan()).expect_err("stub must refuse");
        assert!(
            matches!(error, EngineError::DeviceUnavailable(_)),
            "got {error:?}"
        );
    }
}
