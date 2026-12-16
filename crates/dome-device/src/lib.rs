//! Device discovery vocabulary and the declarations an aperture policy keeps.
//!
//! The types are data, not probing: `dome-host-linux` reads sysfs and produces `DeviceCandidate`
//! values, while `DeviceAperturePolicy` is the declarative side a blueprint fills in.
//!
//! - `DeviceClass` classifies a PCI candidate; `PassthroughReadiness` says whether an IOMMU
//!   group makes it usable, and never guesses.
//! - `DeviceCandidate` pairs a class and a sysfs path with that readiness.
//! - `PciAperture` and `UsbAperture` name a device a chamber may be granted; `DeviceAperturePolicy`
//!   collects them and always requires explicit opt-in (`require_explicit_opt_in`), because a
//!   device that can DMA over chamber memory is never enabled by merely listing it.
//!
//! # Example
//!
//! ```no_run
//! use dome_device::{DeviceAperturePolicy, PciAperture};
//!
//! let policy = DeviceAperturePolicy::new()
//!     .with_pci(PciAperture::new(0x10de, 0x2684, 12, "/dev/vfio/12"));
//! assert!(policy.require_explicit_opt_in());
//! ```

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DeviceClass {
    Gpu,
    UsbController,
    NetworkCard,
    StorageController,
    PciOther,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PassthroughReadiness {
    Unknown,
    MissingIommu,
    UnsafeIommuGroup,
    ReadyForExplicitOptIn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCandidate {
    class: DeviceClass,
    sysfs_path: String,
    readiness: PassthroughReadiness,
}

impl DeviceClass {
    /// Stable wire name used in reports and blueprints.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::UsbController => "usb-controller",
            Self::NetworkCard => "network-card",
            Self::StorageController => "storage-controller",
            Self::PciOther => "pci-other",
        }
    }
}

impl PassthroughReadiness {
    /// Stable wire name used in reports and blueprints.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::MissingIommu => "missing-iommu",
            Self::UnsafeIommuGroup => "unsafe-iommu-group",
            Self::ReadyForExplicitOptIn => "ready-for-explicit-opt-in",
        }
    }
}

impl DeviceCandidate {
    pub fn new(
        class: DeviceClass,
        sysfs_path: impl Into<String>,
        readiness: PassthroughReadiness,
    ) -> Self {
        Self {
            class,
            sysfs_path: sysfs_path.into(),
            readiness,
        }
    }

    pub fn class(&self) -> DeviceClass {
        self.class
    }

    pub fn sysfs_path(&self) -> &str {
        &self.sysfs_path
    }

    pub fn readiness(&self) -> PassthroughReadiness {
        self.readiness
    }
}

/// A PCI device a chamber may be granted.
///
/// Declaring one is not permission to use it: ADR 0002 (F) refuses DMA-capable
/// apertures unless the host enforces an IOMMU, and the blueprint must opt in
/// explicitly (`device_access = explicit_apertures`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PciAperture {
    vendor_id: u16,
    device_id: u16,
    iommu_group: u32,
    vfio_path: String,
}

impl PciAperture {
    pub fn new(
        vendor_id: u16,
        device_id: u16,
        iommu_group: u32,
        vfio_path: impl Into<String>,
    ) -> Self {
        Self {
            vendor_id,
            device_id,
            iommu_group,
            vfio_path: vfio_path.into(),
        }
    }

    pub fn vendor_id(&self) -> u16 {
        self.vendor_id
    }

    pub fn device_id(&self) -> u16 {
        self.device_id
    }

    pub fn iommu_group(&self) -> u32 {
        self.iommu_group
    }

    pub fn vfio_path(&self) -> &str {
        &self.vfio_path
    }
}

/// A USB device a chamber may be granted, identified by its host bus address.
///
/// Like [`PciAperture`], this is only a declaration: it requires explicit opt-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbAperture {
    vendor_id: u16,
    product_id: u16,
    bus: u8,
    device: u8,
}

impl UsbAperture {
    pub fn new(vendor_id: u16, product_id: u16, bus: u8, device: u8) -> Self {
        Self {
            vendor_id,
            product_id,
            bus,
            device,
        }
    }

    pub fn vendor_id(&self) -> u16 {
        self.vendor_id
    }

    pub fn product_id(&self) -> u16 {
        self.product_id
    }

    /// Host USB bus number (`busnum` in sysfs).
    pub fn bus(&self) -> u8 {
        self.bus
    }

    /// Host USB device address on that bus (`devnum` in sysfs).
    pub fn device(&self) -> u8 {
        self.device
    }
}

/// The DMA-capable apertures declared for a chamber.
///
/// A policy always requires explicit opt-in: a device that can DMA over chamber
/// memory is never enabled by merely listing it in a blueprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAperturePolicy {
    pci_devices: Vec<PciAperture>,
    usb_devices: Vec<UsbAperture>,
    require_explicit_opt_in: bool,
}

impl DeviceAperturePolicy {
    pub fn new() -> Self {
        Self {
            pci_devices: Vec::new(),
            usb_devices: Vec::new(),
            require_explicit_opt_in: true,
        }
    }

    pub fn with_pci(mut self, aperture: PciAperture) -> Self {
        self.pci_devices.push(aperture);
        self
    }

    pub fn with_usb(mut self, aperture: UsbAperture) -> Self {
        self.usb_devices.push(aperture);
        self
    }

    pub fn pci_devices(&self) -> &[PciAperture] {
        &self.pci_devices
    }

    pub fn usb_devices(&self) -> &[UsbAperture] {
        &self.usb_devices
    }

    pub fn require_explicit_opt_in(&self) -> bool {
        self.require_explicit_opt_in
    }

    pub fn is_empty(&self) -> bool {
        self.pci_devices.is_empty() && self.usb_devices.is_empty()
    }
}

impl Default for DeviceAperturePolicy {
    fn default() -> Self {
        Self::new()
    }
}
