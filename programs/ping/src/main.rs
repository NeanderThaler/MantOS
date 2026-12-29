#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

use core::net::{IpAddr, Ipv6Addr};
use mantos_sdk as sdk;

mod report;

use report::{no_answer, reply, Summary, Text};

const DEFAULT_COUNT: u64 = 4;
const INTERVAL: u64 = 1_000_000;
const RETRY: u64 = 10_000;
const MAX_REQUESTS: usize = 64;
const FREE: u8 = 0;
const SENDING: u8 = 1;
const WAITING: u8 = 2;
const TIMED_OUT: u8 = 3;
const ANSWERED: u8 = 4;
const WOULD_BLOCK: i64 = -2;

#[derive(Clone, Copy)]
struct Request {
    number: u64,
    sequence: u16,
    started: u64,
    state: u8,
}

impl Request {
    const EMPTY: Self = Self { number: 0, sequence: 0, started: 0, state: FREE };
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("ping panic\n");
    sdk::exit(1);
}

fn usage() {
    sdk::write_str("usage: ping [-6] [-c COUNT] ADDRESS|NAME\n");
}

fn text_argument<'a>(index: usize, buffer: &'a mut [u8]) -> Option<&'a str> {
    let length = sdk::argument(index, buffer)?;
    if length >= buffer.len() {
        return None;
    }
    core::str::from_utf8(&buffer[..length]).ok()
}

fn parse_count(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

fn options<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<(u64, bool)> {
    let mut count = None;
    let mut ipv6 = false;
    while let Some(arg) = args.next() {
        match arg {
            "-6" if !ipv6 => ipv6 = true,
            "-c" if count.is_none() => count = Some(parse_count(args.next()?)?),
            _ => return None,
        }
    }
    Some((count.unwrap_or(DEFAULT_COUNT), ipv6))
}

fn destination(name: &str, ipv6: bool) -> Result<IpAddr, &'static str> {
    if let Some(ip) = sdk::dns::parse_ipv4(name) {
        if ipv6 {
            return Err("-6 requires an IPv6 address or name");
        }
        if ip == 0 {
            return Err("invalid IPv4 address");
        }
        return Ok(IpAddr::V4(ip.into()));
    }
    if ipv6 || name.contains(':') {
        let mut out = [Ipv6Addr::UNSPECIFIED];
        match sdk::dns::resolve6(name, &mut out) {
            Ok(0) | Err(sdk::dns::DnsError::NoAddress) => Err("name has no IPv6 address"),
            Err(sdk::dns::DnsError::InvalidName) if name.contains(':') => Err("invalid IPv6 address"),
            Err(error) => Err(error.message()),
            Ok(_) if out[0].is_unspecified() => Err("invalid IPv6 address"),
            Ok(_) => Ok(IpAddr::V6(out[0])),
        }
    } else {
        let ip = sdk::dns::resolve(name).map_err(|error| error.message())?;
        Ok(IpAddr::V4(ip.into()))
    }
}

fn print(text: &Text) {
    sdk::write_str(text.as_str());
}

fn allocate_request(requests: &mut [Request; MAX_REQUESTS]) -> Option<usize> {
    requests
        .iter()
        .position(|request| matches!(request.state, FREE | ANSWERED))
        .or_else(|| requests.iter().position(|request| request.state == TIMED_OUT))
}

