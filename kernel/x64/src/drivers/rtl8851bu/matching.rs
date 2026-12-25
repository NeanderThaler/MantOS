pub const VENDOR_INTERFACE_CLASS: u8 = 0xff;
pub const VENDOR_INTERFACE_SUBCLASS: u8 = 0xff;
pub const VENDOR_INTERFACE_PROTOCOL: u8 = 0xff;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceId {
    pub vendor_id: u16,
    pub product_id: u16,
    pub interface_class: u8,
    pub interface_subclass: u8,
    pub interface_protocol: u8,
}

impl DeviceId {
    pub fn matches(
        &self,
        vendor_id: u16,
        product_id: u16,
        interface_class: u8,
        interface_subclass: u8,
        interface_protocol: u8,
    ) -> bool {
        self.vendor_id == vendor_id
            && self.product_id == product_id
            && self.interface_class == interface_class
            && self.interface_subclass == interface_subclass
            && self.interface_protocol == interface_protocol
    }
}

pub const UPSTREAM_IDS: [DeviceId; 6] = [
    DeviceId {
        vendor_id: 0x0bda,
        product_id: 0xb831,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
    DeviceId {
        vendor_id: 0x0bda,
        product_id: 0xb851,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
    DeviceId {
        vendor_id: 0x2001,
        product_id: 0x332a,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
    DeviceId {
        vendor_id: 0x2c4e,
        product_id: 0x0128,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
    DeviceId {
        vendor_id: 0x3625,
        product_id: 0x010b,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
    DeviceId {
        vendor_id: 0x7392,
        product_id: 0xe611,
        interface_class: VENDOR_INTERFACE_CLASS,
        interface_subclass: VENDOR_INTERFACE_SUBCLASS,
        interface_protocol: VENDOR_INTERFACE_PROTOCOL,
    },
];

pub fn matches_vendor_device(vendor_id: u16, product_id: u16) -> bool {
    UPSTREAM_IDS
        .iter()
        .any(|id| id.vendor_id == vendor_id && id.product_id == product_id)
}

pub fn matches_device(
    vendor_id: u16,
    product_id: u16,
    interface_class: u8,
    interface_subclass: u8,
    interface_protocol: u8,
) -> bool {
    UPSTREAM_IDS.iter().any(|id| {
        id.matches(
            vendor_id,
            product_id,
            interface_class,
            interface_subclass,
            interface_protocol,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_all_upstream_ids_and_vendor_interface() {
        for id in UPSTREAM_IDS {
            assert!(matches_device(
                id.vendor_id,
                id.product_id,
                0xff,
                0xff,
                0xff,
            ));
        }
        assert!(matches_device(0x2001, 0x332a, 0xff, 0xff, 0xff));
    }

    #[test]
    fn rejects_wrong_product_or_interface_class() {
        assert!(matches_vendor_device(0x2001, 0x332a));
        assert!(!matches_vendor_device(0x2001, 0x332b));
        assert!(!matches_device(0x2001, 0x332b, 0xff, 0xff, 0xff));
        assert!(!matches_device(0x2001, 0x332a, 0x08, 0xff, 0xff));
        assert!(!matches_device(0x2001, 0x332a, 0xff, 0x00, 0xff));
        assert!(!matches_device(0x2001, 0x332a, 0xff, 0xff, 0x00));
    }
}
