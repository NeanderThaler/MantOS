//! The shared description of each setting: name, values, default and application.

use mantos_core::net::{sntp::TimeServer, stack::NetworkConfig};
use mantos_core::settings;

pub(crate) struct File {
    pub path: &'static str,
    /// Whether the file's reader refuses names that it does not know.
    pub strict: bool,
    /// Checks the complete file as its kernel reader does. An error is a line.
    pub check: fn(&str) -> Result<(), usize>,
    /// Maximum accepted document length, or zero for the shared limit.
    pub capacity: usize,
}

impl core::fmt::Debug for File {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        out.write_str(self.path)
    }
}

impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for File {}

static KEYBOARD: File = File {
    path: settings::KEYBOARD,
    strict: true,
    check: |text| {
        settings::keyboard_layout(text)
            .map(|_| ())
            .ok_or(settings::INCOMPLETE)
    },
    capacity: 0,
};
static NETWORK: File = File {
    path: settings::NETWORK,
    strict: true,
    check: |text| NetworkConfig::parse(text, [0; 6]).map(|_| ()),
    capacity: 0,
};
static DESKTOP: File = File {
    path: "/MantOS/conf/desktop.yml",
    strict: false,
    check: both_or_no_size,
    capacity: 0,
};
static PASSWORD: File = File {
    path: "/MantOS/conf/password.yml",
    strict: true,
    check: |_| Ok(()),
    capacity: 0,
};
pub(crate) const TUNNEL_PATH: &str = "/MantOS/conf/tunnel.yml";
/// The tunnel program reads fewer than 512 bytes.
pub(crate) const TUNNEL_CAPACITY: usize = 511;

static TUNNEL: File = File {
    path: TUNNEL_PATH,
    strict: true,
    check: check_tunnel,
    capacity: TUNNEL_CAPACITY,
};
static TUNNEL_KEY: File = File {
    path: "/MantOS/conf/tunnel.key",
    strict: true,
    check: |_| Ok(()),
    capacity: 0,
};
static STARTUP: File = File {
    path: settings::STARTUP,
    strict: true,
    check: |text| {
        crate::lists::validate_list(crate::lists::ListKind::Startup, text)
            .map(|_| ())
            .map_err(|error| error.line)
    },
    capacity: 0,
};
static MODULES: File = File {
    path: mantos_core::modules::CONFIG,
    strict: true,
    check: |text| {
        crate::lists::validate_list(crate::lists::ListKind::Modules, text)
            .map(|_| ())
            .map_err(|error| error.line)
    },
    capacity: 0,
};

fn check_tunnel(text: &str) -> Result<(), usize> {
    let mut server = false;
    let mut user = false;
    let mut host_key = false;
    mantos_core::yaml::read(text, &mut |path, value| {
        let ([name], mantos_core::yaml::Value::Text(value)) = (path, value) else {
            return false;
        };
        match *name {
            "server" => {
                server = !value.is_empty();
                true
            }
            "user" => {
                user = !value.is_empty();
                true
            }
            "host_key" => {
                host_key = valid_host_key(value);
                host_key
            }
            "port" | "remote_port" | "local_port" => {
                value.parse::<u16>().is_ok_and(|number| number != 0)
            }
            _ => false,
        }
    })?;
    (server && user && host_key)
        .then_some(())
        .ok_or(settings::INCOMPLETE)
}

fn valid_host_key(text: &str) -> bool {
    let mut words = text.split_ascii_whitespace();
    words.next() == Some("ssh-ed25519") && words.next().is_some_and(|key| key.len() == 68)
}

fn both_or_no_size(text: &str) -> Result<(), usize> {
    let mut found = [false; 2];
    mantos_core::yaml::read(text, &mut |path, _| {
        match path {
            ["screen", "width"] => found[0] = true,
            ["screen", "height"] => found[1] = true,
            _ => {}
        }
        true
    })?;
    if found[0] == found[1] {
        Ok(())
    } else {
        Err(settings::INCOMPLETE)
    }
}

fn parse_address(text: &str) -> Option<u32> {
    let mut parts = text.split('.');
    let mut address = 0;
    for _ in 0..4 {
        address = address << 8 | u32::from(parts.next()?.parse::<u8>().ok()?);
    }
    parts.next().is_none().then_some(address)
}

