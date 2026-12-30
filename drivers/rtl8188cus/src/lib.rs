#![no_std]

//! Descriptor codecs for the RTL8188CUS/RTL8192CU USB interface.
//!
//! This crate deliberately contains no USB transport, register access, or heap
//! allocation. See `README.md` for the supported wire formats
//! and the hardware-dependent fields which the caller must supply.

pub mod active_probe;
pub mod baseband;
pub mod beacon;
pub mod cam;
pub mod data;
pub mod efuse;
pub mod firmware;
pub mod join;
pub mod mac;
pub mod phy;
pub mod power;
pub mod profile;
pub mod receive;
pub mod rf_init;
pub mod rf_read;
pub mod rx;
pub mod tx;
pub mod usb;

/// Size of the RTL8192CU receive descriptor in bytes.
pub const RX_DESCRIPTOR_LEN: usize = 24;
/// Size of the RTL8192CU transmit descriptor in bytes.
pub const TX_DESCRIPTOR_LEN: usize = 32;
/// Receive driver-information fields are counted in units of this size.
pub const RX_DRIVER_INFO_UNIT: usize = 8;
/// The receive packet-length field is fourteen bits wide.
pub const MAX_RX_PACKET_LEN: usize = 0x3fff;
/// The transmit packet-length field is sixteen bits wide.
pub const MAX_TX_PACKET_LEN: usize = u16::MAX as usize;

pub(crate) fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(raw)
}

pub(crate) fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
