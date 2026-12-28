//! The system calls with which programs use the network.

use super::stack::{Info, Stack, INVALID, MAX_IO};
use crate::runtime::Target;
use crate::syscall::*;

const BAD_ADDRESS: i64 = -4;

/// Answers a network call, or returns -1 for an unknown number.
pub fn dispatch<T: Target>(number: u64, first: u64, second: u64, third: u64) -> u64 {
    let id = T::current_id();
    let fd = first;
    let result = match number {
        SYS_NET_ADDRESS6 => {
            let ip = T::network(|stack| stack.address6());
            if T::copy_to_user(first, &ip.octets()) { 0 } else { BAD_ADDRESS }
        }
        SYS_NET_PEER6 => match T::network(|stack| stack.peer6(id, fd)) {
            Some((ip, port)) if T::copy_to_user(second, &ip.octets()) => i64::from(port),
            Some(_) => BAD_ADDRESS,
            None => INVALID,
        },
        SYS_NET_BIND6 | SYS_NET_CONNECT6 | SYS_UDP_CONNECT6 | SYS_PING_SEND6 => {
            let (address, value) = if number == SYS_PING_SEND6 { (first, second) } else { (second, third) };
            let mut bytes = [0u8; 16];
            if !T::copy_from_user(address, &mut bytes) {
                BAD_ADDRESS
            } else if let Ok(port) = u16::try_from(value) {
                let ip = core::net::Ipv6Addr::from(bytes);
                T::network(|stack| match number {
                    SYS_NET_BIND6 => stack.bind6(id, fd, ip, port),
                    SYS_NET_CONNECT6 => stack.connect_ip(id, fd, ip.into(), port),
                    SYS_UDP_CONNECT6 => stack.udp_connect6(id, fd, ip, port),
                    _ => stack.ping_send6(id, ip, port),
                })
            } else { INVALID }
        }
        SYS_NET_SOCKET => T::network(|stack| stack.open(id)),
        SYS_NET_BIND => {
            u16::try_from(second).map_or(INVALID, |port| T::network(|stack| stack.bind(id, fd, port)))
        }
        SYS_NET_LISTEN => T::network(|stack| stack.listen(id, fd)),
        SYS_NET_ACCEPT => T::network(|stack| stack.accept(id, fd)),
        SYS_NET_RECV => receive::<T>(second, third, |stack, output| stack.receive(id, fd, output)),
        SYS_NET_SEND => send::<T>(second, third, |stack, input| stack.send(id, fd, input)),
        SYS_NET_CLOSE => T::network(|stack| stack.close(id, fd)),
        SYS_NET_CONNECT => match (u32::try_from(second), u16::try_from(third)) {
            (Ok(ip), Ok(port)) => T::network(|stack| stack.connect(id, fd, ip, port)),
            _ => INVALID,
        },
        SYS_UDP_SOCKET => T::network(|stack| stack.udp_open(id)),
        SYS_UDP_BIND => u16::try_from(second)
            .map_or(INVALID, |port| T::network(|stack| stack.udp_bind(id, fd, port))),
        SYS_UDP_CONNECT => match (u32::try_from(second), u16::try_from(third)) {
            (Ok(ip), Ok(port)) => T::network(|stack| stack.udp_connect(id, fd, ip, port)),
            _ => INVALID,
        },
        SYS_UDP_SEND => send::<T>(second, third, |stack, input| stack.udp_send(id, fd, input)),
        SYS_UDP_RECV6 => receive::<T>(second, third, |stack, output| stack.udp_receive6(id, fd, output)),
        SYS_UDP_RECV => {
            receive::<T>(second, third, |stack, output| stack.udp_receive(id, fd, output))
        }
        SYS_UDP_CLOSE => T::network(|stack| stack.udp_close(id, fd)),
        SYS_PING_SEND => match (u32::try_from(first), u16::try_from(second)) {
            (Ok(ip), Ok(sequence)) => {
                T::network(|stack| stack.ping_send(id, ip, sequence))
            }
            _ => INVALID,
        },
        SYS_PING_RECEIVE => T::network(|stack| stack.ping_receive(id)),
        SYS_NET_INFO => info::<T>(first),
        _ => -1,
    };
    result as u64
}

