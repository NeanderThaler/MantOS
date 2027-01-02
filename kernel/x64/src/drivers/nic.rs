//! The Ethernet adapter of this PC: Intel e1000/e1000e or Realtek.

use mantos_core::{Ethernet, EthernetError};

use crate::drivers::{e1000, rtl8168};

/// The memory registers of a card, mapped at `base`.
pub(super) struct Mmio {
    base: u64,
}

impl Mmio {
    /// `base` must stay mapped to the registers of the card.
    pub(super) fn new(base: u64) -> Self {
        Self { base }
    }

    fn get<T>(&self, offset: u32) -> T {
        unsafe { core::ptr::read_volatile((self.base + u64::from(offset)) as *const T) }
    }

    fn set<T>(&self, offset: u32, value: T) {
        unsafe { core::ptr::write_volatile((self.base + u64::from(offset)) as *mut T, value) }
    }
}

impl ::e1000::Registers for Mmio {
    fn read(&mut self, offset: u32) -> u32 {
        self.get(offset)
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.set(offset, value);
    }
}

impl ::rtl8168::Registers for Mmio {
    fn read8(&mut self, offset: u32) -> u8 {
        self.get(offset)
    }

    fn read16(&mut self, offset: u32) -> u16 {
        self.get(offset)
    }

    fn read32(&mut self, offset: u32) -> u32 {
        self.get(offset)
    }

    fn write8(&mut self, offset: u32, value: u8) {
        self.set(offset, value);
    }

    fn write16(&mut self, offset: u32, value: u16) {
        self.set(offset, value);
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.set(offset, value);
    }
}

/// Hands up to `limit` received frames to the network stack. The adapter is borrowed
/// anew for every frame, because the stack may answer through it.
pub(super) fn deliver(adapter: &mut impl Ethernet, buffer: &mut [u8], limit: usize) {
    for _ in 0..limit {
        match adapter.receive(buffer) {
            Ok(Some(length)) => crate::net::receive_frame(&buffer[..length]),
            Ok(None) => break,
            Err(EthernetError::BufferTooSmall | EthernetError::InvalidCount) => {}
            Err(_) => break,
        }
    }
}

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
    if realtek() {
        rtl8168::mac_address()
    } else {
        e1000::mac_address()
    }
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
