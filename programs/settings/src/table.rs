//! What each setting is called, which values it takes and when it applies.

use mantos_core::net::{sntp::TimeServer, stack::NetworkConfig};
use mantos_core::{modules, settings};

pub(crate) struct File {
    pub path: &'static str,
    /// Whether its reader refuses names that it does not know.
    pub strict: bool,
    /// Reads the text as the kernel does. An error is a line, or `INCOMPLETE`.
    pub check: fn(&str) -> Result<(), usize>,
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
    check: |text| settings::keyboard_layout(text).map(|_| ()).ok_or(settings::INCOMPLETE),
};
static NETWORK: File = File {
    path: settings::NETWORK,
    strict: true,
    check: |text| NetworkConfig::parse(text, [0; 6]).map(|_| ()),
};
static USB: File = File {
    path: settings::USB,
    strict: true,
    check: |text| settings::usb(text).map(|_| ()).ok_or(settings::INCOMPLETE),
};
static STARTUP: File =
    File { path: settings::STARTUP, strict: true, check: settings::check_programs };
static MODULES: File = File { path: modules::CONFIG, strict: true, check: modules::check };
static DESKTOP: File =
    File { path: "/MantOS/conf/desktop.yml", strict: false, check: both_or_no_size };
static TUNNEL: File =
    File { path: "/MantOS/conf/tunnel.yml", strict: true, check: |_| Ok(()) };
static TUNNEL_KEY: File =
    File { path: "/MantOS/conf/tunnel.key", strict: true, check: |_| Ok(()) };
static PASSWORD: File =
    File { path: "/MantOS/conf/password.yml", strict: true, check: |_| Ok(()) };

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
    if found[0] == found[1] { Ok(()) } else { Err(settings::INCOMPLETE) }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Choice(&'static [&'static str]),
    Number { min: u32, max: u32 },
    /// An IPv4 address.
    Address,
    /// An IPv4 address with the length of its network part.
    Network,
    /// The same, or `dhcp`.
    NetworkOrDhcp,
    TimeServer,
    Text,
    /// A line like `ssh-ed25519 AAAA...`.
    HostKey,
    /// A list of paths with arguments.
    Programs,
    /// A list of service names.
    Modules,
    /// Never shown, and not changed here.
    Secret,
}

impl Kind {
    pub const fn is_list(self) -> bool {
        matches!(self, Self::Programs | Self::Modules)
    }

    /// Checks one value, for a list one of its items. An error tells what is allowed.
    pub fn check(self, value: &str) -> Result<(), &'static str> {
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err("a value is needed, without control characters");
        }
        let network = |value| NetworkConfig::parse_network(value).is_some();
        let (valid, reason) = match self {
            Self::Choice(values) => (values.contains(&value), "this is none of the allowed values"),
            Self::Number { min, max } => (
                value.bytes().all(|byte| byte.is_ascii_digit())
                    && value.parse().is_ok_and(|number| (min..=max).contains(&number)),
                "this number is not in the allowed range",
            ),
            Self::Address => (
                NetworkConfig::parse_address(value).is_some(),
                "use an address like 192.168.1.1",
            ),
            Self::Network => (network(value), "use an address like 192.168.1.5/24"),
            Self::NetworkOrDhcp => {
                (value == "dhcp" || network(value), "use dhcp or an address like 192.168.1.5/24")
            }
            Self::TimeServer => {
                (TimeServer::parse(value).is_some(), "use a name, an address or none")
            }
            Self::Text => (!value.contains(' '), "spaces are not allowed"),
            Self::HostKey => {
                let mut words = value.split_ascii_whitespace();
                let valid = words.next() == Some("ssh-ed25519")
                    && words.next().is_some_and(|key| key.len() == 68);
                (valid, "use a line like ssh-ed25519 AAAA...")
            }
            Self::Programs => {
                (value.starts_with('/'), "use full paths like /bin/top 5, with commas between them")
            }
            Self::Modules => (
                modules::is_name(value),
                "use names of a-z, 0-9 and -, with commas between them",
            ),
            Self::Secret => (false, "this is secret"),
        };
        if valid { Ok(()) } else { Err(reason) }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applies {
    /// After the kernel has read the file again, as the command `layout` asks it to.
    Layout,
    /// When this program starts the next time.
    Program(&'static str),
    Restart,
    /// At the next login.
    Login,
}

impl Applies {
    pub const fn text(self) -> &'static str {
        match self {
            Self::Layout => "at once",
            Self::Program(name) => name,
            Self::Restart => "after a restart",
            Self::Login => "at the next login",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Setting {
    pub name: &'static str,
    pub(crate) file: &'static File,
    pub(crate) path: &'static [&'static str],
    pub kind: Kind,
    /// Used without this setting. Empty if there is none, or if it depends on the machine.
    pub default: &'static str,
    /// The file is not valid without it.
    pub(crate) required: bool,
    pub applies: Applies,
    pub text: &'static str,
}

impl Setting {
    /// Checks a value as the user writes it, a list with commas between its items.
    pub fn check(&self, value: &str) -> Result<(), &'static str> {
        if self.kind.is_list() {
            return items(value).try_for_each(|item| self.kind.check(item));
        }
        self.kind.check(value)
    }
}

/// The items of a list. An empty text is an empty list.
pub(crate) fn items(value: &str) -> impl Iterator<Item = &str> {
    let count = if value.trim_ascii().is_empty() { 0 } else { usize::MAX };
    value.split(',').map(str::trim_ascii).take(count)
}

const PORT: Kind = Kind::Number { min: 1, max: 65535 };

const fn setting(
    name: &'static str,
    file: &'static File,
    path: &'static [&'static str],
    kind: Kind,
    default: &'static str,
    applies: Applies,
    text: &'static str,
) -> Setting {
    Setting { name, file, path, kind, default, required: false, applies, text }
}

