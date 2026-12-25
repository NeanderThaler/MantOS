use super::*;
use std::collections::BTreeMap;
use std::string::String;

const NETWORK: &str = "/MantOS/conf/network.yml";
const DESKTOP: &str = "/MantOS/conf/desktop.yml";
const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
const MODULES: &str = "/MantOS/conf/modules.yml";
const STARTUP: &str = "/MantOS/conf/startup.yml";
const TUNNEL: &str = "/MantOS/conf/tunnel.yml";
const HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const VALID_TUNNEL: &str = "server: example.org\nuser: mantos\nhost_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\nport: 22\nremote_port: 2323\nlocal_port: 23\n";

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, String>,
    writes: usize,
}

impl Memory {
    fn with(path: &str, text: &str) -> Self {
        let mut memory = Self::default();
        memory.files.insert(path.into(), text.into());
        memory
    }

    fn get(&mut self, name: &str) -> Option<String> {
        let mut value = String::new();
        read(self, find(name).unwrap(), &mut value)
            .unwrap()
            .then_some(value)
    }
}

impl Files for Memory {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        let Some(text) = self.files.get(path) else {
            return Ok(None);
        };
        let length = text.len().min(output.len());
        output[..length].copy_from_slice(&text.as_bytes()[..length]);
        // Return the real length so an oversized file is not silently accepted.
        Ok(Some(text.len()))
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        self.writes += 1;
        self.files
            .insert(path.into(), String::from_utf8(content.to_vec()).unwrap());
        true
    }

    fn delete(&mut self, path: &str) -> bool {
        self.files.remove(path).is_some()
    }
}

fn changed(path: &str, text: &str, changes: &[Change]) -> String {
    let mut memory = Memory::with(path, text);
    change(&mut memory, changes).unwrap();
    memory.files.remove(path).unwrap()
}

#[test]
fn catalog_has_unique_names_valid_defaults_and_application() {
    for (index, setting) in SETTINGS.iter().enumerate() {
        assert!(SETTINGS[..index]
            .iter()
            .all(|other| other.name != setting.name));
        if !setting.default.is_empty() {
            assert_eq!(setting.check(setting.default), Ok(()), "{}", setting.name);
        }
        if setting.required && setting.file_path() != TUNNEL {
            assert!(!setting.default.is_empty(), "{}", setting.name);
        }
    }
    assert_eq!(find("keyboard.layout").unwrap().applies, Applies::Immediate);
    assert_eq!(find("network.time").unwrap().applies, Applies::Restart);
    assert_eq!(find("password").unwrap().kind, Kind::Secret);
}

#[test]
fn scalar_edit_preserves_comments_line_endings_and_other_content() {
    let old = "# my\r\nscreen:\r\n  height: '1200' # rows\r\n  width: 1000 # w\r\ncolor: red\r\n";
    let new = "# my\r\nscreen:\r\n  height: '1200' # rows\r\n  width: 1920 # w\r\ncolor: red\r\n";
    assert_eq!(
        changed(DESKTOP, old, &[("desktop.screen.width", Some("1920"))]),
        new
    );
    assert_eq!(
        changed(
            DESKTOP,
            "screen:\n  width: # w\n  height: 1000\n",
            &[("desktop.screen.width", Some("1920"))],
        ),
        "screen:\n  width: 1920 # w\n  height: 1000\n"
    );
    let text = changed(
        DESKTOP,
        "screen:\n  height: 1000",
        &[
            ("desktop.screen.width", Some("1920")),
            ("desktop.screen.height", Some("1080")),
        ],
    );
    assert!(text.contains("width: 1920"));
    assert!(text.contains("height: 1080"));
    assert!(!text.contains("1000"));
    assert_eq!(
        changed(
            DESKTOP,
            "screen:\n  width: 1000 # width\n  height: 1000 # height\n",
            &[
                ("desktop.screen.width", None),
                ("desktop.screen.height", None)
            ],
        ),
        "screen:\n  # width\n  # height\n"
    );
}