fn info<T: Target>(address: u64) -> i64 {
    let info = T::network(|stack| stack.info());
    let bytes = unsafe {
        core::slice::from_raw_parts(core::ptr::addr_of!(info).cast::<u8>(), size_of::<Info>())
    };
    if T::copy_to_user(address, bytes) {
        0
    } else {
        BAD_ADDRESS
    }
}

#[inline(never)]
fn send<T: Target>(
    address: u64,
    length: u64,
    operation: impl FnOnce(&mut Stack, &[u8]) -> i64,
) -> i64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let mut buffer = [0; MAX_IO];
    let input = &mut buffer[..length as usize];
    if !input.is_empty() && !T::copy_from_user(address, input) {
        return BAD_ADDRESS;
    }
    T::network(|stack| operation(stack, input))
}

#[inline(never)]
fn receive<T: Target>(
    address: u64,
    length: u64,
    operation: impl FnOnce(&mut Stack, &mut [u8]) -> i64,
) -> i64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    // Check first: what is taken from the connection must not get lost.
    if length != 0 && !T::writable(address, length) {
        return BAD_ADDRESS;
    }
    let mut buffer = [0; MAX_IO];
    let received = T::network(|stack| operation(stack, &mut buffer[..length]));
    if received > 0 && !T::copy_to_user(address, &buffer[..received as usize]) {
        return BAD_ADDRESS;
    }
    received
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::stack::{Config, NetworkConfig, CONNECT_NO_ROUTE, ERROR, WOULD_BLOCK};
    use crate::runtime::tests::{set_running, user_memory, Machine};

    const LOCAL: u32 = 0x7f00_0001;

    fn call(number: u64, first: i64, second: u64, third: u64) -> i64 {
        dispatch::<Machine>(number, first as u64, second, third) as i64
    }

    #[test]
    fn ipv6_calls_copy_all_octets_and_check_user_ranges() {
        Machine::network(|stack| stack.configure(Config { mac: [2; 6], ip: LOCAL, netmask: !0, gateway: 0 }));
        set_running(Some(0), &[0; 16]);
        assert_eq!(call(SYS_NET_ADDRESS6, 1, 0, 0), BAD_ADDRESS);
        assert_eq!(call(SYS_NET_ADDRESS6, 0, 0, 0), 0);
        assert_eq!(&user_memory()[..], &Machine::network(|stack| stack.address6()).octets());
        let fd = call(SYS_UDP_SOCKET, 0, 0, 0);
        assert_eq!(call(SYS_NET_BIND6, fd, 1, 7), BAD_ADDRESS);
        assert_eq!(call(SYS_NET_BIND6, fd, 0, 65536), INVALID);
        assert_eq!(call(SYS_NET_BIND6, fd, 0, 7), 0);
        assert_eq!(call(SYS_UDP_CONNECT6, fd, 0, 7), 0);
        assert_eq!(call(SYS_UDP_SEND, fd, 0, 2), 2);
        assert_eq!(call(SYS_UDP_RECV, fd, 14, 2), 2);
        assert_eq!(&user_memory()[14..], &[0xfe, 0x80]);
        assert_eq!(call(SYS_UDP_CLOSE, fd, 0, 0), 0);
    }

    #[test]
    fn datagrams_pass_between_user_memory_and_the_stack() {
        Machine::network(|stack| {
            let mac = [2; 6];
            stack.configure(Config { mac, ip: LOCAL, netmask: !0, gateway: 0 });
        });
        set_running(Some(0), b"ping....");
        let fd = call(SYS_UDP_SOCKET, 0, 0, 0);
        assert_eq!(call(SYS_UDP_BIND, fd, 0x1_0007, 0), INVALID);
        assert_eq!(call(SYS_UDP_BIND, fd, 7, 0), 0);
        assert_eq!(call(SYS_UDP_CONNECT, fd, 1 << 32, 7), INVALID);
        assert_eq!(call(SYS_UDP_CONNECT, fd, LOCAL.into(), 7), 0);
        assert_eq!(call(SYS_UDP_SEND, fd, 0, 4), 4, "its own address needs no question");

        assert_eq!(call(SYS_UDP_RECV, fd, 6, 4), BAD_ADDRESS);
        assert_eq!(call(SYS_UDP_RECV, fd, 4, 4), 4, "not lost");
        assert_eq!(user_memory(), *b"pingping");
        assert_eq!(call(SYS_UDP_SEND, fd, 6, 4), BAD_ADDRESS);
        assert_eq!(call(SYS_UDP_SEND, fd, 0, MAX_IO as u64 + 1), INVALID);
        assert_eq!(call(SYS_UDP_CLOSE, fd, 0, 0), 0);
        assert_eq!(call(SYS_UDP_CLOSE, fd, 0, 0), INVALID);
    }

    #[test]
    fn connections_are_managed_by_number() {
        let fd = call(SYS_NET_SOCKET, 0, 0, 0);
        assert_eq!(call(SYS_NET_LISTEN, fd, 0, 0), ERROR, "without a port");
        assert_eq!(call(SYS_NET_BIND, fd, 1 << 16, 0), INVALID);
        assert_eq!(call(SYS_NET_BIND, fd, 80, 0), 0);
        assert_eq!(call(SYS_NET_LISTEN, fd, 0, 0), 0);
        assert_eq!(call(SYS_NET_ACCEPT, fd, 0, 0), WOULD_BLOCK);
        assert_eq!(call(SYS_NET_SEND, fd, 0, 0), ERROR);
        assert_eq!(call(SYS_NET_RECV, fd, 0, 0), WOULD_BLOCK);
        assert_eq!(call(SYS_NET_CLOSE, fd, 0, 0), 0);
        assert_eq!(call(SYS_NET_CLOSE, fd, 0, 0), INVALID);
        assert_eq!(call(1000, 0, 0, 0), -1);
    }

    #[test]
    fn tcp_connect_call_validates_arguments_and_routes() {
        Machine::network(|stack| {
            stack.configure(Config { mac: [2; 6], ip: LOCAL, netmask: !0, gateway: 0 });
            stack.set_link(crate::net::stack::Link::Up);
        });
        set_running(Some(0), b"worker");
        let fd = call(SYS_NET_SOCKET, 0, 0, 0);
        assert_eq!(call(SYS_NET_CONNECT, fd, 1 << 32, 7), INVALID);
        assert_eq!(call(SYS_NET_CONNECT, fd, LOCAL.into(), 0), INVALID);
        assert_eq!(call(SYS_NET_CONNECT, fd, (LOCAL + 1).into(), 7), CONNECT_NO_ROUTE);
        assert_eq!(call(SYS_NET_CONNECT, fd + 1, LOCAL.into(), 7), INVALID);
        assert_eq!(call(SYS_NET_CLOSE, fd, 0, 0), 0);
    }

    #[test]
    fn dns_server_call_does_not_change_network_information() {
        Machine::network(|stack| {
            stack.configure_network(
                NetworkConfig::fixed(Config { mac: [2; 6], ip: LOCAL, netmask: !0, gateway: 0 })
                    .with_dns(0x0808_0808),
            );
        });
        assert_eq!(
            crate::syscall::dispatch::<Machine>(SYS_DNS_SERVER, 0, 0, 0),
            0x0808_0808
        );
        Machine::network(|stack| assert_eq!(stack.dns_server(), 0x0808_0808));
    }

    #[test]
    fn network_information_has_a_fixed_layout() {
        Machine::network(|stack| stack.set_link(crate::net::stack::Link::Up));
        set_running(Some(0), &[0xff; 32]);
        assert_eq!(call(SYS_NET_INFO, 1, 0, 0), BAD_ADDRESS);
        assert_eq!(call(SYS_NET_INFO, 0, 0, 0), 0);
        assert_eq!(user_memory()[12..], [&[2, 0, 0, 0][..], &[0; 16]].concat());
    }
}
