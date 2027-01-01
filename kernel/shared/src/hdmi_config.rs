//! Validation of the firmware's framebuffer description.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Response {
    pub address: u32,
    pub size: u32,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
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
    pub depth: u32,
}

pub fn tag_response_ok(response: u32, length: usize) -> bool {
    response & 0x8000_0000 != 0 && response & 0x7fff == length as u32
}

pub fn check_response(response: Response, ram: &[(u64, u64)]) -> Option<Framebuffer> {
    let bytes = match response.depth {
        16 | 32 => u64::from(response.depth) / 8,
        _ => return None,
    };
    if u64::from(response.pitch) < u64::from(response.width) * bytes
        || response.pitch % bytes as u32 != 0
        || response.pitch > 16384
    {
        return None;
    }
    let address = u64::from(response.address & 0x3fff_ffff);
    let size = u64::from(response.size);
    let end = address.checked_add(size)?;
    let needed = u64::from(response.pitch).checked_mul(u64::from(response.height))?;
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
        width: response.width as usize,
        height: response.height as usize,
        depth: response.depth,
    })
}

/// The native size of a desktop framebuffer. The text console deliberately uses
/// smaller modes; the desktop must not silently change the monitor's resolution.
pub fn native_size(width: u32, height: u32) -> Option<(u32, u32)> {
    if (800..=2560).contains(&width) && (600..=1600).contains(&height) {
        Some((width, height))
    } else {
        None
    }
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
        && (960..=1280).contains(&half.0)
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
            offset_x: 0,
            offset_y: 0,
        }
    }

    #[test]
    fn accepts_bus_aliases_and_rejects_bad_memory_answers() {
        let ram = [(0, 0x1c00_0000)];
        assert!(check_response(response(), &ram).is_some());
        for address in [0x5c00_0000, 0x9c00_0000, 0xdc00_0000] {
            let mut answer = response();
            answer.address = address;
            assert!(check_response(answer, &ram).is_some());
        }
        for (field, value) in [
            ("depth", 24),
            ("pitch", 1023),
            ("size", 1),
            ("address", 0x1000_0000),
        ] {
            let mut answer = response();
            match field {
                "depth" => answer.depth = value,
                "pitch" => answer.pitch = value,
                "size" => answer.size = value,
                "address" => answer.address = value,
                _ => unreachable!(),
            }
            assert!(check_response(answer, &ram).is_none(), "{field}");
        }
    }

    #[test]
    fn checks_response_bits_lengths_and_ram_ranges() {
        assert!(tag_response_ok(0x8000_0008, 8));
        assert!(!tag_response_ok(0, 8));
        assert!(!tag_response_ok(0x8000_0004, 8));
        let ram = [(0, 0x1000), (0x2000, 0x1000)];
        let mut answer = response();
        answer.address = 0xc000_2000;
        answer.size = 0x1000;
        answer.width = 1;
        answer.height = 1;
        answer.pitch = 2;
        assert!(check_response(answer, &ram).is_none());
        answer.address = 0xe000_0000;
        assert!(check_response(answer, &ram).is_none());
    }

    #[test]
    fn chooses_a_full_width_picture_and_keeps_short_rows() {
        assert_eq!(display_size(1920, 1200), Some((960, 600)));
        assert_eq!(display_size(1920, 800), Some((960, 400)));
        assert_eq!(display_size(640, 480), Some((1024, 768)));
        assert_eq!(display_size(1280, 800), Some((1024, 768)));
        assert_eq!(display_size(0, 0), None);
        assert_eq!(display_size(1920, 0), None);
    }

    #[test]
    fn accepts_a_padded_32_bit_desktop_framebuffer() {
        let mut graphics = response();
        graphics.depth = 32;
        graphics.pitch = 1024 * 4 + 16;
        graphics.size = graphics.pitch * 768;
        let framebuffer = check_response(graphics, &[]).unwrap();
        assert_eq!(framebuffer.depth, 32);
        assert_eq!(framebuffer.pitch, 1024 * 4 + 16);
        graphics.pitch = 1024 * 2;
        assert!(check_response(graphics, &[]).is_none());
    }

    #[test]
    fn desktop_uses_the_native_mode_without_text_console_fallback() {
        assert_eq!(native_size(1920, 1080), Some((1920, 1080)));
        assert_eq!(native_size(800, 600), Some((800, 600)));
        assert_eq!(native_size(0, 0), None);
        assert_eq!(native_size(1920, 0), None);
        assert_eq!(native_size(640, 480), None);
        assert_eq!(native_size(100, 100), None);
    }
}
