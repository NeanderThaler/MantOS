//! The Ethernet adapter of this PC: Intel e1000/e1000e or Realtek.

use mantos_core::{Ethernet, EthernetError};

use crate::drivers::{e1000, rtl8168};

pub fn init() -> bool {
    e1000::init() || rtl8168::init()
}

fn realtek() -> bool {
    rtl8168::initialized()
}

pub struct Adapter;

pub fn adapter() -> Adapter {
    Adapter
}

impl Ethernet for Adapter {
    type Error = ();

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
        if realtek() {
            rtl8168::Adapter.receive(buffer)
        } else {
            e1000::adapter().receive(buffer)
        }
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<()>> {
        if realtek() {
            rtl8168::Adapter.transmit_frame(frame)
        } else {
            e1000::adapter().transmit_frame(frame)
        }
    }
}

pub fn mac_address() -> [u8; 6] {
    if realtek() { rtl8168::mac_address() } else { e1000::mac_address() }
}

/// `None` if the selected adapter does not report its link state.
pub fn link_up() -> Option<bool> {
    if realtek() {
        Some(rtl8168::link_up())
    } else {
        e1000::link_up()
    }
}

pub fn poll() {
    if realtek() {
        rtl8168::poll();
    } else {
        e1000::poll();
    }
}
