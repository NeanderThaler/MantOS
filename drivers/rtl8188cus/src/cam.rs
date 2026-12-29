//! RTL8192C CCMP key RAM. Register layout: FreeBSD rtwn `rtl8192c/r92c_reg.h`.

use crate::firmware::Registers;

const COMMAND: u16 = 0x670;
const WRITE: u16 = 0x674;
const READ: u16 = 0x678;
const SECURITY: u16 = 0x680;
const MAC_CONTROL_HIGH: u16 = 0x101;
const MAC_SECURITY_ENABLE: u8 = 1 << 1;
// Group receive uses a BSSID-matched CAM entry, not an indexed default slot.
const SECURITY_PROFILE: u8 = 0x4f;
const RX_GROUP_DEFAULT_KEY: u8 = 1 << 7;
const BUSY: u32 = 1 << 31;
const WRITE_COMMAND: u32 = 1 << 16;
const VALID_CCMP: u32 = (1 << 15) | (4 << 2);
const GROUP: u32 = 1 << 6;
const PAIRWISE_SLOT: u8 = 4;
const GROUP_SLOT: u8 = 5;

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    Timeout,
    Mismatch(u16),
    ControlMismatch { slot: u8, fields: ControlFields },
}

/// Reports which parts of a control word differ, without exposing register
/// contents: a stale CAM readback latch could contain a key word.
#[derive(Debug, Eq, PartialEq)]
pub struct ControlFields {
    pub valid: bool,
    pub cipher_or_key_id: bool,
    pub address: bool,
    pub other: bool,
}

impl ControlFields {
    fn changed(diff: u32) -> Self {
        const VALID: u32 = 1 << 15;
        const CIPHER_AND_ID: u32 = 0x1f;
        const ADDRESS: u32 = 0xffff_0000;
        Self {
            valid: diff & VALID != 0,
            cipher_or_key_id: diff & CIPHER_AND_ID != 0,
            address: diff & ADDRESS != 0,
            other: diff & !(VALID | CIPHER_AND_ID | ADDRESS) != 0,
        }
    }
}

fn write<R: Registers>(io: &mut R, register: u16, value: u32) -> Result<(), Error<R::Error>> {
    io.write(register, &value.to_le_bytes())
        .map_err(Error::Transport)
}

fn read<R: Registers>(io: &mut R, register: u16) -> Result<u32, Error<R::Error>> {
    let mut bytes = [0; 4];
    io.read(register, &mut bytes).map_err(Error::Transport)?;
    Ok(u32::from_le_bytes(bytes))
}

fn wait<R: Registers>(io: &mut R) -> Result<(), Error<R::Error>> {
    for _ in 0..8 {
        if read(io, COMMAND)? & BUSY == 0 {
            return Ok(());
        }
    }
    Err(Error::Timeout)
}

fn set<R: Registers>(io: &mut R, address: u16, value: u32) -> Result<(), Error<R::Error>> {
    wait(io)?;
    write(io, WRITE, value)?;
    write(io, COMMAND, BUSY | WRITE_COMMAND | u32::from(address))?;
    wait(io)
}

fn verify<R: Registers>(io: &mut R, address: u16, value: u32) -> Result<(), Error<R::Error>> {
    let mut diff = 0;
    for _ in 0..3 {
        write(io, COMMAND, BUSY | u32::from(address))?;
        wait(io)?;
        diff = read(io, READ)? ^ value;
        if diff == 0 {
            return Ok(());
        }
    }
    if address % 8 == 0 {
        return Err(Error::ControlMismatch {
            slot: (address / 8) as u8,
            fields: ControlFields::changed(diff),
        });
    }
    Err(Error::Mismatch(address))
}

/// Fresh association only. Invalidates the entry before replacing it and
/// publishes the valid bit only after the address and all key words are set.
fn install<R: Registers>(
    io: &mut R,
    slot: u8,
    key_id: u8,
    flags: u32,
    address: [u8; 6],
    key: &[u8; 16],
) -> Result<(), Error<R::Error>> {
    let word = u16::from(slot) * 8;
    set(io, word, 0)?;
    set(
        io,
        word + 1,
        u32::from_le_bytes([address[2], address[3], address[4], address[5]]),
    )?;
    for (i, bytes) in key.chunks_exact(4).enumerate() {
        set(
            io,
            word + 2 + i as u16,
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        )?;
    }
    set(io, word + 6, 0)?;
    set(io, word + 7, 0)?;
    let address_low = u32::from(u16::from_le_bytes([address[0], address[1]]));
    let control = VALID_CCMP | flags | u32::from(key_id) | (address_low << 16);
    set(io, word, control)?;
    verify(io, word, control)?;
    verify(
        io,
        word + 1,
        u32::from_le_bytes([address[2], address[3], address[4], address[5]]),
    )?;
    for (i, bytes) in key.chunks_exact(4).enumerate() {
        verify(
            io,
            word + 2 + i as u16,
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        )?;
    }
    Ok(())
}

