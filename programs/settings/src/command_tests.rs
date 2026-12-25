use std::collections::BTreeMap;
use std::string::String;

use super::command::{run, USAGE};
use super::{Files, SETTINGS};

const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
const NETWORK: &str = "/MantOS/conf/network.yml";
const PASSWORD: &str = "/MantOS/conf/password.yml";
const MODULES: &str = "/MantOS/conf/modules.yml";
const STARTUP: &str = "/MantOS/conf/startup.yml";
const TUNNEL: &str = "/MantOS/conf/tunnel.yml";
const VALID_TUNNEL: &str = "server: example.org\nuser: mantos\nhost_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\nport: 22\nremote_port: 2323\nlocal_port: 23\n";

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, String>,
    writes: usize,
    deletes: usize,
    fail_read: bool,
    fail_write: bool,
    fail_delete: bool,
}

impl Memory {
    fn with(path: &str, text: &str) -> Self {
        let mut memory = Self::default();
        memory.files.insert(path.into(), text.into());
        memory
    }
}

impl Files for Memory {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        if self.fail_read {
            return Err(());
        }
        let Some(text) = self.files.get(path) else {
            return Ok(None);
        };
        let length = text.len().min(output.len());
        output[..length].copy_from_slice(&text.as_bytes()[..length]);
        Ok(Some(text.len()))
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        self.writes += 1;
        if self.fail_write {
            return false;
        }
        self.files
            .insert(path.into(), String::from_utf8(content.to_vec()).unwrap());
        true
    }

    fn delete(&mut self, path: &str) -> bool {
        self.deletes += 1;
        if self.fail_delete {
            return false;
        }
        self.files.remove(path).is_some()
    }
}

fn invoke(memory: &mut Memory, args: &[&str]) -> (bool, String) {
    let mut output = String::new();
    let success = run(memory, args, &mut output);
    (success, output)
}

#[test]
fn list_and_info_describe_the_catalog_without_storage() {
    let mut memory = Memory::default();
    let (success, output) = invoke(&mut memory, &["list"]);
    assert!(success);
    assert_eq!(output.lines().count(), SETTINGS.len());
    assert!(output.contains("keyboard.layout  Keyboard layout"));
    assert!(output.contains("password  set the system password"));

    let (success, output) = invoke(&mut memory, &["info", "desktop.screen.width"]);
    assert!(success);
    for text in [
        "Name: desktop.screen.width",
        "Type: number from 800 to 2560",
        "Default: (none)",
        "Applies: when the desktop starts",
        "File: /MantOS/conf/desktop.yml",
        "YAML path: screen.width",
    ] {
        assert!(output.contains(text), "missing {text:?} in {output:?}");
    }
    assert_eq!(memory.writes, 0);

    let (success, output) = invoke(&mut memory, &["info", "password"]);
    assert!(success);
    assert!(output.contains("Type: secret"));
    let (success, _) = invoke(&mut memory, &["info", "not.a.setting"]);
    assert!(!success);
}

#[test]
fn get_prints_values_defaults_and_only_secret_presence() {
    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    assert_eq!(
        invoke(&mut memory, &["get", "keyboard.layout"]),
        (true, "en\n".into())
    );

    let mut memory = Memory::default();
    assert_eq!(
        invoke(&mut memory, &["get", "network.address"]),
        (true, "dhcp\n".into())
    );
    assert_eq!(
        invoke(&mut memory, &["get", "desktop.screen.width"]),
        (true, "(unset)\n".into())
    );

    let mut memory = Memory::with(PASSWORD, "hash: do-not-print\n");
    assert_eq!(
        invoke(&mut memory, &["get", "password"]),
        (true, "set\n".into())
    );
    assert_eq!(
        invoke(&mut memory, &["get", "tunnel.key"]),
        (true, "unset\n".into())
    );
    let (success, output) = invoke(&mut memory, &["get", "password"]);
    assert!(success);
    assert!(!output.contains("do-not-print"));
}

#[test]
fn set_and_reset_call_the_validated_editor() {
    let mut memory = Memory::with(KEYBOARD, "# keep\nlayout: en\n");
    assert_eq!(
        invoke(&mut memory, &["set", "keyboard.layout", "de"]),
        (true, "".into())
    );
    assert_eq!(memory.files[KEYBOARD], "# keep\nlayout: de\n");

    assert_eq!(
        invoke(&mut memory, &["set", "keyboard.layout", "en"]),
        (true, "".into())
    );
    assert_eq!(memory.files[KEYBOARD], "# keep\nlayout: en\n");
    assert_eq!(
        invoke(&mut memory, &["reset", "keyboard.layout"]),
        (true, "".into())
    );
    assert_eq!(memory.files[KEYBOARD], "# keep\nlayout: de\n");
    assert_eq!(memory.writes, 3);

    let mut memory = Memory::with(NETWORK, "address: dhcp\ntime: none\n");
    assert!(invoke(&mut memory, &["reset", "network.time"]).0);
    assert_eq!(memory.files[NETWORK], "address: dhcp\n");

    let mut memory = Memory::default();
    assert!(invoke(&mut memory, &["reset", "network.time"]).0);
    assert!(memory.files.is_empty());
    assert_eq!(memory.writes, 0);
    assert_eq!(memory.deletes, 0);
}

