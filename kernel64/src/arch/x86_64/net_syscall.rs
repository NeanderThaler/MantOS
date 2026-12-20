use crate::net;
use crate::process::memory::{copy_from_user, copy_to_user, valid_user_range};

const INVALID: u64 = (-3i64) as u64;
const INVALID_OUTPUT: u64 = (-4i64) as u64;
const MAX_IO: usize = 2048;

fn result(value: i64) -> u64 {
    value as u64
}

pub fn socket() -> u64 {
    result(net::socket_open())
}

pub fn bind(fd: u64, port: u64) -> u64 {
    if port > u64::from(u16::MAX) {
        return INVALID;
    }
    result(net::bind(fd, port as u16))
}

pub fn listen(fd: u64) -> u64 {
    result(net::listen(fd))
}

pub fn accept(fd: u64) -> u64 {
    result(net::accept(fd))
}

pub fn send(fd: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length == 0 {
        return result(net::send(fd, &[]));
    }
    if !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    if !copy_from_user(pointer, &mut buffer[..length]) {
        return INVALID_OUTPUT;
    }
    result(net::send(fd, &buffer[..length]))
}

pub fn receive(fd: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length == 0 {
        return result(net::receive(fd, &mut []));
    }
    if !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    let received = net::receive(fd, &mut buffer[..length]);
    if received > 0 && !copy_to_user(pointer, &buffer[..received as usize]) {
        return INVALID_OUTPUT;
    }
    result(received)
}

pub fn close(fd: u64) -> u64 {
    result(net::close(fd))
}

pub fn udp_socket() -> u64 {
    result(net::udp_socket_open())
}

pub fn udp_bind(fd: u64, port: u64) -> u64 {
    if port > u64::from(u16::MAX) {
        return INVALID;
    }
    result(net::udp_bind(fd, port as u16))
}

pub fn udp_connect(fd: u64, destination_ip: u64, destination_port: u64) -> u64 {
    if destination_ip > u64::from(u32::MAX) || destination_port > u64::from(u16::MAX) {
        return INVALID;
    }
    result(net::udp_connect(
        fd,
        destination_ip as u32,
        destination_port as u16,
    ))
}

pub fn udp_send(fd: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length == 0 {
        return result(net::udp_send(fd, 0, 0, &[]));
    }
    if !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    if !copy_from_user(pointer, &mut buffer[..length]) {
        return INVALID_OUTPUT;
    }
    result(net::udp_send(fd, 0, 0, &buffer[..length]))
}

pub fn udp_receive(fd: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length == 0 {
        return result(net::udp_receive(fd, &mut []));
    }
    if !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    let received = net::udp_receive(fd, &mut buffer[..length]);
    if received > 0 && !copy_to_user(pointer, &buffer[..received as usize]) {
        return INVALID_OUTPUT;
    }
    result(received)
}

pub fn udp_close(fd: u64) -> u64 {
    result(net::udp_close(fd))
}
