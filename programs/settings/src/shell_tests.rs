use std::collections::BTreeMap;
use std::fmt;
use std::string::String;

use super::command::USAGE;
use super::shell::dispatch;
use super::Files;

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

fn invoke(memory: &mut Memory, line: &[u8]) -> (Option<bool>, String) {
    let mut output = String::new();
    let result = dispatch(memory, line, &mut output);
    (result, output)
}

#[test]
fn dispatches_only_settings_and_uses_frontend_output() {
    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    assert_eq!(
        invoke(&mut memory, b"settings get keyboard.layout"),
        (Some(true), "en\n".into())
    );
    assert_eq!(
        invoke(&mut memory, b"other get keyboard.layout"),
        (None, "".into())
    );

    let (result, output) = invoke(&mut memory, b"settings list");
    assert_eq!(result, Some(true));
    assert!(output.contains("keyboard.layout  Keyboard layout"));
    let (result, output) = invoke(&mut memory, b"settings info keyboard.layout");
    assert_eq!(result, Some(true));
    assert!(output.contains("YAML path: layout"));

    let mut memory = Memory::with(PASSWORD, "hash: do-not-print\n");
    let (result, output) = invoke(&mut memory, b"settings get password");
    assert_eq!(result, Some(true));
    assert_eq!(output, "set\n");
    assert!(!output.contains("do-not-print"));
}

#[test]
fn parses_quotes_escapes_and_empty_values_without_allocating() {
    let mut memory = Memory::default();
    let (result, output) = invoke(
        &mut memory,
        b"settings set startup /bin/webserver \"/bin/top 5\"",
    );
    assert_eq!(result, Some(true));
    assert!(output.is_empty());
    assert!(memory.files[STARTUP].contains("- /bin/webserver"));
    assert!(memory.files[STARTUP].contains("- /bin/top 5"));

    assert_eq!(
        invoke(&mut memory, b"settings set startup \"\""),
        (Some(true), "".into())
    );
    assert!(memory.files[STARTUP].contains("programs:"));
    assert_eq!(
        invoke(&mut memory, b"settings get startup"),
        (Some(true), "[]\n".into())
    );

    assert_eq!(
        invoke(&mut memory, b"settings set startup /bin/top\\ 5"),
        (Some(true), "".into())
    );
    assert!(memory.files[STARTUP].contains("- /bin/top 5"));
}

#[test]
fn malformed_input_and_invalid_values_do_not_echo_or_write() {
    let mut memory = Memory::with(STARTUP, "programs:\n  - /bin/old\n");
    let before = memory.files[STARTUP].clone();
    let value = "relative-super-secret";
    let (result, output) = invoke(&mut memory, b"settings set startup relative-super-secret");
    assert_eq!(result, Some(false));
    assert!(!output.contains(value));
    assert!(output.contains("invalid startup command"));
    assert_eq!(memory.files[STARTUP], before);

    let (result, output) = invoke(&mut memory, b"settings set startup \"/bin/top 5");
    assert_eq!(result, Some(false));
    assert!(output.contains(USAGE));
    assert!(!output.contains("/bin/top"));
    assert_eq!(memory.files[STARTUP], before);

    let (result, output) = invoke(&mut memory, b"settings get \"bad\nname\"");
    assert_eq!(result, Some(false));
    assert!(output.contains(USAGE));
    assert!(!output.contains("bad\nname"));
    assert_eq!(memory.files[STARTUP], before);
}

#[test]
fn operators_are_not_implicitly_executed() {
    let mut memory = Memory::with(STARTUP, "programs:\n  - /bin/old\n");
    let before = memory.files[STARTUP].clone();
    let (result, output) = invoke(
        &mut memory,
        b"settings set startup \"/bin/top 5\" > /tmp/out",
    );
    assert_eq!(result, Some(false));
    assert!(output.contains(USAGE));
    assert!(!output.contains("/tmp/out"));
    assert_eq!(memory.files[STARTUP], before);
    assert_eq!(memory.writes, 0);
}

struct BrokenOutput;

impl fmt::Write for BrokenOutput {
    fn write_str(&mut self, _: &str) -> fmt::Result {
        Err(fmt::Error)
    }
}

#[test]
fn backend_and_output_failures_are_returned() {
    let mut memory = Memory {
        fail_read: true,
        ..Memory::default()
    };
    let (result, output) = invoke(&mut memory, b"settings get keyboard.layout");
    assert_eq!(result, Some(false));
    assert!(output.contains("cannot read /MantOS/conf/keyboard.yml"));

    let mut memory = Memory::default();
    assert_eq!(
        dispatch(&mut memory, b"settings list", &mut BrokenOutput),
        Some(false)
    );

    let mut memory = Memory::with(KEYBOARD, "layout: en\n");
    memory.fail_write = true;
    let (result, output) = invoke(&mut memory, b"settings set keyboard.layout de");
    assert_eq!(result, Some(false));
    assert!(output.contains("cannot write /MantOS/conf/keyboard.yml"));
    assert_eq!(memory.files[KEYBOARD], "layout: en\n");
}
