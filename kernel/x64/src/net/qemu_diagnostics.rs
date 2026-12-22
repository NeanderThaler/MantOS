//! Opt-in QEMU E1000 diagnostic trial.
//!
//! QEMU supplies `opt/mantos/qemu-network` through fw_cfg.  The file is an
//! ASCII configuration record (with an optional trailing NUL); absence disables it.
//! No socket service or command channel is created by this module.

use mantos_core::net::{diagnostics, frame, ipv4};
use mantos_core::Ethernet;

use super::{GATEWAY_IP, MY_IP, NETMASK};
use crate::drivers::{e1000, timer};

#[cfg(all(not(test), target_os = "none"))]
use crate::drivers::port::{inb, outw};

const FW_CFG_SELECTOR: u16 = 0x510;
const FW_CFG_DATA: u16 = 0x511;
const FW_CFG_FILE_DIR: u16 = 0x19;
const FW_CFG_FILE_FIRST: u16 = 0x20;
const FW_CFG_NAME: &[u8] = b"opt/mantos/qemu-network";
const FW_CFG_ENTRY_LEN: usize = 64;
const MAX_FW_CFG_FILES: usize = 32;
const MAX_CONFIG_LEN: usize = 96;
const LOCAL_PORT: u16 = 5001;
const PEER_PORT: u16 = 5000;
const START_DELAY_TICKS: u64 = 80;
const EVENT_GAP_TICKS: u64 = 30;
const RETRY_TICKS: u64 = 5;
const CHALLENGE_LEN: usize = 32;
const CHALLENGE_MAGIC: &[u8; 8] = b"MTCH0001";
const ACK_MAGIC: &[u8; 8] = b"MTACK001";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Config {
    peer_ip: u32,
    peer_mac: [u8; 6],
    run_id: u32,
    timeout_ms: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Disabled,
    Sending,
    AwaitChallenge,
    Done,
    Failed,
}

static mut CONFIG: Option<Config> = None;
static mut STATE: State = State::Disabled;
static mut START_TICK: u64 = 0;
static mut NEXT_SEND_TICK: u64 = 0;
static mut NEXT_SEQUENCE: u32 = 0;

fn config() -> Option<Config> {
    unsafe { CONFIG }
}

fn state() -> State {
    unsafe { STATE }
}

fn set_state(value: State) {
    unsafe { STATE = value };
}

fn reset() {
    unsafe {
        CONFIG = None;
        STATE = State::Disabled;
        START_TICK = 0;
        NEXT_SEND_TICK = 0;
        NEXT_SEQUENCE = 0;
    }
}

fn parse_ipv4(text: &str) -> Option<u32> {
    let mut octets = [0u8; 4];
    let mut parts = text.split('.');
    for octet in &mut octets {
        *octet = parts.next()?.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(u32::from_be_bytes(octets))
}

fn parse_hex_byte(text: &str) -> Option<u8> {
    if text.len() != 2 {
        return None;
    }
    let mut value = 0u8;
    for byte in text.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        value = (value << 4) | digit;
    }
    Some(value)
}

fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut parts = text.split(':');
    for octet in &mut mac {
        *octet = parse_hex_byte(parts.next()?)?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(mac)
}

impl Config {
    fn parse(data: &[u8], local_ip: u32) -> Option<Self> {
        let end = data.iter().position(|byte| *byte == 0).unwrap_or(data.len());
        if data[end..].iter().any(|byte| *byte != 0) {
            return None;
        }
        let text = core::str::from_utf8(&data[..end]).ok()?;
        let mut fields = text.split_whitespace();
        if fields.next()? != "MQT1" {
            return None;
        }
        let peer_ip = parse_ipv4(fields.next()?)?;
        let peer_mac = parse_mac(fields.next()?)?;
        let run_id = fields.next()?.parse().ok()?;
        let timeout_ms = fields.next()?.parse().ok()?;
        if fields.next().is_some()
            || run_id == 0
            || !(1_000..=60_000).contains(&timeout_ms)
            || peer_ip == local_ip
            || peer_ip == GATEWAY_IP
            || peer_ip & NETMASK != local_ip & NETMASK
            || peer_mac == [0; 6]
            || peer_mac == [0xff; 6]
            || peer_mac[0] & 1 != 0
        {
            return None;
        }
        Some(Self {
            peer_ip,
            peer_mac,
            run_id,
            timeout_ms,
        })
    }
}