fn parse_network(text: &str) -> Option<(u32, u32)> {
    let (address, bits) = text.split_once('/')?;
    let bits = bits
        .parse::<u32>()
        .ok()
        .filter(|bits| (1..=30).contains(bits))?;
    let (ip, netmask) = (parse_address(address)?, u32::MAX << (32 - bits));
    (ip != 0
        && ip != u32::MAX
        && ip >> 24 != 0
        && ip >> 24 != 127
        && ip >> 24 < 224
        && ip & netmask != ip
        && ip & !netmask != !netmask)
        .then_some((ip, netmask))
}

/// The scalar types and the list settings understood by this settings slice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Choice(&'static [&'static str]),
    Number { min: u32, max: u32 },
    Address,
    Network,
    NetworkOrDhcp,
    TimeServer,
    Text,
    HostKey,
    Secret,
    ModuleList,
    StartupList,
}

impl Kind {
    /// Checks one value. The error explains what is allowed.
    pub fn check(self, value: &str) -> Result<(), &'static str> {
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err("a value is needed, without control characters");
        }
        let (valid, reason) = match self {
            Self::Choice(values) => (
                values.contains(&value),
                "this is none of the allowed values",
            ),
            Self::Number { min, max } => (
                value.bytes().all(|byte| byte.is_ascii_digit())
                    && value
                        .parse()
                        .is_ok_and(|number| (min..=max).contains(&number)),
                "this number is not in the allowed range",
            ),
            Self::Address => (
                parse_address(value).is_some(),
                "use an address like 192.168.1.1",
            ),
            Self::Network => (
                parse_network(value).is_some(),
                "use an address like 192.168.1.5/24",
            ),
            Self::NetworkOrDhcp => (
                value == "dhcp" || parse_network(value).is_some(),
                "use dhcp or an address like 192.168.1.5/24",
            ),
            Self::TimeServer => (
                TimeServer::parse(value).is_some(),
                "use a name, an address or none",
            ),
            Self::Text => (true, "a nonempty value is required"),
            Self::HostKey => (
                valid_host_key(value),
                "use ssh-ed25519 followed by a 68-byte key",
            ),
            Self::Secret => (false, "this is secret"),
            Self::ModuleList => (
                crate::lists::valid_module_name(value),
                "invalid module name",
            ),
            Self::StartupList => (
                crate::lists::valid_startup_command(value),
                "invalid startup command",
            ),
        };
        if valid {
            Ok(())
        } else {
            Err(reason)
        }
    }

    /// Checks a complete list value. Scalar settings reject this operation.
    pub fn check_list(self, values: &[&str]) -> Result<(), &'static str> {
        match self {
            Self::ModuleList => crate::lists::check_module_names(values),
            Self::StartupList => crate::lists::check_startup_commands(values),
            _ => Err("not a list setting"),
        }
    }

    pub(crate) fn list_kind(self) -> Option<crate::lists::ListKind> {
        match self {
            Self::ModuleList => Some(crate::lists::ListKind::Modules),
            Self::StartupList => Some(crate::lists::ListKind::Startup),
            _ => None,
        }
    }
}

/// When a changed value takes effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applies {
    Immediate,
    Restart,
    Program(&'static str),
    Login,
}

impl Applies {
    pub const fn text(self) -> &'static str {
        match self {
            Self::Immediate => "at once",
            Self::Restart => "after a restart",
            Self::Program(text) => text,
            Self::Login => "at the next login",
        }
    }
}

/// One entry in the common settings catalog.
#[derive(Debug, Eq, PartialEq)]
pub struct Setting {
    pub name: &'static str,
    pub(crate) file: &'static File,
    pub(crate) path: &'static [&'static str],
    pub kind: Kind,
    /// The value used when the setting is absent. Empty means no default.
    pub default: &'static str,
    pub(crate) required: bool,
    pub applies: Applies,
    pub text: &'static str,
}

impl Setting {
    pub const fn file_path(&self) -> &'static str {
        self.file.path
    }

    pub const fn yaml_path(&self) -> &'static [&'static str] {
        self.path
    }

    pub fn check(&self, value: &str) -> Result<(), &'static str> {
        self.kind.check(value)
    }

    pub fn check_list(&self, values: &[&str]) -> Result<(), &'static str> {
        self.kind.check_list(values)
    }
}

const fn setting(
    name: &'static str,
    file: &'static File,
    path: &'static [&'static str],
    kind: Kind,
    default: &'static str,
    applies: Applies,
    text: &'static str,
) -> Setting {
    Setting {
        name,
        file,
        path,
        kind,
        default,
        required: false,
        applies,
        text,
    }
}