#[test]
fn malformed_root_lists_are_rejected_without_a_panic() {
    let input = "- /bin/a\n";
    let mut document = Document::new();
    document.space()[..input.len()].copy_from_slice(input.as_bytes());
    assert!(document.set_length(input.len()));
    assert!(document.set(&["screen", "width"], Some("1920")).is_err());
}

#[test]
fn duplicate_scalar_values_are_reported_without_output() {
    let mut memory = Memory::with(
        DESKTOP,
        "screen:\n  width: 1000\n  width: 1200\n  height: 1000\n",
    );
    let mut output = String::new();
    assert!(matches!(
        read(
            &mut memory,
            find("desktop.screen.width").unwrap(),
            &mut output
        ),
        Err(Error::Damaged(DESKTOP, 3))
    ));
    assert!(output.is_empty());
}

#[test]
fn validation_precedes_writing_and_network_conflicts_stay_atomic() {
    for (name, value) in [
        ("keyboard.layout", "fr"),
        ("desktop.screen.width", "-1"),
        ("network.address", "192.168.1.5"),
        ("network.gateway", "1.2.3"),
        ("network.time", "a b"),
    ] {
        let mut memory = Memory::default();
        assert!(matches!(
            change(&mut memory, &[(name, Some(value))]),
            Err(Error::Value(..))
        ));
        assert!(memory.files.is_empty());
        assert_eq!(memory.writes, 0);
    }

    let old = "address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2\ndns: 10.0.2.3\n";
    let mut memory = Memory::with(NETWORK, old);
    let address = ("network.address", Some("192.168.1.5/24"));
    assert_eq!(
        change(&mut memory, &[address]),
        Err(Error::Conflict(NETWORK))
    );
    assert_eq!(memory.files[NETWORK], old);
    assert_eq!(memory.writes, 0);

    change(
        &mut memory,
        &[
            address,
            ("network.gateway", Some("192.168.1.1")),
            ("network.fallback", None),
        ],
    )
    .unwrap();
    assert_eq!(memory.writes, 1);
    assert_eq!(
        memory.files[NETWORK],
        "address: 192.168.1.5/24\ngateway: 192.168.1.1\ndns: 10.0.2.3\n"
    );
}

#[test]
fn reset_restores_defaults_and_removes_optional_values() {
    let mut memory = Memory::with(KEYBOARD, "layout: en # mine\n");
    change(&mut memory, &[("keyboard.layout", None)]).unwrap();
    assert_eq!(memory.get("keyboard.layout").as_deref(), Some("de"));

    let old = "address: dhcp\ntime: none\n";
    assert_eq!(
        changed(NETWORK, old, &[("network.time", None)]),
        "address: dhcp\n"
    );
    assert_eq!(
        changed(
            NETWORK,
            "# keep this comment\naddress: dhcp\ntime: none\n",
            &[("network.time", None)],
        ),
        "# keep this comment\naddress: dhcp\n"
    );
    let mut memory = Memory::default();
    change(&mut memory, &[("network.time", None)]).unwrap();
    assert!(memory.files.is_empty());
    assert_eq!(memory.writes, 0);
}

#[test]
fn secrets_are_not_output_or_changed() {
    let mut memory = Memory::with("/MantOS/conf/password.yml", "hash: abcdef\n");
    let mut output = String::new();
    assert!(read(&mut memory, find("password").unwrap(), &mut output).unwrap());
    assert!(output.is_empty());
    assert!(!read(&mut memory, find("tunnel.key").unwrap(), &mut output).unwrap());
    for name in ["password", "tunnel.key"] {
        for value in [Some("abcdefgh"), None] {
            assert!(matches!(
                change(&mut memory, &[(name, value)]),
                Err(Error::Secret(_))
            ));
        }
    }
    assert_eq!(memory.files["/MantOS/conf/password.yml"], "hash: abcdef\n");
    assert_eq!(memory.writes, 0);
}