#[cfg(all(not(test), target_os = "none"))]
fn read_bytes(output: &mut [u8]) {
    for byte in output {
        *byte = inb(FW_CFG_DATA);
    }
}

#[cfg(all(not(test), target_os = "none"))]
fn select(selector: u16) {
    outw(FW_CFG_SELECTOR, selector);
}

#[cfg(all(not(test), target_os = "none"))]
fn read_config() -> Option<Config> {
    let mut signature = [0u8; 4];
    select(0);
    read_bytes(&mut signature);
    if &signature != b"QEMU" {
        return None;
    }

    let mut count_bytes = [0u8; 4];
    select(FW_CFG_FILE_DIR);
    read_bytes(&mut count_bytes);
    let count = u32::from_be_bytes(count_bytes) as usize;
    if count > MAX_FW_CFG_FILES {
        return None;
    }

    for _ in 0..count {
        let mut entry = [0u8; FW_CFG_ENTRY_LEN];
        read_bytes(&mut entry);
        let size = u32::from_be_bytes(entry[0..4].try_into().ok()?) as usize;
        let selector = u16::from_be_bytes(entry[4..6].try_into().ok()?);
        if size == 0
            || size > MAX_CONFIG_LEN
            || selector < FW_CFG_FILE_FIRST
            || entry[8..8 + FW_CFG_NAME.len()] != *FW_CFG_NAME
            || entry[8 + FW_CFG_NAME.len()] != 0
        {
            continue;
        }
        let mut data = [0u8; MAX_CONFIG_LEN];
        select(selector);
        read_bytes(&mut data[..size]);
        return Config::parse(&data[..size], MY_IP);
    }
    None
}

#[cfg(any(test, not(target_os = "none")))]
fn read_config() -> Option<Config> {
    None
}

fn timeout_ticks(config: Config) -> u64 {
    ((config.timeout_ms / 10) as u64).max(1)
}

fn elapsed_ms(start: u64, now: u64) -> u32 {
    let ticks = now.wrapping_sub(start);
    ticks.saturating_mul(10).min(u32::MAX as u64) as u32
}

fn due(now: u64, target: u64) -> bool {
    now.wrapping_sub(target) & (1 << 63) == 0
}

fn labels() -> diagnostics::Labels<'static> {
    diagnostics::Labels {
        boot: "MantOS x86-64 QEMU E1000",
        link_up: "E1000 link up",
        alive: "QEMU network probe alive",
    }
}

fn encode_event(
    config: Config,
    local_mac: [u8; 6],
    sequence: u32,
    elapsed: u32,
    output: &mut [u8],
) -> Option<usize> {
    let event = diagnostics::trial_event(sequence, labels())?;
    let mut packet = [0u8; diagnostics::MAX_PACKET_LEN];
    let packet_len = diagnostics::encode(
        &mut packet,
        config.run_id,
        sequence,
        elapsed,
        event.kind,
        event.text,
    )?;
    let source = frame::Endpoint {
        mac: local_mac,
        ip: MY_IP,
        port: LOCAL_PORT,
    };
    let destination = frame::Endpoint {
        mac: config.peer_mac,
        ip: config.peer_ip,
        port: PEER_PORT,
    };
    frame::encode_udp(output, source, destination, sequence as u16, &packet[..packet_len])
}

fn send_event(config: Config, sequence: u32) -> bool {
    let local_mac = e1000::mac_address();
    let mut wire = [0u8; frame::UDP_PREFIX + diagnostics::MAX_PACKET_LEN];
    let Some(length) = encode_event(
        config,
        local_mac,
        sequence,
        elapsed_ms(unsafe { START_TICK }, timer::ticks()),
        &mut wire,
    ) else {
        return false;
    };
    e1000::adapter()
        .transmit_frame(&wire[..length])
        .is_ok()
}

