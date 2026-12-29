//! Polled LAN9514 Ethernet, one Ethernet frame per high-speed USB transfer.

use crate::usb::{Device, Error, Host, Setup};

const TX_CFG: u16 = 0x10;
const HW_CFG: u16 = 0x14;
const PM_CTRL: u16 = 0x20;
const MAC_CR: u16 = 0x100;
const ADDRH: u16 = 0x104;
const ADDRL: u16 = 0x108;
const MII_ADDR: u16 = 0x114;
const MII_DATA: u16 = 0x118;
const VLAN1: u16 = 0x120;
const COE_CR: u16 = 0x130;

const LITE_RESET: u32 = 1 << 3;
const PHY_RESET: u32 = 1 << 4;
const BULK_IN_EMPTY_RESPONSE: u32 = 1 << 12;
const RX_OFFSET: u32 = 3 << 9;
const MULTI_FRAME: u32 = 1 << 5;
const BURST_ENABLE: u32 = 1 << 1;
const MAC_FULL_DUPLEX: u32 = 1 << 20;
const MAC_DISABLE_RX_OWN: u32 = 1 << 23;
const MAC_TX: u32 = 1 << 3;
const MAC_ALL_MULTICAST: u32 = 1 << 19; // IPv6 solicited-node multicast
const MAC_RX: u32 = 1 << 2;
const TX_ON: u32 = 1 << 2;

const INTERNAL_PHY: u32 = 1 << 11;
const MII_WRITE: u32 = 2;
const MII_BUSY: u32 = 1;
const PHY_CONTROL: u8 = 0;
const PHY_STATUS: u8 = 1;
const PHY_ADVERTISE: u8 = 4;
const PHY_SPECIAL_MODES: u8 = 18;
const PHY_SPECIAL: u8 = 31;
const PHY_SOFT_RESET: u16 = 0x8000;
const PHY_MODE_MASK: u16 = 0x00e0;
const PHY_MODE_POWERDOWN: u16 = 0x00c0;
const PHY_MODE_ALL: u16 = 0x00e0;
const LINK_UP: u16 = 1 << 2;
const NEGOTIATED: u16 = 1 << 5;

const MAX_FRAME: usize = 1518; // Includes an optional VLAN tag, excludes FCS.
const TX_FIRST_LAST: u32 = 0x3000;
const RX_ERROR: u32 = 1 << 15;
const FCS: usize = 4;

struct Registers<'a, H> {
    host: &'a mut H,
    address: u8,
}

