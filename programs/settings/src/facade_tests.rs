use std::collections::BTreeMap;
use std::string::String;

use super::command;
use super::facade::{dispatch, Request, MAX_VALUES};
use super::{Files, SETTINGS};

const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
const STARTUP: &str = "/MantOS/conf/startup.yml";
const PASSWORD: &str = "/MantOS/conf/password.yml";

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, String>,
    writes: usize,
    fail_read: bool,
    fail_write: bool,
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
        self.files.remove(path).is_some()
    }
}

fn invoke(memory: &mut Memory, request: Request<'_>) -> (bool, String) {
    let mut output = String::new();
    let success = dispatch(memory, request, &mut output);
    (success, output)
}

#[test]
fn catalog_info_and_reads_use_the_command_frontend() {
    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    let (success, output) = invoke(&mut memory, Request::List);
    assert!(success);
    assert_eq!(output.lines().count(), SETTINGS.len());
    assert!(output.contains("keyboard.layout  Keyboard layout"));

    let (success, output) = invoke(&mut memory, Request::Info("desktop.screen.width"));
    assert!(success);
    assert!(output.contains("Type: number from 800 to 2560"));
    assert!(output.contains("Default: (none)"));
    assert!(output.contains("YAML path: screen.width"));

    assert_eq!(
        invoke(&mut memory, Request::Get("keyboard.layout")),
        (true, "en\n".into())
    );
    let mut memory = Memory::default();
    assert_eq!(
        invoke(&mut memory, Request::Get("network.address")),
        (true, "dhcp\n".into())
    );
    assert_eq!(
        invoke(&mut memory, Request::Get("desktop.screen.width")),
        (true, "(unset)\n".into())
    );
}

#[test]
fn structured_changes_use_the_same_validated_editor() {
    let mut memory = Memory::with(KEYBOARD, "# keep\r\nlayout: en\r\n");
    assert_eq!(
        invoke(&mut memory, Request::Set("keyboard.layout", &["de"])),
        (true, "".into())
    );
    assert_eq!(memory.files[KEYBOARD], "# keep\r\nlayout: de\r\n");
    assert_eq!(
        invoke(&mut memory, Request::Reset("keyboard.layout")),
        (true, "".into())
    );
    assert_eq!(memory.files[KEYBOARD], "# keep\r\nlayout: de\r\n");

    let values = ["/bin/webserver", "/bin/top 5"];
    assert_eq!(
        invoke(&mut memory, Request::Set("startup", &values)),
        (true, "".into())
    );
    assert!(memory.files[STARTUP].contains("- /bin/webserver"));
    assert!(memory.files[STARTUP].contains("- /bin/top 5"));
}

#[test]
fn secrets_are_presence_only_and_cannot_be_changed() {
    let mut memory = Memory::with(PASSWORD, "hash: do-not-print\n");
    let (success, output) = invoke(&mut memory, Request::Get("password"));
    assert!(success);
    assert_eq!(output, "set\n");
    assert!(!output.contains("do-not-print"));

    for request in [
        Request::Set("password", &["new-secret"]),
        Request::Reset("password"),
    ] {
        let (success, output) = invoke(&mut memory, request);
        assert!(!success);
        assert!(output.contains("secret"));
        assert!(!output.contains("new-secret"));
        assert_eq!(memory.files[PASSWORD], "hash: do-not-print\n");
    }
    assert_eq!(memory.writes, 0);
}

#[test]
fn errors_match_the_frontend_and_never_echo_values() {
    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    let before = memory.files[KEYBOARD].clone();
    let (success, output) = invoke(
        &mut memory,
        Request::Set("keyboard.layout", &["not-a-layout-secret"]),
    );
    assert!(!success);
    assert!(output.contains("keyboard.layout"));
    assert!(!output.contains("not-a-layout-secret"));
    assert_eq!(memory.files[KEYBOARD], before);

    let (success, output) = invoke(&mut memory, Request::Get("bad\nname"));
    assert!(!success);
    assert!(!output.contains("bad\nname"));

    let mut direct_output = String::new();
    let direct = command::run(
        &mut memory,
        &["set", "keyboard.layout", "not-a-layout-secret"],
        &mut direct_output,
    );
    let (_, facade_output) = invoke(
        &mut memory,
        Request::Set("keyboard.layout", &["not-a-layout-secret"]),
    );
    assert_eq!(direct, false);
    assert_eq!(facade_output, direct_output);
    assert_eq!(memory.files[KEYBOARD], before);
}

#[test]
fn backend_failures_and_request_limits_are_consistent() {
    let mut memory = Memory {
        fail_read: true,
        ..Memory::default()
    };
    let (success, output) = invoke(&mut memory, Request::Get("keyboard.layout"));
    assert!(!success);
    assert!(output.contains("cannot read /MantOS/conf/keyboard.yml"));

    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    memory.fail_write = true;
    let (success, output) = invoke(&mut memory, Request::Set("keyboard.layout", &["de"]));
    assert!(!success);
    assert!(output.contains("cannot write /MantOS/conf/keyboard.yml"));
    assert_eq!(memory.files[KEYBOARD], "layout: en\n");

    let values = ["x"; MAX_VALUES + 1];
    let (success, output) = invoke(&mut memory, Request::Set("startup", &values));
    assert!(!success);
    assert!(output.contains("usage: settings"));
    assert_eq!(memory.writes, 1);
}
