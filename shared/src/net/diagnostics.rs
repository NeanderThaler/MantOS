//! Architecture-independent MANT diagnostic event encoding.

pub const HEADER_LEN: usize = 20;
pub const MAX_PACKET_LEN: usize = 512;
pub const MAX_TEXT_LEN: usize = MAX_PACKET_LEN - HEADER_LEN;

#[derive(Clone, Copy)]
pub struct Labels<'a> {
    pub boot: &'a str,
    pub link_up: &'a str,
    pub alive: &'a str,
}

#[derive(Clone, Copy)]
pub struct Event<'a> {
    pub kind: u8,
    pub text: &'a str,
}

/// Encodes one v1 event without writing outside the returned packet length.
pub fn encode(
    buffer: &mut [u8],
    run_id: u32,
    sequence: u32,
    elapsed_ms: u32,
    kind: u8,
    text: &str,
) -> Option<usize> {
    let length = HEADER_LEN.checked_add(text.len())?;
    if length > MAX_PACKET_LEN {
        return None;
    }
    let packet = buffer.get_mut(..length)?;
    packet[..4].copy_from_slice(b"MANT");
    packet[4] = 1;
    packet[5] = kind;
    packet[6..8].copy_from_slice(&(text.len() as u16).to_be_bytes());
    packet[8..12].copy_from_slice(&run_id.to_be_bytes());
    packet[12..16].copy_from_slice(&sequence.to_be_bytes());
    packet[16..20].copy_from_slice(&elapsed_ms.to_be_bytes());
    packet[HEADER_LEN..].copy_from_slice(text.as_bytes());
    Some(length)
}

/// Selects the six events in the finite link/heartbeat trial profile.
pub fn trial_event<'a>(sequence: u32, labels: Labels<'a>) -> Option<Event<'a>> {
    let (kind, text) = match sequence {
        0 => (1, labels.boot),
        1 => (2, labels.link_up),
        2..=5 => (3, labels.alive),
        _ => return None,
    };
    Some(Event { kind, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_encoding_matches_the_wire_contract() {
        let mut buffer = [0xa5; 64];
        let length = encode(&mut buffer, 0x0102_0304, 3, 500, 2, "abc").unwrap();
        assert_eq!(length, 23);
        assert_eq!(
            &buffer[..length],
            b"MANT\x01\x02\x00\x03\x01\x02\x03\x04\0\0\0\x03\0\0\x01\xf4abc"
        );
    }

    #[test]
    fn event_encoding_rejects_oversize_and_short_buffers() {
        let mut buffer = [0xa5; 512];
        assert_eq!(encode(&mut buffer, 1, 0, 0, 1, &"x".repeat(493)), None);
        assert!(buffer.iter().all(|byte| *byte == 0xa5));
        assert_eq!(encode(&mut buffer[..22], 1, 0, 0, 1, "abc"), None);
    }

    #[test]
    fn trial_profile_uses_target_labels_for_all_six_events() {
        let labels = Labels {
            boot: "boot-label",
            link_up: "link-label",
            alive: "alive-label",
        };
        for sequence in 0..=5 {
            let event = trial_event(sequence, labels).unwrap();
            assert_eq!(
                event.kind,
                if sequence == 0 { 1 } else if sequence == 1 { 2 } else { 3 }
            );
            let expected = match sequence {
                0 => labels.boot,
                1 => labels.link_up,
                _ => labels.alive,
            };
            assert_eq!(event.text, expected);
        }
        assert!(trial_event(6, labels).is_none());
    }
}
