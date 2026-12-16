use dome_config::{Blueprint, ConfigError};
use dome_core::{
    CellSpec, CpuCount, DeviceAccess, FoundationName, MemorySize, ResourceLimits, StorageSize,
};
use dome_device::{DeviceAperturePolicy, PciAperture, UsbAperture};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn assert_requires_explicit_opt_in(errors: &[ConfigError]) {
    assert_eq!(errors.len(), 1, "got {errors:?}");
    assert!(
        matches!(&errors[0], ConfigError::InvalidValue { field, .. } if *field == "apertures.device_access"),
        "unexpected field: {:?}",
        errors[0]
    );
    assert!(
        errors[0].to_string().contains("explicit opt-in required"),
        "message must name the missing opt-in: {}",
        errors[0]
    );
}

#[test]
fn rejects_a_pci_aperture_when_device_access_is_disabled() -> TestResult {
    let input = r#"
[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = 512
storage_mib = 2048
cpus = 1

[apertures]
device_access = "disabled"

[[apertures.pci]]
vendor_id = 0x10de
device_id = 0x2684
iommu_group = 12
vfio_path = "/dev/vfio/12"
"#;

    let errors = Blueprint::from_toml(input)?.validate().unwrap_err();
    assert_requires_explicit_opt_in(&errors);
    Ok(())
}

#[test]
fn rejects_a_usb_aperture_when_device_access_is_disabled() -> TestResult {
    let input = r#"
[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = 512
storage_mib = 2048
cpus = 1

[apertures]
device_access = "disabled"

[[apertures.usb]]
vendor_id = 0x046d
product_id = 0xc52b
bus = 1
device = 4
"#;

    let errors = Blueprint::from_toml(input)?.validate().unwrap_err();
    assert_requires_explicit_opt_in(&errors);
    Ok(())
}

#[test]
fn rejects_pci_and_usb_apertures_when_device_access_is_omitted() -> TestResult {
    // device_access defaults to disabled, so even an unset mode cannot hide a DMA aperture.
    let input = r#"
[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = 512
storage_mib = 2048
cpus = 1

[[apertures.pci]]
vendor_id = 0x10de
device_id = 0x2684
iommu_group = 12
vfio_path = "/dev/vfio/12"

[[apertures.usb]]
vendor_id = 0x046d
product_id = 0xc52b
bus = 1
device = 4
"#;

    let errors = Blueprint::from_toml(input)?.validate().unwrap_err();
    assert_requires_explicit_opt_in(&errors);
    Ok(())
}

#[test]
fn explicit_opt_in_accepts_pci_and_usb_apertures_and_round_trips() -> TestResult {
    let input = r#"
[cell]
foundation = "dome/buildroot:minimal"

[limits]
memory_mib = 512
storage_mib = 2048
cpus = 1

[apertures]
device_access = "explicit_apertures"

[[apertures.pci]]
vendor_id = 0x10de
device_id = 0x2684
iommu_group = 12
vfio_path = "/dev/vfio/12"

[[apertures.usb]]
vendor_id = 0x046d
product_id = 0xc52b
bus = 1
device = 4
"#;

    let blueprint = Blueprint::from_toml(input)?;
    blueprint.validate().expect("explicit opt-in must validate");
    assert_eq!(
        blueprint.cell().apertures().device_access(),
        DeviceAccess::ExplicitApertures
    );

    let policy = blueprint.device_apertures();
    assert!(policy.require_explicit_opt_in());
    assert_eq!(policy.pci_devices().len(), 1);
    assert_eq!(policy.usb_devices().len(), 1);

    let pci = &policy.pci_devices()[0];
    assert_eq!(pci.vendor_id(), 0x10de);
    assert_eq!(pci.device_id(), 0x2684);
    assert_eq!(pci.iommu_group(), 12);
    assert_eq!(pci.vfio_path(), "/dev/vfio/12");

    let usb = &policy.usb_devices()[0];
    assert_eq!(usb.vendor_id(), 0x046d);
    assert_eq!(usb.product_id(), 0xc52b);
    assert_eq!(usb.bus(), 1);
    assert_eq!(usb.device(), 4);

    let rendered = blueprint.to_toml()?;
    assert!(rendered.contains("[[apertures.pci]]"));
    assert!(rendered.contains("[[apertures.usb]]"));
    assert!(rendered.contains("vfio_path = \"/dev/vfio/12\""));
    assert!(rendered.contains("iommu_group = 12"));
    assert!(rendered.contains("bus = 1"));
    assert!(rendered.contains("device = 4"));
    assert!(rendered.contains("device_access = \"explicit_apertures\""));

    let parsed = Blueprint::from_toml(&rendered)?;
    assert_eq!(parsed, blueprint, "render then parse must be lossless");
    assert_eq!(
        parsed.to_toml()?,
        rendered,
        "a second render must be byte-identical"
    );
    Ok(())
}

#[test]
fn programmatic_device_apertures_require_explicit_opt_in() -> TestResult {
    let limits = ResourceLimits::new(
        MemorySize::from_mib(512)?,
        StorageSize::from_mib(2048)?,
        CpuCount::new(1)?,
    );
    let cell = CellSpec::new(FoundationName::new("dome/buildroot:minimal")?, limits);
    let policy = DeviceAperturePolicy::new()
        .with_pci(PciAperture::new(0x10de, 0x2684, 12, "/dev/vfio/12"))
        .with_usb(UsbAperture::new(0x046d, 0xc52b, 1, 4));

    let errors = Blueprint::new(cell)
        .with_device_apertures(policy)
        .validate()
        .unwrap_err();
    assert_requires_explicit_opt_in(&errors);
    Ok(())
}
