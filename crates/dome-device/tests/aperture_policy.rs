use dome_device::{DeviceAperturePolicy, PciAperture, UsbAperture};

#[test]
fn pci_aperture_reports_its_identity_and_iommu_group() {
    let aperture = PciAperture::new(0x10de, 0x2684, 12, "/dev/vfio/12");

    assert_eq!(aperture.vendor_id(), 0x10de);
    assert_eq!(aperture.device_id(), 0x2684);
    assert_eq!(aperture.iommu_group(), 12);
    assert_eq!(aperture.vfio_path(), "/dev/vfio/12");
}

#[test]
fn usb_aperture_reports_its_bus_address() {
    let aperture = UsbAperture::new(0x046d, 0xc52b, 1, 4);

    assert_eq!(aperture.vendor_id(), 0x046d);
    assert_eq!(aperture.product_id(), 0xc52b);
    assert_eq!(aperture.bus(), 1);
    assert_eq!(aperture.device(), 4);
}

#[test]
fn empty_policy_still_requires_explicit_opt_in() {
    let policy = DeviceAperturePolicy::new();

    assert!(policy.is_empty());
    assert!(policy.require_explicit_opt_in());
    assert!(policy.pci_devices().is_empty());
    assert!(policy.usb_devices().is_empty());
}

#[test]
fn policy_collects_pci_and_usb_apertures() {
    let policy = DeviceAperturePolicy::new()
        .with_pci(PciAperture::new(0x10de, 0x2684, 12, "/dev/vfio/12"))
        .with_usb(UsbAperture::new(0x046d, 0xc52b, 1, 4));

    assert!(!policy.is_empty());
    assert!(policy.require_explicit_opt_in());
    assert_eq!(policy.pci_devices().len(), 1);
    assert_eq!(policy.usb_devices().len(), 1);
    assert_eq!(policy.pci_devices()[0].iommu_group(), 12);
    assert_eq!(policy.usb_devices()[0].device(), 4);
}