#[test]
fn damaged_and_oversized_files_are_not_rewritten() {
    let old = "address: [\n";
    let mut memory = Memory::with(NETWORK, old);
    assert!(matches!(
        change(&mut memory, &[("network.time", Some("none"))]),
        Err(Error::Damaged(NETWORK, 1))
    ));
    assert_eq!(memory.files[NETWORK], old);
    assert_eq!(memory.writes, 0);

    let old = "#".repeat(CAPACITY + 1);
    let mut memory = Memory::with(NETWORK, &old);
    assert!(matches!(
        change(&mut memory, &[("network.time", Some("none"))]),
        Err(Error::TooLong(NETWORK))
    ));
    assert_eq!(memory.files[NETWORK], old);
    assert_eq!(memory.writes, 0);
}

#[test]
fn module_list_read_set_empty_and_reset_preserve_source() {
    let old = "# keep\r\nmodules: # header\r\n  - 'one' # first\r\n  - two\r\n";
    let mut memory = Memory::with(MODULES, old);
    assert_eq!(memory.get("modules").as_deref(), Some("[one, two]"));

    change_list(&mut memory, ListChange::Set("modules", &["three", "four"])).unwrap();
    assert_eq!(
        memory.files[MODULES],
        "# keep\r\nmodules: # header\r\n  - three # first\r\n  - four\r\n"
    );

    change_list(&mut memory, ListChange::Set("modules", &[])).unwrap();
    assert_eq!(
        memory.files[MODULES],
        "# keep\r\nmodules: # header\r\n  # first\r\n"
    );
    assert_eq!(memory.get("modules").as_deref(), Some("[]"));

    change_list(&mut memory, ListChange::Reset("modules")).unwrap();
    assert_eq!(memory.files[MODULES], "# keep\r\n# header\r\n  # first\r\n");
    assert_eq!(memory.get("modules"), None);

    let mut memory = Memory::with(MODULES, "# only\n");
    change_list(&mut memory, ListChange::Set("modules", &["new-module"])).unwrap();
    assert_eq!(memory.files[MODULES], "# only\nmodules:\n  - new-module\n");
}

#[test]
fn module_list_handles_empty_lists_growth_and_interleaved_comments() {
    let mut memory = Memory::with(MODULES, "modules: \"\" # empty\n");
    change_list(&mut memory, ListChange::Set("modules", &["one", "two"])).unwrap();
    assert_eq!(
        memory.files[MODULES],
        "modules: # empty\n  - one\n  - two\n"
    );

    change_list(&mut memory, ListChange::Set("modules", &["three"])).unwrap();
    assert_eq!(memory.files[MODULES], "modules: # empty\n  - three\n");

    let old =
        "# pre\nmodules:\n  # between\n  - one # first\n  # middle\n  - two # second\n# tail\n";
    let mut memory = Memory::with(MODULES, old);
    change_list(
        &mut memory,
        ListChange::Set("modules", &["three", "four", "five"]),
    )
    .unwrap();
    assert_eq!(
        memory.files[MODULES],
        "# pre\nmodules:\n  # between\n  - three # first\n  # middle\n  - four # second\n  - five\n# tail\n"
    );

    change_list(&mut memory, ListChange::Set("modules", &[])).unwrap();
    assert_eq!(
        memory.files[MODULES],
        "# pre\nmodules:\n  # between\n  # first\n  # middle\n  # second\n# tail\n"
    );
}

