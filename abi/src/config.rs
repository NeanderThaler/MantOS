//! Hardware-independent settings records and parsers shared by kernel and user space.

use core::net::Ipv6Addr;

use crate::yaml::{self, Value};

pub const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
pub const NETWORK: &str = "/MantOS/conf/network.yml";
pub const STARTUP: &str = "/MantOS/conf/startup.yml";
pub const USB: &str = "/MantOS/conf/usb.yml";
pub const DEVICES: &str = "/MantOS/conf/devices.yml";
pub const MODULES: &str = "/MantOS/conf/modules.yml";
pub const INCOMPLETE: usize = 0;
pub const MAX_MODULES: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Layout {
    English = 0,
    German = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Usb {
    pub driver: bool,
}

impl Default for Usb {
    fn default() -> Self {
        Self { driver: true }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceEntry<'a> {
    pub module: &'a str,
    pub vendor: u16,
    pub product: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeServer {
    bytes: [u8; MAX_NAME],
    length: usize,
}

const MAX_NAME: usize = 255;

impl TimeServer {
    pub const fn pool() -> Self {
        const POOL: &[u8; 12] = b"pool.ntp.org";
        let mut bytes = [0; MAX_NAME];
        let mut index = 0;
        while index < POOL.len() {
            bytes[index] = POOL[index];
            index += 1;
        }
        Self { bytes, length: POOL.len() }
    }

    pub fn default() -> Self {
        Self::pool()
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text == "none" {
            return Some(Self { bytes: [0; MAX_NAME], length: 0 });
        }
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_NAME || !crate::net::dns::valid_name(text) {
            return None;
        }
        let mut result = Self { bytes: [0; MAX_NAME], length: bytes.len() };
        result.bytes[..bytes.len()].copy_from_slice(bytes);
        Some(result)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn numeric_address(&self) -> Option<u32> {
        let address = crate::net::dns::parse_ipv4(self.as_str())?;
        let first = address >> 24;
        (address != 0 && first != 127 && first < 224).then_some(address)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub mac: [u8; 6],
    pub ip: u32,
    pub netmask: u32,
    pub gateway: u32,
}

impl Config {
    pub const EMPTY: Self = Self { mac: [0; 6], ip: 0, netmask: 0, gateway: 0 };

    pub fn is_neighbor(&self, ip: u32) -> bool {
        ip & self.netmask == self.ip & self.netmask
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkConfig {
    pub address6: Option<Ipv6Addr>,
    pub config: Config,
    pub automatic: bool,
    pub fallback: Option<Config>,
    pub dns: u32,
    pub time: Option<TimeServer>,
}

impl NetworkConfig {
    pub const fn fixed(config: Config) -> Self {
        Self { address6: None, config, automatic: false, fallback: None, dns: 0, time: None }
    }

    pub const fn automatic(mac: [u8; 6], fallback: Option<Config>) -> Self {
        Self {
            config: Config { mac, ..Config::EMPTY },
            automatic: true,
            address6: None,
            fallback,
            dns: 0,
            time: None,
        }
    }

    pub const fn with_dns(mut self, dns: u32) -> Self {
        self.dns = dns;
        self
    }

    pub const fn with_time(mut self, server: TimeServer) -> Self {
        self.time = Some(server);
        self
    }

    pub fn with_default_time(mut self) -> Self {
        if self.time.is_none() {
            self.time = Some(TimeServer::pool());
        }
        self
    }

    pub fn parse(text: &str, mac: [u8; 6]) -> Result<Self, usize> {
        let mut address6 = None;
        let (mut address, mut fallback, mut gateway, mut dns, mut time) =
            (None, None, None, None, None);
        let mut set = |name: &str, value: &str| {
            Some(match (name, value) {
                ("address6", _) => {
                    let ip = value.strip_suffix("/64")?.parse::<Ipv6Addr>().ok()?;
                    unicast(ip) && address6.replace(ip).is_none()
                }
                ("address", "dhcp") => address.replace(None).is_none(),
                ("address", _) => address.replace(Some(parse_network(value)?)).is_none(),
                ("fallback", _) => fallback.replace(parse_network(value)?).is_none(),
                ("gateway", _) => gateway.replace(parse_address(value)?).is_none(),
                ("dns", _) => {
                    let server = parse_address(value)?;
                    let first = server >> 24;
                    let usable = server != 0 && first != 127 && first < 224;
                    usable && dns.replace(server).is_none()
                }
                ("time", _) => time.replace(TimeServer::parse(value)?).is_none(),
                _ => false,
            })
        };
        yaml::read(text, &mut |path, value| match (path, value) {
            ([name], Value::Text(value)) => set(name, value) == Some(true),
            _ => false,
        })?;
        let mut config = Self::combine(mac, address, fallback, gateway, dns, time)
            .ok_or(INCOMPLETE)?;
        config.address6 = address6;
        Ok(config)
    }

    fn combine(
        mac: [u8; 6],
        address: Option<Option<(u32, u32)>>,
        fallback: Option<(u32, u32)>,
        gateway: Option<u32>,
        dns: Option<u32>,
        time: Option<TimeServer>,
    ) -> Option<Self> {
        let address = address?;
        if address.is_some() && fallback.is_some()
            || address.is_none() && dns.is_some() && fallback.is_none()
        {
            return None;
        }
        let known = match (address.or(fallback), gateway) {
            (None, None) => None,
            (None, Some(_)) => return None,
            (Some((ip, netmask)), gateway) => {
                let config = Config { mac, ip, netmask, gateway: gateway.unwrap_or(0) };
                let usable = valid_fixed_address(config.gateway, netmask)
                    && config.is_neighbor(config.gateway);
                if config.gateway != 0 && !usable {
                    return None;
                }
                Some(config)
            }
        };
        let settings = match address {
            Some(_) => Self::fixed(known?),
            None => Self::automatic(mac, known),
        };
        let mut settings = settings.with_dns(dns.unwrap_or(0));
        settings.time = time;
        Some(settings)
    }

    pub fn parse_network(text: &str) -> Option<(u32, u32)> {
        parse_network(text)
    }

    pub fn parse_address(text: &str) -> Option<u32> {
        parse_address(text)
    }
}

pub fn unicast(ip: Ipv6Addr) -> bool {
    !ip.is_multicast() && !ip.is_unspecified() && !ip.is_loopback() && ip.to_ipv4_mapped().is_none()
}

fn parse_network(text: &str) -> Option<(u32, u32)> {
    let (address, bits) = text.split_once('/')?;
    let bits = bits.parse::<u32>().ok().filter(|bits| (1..=30).contains(bits))?;
    let (ip, netmask) = (parse_address(address)?, u32::MAX << (32 - bits));
    valid_fixed_address(ip, netmask).then_some((ip, netmask))
}

fn valid_fixed_address(ip: u32, netmask: u32) -> bool {
    ip != 0
        && ip != u32::MAX
        && ip >> 24 != 0
        && ip >> 24 != 127
        && ip >> 24 < 224
        && ip & netmask != ip
        && ip & !netmask != !netmask
}

fn parse_address(text: &str) -> Option<u32> {
    crate::net::dns::parse_ipv4(text)
}

pub fn module_name(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 31
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
    {
        return None;
    }
    let mut result = [0; 32];
    result[..bytes.len()].copy_from_slice(bytes);
    Some(result)
}

pub fn is_name(text: &str) -> bool {
    module_name(text).is_some()
}

pub fn parse_modules(
    text: &str,
    mut add: impl FnMut(usize, [u8; 32]),
) -> Result<(), usize> {
    let mut names = [[0; 32]; MAX_MODULES];
    let mut count = 0;
    yaml::read(text, &mut |path, value| match (path, value) {
        (["modules"], Value::Text("")) => true,
        (["modules"], Value::Item(text)) => {
            let Some(name) = module_name(text) else { return false; };
            if count == MAX_MODULES || names[..count].contains(&name) {
                return false;
            }
            names[count] = name;
            add(count, name);
            count += 1;
            true
        }
        _ => false,
    })
}

pub fn check_modules(text: &str) -> Result<(), usize> {
    parse_modules(text, |_, _| {})
}

pub fn keyboard_layout(text: &str) -> Option<Layout> {
    let mut layout = None;
    yaml::read(text, &mut |path, value| {
        layout = match (path, value) {
            (["layout"], Value::Text("de")) => Some(Layout::German),
            (["layout"], Value::Text("en")) => Some(Layout::English),
            _ => return false,
        };
        true
    })
    .ok()?;
    layout
}

pub fn usb(text: &str) -> Option<Usb> {
    let mut usb = Usb::default();
    let mut found = false;
    yaml::read(text, &mut |path, value| {
        if path == ["write"] && matches!(value, Value::Text(_)) {
            found = true;
            return true;
        }
        let on = match value {
            Value::Text("on") => true,
            Value::Text("off") => false,
            _ => return false,
        };
        match path {
            ["driver"] => usb.driver = on,
            _ => return false,
        }
        found = true;
        true
    })
    .ok()?;
    found.then_some(usb)
}

pub(crate) fn id(text: &str) -> Option<u16> {
    let digits = text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    digits.then(|| u16::from_str_radix(text, 16).ok()).flatten()
}

pub fn device_entry(text: &str) -> Result<DeviceEntry<'_>, usize> {
    let mut entry = None;
    yaml::read(text, &mut |path, value| {
        let (&[module], Value::Text(value)) = (path, value) else { return false; };
        let parsed = value
            .strip_prefix("usb ")
            .and_then(|ids| ids.split_once(':'))
            .and_then(|(vendor, product)| Some((id(vendor)?, id(product)?)));
        let Some((vendor, product)) = parsed else { return false; };
        if entry.is_some() || !is_name(module) {
            return false;
        }
        entry = Some(DeviceEntry { module, vendor, product });
        true
    })?;
    entry.ok_or(INCOMPLETE)
}

pub fn parse_programs<'a>(text: &'a str, mut command: impl FnMut(&'a str)) -> Result<(), usize> {
    yaml::read(text, &mut |path, value| match (path, value) {
        (["programs"], Value::Item(text)) if text.bytes().any(|byte| byte != b' ') => {
            command(text);
            true
        }
        (["programs"], Value::Text("")) => true,
        _ => false,
    })
}

pub fn check_programs(text: &str) -> Result<(), usize> {
    parse_programs(text, |_| {})
}
