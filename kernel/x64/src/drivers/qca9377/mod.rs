//! Hardware-independent QCA9377 USB protocol support.
//!
//! A bus implementation supplies [`Transport`]. The protocol modules use fixed
//! buffers and borrowed slices; they do not allocate or assume a USB host stack.

pub mod association;
pub mod bmi;
pub mod boot;
pub mod client;
pub mod htc;
pub mod ieee80211;
pub mod station;

pub mod htt;
pub mod transport;
pub mod wmi;
pub mod wmi_tlv;

pub use transport::Transport;