fn send_ack(config: Config, token: &[u8; 20]) -> bool {
    let mut payload = [0u8; CHALLENGE_LEN];
    payload[..8].copy_from_slice(ACK_MAGIC);
    payload[8..12].copy_from_slice(&config.run_id.to_be_bytes());
    payload[12..].copy_from_slice(token);
    let source = frame::Endpoint {
        mac: e1000::mac_address(),
        ip: MY_IP,
        port: LOCAL_PORT,
    };
    let destination = frame::Endpoint {
        mac: config.peer_mac,
        ip: config.peer_ip,
        port: PEER_PORT,
    };
    let mut wire = [0u8; frame::UDP_PREFIX + CHALLENGE_LEN];
    let Some(length) = frame::encode_udp(&mut wire, source, destination, 6, &payload) else {
        return false;
    };
    e1000::adapter()
        .transmit_frame(&wire[..length])
        .is_ok()
}

fn challenge_token(payload: &[u8], run_id: u32) -> Option<[u8; 20]> {
    if payload.len() != CHALLENGE_LEN
        || &payload[..8] != CHALLENGE_MAGIC
        || &payload[8..12] != run_id.to_be_bytes()
    {
        return None;
    }
    let mut token = [0u8; 20];
    token.copy_from_slice(&payload[12..]);
    Some(token)
}

pub fn init() {
    reset();
    let Some(config) = read_config() else {
        return;
    };
    if config.peer_mac == e1000::mac_address() {
        return;
    }
    let start = timer::ticks();
    unsafe {
        CONFIG = Some(config);
        STATE = State::Sending;
        START_TICK = start;
        NEXT_SEND_TICK = start.wrapping_add(START_DELAY_TICKS);
        NEXT_SEQUENCE = 0;
    }
}

pub fn poll() {
    let Some(config) = config() else {
        return;
    };
    if !matches!(state(), State::Sending | State::AwaitChallenge) {
        return;
    }
    let now = timer::ticks();
    let start = unsafe { START_TICK };
    if now.wrapping_sub(start) >= timeout_ticks(config) {
        set_state(State::Failed);
        return;
    }
    if state() == State::AwaitChallenge {
        return;
    }
    let next_send = unsafe { NEXT_SEND_TICK };
    if !due(now, next_send) {
        return;
    }
    let sequence = unsafe { NEXT_SEQUENCE };
    if sequence > 5 {
        set_state(State::AwaitChallenge);
        return;
    }
    if !send_event(config, sequence) {
        unsafe { NEXT_SEND_TICK = now.wrapping_add(RETRY_TICKS) };
        return;
    }
    let next_sequence = sequence + 1;
    unsafe {
        NEXT_SEQUENCE = next_sequence;
        NEXT_SEND_TICK = now.wrapping_add(if sequence < 2 { 1 } else { EVENT_GAP_TICKS });
    }
    if next_sequence > 5 {
        set_state(State::AwaitChallenge);
    }
}

