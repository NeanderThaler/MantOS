//! A deterministic Ethernet fixture carried by the module's USB serial device.
//!
//! The host sends and receives `u16 length, frame` records. The network
//! adapter itself is still the real `SYS_NET_ADAPTER` interface.

use core::fmt::Write;

use mantos_sdk as sdk;
use sdk::net_adapter::{Adapter, NET_ADAPTER_MAX_BATCH, NET_ADAPTER_MAX_FRAME};
use sdk::service::{Error, Service};
use sdk::usb::{Device, USB_TRANSFER_BYTES};

const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
const INPUT_BYTES: usize = 8192;

fn report(stage: &str, error: i64) {
    let mut line = crate::usb::Line::new();
    let _ = write!(line, "adapter: {stage} error {error}\n");
    sdk::write_str(core::str::from_utf8(line.bytes()).unwrap_or(""));
}

fn step<T>(stage: &str, result: Result<T, i64>) -> Result<T, i64> {
    result.map_err(|error| {
        report(stage, error);
        error
    })
}

fn send_all(device: &Device, endpoint: u8, mut bytes: &[u8]) -> Result<(), i64> {
    while !bytes.is_empty() {
        let sent = step("usb send", device.send(endpoint, bytes))?;
        if sent == 0 || sent > bytes.len() {
            report("usb send length", sent as i64);
            return Err(-1);
        }
        bytes = &bytes[sent..];
    }
    Ok(())
}

fn take_frames(device: &Device, endpoint: u8, network: &Adapter) -> Result<(), i64> {
    let mut batch = [0; NET_ADAPTER_MAX_BATCH];
    let count = step("adapter take", network.take(&mut batch))?;
    let mut offset: usize = 0;
    for _ in 0..count {
        if offset + 2 > batch.len() {
            return Err(-1);
        }
        let end = offset
            .checked_add(2)
            .and_then(|value| {
                let length = usize::from(u16::from_le_bytes([
                    batch[offset],
                    batch[offset + 1],
                ]));
                value.checked_add(length)
            })
            .ok_or(-1)?;
        if end > batch.len() {
            return Err(-1);
        }
        send_all(device, endpoint, &batch[offset..end])?;
        offset = end;
    }
    Ok(())
}

fn receive_frames(
    device: &Device,
    endpoint: u8,
    network: &Adapter,
    stream: &mut [u8; INPUT_BYTES],
    used: &mut usize,
    buffer: &mut [u8; USB_TRANSFER_BYTES],
) -> Result<(), i64> {
    let count = step("usb receive", device.receive(endpoint, buffer))?;
    if count == 0 {
        return Ok(());
    }
    // usb-serial prefixes each 64-byte full-speed packet with modem status.
    let mut source = 0;
    let mut destination = 0;
    while source < count {
        if count - source < 2 {
            report("usb status", -1);
            return Err(-1);
        }
        source += 2;
        let data = if count - source >= 64 { 62 } else { count - source };
        buffer.copy_within(source..source + data, destination);
        source += data;
        destination += data;
    }
    let count = destination;
    if count == 0 {
        return Ok(());
    }
    if count > stream.len() - *used {
        report("usb stream", -1);
        return Err(-1);
    }
    stream[*used..*used + count].copy_from_slice(&buffer[..count]);
    *used += count;
    loop {
        if *used < 2 {
            return Ok(());
        }
        let length = usize::from(u16::from_le_bytes([stream[0], stream[1]]));
        if !(14..=NET_ADAPTER_MAX_FRAME).contains(&length) {
            report("adapter frame length", length as i64);
            return Err(-1);
        }
        let record = 2 + length;
        if *used < record {
            return Ok(());
        }
        step("adapter deliver", network.deliver(&stream[..record]))?;
        stream.copy_within(record..*used, 0);
        *used -= record;
    }
}

fn run(service: &Service, device: &Device, network: &Adapter) -> Result<(), i64> {
    let output = device.endpoint(false).ok_or(-1)?;
    let input = device.endpoint(true).ok_or(-1)?;
    step("usb listen", device.listen(input))?;
    let mut stream = [0; INPUT_BYTES];
    let mut used = 0;
    let mut usb = [0; USB_TRANSFER_BYTES];
    let mut requests = [0; 64];
    loop {
        match service.receive(&mut requests, 1) {
            Ok(request) => {
                if &requests[..request.len()] == b"end" {
                    let _ = request.reply(b"");
                    return Ok(());
                }
                let _ = request.reply(b"");
            }
            Err(Error::Timeout) => {}
            Err(Error::Ended) => return Ok(()),
            Err(_) => return Err(-1),
        }
        if service.alive().is_err() {
            return Err(-1);
        }
        step("take frames", take_frames(device, output, network))?;
        step(
            "receive frames",
            receive_frames(device, input, network, &mut stream, &mut used, &mut usb),
        )?;
    }
}

/// Runs as the module named `adapter`; the USB device is its test wire.
#[inline(never)]
pub fn serve(service: Service) -> u64 {
    let device = match Device::open() {
        Ok(device) => device,
        Err(_) => return 1,
    };
    let network = match Adapter::attach(MAC) {
        Ok(network) => network,
        Err(_) => {
            let _ = device.close();
            return 1;
        }
    };
    sdk::write_str("adapter: attached\n");
    if network.set_link(true).is_err() {
        let _ = device.close();
        return 1;
    }
    sdk::write_str("adapter: link up\n");
    let result = run(&service, &device, &network);
    let _ = device.close();
    if let Err(error) = result {
        report("run", error);
        sdk::write_str("adapter: stopped\n");
        1
    } else {
        0
    }
}