#[test]
fn module_list_rejects_bad_input_and_damaged_files_without_writing() {
    for values in [
        &["Upper"][..],
        &["one", "one"][..],
        &[""][..],
        &["a", "b", "c", "d", "e", "f", "g", "h", "i"][..],
    ] {
        let mut memory = Memory::with(MODULES, "modules:\n  - old\n");
        assert!(matches!(
            change_list(&mut memory, ListChange::Set("modules", values)),
            Err(Error::Value(..))
        ));
        assert_eq!(memory.files[MODULES], "modules:\n  - old\n");
        assert_eq!(memory.writes, 0);
    }

    for old in ["modules: not-a-list\n", "modules:\nmodules:\n"] {
        let mut memory = Memory::with(MODULES, old);
        assert!(matches!(
            change_list(&mut memory, ListChange::Set("modules", &["new"])),
            Err(Error::Damaged(MODULES, _))
        ));
        assert_eq!(memory.files[MODULES], old);
        assert_eq!(memory.writes, 0);
    }

    let mut memory = Memory::default();
    change_list(&mut memory, ListChange::Reset("modules")).unwrap();
    assert!(memory.files.is_empty());
    assert_eq!(memory.writes, 0);
}

#[test]
fn startup_list_read_set_empty_reset_and_preserve_crlf_comments() {
    let old = "# keep\r\nprograms: # header\r\n  - '/bin/old arg' # first\r\n  - /bin/other\r\n";
    let mut memory = Memory::with(STARTUP, old);
    assert_eq!(
        memory.get("startup").as_deref(),
        Some("[/bin/old arg, /bin/other]")
    );

    change_list(
        &mut memory,
        ListChange::Set("startup", &["/bin/new one", "/bin/second"]),
    )
    .unwrap();
    assert_eq!(
        memory.files[STARTUP],
        "# keep\r\nprograms: # header\r\n  - /bin/new one # first\r\n  - /bin/second\r\n"
    );

    change_list(&mut memory, ListChange::Set("startup", &[])).unwrap();
    assert_eq!(
        memory.files[STARTUP],
        "# keep\r\nprograms: # header\r\n  # first\r\n"
    );
    assert_eq!(memory.get("startup").as_deref(), Some("[]"));

    change_list(&mut memory, ListChange::Reset("startup")).unwrap();
    assert_eq!(memory.files[STARTUP], "# keep\r\n# header\r\n  # first\r\n");
    assert_eq!(memory.get("startup"), None);

    let mut memory = Memory::with(STARTUP, "# only\n");
    change_list(&mut memory, ListChange::Set("startup", &["/bin/new arg"])).unwrap();
    assert_eq!(
        memory.files[STARTUP],
        "# only\nprograms:\n  - /bin/new arg\n"
    );
}

#[test]
fn startup_list_is_not_limited_to_the_module_count() {
    let mut source = String::from("programs:\n");
    for index in 0..12 {
        source.push_str(&std::format!("  - /bin/program-{index}\n"));
    }
    let mut memory = Memory::with(STARTUP, &source);
    let value = memory.get("startup").unwrap();
    assert!(value.contains("/bin/program-11"));

    change_list(
        &mut memory,
        ListChange::Set("startup", &["/bin/first", "/bin/second"]),
    )
    .unwrap();
    assert!(memory.files[STARTUP].contains("- /bin/first"));
    assert!(memory.files[STARTUP].contains("- /bin/second"));
    assert!(!memory.files[STARTUP].contains("/bin/program-11"));
}

#[test]
fn startup_list_rejects_invalid_commands_without_writing_or_leaking_values() {
    for values in [
        &["relative/path"][..],
        &[""][..],
        &["/bin/top\tbad"][..],
        &["/bin/top", "also-bad"][..],
    ] {
        let mut memory = Memory::with(STARTUP, "programs:\n  - /bin/old\n");
        let error = change_list(&mut memory, ListChange::Set("startup", values)).unwrap_err();
        let rendered = std::format!("{error}");
        for value in values.iter().filter(|value| !value.is_empty()) {
            assert!(!rendered.contains(value), "leaked {value:?} in {rendered}");
        }
        assert_eq!(memory.files[STARTUP], "programs:\n  - /bin/old\n");
        assert_eq!(memory.writes, 0);
    }

    let old = "programs: /bin/not-a-list\n";
    let mut memory = Memory::with(STARTUP, old);
    assert!(matches!(
        change_list(&mut memory, ListChange::Set("startup", &["/bin/new"])),
        Err(Error::Damaged(STARTUP, 1))
    ));
    assert_eq!(memory.files[STARTUP], old);
    assert_eq!(memory.writes, 0);
}