pub fn receive_frame(wire: &[u8]) -> bool {
    let Some(config) = config() else {
        return false;
    };
    if state() != State::AwaitChallenge || wire.len() < 14 {
        return false;
    }
    let local_mac = e1000::mac_address();
    if wire[..6] != local_mac
        || wire[6..12] != config.peer_mac
        || wire[12..14] != [0x08, 0x00]
    {
        return false;
    }
    let Some(datagram) = ipv4::parse(&wire[14..]) else {
        return false;
    };
    if datagram.source_ip != config.peer_ip
        || datagram.destination_ip != MY_IP
        || datagram.source_port != PEER_PORT
        || datagram.destination_port != LOCAL_PORT
        || !datagram.payload.starts_with(CHALLENGE_MAGIC)
    {
        return false;
    }
    let Some(token) = challenge_token(datagram.payload, config.run_id) else {
        // In particular, a stale run ID must never produce an ACK.
        set_state(State::Failed);
        return true;
    };
    if send_ack(config, &token) {
        set_state(State::Done);
    } else {
        set_state(State::Failed);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: u32 = 0x0a00_020f;

    fn config_text() -> &'static [u8] {
        b"MQT1 10.0.2.16 02:00:00:00:00:02 305419896 10000\0"
    }

    #[test]
    fn parses_only_the_explicit_qemu_configuration() {
        assert_eq!(
            Config::parse(config_text(), LOCAL),
            Some(Config {
                peer_ip: 0x0a00_0210,
                peer_mac: [2, 0, 0, 0, 0, 2],
                run_id: 0x1234_5678,
                timeout_ms: 10_000,
            })
        );
        assert!(Config::parse(&config_text()[..config_text().len() - 1], LOCAL).is_some());
        assert!(Config::parse(b"", LOCAL).is_none());
        assert!(Config::parse(b"MQT1 10.0.2.16 02:00:00:00:00:02 0 10000\0", LOCAL).is_none());
        assert!(Config::parse(b"MQT1 10.0.3.16 02:00:00:00:00:02 1 10000\0", LOCAL).is_none());
        assert!(Config::parse(b"MQT1 10.0.2.16 03:00:00:00:00:02 1 10000\0", LOCAL).is_none());
        assert!(Config::parse(b"MQT1 10.0.2.16 02:00:00:00:00:02 1 999\0", LOCAL).is_none());
    }

    #[test]
    fn six_profile_events_have_the_expected_kinds_and_labels() {
        for sequence in 0..=5 {
            let event = diagnostics::trial_event(sequence, labels()).unwrap();
            assert_eq!(event.kind, if sequence == 0 { 1 } else if sequence == 1 { 2 } else { 3 });
            let expected = match sequence {
                0 => "MantOS x86-64 QEMU E1000",
                1 => "E1000 link up",
                _ => "QEMU network probe alive",
            };
            assert_eq!(event.text, expected);
        }
        assert!(diagnostics::trial_event(6, labels()).is_none());
    }

    #[test]
    fn event_encoding_uses_the_configured_peer_and_fresh_run() {
        let config = Config::parse(config_text(), LOCAL).unwrap();
        let mut wire = [0u8; frame::UDP_PREFIX + diagnostics::MAX_PACKET_LEN];
        let length = encode_event(config, [2, 0, 0, 0, 0, 1], 3, 500, &mut wire).unwrap();
        let datagram = ipv4::parse(&wire[14..length]).unwrap();
        assert_eq!(datagram.source_ip, LOCAL);
        assert_eq!(datagram.destination_ip, config.peer_ip);
        assert_eq!((datagram.source_port, datagram.destination_port), (5001, 5000));
        assert_eq!(&datagram.payload[..4], b"MANT");
        assert_eq!(&datagram.payload[8..12], &config.run_id.to_be_bytes());
        assert_eq!(&datagram.payload[12..16], &3u32.to_be_bytes());
        assert_eq!(&wire[..6], &config.peer_mac);
        assert_eq!(&wire[6..12], &[2, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn challenge_requires_the_exact_run_and_token_length() {
        let mut payload = [0u8; CHALLENGE_LEN];
        payload[..8].copy_from_slice(CHALLENGE_MAGIC);
        payload[8..12].copy_from_slice(&0x1234_5678u32.to_be_bytes());
        payload[12..].fill(7);
        assert_eq!(challenge_token(&payload, 0x1234_5678), Some([7; 20]));
        assert_eq!(challenge_token(&payload, 0x1234_5679), None);
        assert!(challenge_token(&payload[..31], 0x1234_5678).is_none());
        payload[0] ^= 1;
        assert!(challenge_token(&payload, 0x1234_5678).is_none());
    }

    #[test]
    fn elapsed_time_is_bounded_and_uses_wrapping_ticks() {
        assert_eq!(elapsed_ms(100, 150), 500);
        assert_eq!(elapsed_ms(u64::MAX - 4, 5), 100);
        assert!(due(11, 10));
        assert!(!due(9, 10));
    }
}
