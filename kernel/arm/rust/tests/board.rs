use mantos_arm_smoke::board::{
    validate_sdhost_dt, SdHostDeviceTree, SdHostDtError, SDHOST_DT_CPU_BASE,
    SDHOST_DT_MIN_REGISTER_SIZE, SDHOST_DT_PERIPHERAL_BASE,
};
use mantos_arm_smoke::mmio::{MmioError, RegisterWindow, SD_HOST_WINDOW_SIZE};
use mantos_arm_smoke::sdhost::SDHBLC;

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn padded(value: &[u8]) -> Vec<u8> {
    let mut result = value.to_vec();
    result.resize(result.len().next_multiple_of(4), 0);
    result
}

struct Spec {
    node_name: &'static [u8],
    compatible: Vec<u8>,
    status: Vec<u8>,
    reg: Vec<u8>,
    ranges: Vec<u8>,
    interrupts: Option<Vec<u8>>,
    clocks: Option<Vec<u8>>,
    names: Option<Vec<u8>>,
    pinctrl: Option<Vec<u8>>,
}

impl Spec {
    fn valid() -> Self {
        Self {
            node_name: b"mmc@7e202000\0",
            compatible: b"brcm,bcm2835-sdhost\0brcm,bcm2835-mmc\0".to_vec(),
            status: b"okay\0".to_vec(),
            reg: words(&[SDHOST_DT_PERIPHERAL_BASE, SDHOST_DT_MIN_REGISTER_SIZE]),
            ranges: words(&[0x7e00_0000, 0x2000_0000, 0x0200_0000]),
            interrupts: Some(words(&[2, 24, 4])),
            clocks: Some(words(&[1, 7])),
            names: Some(b"default\0".to_vec()),
            pinctrl: Some(words(&[1, 2, 3, 4])),
        }
    }
}

fn token(structure: &mut Vec<u8>, value: u32) {
    structure.extend_from_slice(&value.to_be_bytes());
}

fn prop(structure: &mut Vec<u8>, strings: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    token(structure, 3);
    token(structure, value.len() as u32);
    token(structure, strings.len() as u32);
    strings.extend_from_slice(name);
    strings.push(0);
    structure.extend_from_slice(value);
    structure.resize(structure.len().next_multiple_of(4), 0);
}

fn build_tree(spec: &Spec) -> Vec<u8> {
    let mut structure = Vec::new();
    let mut strings = Vec::new();

    token(&mut structure, 1);
    structure.extend_from_slice(&padded(&[0]));
    prop(&mut structure, &mut strings, b"#address-cells", &words(&[1]));
    prop(&mut structure, &mut strings, b"#size-cells", &words(&[1]));

    token(&mut structure, 1);
    structure.extend_from_slice(&padded(b"soc\0"));
    prop(&mut structure, &mut strings, b"#address-cells", &words(&[1]));
    prop(&mut structure, &mut strings, b"#size-cells", &words(&[1]));
    prop(&mut structure, &mut strings, b"ranges", &spec.ranges);

    token(&mut structure, 1);
    structure.extend_from_slice(&padded(spec.node_name));
    prop(&mut structure, &mut strings, b"compatible", &spec.compatible);
    prop(&mut structure, &mut strings, b"status", &spec.status);
    prop(&mut structure, &mut strings, b"reg", &spec.reg);
    if let Some(value) = &spec.interrupts {
        prop(&mut structure, &mut strings, b"interrupts", value);
    }
    if let Some(value) = &spec.clocks {
        prop(&mut structure, &mut strings, b"clocks", value);
    }
    if let Some(value) = &spec.names {
        prop(&mut structure, &mut strings, b"pinctrl-names", value);
    }
    if let Some(value) = &spec.pinctrl {
        prop(&mut structure, &mut strings, b"pinctrl-0", value);
    }

    token(&mut structure, 2);
    token(&mut structure, 2);
    token(&mut structure, 2);
    token(&mut structure, 9);

    let reservation_offset = 40usize;
    let structure_offset = reservation_offset + 16;
    let strings_offset = structure_offset + structure.len();
    let total_size = strings_offset + strings.len();
    let mut tree = Vec::with_capacity(total_size);
    for value in [
        0xd00d_feed,
        total_size as u32,
        structure_offset as u32,
        strings_offset as u32,
        reservation_offset as u32,
        17,
        17,
        0,
        strings.len() as u32,
        structure.len() as u32,
    ] {
        tree.extend_from_slice(&value.to_be_bytes());
    }
    tree.extend_from_slice(&[0; 16]);
    tree.extend_from_slice(&structure);
    tree.extend_from_slice(&strings);
    tree
}

fn valid_descriptor() -> SdHostDeviceTree {
    SdHostDeviceTree {
        peripheral_base: SDHOST_DT_PERIPHERAL_BASE,
        cpu_base: SDHOST_DT_CPU_BASE,
        register_size: SDHOST_DT_MIN_REGISTER_SIZE,
        interrupt_cells: 3,
        clock_cells: 2,
        pinctrl_cells: 4,
    }
}