fn advance_number(next: &mut u64) {
    *next = next.wrapping_add(1);
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let arguments = sdk::argument_count();
    if !(1..=4).contains(&arguments) {
        usage();
        return 1;
    }
    let address_index = arguments as usize - 1;
    let mut buffers = [[0u8; 32]; 3];
    let args = buffers[..address_index]
        .iter_mut()
        .enumerate()
        .map(|(index, buffer)| text_argument(index, buffer).unwrap_or(""));
    let Some((limit, ipv6)) = options(args) else {
        usage();
        return 1;
    };
    let mut name = [0u8; 255];
    let Some(name) = text_argument(address_index, &mut name) else {
        sdk::write_str("ping: invalid address or name\n");
        return 1;
    };
    if name.starts_with('-') {
        usage();
        return 1;
    }
    let ip = match destination(name, ipv6) {
        Ok(ip) => ip,
        Err(message) => {
            sdk::write_str("ping: ");
            sdk::write_str(message);
            sdk::write_str("\n");
            return 1;
        }
    };
    if let IpAddr::V4(address) = ip {
        let ip = u32::from(address);
        let info = sdk::network_info();
        if info.ip == 0 {
            sdk::write_str("ping: no network address\n");
            return 1;
        }
        if ip != info.ip && info.link == sdk::LINK_DOWN {
            sdk::write_str("ping: no cable\n");
            return 1;
        }
        if ip != info.ip && info.link == sdk::LINK_MISSING {
            sdk::write_str("ping: no network adapter\n");
            return 1;
        }
        if ip != info.ip && ip & info.netmask != info.ip & info.netmask && info.gateway == 0 {
            sdk::write_str("ping: no route to address\n");
            return 1;
        }
    }

    let mut requests = [Request::EMPTY; MAX_REQUESTS];
    let mut summary = Summary::new();
    let mut next_number = 1u64;
    let mut sending = None;
    let mut send_due = sdk::clock_us();
    let mut last_send = 0u64;
    let mut have_last = false;
    sdk::interrupted();

    loop {
        if sdk::interrupted() {
            print(&summary.text());
            return 130;
        }
        let now = sdk::clock_us();
        loop {
            let result = sdk::ping_receive();
            if result == WOULD_BLOCK {
                break;
            }
            if result < 0 {
                sdk::write_str("ping: could not receive a reply\n");
                return 1;
            }
            let sequence = result as u16;
            if let Some(request) = requests.iter_mut().find(|request| {
                request.state != FREE
                    && request.state != ANSWERED
                    && request.sequence == sequence
            }) {
                let elapsed = now.wrapping_sub(request.started);
                let number = request.number;
                request.state = ANSWERED;
                summary.record_reply(elapsed);
                print(&reply(ip, number, elapsed));
            }
        }

        for request in &mut requests {
            if request.state == WAITING && now.wrapping_sub(request.started) >= INTERVAL {
                request.state = TIMED_OUT;
                print(&no_answer(request.number));
            }
        }

        let wanted = limit == 0 || next_number <= limit;
        if sending.is_none() && wanted && now >= send_due {
            if let Some(index) = allocate_request(&mut requests) {
                requests[index] = Request {
                    number: next_number,
                    sequence: next_number as u16,
                    started: now,
                    state: SENDING,
                };
                sending = Some(index);
            } else {
                send_due = now + RETRY;
            }
        }

        if let Some(index) = sending {
            let sequence = requests[index].sequence;
            let result = match ip {
                IpAddr::V4(address) => sdk::ping_send(address.into(), sequence),
                IpAddr::V6(address) => sdk::ping_send6(address, sequence),
            };
            if result == 0 {
                requests[index].started = now;
                requests[index].state = WAITING;
                summary.record_sent();
                last_send = now;
                have_last = true;
                advance_number(&mut next_number);
                send_due = now + INTERVAL;
                sending = None;
            } else if result == WOULD_BLOCK && now.wrapping_sub(requests[index].started) < INTERVAL {
                send_due = now + RETRY;
            } else if result == WOULD_BLOCK {
                let number = requests[index].number;
                requests[index].state = TIMED_OUT;
                summary.record_sent();
                last_send = requests[index].started;
                have_last = true;
                print(&no_answer(number));
                advance_number(&mut next_number);
                send_due = now + INTERVAL;
                sending = None;
            } else {
                sdk::write_str("ping: could not send request; check the network and ping table\n");
                return 1;
            }
        }

        if limit != 0 && next_number > limit && sending.is_none() && have_last {
            if summary.received() == summary.sent() {
                break;
            }
            if now.wrapping_sub(last_send) >= INTERVAL {
                break;
            }
        }
        sdk::wait_event_kind(10, sdk::EVENT_NETWORK);
    }

    print(&summary.text());
    if summary.received() == 0 { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_family_can_be_combined_in_either_order() {
        assert_eq!(options(["-c", "1"].into_iter()), Some((1, false)));
        assert_eq!(options(["-6", "-c", "0"].into_iter()), Some((0, true)));
        assert_eq!(options(["-c", "2", "-6"].into_iter()), Some((2, true)));
        assert_eq!(options(["-6", "-6"].into_iter()), None);
        assert_eq!(options(["-6", "-c", "18446744073709551616"].into_iter()), None);
    }

    #[test]
    fn literals_select_the_family_without_dns() {
        let ip = destination("fe80:0:0:0:0:0:0:2", false).unwrap();
        assert_eq!(reply(ip, 1, 420).as_str(), "Reply from fe80::2: number 1, 0.42 ms\n");
        assert_eq!(destination("fe80::2", true), Ok(ip));
        assert!(destination("fe80:::2", false).is_err());
        assert!(destination("::", false).is_err());
        assert!(destination("10.0.2.2", true).is_err());
        assert!(destination("0.0.0.0", false).is_err());
        assert_eq!(destination("10.0.2.2", false), Ok([10, 0, 2, 2].into()));
    }
}
