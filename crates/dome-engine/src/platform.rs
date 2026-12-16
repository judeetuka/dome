//! Portable engine capability shapes shared by every host platform.
//!
//! Only the Linux engine has a launch back end today. macOS and Windows are
//! capability-detection stubs (M8 rescope): they advertise the same-architecture
//! hypervisor they can probe and refuse every launch until T44/T46 exist. This module
//! is compiled on every host so those advertised shapes can be tested on Linux, where
//! the macOS and Windows engine modules themselves are not built.

use std::path::Path;

use crate::{
    AccelerationMode, ConfidentialMemory, CpuArch, EngineCapabilities, HostOs, PreparedStorageMode,
};

/// Engine name advertised by the Linux KVM back end.
pub const LINUX_ENGINE_NAME: &str = "linux-kvm";
/// Engine name advertised by the macOS Apple Hypervisor stub.
pub const MACOS_ENGINE_NAME: &str = "macos-hypervisor";
/// Engine name advertised by the Windows Hypervisor Platform stub.
pub const WINDOWS_ENGINE_NAME: &str = "windows-whp";

/// DLL through which Windows exports the Hypervisor Platform API.
const WHP_DLL_NAME: &str = "WinHvPlatform.dll";

/// Capability shape a platform advertises for its engine.
///
/// `hypervisor` is the result of the platform probe, never an assumption: when it is
/// false, acceleration is `Unavailable`. Guests are same-architecture only, per the
/// portability matrix in PLAN.md. The macOS and Windows engines are detection stubs,
/// so they advertise no storage, aperture, display, seal, confidentiality, or IOMMU
/// support until the corresponding back end exists (T44/T46).
pub fn platform_capabilities(
    host_os: HostOs,
    host_arch: CpuArch,
    hypervisor: bool,
) -> EngineCapabilities {
    let acceleration = if hypervisor {
        AccelerationMode::NativeHypervisor
    } else {
        AccelerationMode::Unavailable
    };

    let (name, storage_modes, supports_gpio_apertures, supports_file_apertures) = match host_os {
        HostOs::Linux => (
            LINUX_ENGINE_NAME,
            vec![PreparedStorageMode::RawSparse],
            true,
            true,
        ),
        HostOs::Macos => (MACOS_ENGINE_NAME, Vec::new(), false, false),
        HostOs::Windows => (WINDOWS_ENGINE_NAME, Vec::new(), false, false),
    };

    EngineCapabilities {
        name: name.to_owned(),
        host_os,
        host_arch,
        guest_arches: vec![host_arch],
        acceleration,
        storage_modes,
        supports_gpio_apertures,
        supports_file_apertures,
        supports_display: false,
        supports_cold_seals: false,
        confidential_memory: ConfidentialMemory::Unavailable,
        enforces_iommu: false,
    }
}

/// Host operating system and CPU architecture this binary was built for.
pub const fn current_platform() -> (HostOs, CpuArch) {
    (host_os(), host_arch())
}

/// Parse the output of `sysctl -n <name>` for a boolean flag.
///
/// macOS prints `1` for true and `0` for false. Anything else is not a capability
/// claim, so it is treated as unavailable.
pub fn parse_sysctl_flag(output: &str) -> bool {
    output.trim() == "1"
}

/// Whether WHP's DLL exists under a Windows system root (normally `C:\\Windows`).
///
/// Presence is necessary but not sufficient for WHP to run a guest; a full back end
/// must also call `WHvGetCapability`. Until T46 does so, the probe must not claim more.
pub fn whp_dll_present(system_root: &Path) -> bool {
    system_root.join("System32").join(WHP_DLL_NAME).is_file()
}

#[cfg(target_os = "linux")]
const fn host_os() -> HostOs {
    HostOs::Linux
}

#[cfg(target_os = "macos")]
const fn host_os() -> HostOs {
    HostOs::Macos
}

