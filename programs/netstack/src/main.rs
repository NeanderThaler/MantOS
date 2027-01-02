#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;
use sdk::service::{Error, Service, SharedMemory};

#[path = "../../../kernel/shared/src/time.rs"]
mod time;
#[path = "../../../kernel/shared/src/yaml.rs"]
mod yaml;
mod net;

mod settings {
    pub const INCOMPLETE: usize = 0;
}

const SYS_NET_SOCKET: u64 = 25;
const SYS_NET_BIND: u64 = 26;
const SYS_NET_LISTEN: u64 = 27;
const SYS_NET_ACCEPT: u64 = 28;
const SYS_NET_RECV: u64 = 29;
const SYS_NET_SEND: u64 = 30;
const SYS_NET_CLOSE: u64 = 31;
const SYS_UDP_SOCKET: u64 = 43;
const SYS_UDP_BIND: u64 = 44;
const SYS_UDP_CONNECT: u64 = 45;
const SYS_UDP_SEND: u64 = 46;
const SYS_UDP_RECV: u64 = 47;
const SYS_UDP_CLOSE: u64 = 48;
const SYS_NET_INFO: u64 = 59;
const SYS_DNS_SERVER: u64 = 63;
const SYS_PING_SEND: u64 = 64;
const SYS_PING_RECEIVE: u64 = 65;
const SYS_NET_CONNECT: u64 = 67;

use net::module::{self, Direction, Pages, Request, Ring};
use net::stack::{Config, Link, NetworkConfig, Stack, INVALID, MAX_IO};

static mut STACK: Stack = Stack::new();
static mut SETTINGS: [u8; 65536] = [0; 65536];
static mut FRAME: [u8; module::MAX_FRAME] = [0; module::MAX_FRAME];
static mut REPORTED: (u32, bool) = (0, false);

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

fn random() -> Option<u32> {
    let mut bytes = [0; 4];
    sdk::random(&mut bytes).then(|| u32::from_le_bytes(bytes))
}

fn stack() -> &'static mut Stack {
    unsafe { &mut *core::ptr::addr_of_mut!(STACK) }
}

fn frame() -> &'static mut [u8; module::MAX_FRAME] {
    unsafe { &mut *core::ptr::addr_of_mut!(FRAME) }
}

/// The pages of the ring, which lie in a row here.
struct RingPages(*mut u8);

impl Pages for RingPages {
    fn page(&self, number: usize) -> *mut u8 {
        self.0.wrapping_add(number * module::PAGE_SIZE as usize)
    }
}

/// Lets the kernel take and bring frames now, and not only at the next tick.
fn exchange() {
    let _ = sdk::network_module_ring(0);
}

fn settings(mac: [u8; 6]) -> Option<NetworkConfig> {
    let bytes = unsafe { &mut *core::ptr::addr_of_mut!(SETTINGS) };
    let length = sdk::read_file("/MantOS/conf/network.yml", bytes)?;
    let text = core::str::from_utf8(&bytes[..length]).ok()?;
    NetworkConfig::parse(text, mac).ok().map(NetworkConfig::with_default_time)
}

fn u16_arg(value: u64) -> Option<u16> {
    u16::try_from(value).ok()
}

fn u32_arg(value: u64) -> Option<u32> {
    u32::try_from(value).ok()
}

fn info_bytes(info: &net::stack::Info) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts(
            (info as *const net::stack::Info).cast::<u8>(),
            size_of::<net::stack::Info>(),
        )
    }
}