#[test]
fn bad_syntax_unknown_names_and_invalid_changes_are_errors() {
    for args in [
        &[][..],
        &["list", "extra"][..],
        &["set", "keyboard.layout"][..],
        &["set", "keyboard.layout", "de", "extra"][..],
        &["unknown"][..],
    ] {
        let mut memory = Memory::default();
        let (success, output) = invoke(&mut memory, args);
        assert!(!success);
        assert!(output.contains(USAGE));
    }

    let mut memory = Memory::default();
    let (success, output) = invoke(&mut memory, &["set", "keyboard.layout", "fr"]);
    assert!(!success);
    assert!(output.contains("keyboard.layout"));
    assert!(output.contains("allowed values"));
    assert!(memory.files.is_empty());

    let (success, output) = invoke(&mut memory, &["set", "not.a.setting", "x"]);
    assert!(!success);
    assert!(output.contains("there is no setting not.a.setting"));

    let mut memory = Memory::with(PASSWORD, "hash: unchanged\n");
    for args in [
        &["set", "password", "new-password"][..],
        &["reset", "password"][..],
    ] {
        let (success, output) = invoke(&mut memory, args);
        assert!(!success);
        assert!(output.contains("secret"));
    }
    assert_eq!(memory.files[PASSWORD], "hash: unchanged\n");
    assert_eq!(memory.writes, 0);
}

#[test]
fn module_command_supports_list_get_set_empty_and_reset() {
    let mut memory = Memory::with(MODULES, "# keep\nmodules:\n  - one # first\n  - two\n");
    assert_eq!(
        invoke(&mut memory, &["get", "modules"]),
        (true, "[one, two]\n".into())
    );
    assert_eq!(
        invoke(&mut memory, &["set", "modules", "three,four"]),
        (true, "".into())
    );
    assert!(memory.files[MODULES].contains("- three # first"));
    assert!(memory.files[MODULES].contains("- four"));
    assert!(invoke(&mut memory, &["set", "modules", ""]).0);
    assert!(memory.files[MODULES].contains("modules:\n"));
    assert_eq!(
        invoke(&mut memory, &["get", "modules"]),
        (true, "[]\n".into())
    );
    assert!(invoke(&mut memory, &["reset", "modules"]).0);
    assert!(!memory.files[MODULES].contains("modules:"));

    let mut memory = Memory::with(MODULES, "modules:\n  - old\n");
    for value in ["Upper", "one,one", "one,,two"] {
        let (success, output) = invoke(&mut memory, &["set", "modules", value]);
        assert!(!success);
        assert!(!output.contains(value));
        assert_eq!(memory.files[MODULES], "modules:\n  - old\n");
        assert_eq!(memory.writes, 0);
    }
    assert!(invoke(&mut memory, &["info", "modules"])
        .1
        .contains("comma-separated module names"));
}

#[test]
fn startup_command_supports_multiple_programs_empty_list_and_reset() {
    let mut memory = Memory::with(
        STARTUP,
        "# keep\nprograms:\n  - /bin/old # first\n  - /bin/other\n",
    );
    assert_eq!(
        invoke(&mut memory, &["get", "startup"]),
        (true, "[/bin/old, /bin/other]\n".into())
    );
    assert_eq!(
        invoke(
            &mut memory,
            &["set", "startup", "/bin/new arg", "/bin/second"]
        ),
        (true, "".into())
    );
    assert_eq!(
        memory.files[STARTUP],
        "# keep\nprograms:\n  - /bin/new arg # first\n  - /bin/second\n"
    );
    assert!(invoke(&mut memory, &["set", "startup", ""]).0);
    assert_eq!(
        invoke(&mut memory, &["get", "startup"]),
        (true, "[]\n".into())
    );
    assert!(invoke(&mut memory, &["reset", "startup"]).0);
    assert!(!memory.files[STARTUP].contains("programs:"));

    let (success, output) = invoke(&mut memory, &["set", "startup"]);
    assert!(!success);
    assert!(output.contains(USAGE));
    assert!(invoke(&mut memory, &["info", "startup"])
        .1
        .contains("repeat VALUE"));
}

#[test]
fn startup_command_rejects_values_without_leaking_them() {
    let mut memory = Memory::with(STARTUP, "programs:\n  - /bin/old\n");
    for value in ["relative-super-secret", "/bin/top\tbad"] {
        let (success, output) = invoke(&mut memory, &["set", "startup", value]);
        assert!(!success);
        assert!(!output.contains(value), "leaked {value:?} in {output:?}");
        assert!(output.contains("invalid startup command"));
        assert_eq!(memory.files[STARTUP], "programs:\n  - /bin/old\n");
        assert_eq!(memory.writes, 0);
    }
}

