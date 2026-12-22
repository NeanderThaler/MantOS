#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("nslookup panic\n");
    sdk::exit(1);
}

fn address(ip: u32) {
    let text = sdk::AddressText::new(ip);
    sdk::write_bytes(text.as_bytes());
}

fn report_error(error: sdk::dns::DnsError) -> u64 {
    let message = match error {
        sdk::dns::DnsError::InvalidName => "invalid name",
        sdk::dns::DnsError::NoServer => "no DNS server is configured",
        sdk::dns::DnsError::NoNetwork => "no network address or connection",
        sdk::dns::DnsError::NotFound => "name does not exist",
        sdk::dns::DnsError::NoAddress => "name has no IPv4 address",
        sdk::dns::DnsError::Refused => "DNS server refused the query",
        sdk::dns::DnsError::Timeout => "DNS server did not answer",
        sdk::dns::DnsError::BadAnswer => "DNS server returned a bad answer",
    };
    sdk::write_str("nslookup: ");
    sdk::write_str(message);
    sdk::write_str("\n");
    1
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let count = sdk::argument_count();
    if count < 1 || count > 2 {
        sdk::write_str("usage: nslookup NAME [SERVER]\n");
        return 1;
    }
    let mut name = [0u8; 255];
    let Some(length) = sdk::argument(0, &mut name).filter(|length| *length < name.len()) else {
        sdk::write_str("nslookup: invalid name\n");
        return 1;
    };
    let Ok(name) = core::str::from_utf8(&name[..length]) else {
        sdk::write_str("nslookup: invalid name\n");
        return 1;
    };
    let mut server_text = [0u8; 16];
    let server = if count == 2 {
        let Some(length) = sdk::argument(1, &mut server_text)
            .filter(|length| *length < server_text.len())
        else {
            sdk::write_str("nslookup: invalid server address\n");
            return 1;
        };
        let Ok(text) = core::str::from_utf8(&server_text[..length]) else {
            sdk::write_str("nslookup: invalid server address\n");
            return 1;
        };
        let Some(server) = sdk::dns::parse_ipv4(text) else {
            sdk::write_str("nslookup: invalid server address\n");
            return 1;
        };
        if server == 0 {
            sdk::write_str("nslookup: invalid server address\n");
            return 1;
        }
        server
    } else {
        sdk::dns_server()
    };
    if server == 0 && sdk::dns::parse_ipv4(name).is_none() {
        let mut addresses = [0u32; sdk::dns::MAX_ADDRESSES];
        return match sdk::dns::resolve_all_with_server(name, server, &mut addresses) {
            Ok(_) => 0,
            Err(error) => report_error(error),
        };
    }
    sdk::write_str("Server: ");
    address(server);
    sdk::write_str("\nName: ");
    sdk::write_str(name);
    sdk::write_str("\n");
    let mut addresses = [0u32; sdk::dns::MAX_ADDRESSES];
    match sdk::dns::resolve_all_with_server(name, server, &mut addresses) {
        Ok(count) => {
            for ip in &addresses[..count] {
                sdk::write_str("Address: ");
                address(*ip);
                sdk::write_str("\n");
            }
            0
        }
        Err(error) => report_error(error),
    }
}
