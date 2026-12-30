use super::*;
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::vec::Vec;

const NETWORK: &str = "/MantOS/conf/network.yml";
const STARTUP: &str = "/MantOS/conf/startup.yml";
const DESKTOP: &str = "/MantOS/conf/desktop.yml";

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, String>,
    writes: usize,
    read_only: bool,
}

impl Memory {
    fn with(path: &str, text: &str) -> Self {
        let mut memory = Self::default();
        memory.files.insert(path.into(), text.into());
        memory
    }

    fn get(&self, name: &str) -> Option<String> {
        let mut value = String::new();
        read(self, find(name).unwrap(), &mut value).unwrap().then_some(value)
    }
}

impl Files for Memory {
    fn read(&self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        let Some(text) = self.files.get(path) else { return Ok(None) };
        let length = text.len().min(output.len());
        output[..length].copy_from_slice(&text.as_bytes()[..length]);
        Ok(Some(length))
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        if !self.read_only {
            self.writes += 1;
            self.files.insert(path.into(), String::from_utf8(content.to_vec()).unwrap());
        }
        !self.read_only
    }

    fn delete(&mut self, path: &str) -> bool {
        !self.read_only && self.files.remove(path).is_some()
    }
}

fn changed(path: &str, text: &str, changes: &[Change]) -> String {
    let mut memory = Memory::with(path, text);
    change(&mut memory, changes).unwrap();
    memory.files.remove(path).unwrap()
}

#[test]
fn names_are_unique_and_defaults_are_valid() {
    for (index, setting) in SETTINGS.iter().enumerate() {
        assert!(SETTINGS[..index].iter().all(|other| other.name != setting.name));
        if !setting.default.is_empty() {
            assert_eq!(setting.check(setting.default), Ok(()), "{}", setting.name);
        }
        assert!(!setting.required || !setting.default.is_empty());
    }
}

#[test]
fn query_keeps_prefix_matching_and_catalog_order() {
    let names = |prefix| {
        query(prefix)
            .map(|setting| setting.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(""),
        SETTINGS.iter().map(|setting| setting.name).collect::<Vec<_>>()
    );
    assert_eq!(
        names("network."),
        [
            "network.address",
            "network.fallback",
            "network.gateway",
            "network.dns",
            "network.time"
        ]
    );
    assert_eq!(names("network.time"), ["network.time"]);
    assert!(names("Network").is_empty());
    assert!(names("time").is_empty());
    assert!(names("network.time.extra").is_empty());
}

#[test]
fn the_usb_settings_share_one_file() {
    let mut memory = Memory::default();
    change(&mut memory, &[("usb.write", Some("on"))]).unwrap();
    change(&mut memory, &[("usb.driver", Some("off"))]).unwrap();
    assert_eq!(memory.get("usb.write").as_deref(), Some("on"));
    assert_eq!(memory.get("usb.driver").as_deref(), Some("off"));
    change(&mut memory, &[("usb.write", None)]).unwrap();
    // Without it the default counts, and the other value stays.
    assert_eq!(memory.get("usb.write"), None);
    assert_eq!(memory.get("usb.driver").as_deref(), Some("off"));
}

/// The files that come with MantOS must be understood, and stay as they are.
#[test]
fn shipped_files_can_be_read_and_changed() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let mut memory = Memory::default();
    for name in ["desktop", "keyboard", "network", "startup"] {
        let text = std::fs::read_to_string(folder.join(std::format!("{name}.yml"))).unwrap();
        memory.files.insert(std::format!("/MantOS/conf/{name}.yml"), text);
    }
    let before = memory.files.clone();
    for setting in &SETTINGS {
        if let Some(value) = memory.get(setting.name) {
            change(&mut memory, &[(setting.name, Some(&value))]).unwrap();
        }
    }
    assert_eq!((memory.files, memory.writes), (before, 0));
}

