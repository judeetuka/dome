//! T67 maximal-isolation baseline audit tests.
//!
//! Only criteria whose implementation exists are asserted here. Gaps recorded in
//! `evidence/task-67-isolation.txt` are deliberately not turned into passing tests:
//! a test that asserts a missing feature is worse than an honest gap.
//!
//! Existing coverage elsewhere that this file does not duplicate:
//! - CET clear on the real host CPUID: `tests/vcpu.rs::cpu_policy_does_not_advertise_cet`
//! - DMA aperture refused on a host without IOMMU: `tests/linux_engine.rs` and
//!   `tests/m8_integration.rs`
//! - boot timeout terminates a hung guest: `tests/launch.rs::a_guest_that_never_stops_is_terminated_by_the_time_limit`
//! - cgroup `memory.max`/`cpu.max`/`pids.max` written: `dome-supervisor/tests/cgroup.rs`

use dome_core::MemorySize;
use dome_engine::EngineError;
use dome_engine::memory::{GuestMemory, MAX_MEMORY_BYTES};

/// The engine's own sanity ceiling must fail before any allocation is attempted.
///
/// `MAX_MEMORY_BYTES` is 1 TiB, so this checks the typed rejection path without
/// touching host RAM.
#[test]
fn memory_above_the_engine_sanity_ceiling_is_a_typed_error() {
    let ceiling_mib = MAX_MEMORY_BYTES / (1024 * 1024);
    let size = MemorySize::from_mib(ceiling_mib + 1).expect("nonzero memory size");

    let error = GuestMemory::allocate(size).expect_err("over-ceiling memory must be refused");

    assert!(matches!(error, EngineError::Memory(_)), "got {error:?}");
    assert!(
        error.to_string().contains("ceiling"),
        "the error should say which ceiling was exceeded: {error}"
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use dome_core::{
        AperturePolicy, CellSpec, ChamberId, CpuCount, DeviceAccess, FoundationName, MemorySize,
        ResourceLimits, StorageSize,
    };
    use dome_engine::cpuid::advertises_cet;
    use dome_engine::linux::LinuxEngine;
    use dome_engine::{Engine, EngineError, LaunchPlan};
    use kvm_bindings::{CpuId, kvm_cpuid_entry2};

    fn plan_with(memory_mib: u64, cpus: u16, device_access: DeviceAccess) -> LaunchPlan {
        let limits = ResourceLimits::new(
            MemorySize::from_mib(memory_mib).expect("nonzero memory"),
            StorageSize::from_mib(2048).expect("nonzero storage"),
            CpuCount::new(cpus).expect("nonzero cpus"),
        );
        let cell = CellSpec::new(
            FoundationName::new("dome/buildroot:minimal").expect("foundation name"),
            limits,
        )
        .with_apertures(AperturePolicy::closed().with_device_access(device_access));
        LaunchPlan::new(ChamberId::new("t67-isolation").expect("chamber id"), cell)
    }

    /// The negative CET assertion in `tests/vcpu.rs` must not pass vacuously.
    ///
    /// `advertises_cet` is a hand-rolled leaf-7 check; if its bit offsets were wrong it
    /// would report `false` for every CPUID and silently weaken the real-host test.
    #[test]
    fn the_cet_check_detects_shadow_stack_and_ibt_bits() {
        let mut entry = kvm_cpuid_entry2::default();
        entry.function = 7;
        entry.index = 0;

        entry.ecx = 1 << 7; // CET_SS
        let with_shadow_stack =
            CpuId::from_entries(std::slice::from_ref(&entry)).expect("synthetic CPUID");
        assert!(
            advertises_cet(&with_shadow_stack),
            "the helper must notice CET shadow stack in ECX bit 7"
        );

        entry.ecx = 0;
        entry.edx = 1 << 20; // CET_IBT
        let with_ibt = CpuId::from_entries(std::slice::from_ref(&entry)).expect("synthetic CPUID");
        assert!(
            advertises_cet(&with_ibt),
            "the helper must notice CET indirect branch tracking in EDX bit 20"
        );

        entry.edx = 0;
        let without_cet =
            CpuId::from_entries(std::slice::from_ref(&entry)).expect("synthetic CPUID");
        assert!(!advertises_cet(&without_cet));
    }

    /// T67: requesting a DMA-capable aperture (PCI/USB passthrough) on a host with no
    /// IOMMU groups must be refused with a typed error whose message names the IOMMU.
    #[test]
    fn a_dma_aperture_refusal_is_typed_and_names_the_missing_iommu() {
        let Ok(engine) = LinuxEngine::open() else {
            eprintln!("skipping: /dev/kvm is not usable on this host");
            return;
        };

        if engine.iommu_enforced() {
            eprintln!("skipping: this host enforces an IOMMU");
            return;
        }

        let error = Engine::validate(&engine, &plan_with(256, 1, DeviceAccess::ExplicitApertures))
            .expect_err("a DMA-capable aperture without an IOMMU must be refused");

        match &error {
            EngineError::IoMmuUnavailable(message) => assert!(
                message.to_lowercase().contains("iommu"),
                "the typed error should name the missing IOMMU: {message}"
            ),
            other => panic!("expected EngineError::IoMmuUnavailable, got {other:?}"),
        }
        assert!(
            error.to_string().to_lowercase().contains("iommu"),
            "the display form should name the missing IOMMU: {error}"
        );
    }

    /// T67: a chamber above the host's vCPU ceiling is refused at validation time.
    ///
    /// The cgroup `cpu.max` ceiling is separate; this pins the engine's pre-launch
    /// ceiling so an impossible blueprint fails with a typed error rather than late.
    #[test]
    fn the_vcpu_ceiling_refuses_more_cpus_than_the_host_has() {
        let Ok(engine) = LinuxEngine::open() else {
            eprintln!("skipping: /dev/kvm is not usable on this host");
            return;
        };

        let host_cpus = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1);
        let Ok(over) = u16::try_from(host_cpus + 1) else {
            eprintln!("skipping: host CPU count is too large for a u16 CpuCount");
            return;
        };

        let error = Engine::validate(&engine, &plan_with(256, over, DeviceAccess::Disabled))
            .expect_err("more vCPUs than the host has must be refused");

        assert!(matches!(error, EngineError::Setup(_)), "got {error:?}");
        assert!(
            error.to_string().contains("vCPUs"),
            "the error should name the vCPU ceiling: {error}"
        );
    }
}
