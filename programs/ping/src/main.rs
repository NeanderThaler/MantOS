#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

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
    sdk::write_str("usage: ping [-c COUNT] ADDRESS|NAME\n");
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

fn dns_error(error: sdk::dns::DnsError) -> u64 {
    sdk::write_str("ping: ");
    sdk::write_str(error.message());
    sdk::write_str("\n");
    1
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
    let (limit, address_index) = match arguments {
        1 => (DEFAULT_COUNT, 0),
        3 => {
            let mut option = [0u8; 8];
            if text_argument(0, &mut option) != Some("-c") {
                usage();
                return 1;
            }
            let mut count = [0u8; 32];
            let Some(value) = text_argument(1, &mut count).and_then(parse_count) else {
                usage();
                return 1;
            };
            (value, 2)
        }
        _ => {
            usage();
            return 1;
        }
    };
    let mut name = [0u8; 255];
    let Some(name) = text_argument(address_index, &mut name) else {
        sdk::write_str("ping: invalid address or name\n");
        return 1;
    };
    let ip = if let Some(ip) = sdk::dns::parse_ipv4(name) {
        if ip == 0 {
            sdk::write_str("ping: invalid IPv4 address\n");
            return 1;
        }
        ip
    } else {
        match sdk::dns::resolve(name) {
            Ok(ip) => ip,
            Err(error) => return dns_error(error),
        }
    };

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
            let result = sdk::ping_send(ip, requests[index].sequence);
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
