//! Validation of the firmware's framebuffer description.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Response {
    pub address: u32,
    pub size: u32,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub order: u32,
    pub offset_x: u32,
    pub offset_y: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Framebuffer {
    pub address: usize,
    pub size: usize,
    pub pitch: usize,
    pub width: usize,
    pub height: usize,
}

pub fn tag_response_ok(response: u32, length: usize) -> bool {
    response & 0x8000_0000 != 0 && response & 0x7fff == length as u32
}

pub fn check_response(
    response: Response,
    width: u32,
    height: u32,
    ram: &[(u64, u64)],
) -> Option<Framebuffer> {
    if response.width != width
        || response.height != height
        || response.depth != 16
        || response.order != 1
        || response.offset_x != 0
        || response.offset_y != 0
        || u64::from(response.pitch) < u64::from(width) * 2
        || response.pitch % 2 != 0
        || response.pitch > 16384
    {
        return None;
    }
    let address = u64::from(response.address & 0x3fff_ffff);
    let size = u64::from(response.size);
    let end = address.checked_add(size)?;
    let needed = u64::from(response.pitch).checked_mul(u64::from(height))?;
    if address & 4095 != 0
        || end > 0x2000_0000
        || size < needed
        || size > 16 * 1024 * 1024
        || ram.iter().any(|(base, length)| {
            *length != 0 && address < base.saturating_add(*length) && *base < end
        })
    {
        return None;
    }
    Some(Framebuffer {
        address: address as usize,
        size: size as usize,
        pitch: response.pitch as usize,
        width: width as usize,
        height: height as usize,
    })
}

pub fn display_size(width: u32, height: u32) -> Option<(u32, u32)> {
    if width == 0 && height == 0 {
        return None;
    }
    if width == 0 || height == 0 || width > 7680 || height > 4320 {
        return None;
    }
    let half = (width / 2, height / 2);
    if width % 2 == 0
        && height % 2 == 0
        && (640..=1280).contains(&half.0)
        && (400..=800).contains(&half.1)
    {
        Some(half)
    } else {
        Some((1024, 768))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response() -> Response {
        Response {
            address: 0xdc00_0000,
            size: 1024 * 768 * 2,
            pitch: 2048,
            width: 1024,
            height: 768,
            depth: 16,
            order: 1,
            offset_x: 0,
            offset_y: 0,
        }
    }

    #[test]
    fn accepts_bus_aliases_and_rejects_bad_firmware_answers() {
        let ram = [(0, 0x1c00_0000)];
        assert!(check_response(response(), 1024, 768, &ram).is_some());
        for address in [0x5c00_0000, 0x9c00_0000, 0xdc00_0000] {
            let mut answer = response();
            answer.address = address;
            assert!(check_response(answer, 1024, 768, &ram).is_some());
        }
        for (field, value) in [
            ("depth", 24),
            ("order", 0),
            ("pitch", 1023),
            ("size", 1),
            ("address", 0x1000_0000),
            ("offset_x", 1),
        ] {
            let mut answer = response();
            match field {
                "depth" => answer.depth = value,
                "order" => answer.order = value,
                "pitch" => answer.pitch = value,
                "size" => answer.size = value,
                "address" => answer.address = value,
                "offset_x" => answer.offset_x = value,
                _ => unreachable!(),
            }
            assert!(check_response(answer, 1024, 768, &ram).is_none(), "{field}");
        }
    }

    #[test]
    fn checks_response_bits_lengths_and_ram_ranges() {
        assert!(tag_response_ok(0x8000_0008, 8));
        assert!(!tag_response_ok(0, 8));
        assert!(!tag_response_ok(0x8000_0004, 8));
        let ram = [(0, 0x1000), (0x2000, 0x1000)];
        let mut answer = response();
        answer.address = 0xd000_2000;
        answer.size = 0x1000;
        assert!(check_response(answer, 1024, 768, &ram).is_none());
        answer.address = 0xe000_0000;
        assert!(check_response(answer, 1024, 768, &ram).is_none());
    }

    #[test]
    fn chooses_half_size_only_inside_the_supported_range() {
        assert_eq!(display_size(1920, 1200), Some((960, 600)));
        assert_eq!(display_size(640, 480), Some((1024, 768)));
        assert_eq!(display_size(0, 0), None);
        assert_eq!(display_size(1920, 0), None);
    }
}