#[test]
fn only_the_value_changes() {
    let width = |value| [("desktop.screen.width", Some(value))];
    for (old, new) in [
        (
            "# my\r\nscreen:\r\n  height: '1200' # rows\r\n  width: 1000 # w\r\ncolor: red\r\n",
            "# my\r\nscreen:\r\n  height: '1200' # rows\r\n  width: 1920 # w\r\ncolor: red\r\n",
        ),
        ("screen:\n  width: \"1000\"\n  height: 1000", "screen:\n  width: 1920\n  height: 1000"),
        ("screen:\n    height: 1000", "screen:\n    width: 1920\n    height: 1000"),
        ("screen:\n  width: # w\n  height: 1000\n", "screen:\n  width: 1920 # w\n  height: 1000\n"),
    ] {
        assert_eq!(changed(DESKTOP, old, &width("1920")), new);
    }
    let both = [("desktop.screen.width", Some("1920")), ("desktop.screen.height", Some("1080"))];
    for (old, new) in [
        ("", "screen:\n  height: 1080\n  width: 1920\n"),
        ("color: red", "color: red\nscreen:\n  height: 1080\n  width: 1920\n"),
        ("screen: # s\ncolor: red", "screen: # s\n  height: 1080\n  width: 1920\ncolor: red"),
    ] {
        let text = changed(DESKTOP, old, &both);
        let sorted = |text: &str| {
            let mut lines: Vec<_> = text.lines().map(ToString::to_string).collect();
            lines.sort();
            lines
        };
        assert_eq!(sorted(&text), sorted(new), "{text}");
        assert_eq!(check_values(find("desktop.screen.width").unwrap().file, &text), Ok(()));
    }
}

#[test]
fn values_of_one_file_change_together() {
    let shipped = "# net\naddress: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2\ndns: 10.0.2.3\n";
    let mut memory = Memory::with(NETWORK, shipped);
    // The gateway is in another network, and a fixed address has no fallback.
    let address = ("network.address", Some("192.168.1.5/24"));
    assert_eq!(change(&mut memory, &[address]), Err(Error::Conflict(NETWORK)));
    assert_eq!(memory.files[NETWORK], shipped);
    let gateway = ("network.gateway", Some("192.168.1.1"));
    change(&mut memory, &[address, gateway, ("network.fallback", None)]).unwrap();
    assert_eq!(
        memory.files[NETWORK],
        "# net\naddress: 192.168.1.5/24\ngateway: 192.168.1.1\ndns: 10.0.2.3\n"
    );
    assert_eq!(memory.writes, 1);
    assert_eq!(
        change(&mut memory, &[address, ("keyboard.layout", Some("en"))]),
        Err(Error::DifferentFiles)
    );
}

#[test]
fn a_new_file_gets_what_its_reader_needs() {
    let mut memory = Memory::default();
    change(&mut memory, &[("network.time", Some("none"))]).unwrap();
    assert_eq!(memory.files[NETWORK], "time: none\naddress: dhcp\n");
    assert_eq!(memory.get("network.address").as_deref(), Some("dhcp"));
    let width = ("desktop.screen.width", Some("1920"));
    assert_eq!(change(&mut memory, &[width]), Err(Error::Conflict(DESKTOP)));
}

#[test]
fn lists_keep_the_lines_that_stay() {
    let old = "# p\nprograms: # all\n  # first\n  - /bin/a # web\n  - '/bin/b'\n  - /bin/c\n# end\n";
    for (value, new) in [
        ("/bin/a, /bin/b,/bin/c", old),
        ("/bin/a, /bin/x 5", "# p\nprograms: # all\n  # first\n  - /bin/a # web\n  - /bin/x 5\n# end\n"),
        ("", "# p\nprograms: # all\n  # first\n# end\n"),
        (
            "/bin/a, /bin/b, /bin/c, /bin/d #1",
            "# p\nprograms: # all\n  # first\n  - /bin/a # web\n  - '/bin/b'\n  - /bin/c\n  - '/bin/d #1'\n# end\n",
        ),
    ] {
        assert_eq!(changed(STARTUP, old, &[("startup.programs", Some(value))]), new);
    }
    let programs = |value| [("startup.programs", Some(value))];
    assert_eq!(changed(STARTUP, "", &programs("/a, /b")), "programs:\n  - /a\n  - /b\n");
    assert_eq!(changed(STARTUP, "programs:", &programs("/a")), "programs:\n  - /a\n");
    assert_eq!(changed(STARTUP, "programs:\n- /a", &programs("/a, /b")), "programs:\n- /a\n- /b\n");
    let memory = Memory::with(STARTUP, old);
    assert_eq!(memory.get("startup.programs").as_deref(), Some("/bin/a, /bin/b, /bin/c"));
}