#[test]
fn startup_empty_and_reset_are_stable_without_writes() {
    let mut memory = Memory::with(STARTUP, "# keep\r\nprograms: # list\r\n");
    assert_eq!(
        invoke(&mut memory, &["get", "startup"]),
        (true, "[]\n".into())
    );
    assert!(invoke(&mut memory, &["set", "startup", ""]).0);
    assert_eq!(memory.files[STARTUP], "# keep\r\nprograms: # list\r\n");
    assert_eq!(memory.writes, 0);
    assert!(invoke(&mut memory, &["reset", "startup"]).0);
    assert_eq!(memory.files[STARTUP], "# keep\r\n# list\r\n");
    assert_eq!(memory.writes, 1);
    assert!(invoke(&mut memory, &["reset", "startup"]).0);
    assert_eq!(memory.writes, 1);
}

#[test]
fn tunnel_command_reads_sets_defaults_and_resets() {
    let mut memory = Memory::with(TUNNEL, VALID_TUNNEL);
    assert_eq!(
        invoke(&mut memory, &["get", "tunnel.server"]),
        (true, "example.org\n".into())
    );
    assert_eq!(
        invoke(&mut memory, &["get", "tunnel.port"]),
        (true, "22\n".into())
    );
    assert_eq!(
        invoke(&mut memory, &["set", "tunnel.local_port", "2323"]),
        (true, "".into())
    );
    assert!(memory.files[TUNNEL].contains("local_port: 2323\n"));
    assert!(invoke(&mut memory, &["reset", "tunnel.local_port"]).0);
    assert!(!memory.files[TUNNEL].contains("local_port:"));
    assert_eq!(
        invoke(&mut memory, &["get", "tunnel.local_port"]),
        (true, "23\n".into())
    );

    let info = invoke(&mut memory, &["info", "tunnel.host_key"]).1;
    assert!(info.contains("Type: ssh-ed25519 host key"));
    assert!(info.contains("Default: (none)"));
    assert!(info.contains("Applies: when tunnel starts"));
    assert!(info.contains("YAML path: host_key"));
}

#[test]
fn tunnel_command_rejects_bad_values_without_leaks() {
    let mut memory = Memory::with(TUNNEL, VALID_TUNNEL);
    assert!(invoke(&mut memory, &["set", "tunnel.server", "new-server"]).0);
    let before = memory.files[TUNNEL].clone();
    assert!(before.contains("server: new-server\n"));
    for (name, value) in [
        ("tunnel.user", "bad\nvalue"),
        ("tunnel.host_key", "ssh-rsa SUPER-SECRET"),
        ("tunnel.port", "0"),
        ("tunnel.remote_port", "65536"),
    ] {
        let (success, output) = invoke(&mut memory, &["set", name, value]);
        assert!(!success, "{name}: {output}");
        assert!(!output.contains(value), "leaked {value:?} in {output:?}");
        assert_eq!(memory.files[TUNNEL], before);
    }
    assert_eq!(memory.writes, 1);
}

#[test]
fn backend_failures_are_reported_without_losing_the_old_file() {
    let mut memory = Memory {
        fail_read: true,
        ..Memory::default()
    };
    let (success, output) = invoke(&mut memory, &["get", "keyboard.layout"]);
    assert!(!success);
    assert!(output.contains("cannot read /MantOS/conf/keyboard.yml"));
    assert!(!invoke(&mut memory, &["set", "keyboard.layout", "en"]).0);

    let mut memory = Memory {
        files: [(KEYBOARD.into(), "layout: en # keep\n".into())]
            .into_iter()
            .collect(),
        fail_write: true,
        ..Memory::default()
    };
    let (success, output) = invoke(&mut memory, &["set", "keyboard.layout", "de"]);
    assert!(!success);
    assert!(output.contains("cannot write /MantOS/conf/keyboard.yml"));
    assert_eq!(memory.files[KEYBOARD], "layout: en # keep\n");

    let mut memory = Memory {
        files: [(
            NETWORK.into(),
            "address: 192.168.1.5/24\ngateway: 192.168.1.1\ndns: 192.168.1.1\ntime: none\n".into(),
        )]
        .into_iter()
        .collect(),
        fail_write: true,
        ..Memory::default()
    };
    let (success, output) = invoke(&mut memory, &["reset", "network.time"]);
    assert!(!success);
    assert!(output.contains("cannot write /MantOS/conf/network.yml"));
    assert!(memory.files[NETWORK].contains("time: none"));

    let mut memory = Memory::with(NETWORK, "time: none\n");
    memory.fail_delete = true;
    let (success, output) = invoke(&mut memory, &["reset", "network.time"]);
    assert!(!success);
    assert!(output.contains("cannot write /MantOS/conf/network.yml"));
    assert_eq!(memory.deletes, 1);
    assert!(memory.files.contains_key(NETWORK));
}