impl<H: Host> Registers<'_, H> {
    fn transfer(&mut self, index: u16, write: Option<u32>) -> Result<u32, Error> {
        let (request_type, request) = if write.is_some() {
            (0x40, 0xa0)
        } else {
            (0xc0, 0xa1)
        };
        let setup = Setup {
            request_type,
            request,
            value: 0,
            index,
        };
        let mut data = write.unwrap_or_default().to_le_bytes();
        if self.host.control(self.address, setup, &mut data)? != 4 {
            return Err(Error::Transfer);
        }
        Ok(u32::from_le_bytes(data))
    }

    fn read(&mut self, index: u16) -> Result<u32, Error> {
        self.transfer(index, None)
    }

    fn write(&mut self, index: u16, value: u32) -> Result<(), Error> {
        self.transfer(index, Some(value)).map(|_| ())
    }

    fn wait_clear(&mut self, index: u16, bits: u32, delay: u32) -> Result<u32, Error> {
        for _ in 0..100 {
            self.host.delay_us(delay)?;
            let value = self.read(index)?;
            if value & bits == 0 {
                return Ok(value);
            }
        }
        Err(Error::Timeout)
    }

    fn phy_command(&mut self, reg: u8, write: Option<u16>) -> Result<(), Error> {
        self.wait_clear(MII_ADDR, MII_BUSY, 10)?;
        let mut command = INTERNAL_PHY | (u32::from(reg) << 6) | MII_BUSY;
        if let Some(value) = write {
            self.write(MII_DATA, u32::from(value))?;
            command |= MII_WRITE;
        }
        self.write(MII_ADDR, command)?;
        self.wait_clear(MII_ADDR, MII_BUSY, 10)?;
        Ok(())
    }

    fn phy_read(&mut self, reg: u8) -> Result<u16, Error> {
        self.phy_command(reg, None)?;
        Ok(self.read(MII_DATA)? as u16)
    }

    fn phy_wait_clear(&mut self, reg: u8, bits: u16) -> Result<(), Error> {
        for _ in 0..12 {
            self.host.delay_us(50_000)?;
            if self.phy_read(reg)? & bits == 0 {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    fn prepare_phy(&mut self) -> Result<(), Error> {
        let modes = self.phy_read(PHY_SPECIAL_MODES)?;
        if modes & PHY_MODE_MASK == PHY_MODE_POWERDOWN {
            self.phy_command(PHY_SPECIAL_MODES, Some(modes | PHY_MODE_ALL))?;
        }
        self.phy_command(PHY_CONTROL, Some(PHY_SOFT_RESET))?;
        self.phy_wait_clear(PHY_CONTROL, PHY_SOFT_RESET)?;
        // Advertise 10/100, half and full duplex, without pause frames.
        self.phy_command(PHY_ADVERTISE, Some(0x01e1))?;
        self.phy_command(PHY_CONTROL, Some(0x1200))
    }
}

/// Configures the USB function and PHY without waiting for a network link.
pub fn prepare(host: &mut impl Host, device: Device, mac: [u8; 6]) -> Result<(), Error> {
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err(Error::Unsupported);
    }
    let mut regs = Registers {
        host,
        address: device.address,
    };
    regs.write(HW_CFG, LITE_RESET)?;
    let cfg = regs.wait_clear(HW_CFG, LITE_RESET, 10_000)?;
    regs.write(PM_CTRL, PHY_RESET)?;
    regs.wait_clear(PM_CTRL, PHY_RESET, 10_000)?;

    let [a, b, c, d, e, f] = mac;
    regs.write(ADDRL, u32::from_le_bytes([a, b, c, d]))?;
    regs.write(ADDRH, u32::from_le_bytes([e, f, 0, 0]))?;
    // No RX alignment gap, extra frames or checksum trailer.
    let cfg = (cfg | BULK_IN_EMPTY_RESPONSE) & !(RX_OFFSET | MULTI_FRAME | BURST_ENABLE);
    regs.write(HW_CFG, cfg)?;
    regs.write(COE_CR, 0)?;
    regs.write(VLAN1, 0x8100)?;
    regs.prepare_phy()
}

/// Configures and negotiates an adapter for the finite Ethernet trial.
// Only mantos-ethernet uses it, not the system's USB thread.
#[cfg_attr(feature = "usb-thread", allow(dead_code))]
pub fn init(host: &mut impl Host, device: Device, mac: [u8; 6]) -> Result<(), Error> {
    prepare(host, device, mac)?;
    for _ in 0..100 {
        host.delay_us(50_000)?;
        if check_link(host, device, false)? {
            return Ok(());
        }
    }
    Err(Error::Link)
}

/// Returns whether the cable is connected and the speed is agreed. While the chip
/// negotiates, it reports no link; it starts again by itself with each new cable.
///
/// `active` tells that the last check was successful. The MAC is only set up for a
/// new connection, because this interrupts receiving.
pub fn check_link(host: &mut impl Host, device: Device, active: bool) -> Result<bool, Error> {
    let mut regs = Registers {
        host,
        address: device.address,
    };
    // A lost link is kept until the first read; the second gives the current state.
    let lasted = regs.phy_read(PHY_STATUS)? & LINK_UP != 0;
    let status = regs.phy_read(PHY_STATUS)?;
    if status & (LINK_UP | NEGOTIATED) != (LINK_UP | NEGOTIATED) {
        return Ok(false);
    }
    if active && lasted {
        return Ok(true);
    }
    let mode = match regs.phy_read(PHY_SPECIAL)? & 0x1c {
        0x14 | 0x18 => MAC_FULL_DUPLEX,
        0x04 | 0x08 => MAC_DISABLE_RX_OWN,
        _ => return Err(Error::Link),
    };
    regs.write(MAC_CR, mode | MAC_TX)?;
    regs.write(TX_CFG, TX_ON)?;
    regs.write(MAC_CR, mode | MAC_TX | MAC_RX | MAC_ALL_MULTICAST)?;
    Ok(true)
}

/// Device registers, then PHY registers, for diagnostics. Changes no settings.
#[cfg(feature = "ethernet-log")]
pub fn snapshot(host: &mut impl Host, device: Device) -> Result<[(&'static str, u32); 12], Error> {
    let mut regs = Registers {
        host,
        address: device.address,
    };
    Ok([
        ("id", regs.read(0x00)?),
        ("int", regs.read(0x08)?),
        ("hw", regs.read(HW_CFG)?),
        ("rxf", regs.read(0x18)?),
        ("txf", regs.read(0x1c)?),
        ("mac", regs.read(MAC_CR)?),
        ("bmcr", regs.phy_read(PHY_CONTROL)?.into()),
        ("bmsr", regs.phy_read(PHY_STATUS)?.into()),
        ("adv", regs.phy_read(PHY_ADVERTISE)?.into()),
        ("lpa", regs.phy_read(5)?.into()),
        ("modes", regs.phy_read(PHY_SPECIAL_MODES)?.into()),
        ("phy31", regs.phy_read(PHY_SPECIAL)?.into()),
    ])
}

/// Send a frame without FCS. Hardware supplies short-frame padding and CRC.
pub fn transmit(host: &mut impl Host, device: Device, frame: &[u8]) -> Result<(), Error> {
    if !(14..=MAX_FRAME).contains(&frame.len()) {
        return Err(Error::Buffer);
    }
    let mut data = [0; 8 + MAX_FRAME];
    let len = frame.len() as u32;
    data[..4].copy_from_slice(&(TX_FIRST_LAST | len).to_le_bytes());
    data[4..8].copy_from_slice(&len.to_le_bytes());
    let end = 8 + frame.len();
    data[8..end].copy_from_slice(frame);
    host.bulk_out(device, &data[..end])?;
    if end % 512 == 0 {
        host.bulk_out(device, &[])?;
    }
    Ok(())
}

/// Poll once. An empty USB transfer yields zero; host errors propagate.
pub fn receive(host: &mut impl Host, device: Device, frame: &mut [u8]) -> Result<usize, Error> {
    let mut data = [0; 3 * 512];
    let count = host.bulk_in(device, &mut data)?;
    if count == 0 {
        return Ok(0);
    }
    if !(4..=data.len()).contains(&count) {
        return Err(Error::Transfer);
    }
    let status = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let size = ((status >> 16) & 0x3fff) as usize;
    if status & RX_ERROR != 0 || !(14 + FCS..=MAX_FRAME + FCS).contains(&size) {
        return Err(Error::Transfer);
    }
    let end = 4 + size;
    if count < end {
        return Err(Error::Transfer);
    }
    let len = size - FCS;
    if frame.len() < len {
        return Err(Error::Buffer);
    }
    frame[..len].copy_from_slice(&data[4..4 + len]);
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: Device = Device {
        address: 7,
        bulk_in: 1,
        bulk_out: 2,
    };
    const MAC: [u8; 6] = [2, 1, 2, 3, 4, 5];

    struct Fake {
        regs: [u32; 80],
        phy: [u16; 32],
        stuck: Option<u16>,
        stuck_phy_reset: bool,
        cable: bool,
        negotiating: bool,
        negotiation_stuck: bool,
        control_len: usize,
        elapsed: u32,
        data: [u8; 1536],
        count: usize,
        zlp: bool,
    }

    impl Fake {
        fn new() -> Self {
            let mut phy = [0; 32];
            phy[1] = LINK_UP;
            phy[31] = 0x18;
            Self {
                regs: [0; 80],
                phy,
                stuck: None,
                stuck_phy_reset: false,
                cable: true,
                negotiating: true,
                negotiation_stuck: false,
                control_len: 4,
                elapsed: 0,
                data: [0; 1536],
                count: 0,
                zlp: false,
            }
        }
    }

    impl Host for Fake {
        fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
            assert_eq!(address, DEVICE.address);
            assert_eq!(setup.value, 0);
            assert_eq!(setup.index % 4, 0);
            assert_eq!(data.len(), 4);
            let reg = setup.index as usize / 4;
            match (setup.request_type, setup.request) {
                (0xc0, 0xa1) => data.copy_from_slice(&self.regs[reg].to_le_bytes()),
                (0x40, 0xa0) => {
                    let value = u32::from_le_bytes(data.try_into().unwrap());
                    self.regs[reg] = value;
                    if self.stuck != Some(setup.index) {
                        match setup.index {
                            0x14 if value == 8 => self.regs[reg] = 0x622,
                            0x20 if value == 16 => self.regs[reg] = 0,
                            0x114 => {
                                assert_eq!(value >> 11, 1);
                                assert_eq!(value & 1, 1);
                                let phy_reg = (value as usize >> 6) & 31;
                                if value & 2 != 0 {
                                    let phy_value = self.regs[0x118 / 4] as u16;
                                    self.phy[phy_reg] = if phy_reg == PHY_CONTROL as usize
                                        && phy_value & PHY_SOFT_RESET != 0
                                        && !self.stuck_phy_reset
                                    {
                                        0
                                    } else {
                                        phy_value
                                    };
                                } else {
                                    if phy_reg == PHY_STATUS as usize {
                                        if self.cable {
                                            self.phy[phy_reg] |= LINK_UP;
                                        } else {
                                            self.phy[phy_reg] &= !LINK_UP;
                                        }
                                    }
                                    self.regs[0x118 / 4] = u32::from(self.phy[phy_reg]);
                                }
                                self.regs[reg] &= !1;
                            }
                            _ => {}
                        }
                    }
                }
                _ => panic!("unexpected control request"),
            }
            Ok(self.control_len)
        }

        fn bulk_out(&mut self, device: Device, data: &[u8]) -> Result<(), Error> {
            assert_eq!(device, DEVICE);
            if data.is_empty() {
                assert!(!self.zlp && self.count > 0);
                self.zlp = true;
            } else {
                self.data[..data.len()].copy_from_slice(data);
                self.count = data.len();
            }
            Ok(())
        }

        fn bulk_in(&mut self, device: Device, data: &mut [u8]) -> Result<usize, Error> {
            assert_eq!(device, DEVICE);
            let n = self.count.min(data.len());
            data[..n].copy_from_slice(&self.data[..n]);
            Ok(self.count)
        }

        fn delay_us(&mut self, us: u32) -> Result<(), Error> {
            self.elapsed += us;
            assert!(self.elapsed < 6_000_000);
            if self.negotiating
                && !self.negotiation_stuck
                && us == 50_000
                && self.phy[PHY_CONTROL as usize] == 0x1200
            {
                self.negotiating = false;
                self.phy[PHY_STATUS as usize] |= NEGOTIATED;
            }
            if !self.cable {
                self.phy[PHY_STATUS as usize] &= !LINK_UP;
            } else {
                self.phy[PHY_STATUS as usize] |= LINK_UP;
            }
            Ok(())
        }
    }

    #[test]
    fn configures_single_frame_io_and_negotiated_duplex() {
        for (speed, mode) in [(0x18, 0x10000c), (0x04, 0x80000c), (0x14, 0x10000c)] {
            let mut host = Fake::new();
            host.phy[18] = 0x00c0;
            host.phy[31] = speed;
            host.regs[0x130 / 4] = 0x10001;
            init(&mut host, DEVICE, MAC).unwrap();
            assert_eq!(host.regs[0x108 / 4], 0x03020102);
            assert_eq!(host.regs[0x104 / 4], 0x0504);
            assert_eq!(host.regs[0x14 / 4], 0x1000);
            assert_eq!(host.regs[0x130 / 4], 0);
            assert_eq!(host.phy[18], 0x00e0);
            assert_eq!(host.phy[4], 0x1e1);
            assert_eq!(host.phy[0], 0x1200);
            assert_eq!(host.regs[0x100 / 4], mode | MAC_ALL_MULTICAST);
            assert_eq!(host.regs[0x10 / 4], 4);
        }
    }

    #[test]
    fn prepare_allows_a_link_that_never_arrives() {
        let mut host = Fake::new();
        host.cable = false;
        prepare(&mut host, DEVICE, MAC).unwrap();
        for _ in 0..3 {
            assert_eq!(check_link(&mut host, DEVICE, false), Ok(false));
        }
    }

    #[test]
    fn a_link_is_set_up_once_after_each_negotiation() {
        let mut host = Fake::new();
        prepare(&mut host, DEVICE, MAC).unwrap();
        // A real chip reports no link while it negotiates.
        host.cable = false;
        assert_eq!(check_link(&mut host, DEVICE, false), Ok(false));
        host.cable = true;
        host.phy[PHY_STATUS as usize] &= !NEGOTIATED;
        assert_eq!(check_link(&mut host, DEVICE, false), Ok(false));
        assert_eq!(host.regs[MAC_CR as usize / 4], 0);

        host.phy[PHY_STATUS as usize] |= NEGOTIATED;
        host.phy[31] = 0x04;
        assert_eq!(check_link(&mut host, DEVICE, false), Ok(true));
        let half = MAC_DISABLE_RX_OWN | MAC_TX | MAC_RX | MAC_ALL_MULTICAST;
        assert_eq!(host.regs[MAC_CR as usize / 4], half);

        // Nothing is written while the link lasts.
        host.regs[MAC_CR as usize / 4] = 0x1234;
        assert_eq!(check_link(&mut host, DEVICE, true), Ok(true));
        assert_eq!(host.regs[MAC_CR as usize / 4], 0x1234);

        host.cable = false;
        assert_eq!(check_link(&mut host, DEVICE, true), Ok(false));
        host.cable = true;
        host.phy[31] = 0x18;
        assert_eq!(check_link(&mut host, DEVICE, false), Ok(true));
        let full = MAC_FULL_DUPLEX | MAC_TX | MAC_RX | MAC_ALL_MULTICAST;
        assert_eq!(host.regs[MAC_CR as usize / 4], full);
    }

    #[test]
    fn reset_mii_and_link_waits_are_bounded_before_enabling_tx() {
        for reg in [0x14, 0x20, 0x114] {
            let mut host = Fake::new();
            host.stuck = Some(reg);
            assert_eq!(init(&mut host, DEVICE, MAC), Err(Error::Timeout));
            assert!(host.elapsed > 0);
            assert_eq!(host.regs[0x10 / 4], 0);
        }
        let mut host = Fake::new();
        host.negotiation_stuck = true; // Carrier without completed negotiation.
        assert_eq!(init(&mut host, DEVICE, MAC), Err(Error::Link));
        assert!(host.elapsed >= 5_000_000);
        assert_eq!(host.regs[0x10 / 4], 0);

        let mut host = Fake::new();
        host.stuck_phy_reset = true;
        assert_eq!(init(&mut host, DEVICE, MAC), Err(Error::Timeout));
        assert!(host.elapsed >= 600_000);
        assert_eq!(host.regs[0x10 / 4], 0);
    }

    #[test]
    fn rejects_short_control_transfers() {
        let mut host = Fake::new();
        host.control_len = 3;
        assert_eq!(init(&mut host, DEVICE, MAC), Err(Error::Transfer));
    }

    #[test]
    fn sends_two_command_words_and_terminates_full_usb_packets() {
        let mut host = Fake::new();
        transmit(&mut host, DEVICE, &[0x55; 42]).unwrap();
        assert_eq!(host.count, 50);
        assert_eq!(&host.data[..8], &[42, 0x30, 0, 0, 42, 0, 0, 0]);
        assert_eq!(&host.data[8..50], &[0x55; 42]);
        assert!(!host.zlp);
        transmit(&mut host, DEVICE, &[0xaa; 504]).unwrap();
        assert_eq!(host.count, 512);
        assert_eq!(&host.data[..8], &[0xf8, 0x31, 0, 0, 0xf8, 1, 0, 0]);
        assert!(host.zlp);
        assert_eq!(transmit(&mut host, DEVICE, &[0; 13]), Err(Error::Buffer));
        assert_eq!(transmit(&mut host, DEVICE, &[0; 1519]), Err(Error::Buffer));
    }

    #[test]
    fn returns_only_the_frame_without_status_fcs_or_alignment_padding() {
        let mut host = Fake::new();
        let mut frame = [0; 64];
        assert_eq!(receive(&mut host, DEVICE, &mut frame), Ok(0));
        host.data[..4].copy_from_slice(&[0, 0x20, 65, 0]);
        host.data[4..65].fill(0x33);
        host.data[65..72].fill(0xff);
        for count in [69, 70, 72, 73] {
            host.count = count;
            assert_eq!(receive(&mut host, DEVICE, &mut frame), Ok(61));
            assert_eq!(&frame[..61], &[0x33; 61]);
            assert_eq!(&frame[61..], &[0; 3]);
        }
    }

    #[test]
    fn rejects_bad_rx_before_copying_any_data() {
        let mut host = Fake::new();
        let mut frame = [0xaa; 60];
        for (status, count) in [
            (0u32, 3),
            (0x0040_8002, 68),
            (0x0003_0000, 7),
            (0x0040_0000, 67),
            (0x0040_0000, 1537),
            (0x3fff_0000, 68),
        ] {
            host.data[..4].copy_from_slice(&status.to_le_bytes());
            host.count = count;
            assert_eq!(receive(&mut host, DEVICE, &mut frame), Err(Error::Transfer));
        }
        host.data[..4].copy_from_slice(&[0, 0, 65, 0]);
        host.count = 69;
        assert_eq!(receive(&mut host, DEVICE, &mut frame), Err(Error::Buffer));
        assert_eq!(frame, [0xaa; 60]);
    }
}