#[test]
fn tunnel_catalog_matches_the_program_reader() {
    for (name, default) in [
        ("tunnel.port", "22"),
        ("tunnel.remote_port", "2323"),
        ("tunnel.local_port", "23"),
    ] {
        let setting = find(name).unwrap();
        assert_eq!(setting.default, default);
        assert_eq!(setting.file_path(), TUNNEL);
        assert_eq!(setting.applies, Applies::Program("when tunnel starts"));
        assert_eq!(setting.check(default), Ok(()));
        assert!(setting.check("0").is_err());
        assert!(setting.check("65536").is_err());
    }
    for name in ["tunnel.server", "tunnel.user", "tunnel.host_key"] {
        let setting = find(name).unwrap();
        assert!(setting.required);
        assert_eq!(setting.default, "");
        assert_eq!(setting.applies, Applies::Program("when tunnel starts"));
    }
    assert_eq!(find("tunnel.host_key").unwrap().check(HOST_KEY), Ok(()));
    assert!(find("tunnel.host_key")
        .unwrap()
        .check("ssh-rsa AAAA")
        .is_err());
    assert_eq!(find("tunnel.key").unwrap().kind, Kind::Secret);
}

#[test]
fn tunnel_scalar_edits_preserve_crlf_comments_and_other_values() {
    let old = "# tunnel\r\nserver: example.org # server\r\nuser: mantos\r\nhost_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA # pinned\r\nport: 22 # ssh\r\n";
    let new = "# tunnel\r\nserver: example.org # server\r\nuser: other-user\r\nhost_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA # pinned\r\nport: 2222 # ssh\r\n";
    let mut memory = Memory::with(TUNNEL, old);
    change(
        &mut memory,
        &[
            ("tunnel.user", Some("other-user")),
            ("tunnel.port", Some("2222")),
        ],
    )
    .unwrap();
    assert_eq!(memory.files[TUNNEL], new);
    assert_eq!(memory.get("tunnel.user").as_deref(), Some("other-user"));
    assert_eq!(memory.get("tunnel.port").as_deref(), Some("2222"));
    assert_eq!(memory.writes, 1);

    change(&mut memory, &[("tunnel.remote_port", None)]).unwrap();
    assert_eq!(memory.get("tunnel.remote_port"), None);
    change(&mut memory, &[("tunnel.port", None)]).unwrap();
    assert!(!memory.files[TUNNEL]
        .lines()
        .any(|line| line.starts_with("port:")));
    assert_eq!(memory.get("tunnel.port"), None);
}