fn execute(request: Request, payload: &[u8], caller: u32, output: &mut [u8; MAX_IO]) -> (i64, usize) {
    let stack = stack();
    let pid = if request.number == module::RELEASE { request.first as u32 } else { caller };
    let mut result = INVALID;
    let mut written = 0;
    match request.number {
        SYS_NET_SOCKET => result = stack.open(pid),
        SYS_NET_BIND => {
            if let Some(port) = u16_arg(request.first) {
                result = stack.bind(pid, request.fd, port);
            }
        }
        SYS_NET_LISTEN => result = stack.listen(pid, request.fd),
        SYS_NET_ACCEPT => result = stack.accept(pid, request.fd),
        SYS_NET_RECV => {
            if let Some(length) = usize::try_from(request.first).ok().filter(|length| *length <= MAX_IO) {
                result = stack.receive(pid, request.fd, &mut output[..length]);
                if result > 0 {
                    written = result as usize;
                }
            }
        }
        SYS_NET_SEND => result = stack.send(pid, request.fd, payload),
        SYS_NET_CLOSE => result = stack.close(pid, request.fd),
        SYS_NET_CONNECT => {
            if let (Some(ip), Some(port)) = (u32_arg(request.first), u16_arg(request.second)) {
                result = stack.connect(pid, request.fd, ip, port);
            }
        }
        SYS_UDP_SOCKET => result = stack.udp_open(pid),
        SYS_UDP_BIND => {
            if let Some(port) = u16_arg(request.first) {
                result = stack.udp_bind(pid, request.fd, port);
            }
        }
        SYS_UDP_CONNECT => {
            if let (Some(ip), Some(port)) = (u32_arg(request.first), u16_arg(request.second)) {
                result = stack.udp_connect(pid, request.fd, ip, port);
            }
        }
        SYS_UDP_SEND => result = stack.udp_send(pid, request.fd, payload),
        SYS_UDP_RECV => {
            if let Some(length) = usize::try_from(request.first).ok().filter(|length| *length <= MAX_IO) {
                result = stack.udp_receive(pid, request.fd, &mut output[..length]);
                if result > 0 {
                    written = result as usize;
                }
            }
        }
        SYS_UDP_CLOSE => result = stack.udp_close(pid, request.fd),
        SYS_PING_SEND => {
            if let (Some(ip), Some(sequence)) = (u32_arg(request.first), u16_arg(request.second)) {
                result = stack.ping_send(pid, ip, sequence);
            }
        }
        SYS_PING_RECEIVE => result = stack.ping_receive(pid),
        SYS_NET_INFO => {
            let info = stack.info();
            output[..size_of::<net::stack::Info>()].copy_from_slice(info_bytes(&info));
            written = size_of::<net::stack::Info>();
            result = 0;
        }
        SYS_DNS_SERVER => result = i64::from(stack.dns_server()),
        module::RELEASE => {
            stack.release_process(pid);
            result = 0;
        }
        _ => {}
    }
    (result, written)
}

fn handle(service_request: sdk::service::Request<'_>, input: &mut [u8], output: &mut [u8]) {
    let caller = service_request.caller();
    let length = service_request.len();
    let Some((request, payload)) = module::parse_request(&input[..length]) else {
        let length = module::response_bytes(INVALID, &[], output).unwrap();
        let _ = service_request.reply(&output[..length]);
        return;
    };
    let mut data = [0; MAX_IO];
    let (result, written) = execute(request, payload, caller, &mut data);
    let length = module::response_bytes(result, &data[..written], output).unwrap();
    let _ = service_request.reply(&output[..length]);
}

