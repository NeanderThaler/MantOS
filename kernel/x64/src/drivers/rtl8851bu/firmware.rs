#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FirmwareCandidate {
    pub filename: &'static str,
    pub format: u8,
}

pub static FIRMWARE_CANDIDATES: [FirmwareCandidate; 2] = [
    FirmwareCandidate {
        filename: "rtw89/rtw8851b_fw-1.bin",
        format: 1,
    },
    FirmwareCandidate {
        filename: "rtw89/rtw8851b_fw.bin",
        format: 0,
    },
];

pub fn candidates() -> &'static [FirmwareCandidate] {
    &FIRMWARE_CANDIDATES
}

pub fn select_firmware<F>(mut exists: F) -> Option<&'static FirmwareCandidate>
where
    F: FnMut(&str) -> bool,
{
    for candidate in candidates() {
        if exists(candidate.filename) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tries_format_one_before_format_zero() {
        assert_eq!(candidates()[0].filename, "rtw89/rtw8851b_fw-1.bin");
        assert_eq!(candidates()[0].format, 1);
        assert_eq!(candidates()[1].filename, "rtw89/rtw8851b_fw.bin");
        assert_eq!(candidates()[1].format, 0);

        let selected = select_firmware(|_| true).unwrap();
        assert_eq!(selected.filename, "rtw89/rtw8851b_fw-1.bin");
    }

    #[test]
    fn falls_back_to_format_zero() {
        let selected = select_firmware(|name| name == "rtw89/rtw8851b_fw.bin").unwrap();
        assert_eq!(selected.format, 0);
        assert!(select_firmware(|_| false).is_none());
    }
}