pub fn pairwise<R: Registers>(
    io: &mut R,
    ap: [u8; 6],
    key: &[u8; 16],
) -> Result<(), Error<R::Error>> {
    install(io, PAIRWISE_SLOT, 0, 0, ap, key)
}

pub fn group<R: Registers>(
    io: &mut R,
    ap: [u8; 6],
    id: u8,
    key: &[u8; 16],
) -> Result<(), Error<R::Error>> {
    if id >= 4 {
        return Err(Error::Mismatch(u16::from(id)));
    }
    // The RTL8192CU rtl8xxxu profile matches group entries by BSSID and
    // an explicit group flag; the CCMP key ID is not the CAM slot number.
    install(io, GROUP_SLOT, id, GROUP, ap, key)
}

/// Enable hardware encryption and decryption for protected data.
pub fn enable_data<R: Registers>(io: &mut R) -> Result<(), Error<R::Error>> {
    let mut control = [0];
    io.read(MAC_CONTROL_HIGH, &mut control).map_err(Error::Transport)?;
    io.write(MAC_CONTROL_HIGH, &[control[0] | MAC_SECURITY_ENABLE])
        .map_err(Error::Transport)?;
    io.write(SECURITY, &[SECURITY_PROFILE]).map_err(Error::Transport)?;
    for (register, mask, expected) in [
        (MAC_CONTROL_HIGH, MAC_SECURITY_ENABLE, MAC_SECURITY_ENABLE),
        (SECURITY, SECURITY_PROFILE | RX_GROUP_DEFAULT_KEY, SECURITY_PROFILE),
    ] {
        let mut value = [0];
        io.read(register, &mut value).map_err(Error::Transport)?;
        if value[0] & mask != expected {
            return Err(Error::Mismatch(register));
        }
    }
    Ok(())
}

pub fn clear<R: Registers>(io: &mut R) -> Result<(), Error<R::Error>> {
    io.write(SECURITY, &[0]).map_err(Error::Transport)?;
    wait(io)?;
    write(io, COMMAND, BUSY | (1 << 30))?;
    wait(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        ram: [u32; 48],
        staged: u32,
        selected: usize,
        fail_read: bool,
    }

    impl Registers for Fake {
        type Error = ();
        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            let value = u32::from_le_bytes(bytes.try_into().map_err(|_| ())?);
            match register {
                WRITE => self.staged = value,
                COMMAND => {
                    self.selected = (value & 0xffff) as usize;
                    if value & WRITE_COMMAND != 0 {
                        self.ram[self.selected] = self.staged;
                    }
                }
                _ => return Err(()),
            }
            Ok(())
        }
        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            let value = match register {
                COMMAND => 0,
                READ => self.ram[self.selected] ^ u32::from(self.fail_read),
                _ => return Err(()),
            };
            bytes.copy_from_slice(&value.to_le_bytes());
            Ok(())
        }
    }

    #[test]
    fn pairwise_and_group_do_not_overlap_and_verify_the_written_words() {
        let mut io = Fake {
            ram: [0; 48],
            staged: 0,
            selected: 0,
            fail_read: false,
        };
        pairwise(&mut io, [2, 3, 4, 5, 6, 7], &[0x12; 16]).unwrap();
        group(&mut io, [2, 3, 4, 5, 6, 7], 2, &[0x34; 16]).unwrap();
        assert_eq!(
            &io.ram[32..38],
            &[0x03028010, 0x07060504, 0x12121212, 0x12121212, 0x12121212, 0x12121212]
        );
        assert_eq!(&io.ram[40..43], &[0x03028052, 0x07060504, 0x34343434]);
        assert_eq!(&io.ram[16..24], &[0; 8]);
        io.fail_read = true;
        assert_eq!(
            pairwise(&mut io, [2; 6], &[1; 16]),
            Err(Error::ControlMismatch {
                slot: 4,
                fields: ControlFields {
                    valid: false,
                    cipher_or_key_id: true,
                    address: false,
                    other: false,
                }
            })
        );
        assert_ne!(io.ram[32] & VALID_CCMP, 0);
    }
}