fn run() -> u64 {
    let mut shared = match SharedMemory::create(module::RING_PAGES * module::PAGE_SIZE as usize) {
        Ok(shared) => shared,
        Err(_) => return 1,
    };
    if sdk::network_module_ring(shared.handle()) != 0 {
        return 1;
    }
    let pages = RingPages(shared.as_mut_slice().unwrap().as_mut_ptr());
    let ring = unsafe { &mut *pages.page(0).cast::<Ring>() };
    if ring.state != module::RING_ACTIVE {
        return 1;
    }
    let mac = ring.mac;
    let Some(config) = settings(mac) else {
        return 1;
    };
    let stack = stack();
    stack.set_random_source(random);
    stack.set_time(sdk::ticks());
    stack.set_clock_us(sdk::clock_us());
    if ring.date_seconds != 0 {
        stack.set_date(ring.date_seconds, ring.date_micros);
    }
    stack.configure_network(config);
    stack.set_link(Link::Up);
    for listener in &ring.listeners[..ring.listener_count as usize] {
        if listener.listening != 0 {
            let _ = stack.restore_listener(listener.owner, listener.fd, listener.port);
        }
    }
    let service = match Service::register_module(module::SERVICE) {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut input = [0; module::REQUEST_HEADER + MAX_IO];
    let mut output = [0; module::RESPONSE_HEADER + MAX_IO];
    let mut heartbeat = sdk::ticks();
    let mut reaped = sdk::ticks();
    loop {
        if ring.state != module::RING_ACTIVE {
            return 0;
        }
        while ring.dead_count != 0 {
            let pid = ring.dead[ring.dead_head as usize];
            ring.dead_head = (ring.dead_head + 1) % module::MAX_DEAD as u32;
            ring.dead_count -= 1;
            stack.release_process(pid);
        }
        if ring.dead_overflow != 0 {
            ring.dead_overflow = 0;
            reaped = 0;
        }
        for number in 1..=4 * module::FRAME_SLOTS {
            let Some(length) = module::pop(ring, &pages, Direction::ToModule, frame()) else {
                break;
            };
            stack.receive_frame(&frame()[..length]);
            // The kernel may have more that did not fit.
            if number % module::FRAME_SLOTS == 0 {
                exchange();
            }
        }
        for _ in 0..32 {
            match service.receive(&mut input, 0) {
                Ok(request) => handle(request, &mut input, &mut output),
                Err(Error::Timeout) => break,
                Err(Error::Ended) => return 0,
                Err(_) => return 1,
            }
        }
        stack.set_time(sdk::ticks());
        stack.set_clock_us(sdk::clock_us());
        stack.poll();
        if let Some(date) = stack.date() {
            ring.date_seconds = date;
            ring.date_micros = sdk::clock_us();
        }
        for _ in 0..64 {
            let Some(bytes) = stack.frame_to_send() else {
                break;
            };
            if !module::push(ring, &pages, Direction::ToKernel, bytes) {
                exchange();
                if !module::push(ring, &pages, Direction::ToKernel, bytes) {
                    break;
                }
            }
            stack.frame_sent();
        }
        // Before the news, so that a program which hears it finds the connection.
        // SAFETY: A reference is valid. The kernel only reads the word.
        unsafe { core::ptr::addr_of_mut!(ring.acceptable).write_volatile(stack.acceptable()) };
        let event = stack.take_event();
        if event {
            ring.event = 1;
        }
        if event || !ring.to_kernel.is_empty() {
            exchange();
        }
        let current = (stack.config().ip, stack.has_dhcp_lease());
        if current.0 != 0 && current != unsafe { REPORTED } {
            unsafe { REPORTED = current };
            sdk::write_str(if current.1 { "DHCP: lease acquired\n" } else { "DHCP: fallback address\n" });
            let address = sdk::AddressText::new(current.0);
            sdk::write_line(&[b"DHCP: address ", address.as_bytes()]);
        }
        let now = sdk::ticks();
        if now.wrapping_sub(reaped) >= 10 {
            reaped = now;
            stack.release_dead_processes(|pid| {
                sdk::find_process(u64::from(pid)).is_some_and(|process| {
                    process.state != sdk::PROCESS_EXITED && process.state != sdk::PROCESS_EMPTY
                })
            });
        }
        if now.wrapping_sub(heartbeat) >= 100 {
            if service.alive().is_err() {
                return 1;
            }
            heartbeat = now;
        }
        sdk::wait_event_kind(10, sdk::EVENT_FRAMES | sdk::EVENT_MESSAGE);
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut name = [0; 64];
    let Some(length) = sdk::argument(0, &mut name) else {
        return 2;
    };
    if &name[..length] != module::SERVICE.as_bytes() {
        return 2;
    }
    run()
}

const _: () = assert!(size_of::<Request>() == module::REQUEST_HEADER);