#[test]
fn tunnel_validation_and_required_resets_write_nothing() {
    for (name, value) in [
        ("tunnel.server", ""),
        ("tunnel.user", "bad\nvalue"),
        ("tunnel.host_key", "ssh-rsa SUPER-SECRET"),
        ("tunnel.port", "0"),
        ("tunnel.remote_port", "65536"),
        ("tunnel.local_port", "-1"),
    ] {
        let mut memory = Memory::with(TUNNEL, VALID_TUNNEL);
        let error = change(&mut memory, &[(name, Some(value))]).unwrap_err();
        let rendered = std::format!("{error}");
        if !value.is_empty() {
            assert!(!rendered.contains(value), "leaked {value:?} in {rendered}");
        }
        assert_eq!(memory.files[TUNNEL], VALID_TUNNEL);
        assert_eq!(memory.writes, 0);
    }

    for name in ["tunnel.server", "tunnel.user", "tunnel.host_key"] {
        let mut memory = Memory::with(TUNNEL, VALID_TUNNEL);
        assert!(matches!(
            change(&mut memory, &[(name, None)]),
            Err(Error::Conflict(TUNNEL))
        ));
        assert_eq!(memory.files[TUNNEL], VALID_TUNNEL);
        assert_eq!(memory.writes, 0);
    }

    let mut memory = Memory::default();
    assert!(matches!(
        change(&mut memory, &[("tunnel.port", Some("2222"))]),
        Err(Error::Conflict(TUNNEL))
    ));
    assert!(memory.files.is_empty());
    assert_eq!(memory.writes, 0);

    let only_host_key = std::format!("host_key: {HOST_KEY}\n");
    let mut memory = Memory::with(TUNNEL, &only_host_key);
    assert!(matches!(
        change(&mut memory, &[("tunnel.host_key", None)]),
        Err(Error::Conflict(TUNNEL))
    ));
    assert!(memory.files.contains_key(TUNNEL));
    assert_eq!(memory.writes, 0);
}

#[test]
fn tunnel_damaged_or_incomplete_existing_file_is_not_rewritten() {
    for old in [
        "server: example.org\nuser: mantos\n",
        "server: example.org\nuser: mantos\nhost_key: ssh-rsa SUPER-SECRET\n",
        "server: example.org\nuser: mantos\nhost_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\nunknown: value\n",
    ] {
        let mut memory = Memory::with(TUNNEL, old);
        assert!(change(&mut memory, &[("tunnel.port", Some("2222"))]).is_err());
        assert_eq!(memory.files[TUNNEL], old);
        assert_eq!(memory.writes, 0);
    }
}

#[test]
fn tunnel_program_size_limit_is_enforced_before_read_or_write() {
    let oversized = std::format!(
        "server: {}\nuser: mantos\nhost_key: {HOST_KEY}\n",
        "a".repeat(600)
    );
    let mut memory = Memory::with(TUNNEL, &oversized);
    let mut output = String::new();
    assert!(matches!(
        read(&mut memory, find("tunnel.port").unwrap(), &mut output),
        Err(Error::TooLong(TUNNEL))
    ));
    assert!(output.is_empty());

    let old = std::format!(
        "server: example.org\nuser: mantos\nhost_key: {HOST_KEY}\n# {}",
        "x".repeat(300)
    );
    assert!(old.len() <= 511);
    let mut memory = Memory::with(TUNNEL, &old);
    let value = "b".repeat(400);
    assert!(matches!(
        change(&mut memory, &[("tunnel.server", Some(&value))]),
        Err(Error::TooLong(TUNNEL))
    ));
    assert_eq!(memory.files[TUNNEL], old);
    assert_eq!(memory.writes, 0);
}

#[test]
fn tunnel_editor_can_create_a_complete_valid_file() {
    let mut memory = Memory::default();
    change(
        &mut memory,
        &[
            ("tunnel.server", Some("example.org")),
            ("tunnel.user", Some("mantos")),
            ("tunnel.host_key", Some(HOST_KEY)),
            ("tunnel.port", Some("2222")),
        ],
    )
    .unwrap();
    assert_eq!(
        memory.files[TUNNEL],
        std::format!("server: example.org\nport: 2222\nuser: mantos\nhost_key: {HOST_KEY}\n")
    );
    assert_eq!(memory.writes, 1);
}

#[test]
fn unknown_and_cross_file_changes_are_refused() {
    let mut memory = Memory::default();
    assert_eq!(
        change(&mut memory, &[("not.a.setting", Some("x"))]),
        Err(Error::Unknown("not.a.setting"))
    );
    assert_eq!(
        change(
            &mut memory,
            &[
                ("keyboard.layout", Some("en")),
                ("network.time", Some("none")),
            ],
        ),
        Err(Error::DifferentFiles)
    );
    assert!(memory.files.is_empty());
    assert_eq!(memory.writes, 0);
}
