//! Windows Hypervisor Platform (WHP) engine stub (M8/T45, extended by T46).
//!
//! This module is compiled only on Windows. It probes whether `WinHvPlatform.dll` is
//! present under the Windows system root and advertises the platform capability shape
//! without implementing a VMM. DLL presence is necessary but not sufficient for WHP
//! to run a guest; a full back end must also call `WHvGetCapability`. Until T46
//! supplies that back end, every launch is refused with
//! `EngineError::DeviceUnavailable`.

use std::path::PathBuf;

use crate::platform::{self, whp_dll_present};
use crate::{Engine, EngineCapabilities, EngineError, LaunchPlan};

const DEFAULT_SYSTEM_ROOT: &str = r"C:\Windows";
const STUB_REFUSAL: &str = concat!(
    "Windows Hypervisor Platform engine is a capability-detection stub; ",
    "chamber launch is not implemented (T46)"
);

/// Windows Hypervisor Platform engine stub.
#[derive(Debug, Clone)]
pub struct WindowsEngine {
    capabilities: EngineCapabilities,
}

impl WindowsEngine {
    /// Probe this host and build the stub engine from the observed capabilities.
    pub fn new() -> Self {
        Self {
            capabilities: Self::detect_capabilities(),
        }
    }

    /// Probe WHP availability and build the capability report.
    ///
    /// A missing DLL is reported as `Unavailable`: capability detection never claims
    /// a hypervisor it could not observe.
    pub fn detect_capabilities() -> EngineCapabilities {
        let (host_os, host_arch) = platform::current_platform();
        platform::platform_capabilities(host_os, host_arch, windows_hypervisor_available())
    }

    /// The capability report for this host.
    pub fn capabilities(&self) -> EngineCapabilities {
        self.capabilities.clone()
    }
}

impl Default for WindowsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for WindowsEngine {
    type Error = EngineError;

    fn capabilities(&self) -> EngineCapabilities {
        Self::capabilities(self)
    }

    fn validate(&self, _plan: &LaunchPlan) -> Result<(), Self::Error> {
        Err(EngineError::DeviceUnavailable(STUB_REFUSAL.to_owned()))
    }
}

/// Whether `WinHvPlatform.dll` exists under the Windows system root.
///
/// This is a presence probe, not a `WHvGetCapability` call: the DLL can be installed
/// while the Hypervisor Platform feature or hypervisor is disabled. The honest result
/// is therefore conservative; T46 replaces this with the real WHP capability query.
pub fn windows_hypervisor_available() -> bool {
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SYSTEM_ROOT));
    whp_dll_present(&system_root)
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
    fn capabilities_report_windows_and_same_arch_guests() {
        let capabilities = WindowsEngine::detect_capabilities();
        assert_eq!(capabilities.host_os, HostOs::Windows);
        assert_eq!(capabilities.name, platform::WINDOWS_ENGINE_NAME);
        assert_eq!(capabilities.guest_arches, vec![capabilities.host_arch]);
        assert!(matches!(
            capabilities.acceleration,
            AccelerationMode::NativeHypervisor | AccelerationMode::Unavailable
        ));
    }

    #[test]
    fn validate_refuses_launches_while_the_engine_is_a_stub() {
        let engine = WindowsEngine::new();
        let error = engine.validate(&plan()).expect_err("stub must refuse");
        assert!(
            matches!(error, EngineError::DeviceUnavailable(_)),
            "got {error:?}"
        );
    }
}