#[test]
fn defaults_come_back() {
    // An empty file would start nothing, so it must go.
    let mut memory = Memory::with(STARTUP, "# p\nprograms:\n  - /bin/a\n");
    change(&mut memory, &[("startup.programs", None)]).unwrap();
    assert!(memory.files.is_empty());
    change(&mut memory, &[("startup.programs", None)]).unwrap();
    assert!(memory.files.is_empty());
    // This one must stay, because its reader needs a value.
    let mut memory = Memory::with("/MantOS/conf/keyboard.yml", "layout: en # mine\n");
    change(&mut memory, &[("keyboard.layout", None)]).unwrap();
    assert_eq!(memory.get("keyboard.layout").as_deref(), Some("de"));
    let network = "address: dhcp\ntime: none\n";
    assert_eq!(changed(NETWORK, network, &[("network.time", None)]), "address: dhcp\n");
}

#[test]
fn wrong_values_write_nothing() {
    for (name, value) in [
        ("keyboard.layout", "fr"),
        ("keyboard.layout", ""),
        ("desktop.screen.width", "-1"),
        ("desktop.screen.width", "+800"),
        ("desktop.screen.width", "99999"),
        ("network.address", "192.168.1.5"),
        ("network.address", "192.168.1.0/24"),
        ("network.gateway", "1.2.3"),
        ("network.time", "a b"),
        ("startup.programs", "top"),
        ("startup.programs", "/bin/a,,/bin/b"),
        ("startup.programs", "/bin/a\n  - /bin/b"),
        ("modules.modules", "BAD"),
        ("tunnel.port", "0"),
        ("tunnel.host_key", "ssh-rsa AAAA"),
    ] {
        let mut memory = Memory::default();
        let result = change(&mut memory, &[(name, Some(value))]);
        assert!(matches!(result, Err(Error::Value(..))), "{name} {value}: {result:?}");
        assert!(memory.files.is_empty());
    }
    let mut memory = Memory::default();
    assert_eq!(change(&mut memory, &[("a", Some("b"))]), Err(Error::Unknown("a")));
    let twice = [("modules.modules", Some("a, a"))];
    assert_eq!(change(&mut memory, &twice), Err(Error::Conflict("/MantOS/conf/modules.yml")));
    assert!(memory.files.is_empty());
}

#[test]
fn damaged_files_stay_and_wrong_values_can_be_repaired() {
    let time = [("network.time", Some("none"))];
    for (text, line) in [("address: [\n", 1), ("address: dhcp\nadress: x\n", 2)] {
        let mut memory = Memory::with(NETWORK, text);
        assert_eq!(change(&mut memory, &time), Err(Error::Damaged(NETWORK, line)));
        assert_eq!(memory.files[NETWORK], text);
    }
    assert_eq!(
        changed(NETWORK, "address: wrong\n", &[("network.address", Some("dhcp"))]),
        "address: dhcp\n"
    );
    let mut memory = Memory::with(NETWORK, "time: none\ntime: none\n");
    assert!(matches!(change(&mut memory, &time), Err(Error::Damaged(NETWORK, 2))));
    let mut memory = Memory::with(NETWORK, &"#".repeat(CAPACITY + 1));
    assert_eq!(change(&mut memory, &time), Err(Error::TooLong(NETWORK)));
    let full = std::format!("address: dhcp\n{}", "#".repeat(CAPACITY - 14));
    let mut memory = Memory::with(NETWORK, &full);
    assert_eq!(change(&mut memory, &time), Err(Error::TooLong(NETWORK)));
    assert_eq!(memory.files[NETWORK], full);
}

#[test]
fn secrets_are_neither_shown_nor_changed() {
    let mut memory = Memory::with("/MantOS/conf/password.yml", "hash: abcdef\n");
    assert_eq!(memory.get("password").as_deref(), Some(""));
    assert_eq!(memory.get("tunnel.key"), None);
    for value in [Some("abcdefgh"), None] {
        let result = change(&mut memory, &[("password", value)]);
        assert!(matches!(result, Err(Error::Secret(_))));
    }
}

#[test]
fn a_disk_that_cannot_be_written_is_reported() {
    let mut memory = Memory { read_only: true, ..Memory::with(NETWORK, "address: dhcp\n") };
    assert_eq!(change(&mut memory, &[("network.time", Some("none"))]), Err(Error::Write(NETWORK)));
    // Nothing to do is no error.
    assert_eq!(change(&mut memory, &[("network.address", Some("dhcp"))]), Ok(()));
}