const fn required(setting: Setting) -> Setting {
    Setting {
        required: true,
        ..setting
    }
}

const WITH_DESKTOP: Applies = Applies::Program("when the desktop starts");
const WITH_TUNNEL: Applies = Applies::Program("when tunnel starts");

/// The settings understood by this slice. Secrets can be inspected but not
/// changed here.
pub static SETTINGS: [Setting; 18] = [
    required(setting(
        "keyboard.layout",
        &KEYBOARD,
        &["layout"],
        Kind::Choice(&["de", "en"]),
        "de",
        Applies::Immediate,
        "Keyboard layout",
    )),
    setting(
        "desktop.screen.width",
        &DESKTOP,
        &["screen", "width"],
        Kind::Number {
            min: 800,
            max: 2560,
        },
        "",
        WITH_DESKTOP,
        "Width of the screen in pixels; needs the height, too",
    ),
    setting(
        "desktop.screen.height",
        &DESKTOP,
        &["screen", "height"],
        Kind::Number {
            min: 600,
            max: 1600,
        },
        "",
        WITH_DESKTOP,
        "Height of the screen in pixels; needs the width, too",
    ),
    required(setting(
        "network.address",
        &NETWORK,
        &["address"],
        Kind::NetworkOrDhcp,
        "dhcp",
        Applies::Restart,
        "Address of this machine, or dhcp to get it from the router",
    )),
    setting(
        "network.fallback",
        &NETWORK,
        &["fallback"],
        Kind::Network,
        "",
        Applies::Restart,
        "Address if no router answers; only with dhcp",
    ),
    setting(
        "network.gateway",
        &NETWORK,
        &["gateway"],
        Kind::Address,
        "",
        Applies::Restart,
        "Router for a fixed address or for the fallback",
    ),
    setting(
        "network.dns",
        &NETWORK,
        &["dns"],
        Kind::Address,
        "",
        Applies::Restart,
        "Name server for a fixed address or for the fallback",
    ),
    setting(
        "network.time",
        &NETWORK,
        &["time"],
        Kind::TimeServer,
        "pool.ntp.org",
        Applies::Restart,
        "Time server, or none",
    ),
    setting(
        "startup",
        &STARTUP,
        &["programs"],
        Kind::StartupList,
        "",
        Applies::Restart,
        "Programs to start at boot, with their arguments",
    ),
    setting(
        "modules",
        &MODULES,
        &["modules"],
        Kind::ModuleList,
        "",
        Applies::Restart,
        "Modules to start with their fallback versions",
    ),
    required(setting(
        "tunnel.server",
        &TUNNEL,
        &["server"],
        Kind::Text,
        "",
        WITH_TUNNEL,
        "Name or address of the SSH server",
    )),
    setting(
        "tunnel.port",
        &TUNNEL,
        &["port"],
        Kind::Number { min: 1, max: 65535 },
        "22",
        WITH_TUNNEL,
        "Port of the SSH server",
    ),
    required(setting(
        "tunnel.user",
        &TUNNEL,
        &["user"],
        Kind::Text,
        "",
        WITH_TUNNEL,
        "User on the server",
    )),
    required(setting(
        "tunnel.host_key",
        &TUNNEL,
        &["host_key"],
        Kind::HostKey,
        "",
        WITH_TUNNEL,
        "Ed25519 host key of the server",
    )),
    setting(
        "tunnel.remote_port",
        &TUNNEL,
        &["remote_port"],
        Kind::Number { min: 1, max: 65535 },
        "2323",
        WITH_TUNNEL,
        "Port that the server listens on",
    ),
    setting(
        "tunnel.local_port",
        &TUNNEL,
        &["local_port"],
        Kind::Number { min: 1, max: 65535 },
        "23",
        WITH_TUNNEL,
        "Port of MantOS that connections go to",
    ),
    setting(
        "password",
        &PASSWORD,
        &[],
        Kind::Secret,
        "",
        Applies::Login,
        "set the system password with the command: passwd",
    ),
    setting(
        "tunnel.key",
        &TUNNEL_KEY,
        &[],
        Kind::Secret,
        "",
        Applies::Program("when tunnel starts"),
        "make it with the command: tunnel key",
    ),
];

pub fn find(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.name == name)
}