#[test]
fn accepts_synthetic_sdhost_and_translates_through_soc_ranges() {
    let descriptor = validate_sdhost_dt(&build_tree(&Spec::valid())).unwrap();

    assert_eq!(descriptor, valid_descriptor());
    assert_eq!(SDHOST_DT_MIN_REGISTER_SIZE, SD_HOST_WINDOW_SIZE);
    let window = RegisterWindow::new(descriptor.cpu_base, descriptor.register_size).unwrap();
    assert_eq!(window.size(), SD_HOST_WINDOW_SIZE);
    assert_eq!(window.offset_address(SDHBLC), Ok(0x2020_2050));
    assert_eq!(window.address_offset(0x2020_2050), Ok(SDHBLC));
    assert_eq!(
        window.offset_address(SDHBLC + 4),
        Err(MmioError::OffsetOutOfBounds)
    );
}

#[test]
fn accepts_multiple_compatible_strings_and_range_entries() {
    let mut spec = Spec::valid();
    spec.reg = words(&[SDHOST_DT_PERIPHERAL_BASE, 0x100]);
    spec.ranges = words(&[
        0x7e00_0000, 0x2000_0000, 0x0020_0000, 0x7e20_0000, 0x2020_0000, 0x0002_0000,
    ]);

    let descriptor = validate_sdhost_dt(&build_tree(&spec)).unwrap();
    assert_eq!(descriptor.cpu_base, SDHOST_DT_CPU_BASE);
    assert_eq!(descriptor.register_size, 0x100);
}

#[test]
fn rejects_wrong_compatible_disabled_and_missing_sdhost_nodes() {
    let mut spec = Spec::valid();
    spec.status = b"disabled\0".to_vec();
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::Disabled)
    );

    let mut spec = Spec::valid();
    spec.compatible = b"brcm,other\0".to_vec();
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::Incompatible)
    );

    let mut spec = Spec::valid();
    spec.node_name = b"other@7e202000\0";
    spec.compatible = b"brcm,other\0".to_vec();
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::MissingSdHost)
    );
}

#[test]
fn rejects_bad_cpu_translation_and_incomplete_register_windows() {
    let mut spec = Spec::valid();
    spec.ranges = words(&[0x7e00_0000, 0x2000_0001, 0x0200_0000]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::AddressMismatch)
    );

    let mut spec = Spec::valid();
    spec.reg = words(&[SDHOST_DT_PERIPHERAL_BASE, SDHBLC]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidRegisterWindow)
    );

    let mut spec = Spec::valid();
    spec.reg = words(&[SDHOST_DT_PERIPHERAL_BASE + 4, SDHOST_DT_MIN_REGISTER_SIZE]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidRegisterWindow)
    );

    let mut spec = Spec::valid();
    spec.reg = words(&[SDHOST_DT_PERIPHERAL_BASE, u32::MAX - 3]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidRegisterWindow)
    );
}

#[test]
fn rejects_missing_or_oversized_reference_properties() {
    let mut spec = Spec::valid();
    spec.interrupts = None;
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::MissingInterrupt)
    );

    let mut spec = Spec::valid();
    spec.clocks = None;
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::MissingClock)
    );

    let mut spec = Spec::valid();
    spec.clocks = Some(vec![0; 36]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidClock)
    );

    let mut spec = Spec::valid();
    spec.names = None;
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::MissingPinctrl)
    );

    let mut spec = Spec::valid();
    spec.names = Some(b"default-without-terminator".to_vec());
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidPinctrl)
    );

    let mut spec = Spec::valid();
    spec.pinctrl = None;
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::MissingPinctrl)
    );

    let mut spec = Spec::valid();
    spec.pinctrl = Some(vec![0; 36]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidPinctrl)
    );

    let mut spec = Spec::valid();
    spec.interrupts = Some(vec![0; 36]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidInterrupt)
    );
}

#[test]
fn rejects_zero_references_and_malformed_tree_headers() {
    let mut spec = Spec::valid();
    spec.interrupts = Some(vec![0; 2]);
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidInterrupt)
    );

    let mut spec = Spec::valid();
    spec.clocks = Some(words(&[0, 7]));
    assert_eq!(
        validate_sdhost_dt(&build_tree(&spec)),
        Err(SdHostDtError::InvalidClock)
    );

    let mut tree = build_tree(&Spec::valid());
    tree.pop();
    assert_eq!(
        validate_sdhost_dt(&tree),
        Err(SdHostDtError::InvalidTree)
    );

    let mut tree = build_tree(&Spec::valid());
    tree[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        validate_sdhost_dt(&tree),
        Err(SdHostDtError::InvalidTree)
    );
}