const fn required(setting: Setting) -> Setting {
    Setting { required: true, ..setting }
}

const WITH_DESKTOP: Applies = Applies::Program("when the desktop starts");
const WITH_TUNNEL: Applies = Applies::Program("when tunnel starts");

pub static SETTINGS: [Setting; 20] = [
    required(setting("keyboard.layout", &KEYBOARD, &["layout"], Kind::Choice(&["de", "en"]), "de",
        Applies::Layout, "Keyboard layout")),
    setting("desktop.screen.width", &DESKTOP, &["screen", "width"],
        Kind::Number { min: 800, max: 2560 }, "", WITH_DESKTOP,
        "Width of the screen in pixels; needs the height, too"),
    setting("desktop.screen.height", &DESKTOP, &["screen", "height"],
        Kind::Number { min: 600, max: 1600 }, "", WITH_DESKTOP,
        "Height of the screen in pixels; needs the width, too"),
    required(setting("network.address", &NETWORK, &["address"], Kind::NetworkOrDhcp, "dhcp",
        Applies::Restart, "Address of this machine, or dhcp to get it from the router")),
    setting("network.fallback", &NETWORK, &["fallback"], Kind::Network, "", Applies::Restart,
        "Address if no router answers; only with dhcp"),
    setting("network.gateway", &NETWORK, &["gateway"], Kind::Address, "", Applies::Restart,
        "Router for a fixed address or for the fallback"),
    setting("network.dns", &NETWORK, &["dns"], Kind::Address, "", Applies::Restart,
        "Name server for a fixed address or for the fallback"),
    setting("network.time", &NETWORK, &["time"], Kind::TimeServer, "pool.ntp.org",
        Applies::Restart, "Time server, or none"),
    setting("startup.programs", &STARTUP, &["programs"], Kind::Programs, "", Applies::Restart,
        "Programs that start after boot; without this setting, those the kernel chooses"),
    setting("modules.modules", &MODULES, &["modules"], Kind::Modules, "", Applies::Restart,
        "Modules that the kernel starts and watches"),
    setting("usb.driver", &USB, &["driver"], Kind::Choice(&["on", "off"]), "on",
        Applies::Restart, "PC: drive the USB 3 controller, or leave it to the BIOS"),
    setting("usb.write", &USB, &["write"], Kind::Choice(&["on", "off"]), "off",
        Applies::Restart, "PC: allow writing to a USB stick at /usb"),
    setting("tunnel.server", &TUNNEL, &["server"], Kind::Text, "", WITH_TUNNEL,
        "Name or address of the SSH server"),
    setting("tunnel.port", &TUNNEL, &["port"], PORT, "22", WITH_TUNNEL, "Port of the SSH server"),
    setting("tunnel.user", &TUNNEL, &["user"], Kind::Text, "", WITH_TUNNEL, "User on the server"),
    setting("tunnel.host_key", &TUNNEL, &["host_key"], Kind::HostKey, "", WITH_TUNNEL,
        "Ed25519 host key of the server"),
    setting("tunnel.remote_port", &TUNNEL, &["remote_port"], PORT, "2323", WITH_TUNNEL,
        "Port that the server listens on"),
    setting("tunnel.local_port", &TUNNEL, &["local_port"], PORT, "23", WITH_TUNNEL,
        "Port of MantOS that connections go to"),
    setting("tunnel.key", &TUNNEL_KEY, &[], Kind::Secret, "", WITH_TUNNEL,
        "make it with the command: tunnel key"),
    setting("password", &PASSWORD, &[], Kind::Secret, "", Applies::Login,
        "set the system password with the command: passwd"),
];

pub fn find(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.name == name)
}

/// Settings whose names start with `prefix`, in catalog order.
pub fn query(prefix: &str) -> impl Iterator<Item = &'static Setting> + '_ {
    SETTINGS
        .iter()
        .filter(move |setting| setting.name.starts_with(prefix))
}