#[cfg(target_os = "windows")]
const fn host_os() -> HostOs {
    HostOs::Windows
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("dome-engine supports only Linux, macOS and Windows hosts");

#[cfg(target_arch = "x86_64")]
const fn host_arch() -> CpuArch {
    CpuArch::X86_64
}

#[cfg(target_arch = "aarch64")]
const fn host_arch() -> CpuArch {
    CpuArch::Aarch64
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("dome-engine supports only x86_64 and aarch64 hosts");

#[cfg(test)]
mod tests {
    use super::*;

    const OSES: [HostOs; 3] = [HostOs::Linux, HostOs::Macos, HostOs::Windows];
    const ARCHES: [CpuArch; 2] = [CpuArch::X86_64, CpuArch::Aarch64];

    #[test]
    fn platform_capabilities_names_the_engine_for_every_platform_and_arch() {
        for host_os in OSES {
            for host_arch in ARCHES {
                let expected_name = match host_os {
                    HostOs::Linux => LINUX_ENGINE_NAME,
                    HostOs::Macos => MACOS_ENGINE_NAME,
                    HostOs::Windows => WINDOWS_ENGINE_NAME,
                };
                let capabilities = platform_capabilities(host_os, host_arch, true);
                assert_eq!(capabilities.host_os, host_os);
                assert_eq!(capabilities.host_arch, host_arch);
                assert_eq!(capabilities.name, expected_name);
                assert_eq!(capabilities.guest_arches, vec![host_arch]);
            }
        }
    }

    #[test]
    fn platform_capabilities_reports_the_probed_acceleration() {
        for host_os in OSES {
            for host_arch in ARCHES {
                let available = platform_capabilities(host_os, host_arch, true);
                assert_eq!(available.acceleration, AccelerationMode::NativeHypervisor);
                let unavailable = platform_capabilities(host_os, host_arch, false);
                assert_eq!(unavailable.acceleration, AccelerationMode::Unavailable);
            }
        }
    }

    #[test]
    fn non_linux_stubs_advertise_no_unimplemented_features() {
        for host_os in [HostOs::Macos, HostOs::Windows] {
            for host_arch in ARCHES {
                let capabilities = platform_capabilities(host_os, host_arch, true);
                assert!(capabilities.storage_modes.is_empty());
                assert!(!capabilities.supports_gpio_apertures);
                assert!(!capabilities.supports_file_apertures);
                assert!(!capabilities.supports_display);
                assert!(!capabilities.supports_cold_seals);
                assert_eq!(
                    capabilities.confidential_memory,
                    ConfidentialMemory::Unavailable
                );
                assert!(!capabilities.enforces_iommu);
            }
        }
    }

    #[test]
    fn linux_shape_matches_the_kvm_engine() {
        for host_arch in ARCHES {
            let capabilities = platform_capabilities(HostOs::Linux, host_arch, true);
            assert_eq!(
                capabilities.storage_modes,
                vec![PreparedStorageMode::RawSparse]
            );
            assert!(capabilities.supports_gpio_apertures);
            assert!(capabilities.supports_file_apertures);
            assert!(!capabilities.supports_display);
            assert!(!capabilities.supports_cold_seals);
            assert_eq!(
                capabilities.confidential_memory,
                ConfidentialMemory::Unavailable
            );
            assert!(!capabilities.enforces_iommu);
        }
    }

    #[test]
    fn current_platform_matches_the_compiled_target() {
        let (host_os, host_arch) = current_platform();
        let expected_os = if cfg!(target_os = "linux") {
            HostOs::Linux
        } else if cfg!(target_os = "macos") {
            HostOs::Macos
        } else {
            HostOs::Windows
        };
        let expected_arch = if cfg!(target_arch = "x86_64") {
            CpuArch::X86_64
        } else {
            CpuArch::Aarch64
        };
        assert_eq!((host_os, host_arch), (expected_os, expected_arch));
    }

    #[test]
    fn capability_wire_names_are_stable() {
        assert_eq!(HostOs::Linux.as_str(), "linux");
        assert_eq!(HostOs::Macos.as_str(), "macos");
        assert_eq!(HostOs::Windows.as_str(), "windows");
        assert_eq!(CpuArch::X86_64.as_str(), "x86_64");
        assert_eq!(CpuArch::Aarch64.as_str(), "aarch64");
        assert_eq!(
            AccelerationMode::NativeHypervisor.as_str(),
            "native-hypervisor"
        );
        assert_eq!(AccelerationMode::Unavailable.as_str(), "unavailable");
        assert_eq!(PreparedStorageMode::RawSparse.as_str(), "raw-sparse");
        assert_eq!(
            PreparedStorageMode::PlatformNative.as_str(),
            "platform-native"
        );
        assert_eq!(PreparedStorageMode::MemoryOnly.as_str(), "memory-only");
    }

    #[test]
    fn sysctl_flag_accepts_only_a_printed_one() {
        assert!(parse_sysctl_flag("1\n"));
        assert!(!parse_sysctl_flag("0\n"));
        assert!(!parse_sysctl_flag(""));
        assert!(!parse_sysctl_flag("yes"));
        assert!(!parse_sysctl_flag("1 2"));
    }

    #[test]
    fn whp_probe_requires_winhvplatform_in_system32() {
        let root = std::env::temp_dir().join(format!("dome-engine-whp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let system32 = root.join("System32");
        std::fs::create_dir_all(&system32).expect("temp System32");
        assert!(!whp_dll_present(&root));
        std::fs::write(system32.join(WHP_DLL_NAME), b"").expect("dll placeholder");
        assert!(whp_dll_present(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
