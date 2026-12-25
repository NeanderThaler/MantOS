use std::format;
use std::string::{String, ToString};

use super::{validate_list, ListErrorKind, ListKind, MAX_MODULE_NAME};

#[test]
fn startup_accepts_commands_comments_quotes_and_preserves_source() {
    let source = String::from("# keep this comment\r\nprograms:\r\n  - /bin/webserver # web\r\n  - \"/bin/top 5\" # rows\r\n  - /bin/telnetd one two three four\r\n");
    let original = source.clone();
    assert_eq!(validate_list(ListKind::Startup, &source), Ok(()));
    assert_eq!(source, original);
    assert!(source.contains("# keep this comment"));
    assert!(source.contains("# web"));
    assert_eq!(validate_list(ListKind::Startup, "programs:\n"), Ok(()));
    assert_eq!(validate_list(ListKind::Modules, "modules:\n"), Ok(()));
}

#[test]
fn startup_rejects_wrong_shapes_and_unsafe_commands() {
    for (text, line, kind) in [
        ("programs: /bin/top\n", 1, ListErrorKind::Structure),
        ("other:\n  - /bin/top\n", 2, ListErrorKind::Structure),
        ("programs:\n  - ' '\n", 2, ListErrorKind::StartupCommand),
        (
            "programs:\n  - relative/path\n",
            2,
            ListErrorKind::StartupCommand,
        ),
        ("programs:\n  - /\n", 2, ListErrorKind::StartupCommand),
        (
            "programs:\n  - /bin/top\tbad\n",
            2,
            ListErrorKind::StartupCommand,
        ),
    ] {
        assert_eq!(
            validate_list(ListKind::Startup, text),
            Err(super::ListError { line, kind }),
            "{text:?}"
        );
    }

    let mut command = String::from("/bin/top");
    for index in 0..=128 {
        command.push_str(&format!(" a{index}"));
    }
    let text = format!("programs:\n  - {command}\n");
    assert_eq!(
        validate_list(ListKind::Startup, &text),
        Err(super::ListError {
            line: 2,
            kind: ListErrorKind::StartupCommand,
        })
    );
}

#[test]
fn startup_enforces_the_argument_byte_limit() {
    let argument = "a".repeat(mantos_core::process::ARGUMENT_BYTES - 1);
    let text = format!("programs:\n  - /bin/top {argument}\n");
    assert_eq!(validate_list(ListKind::Startup, &text), Ok(()));

    let argument = "a".repeat(mantos_core::process::ARGUMENT_BYTES);
    let text = format!("programs:\n  - /bin/top {argument}\n");
    assert_eq!(
        validate_list(ListKind::Startup, &text),
        Err(super::ListError {
            line: 2,
            kind: ListErrorKind::StartupCommand,
        })
    );
}

#[test]
fn modules_accept_names_and_enforce_kernel_limits() {
    let text = "# modules\nmodules:\n  - test-module\n  - \"module-2\"\n  - 123\n";
    assert_eq!(validate_list(ListKind::Modules, text), Ok(()));

    let longest = "a".repeat(MAX_MODULE_NAME);
    let text = format!("modules:\n  - {longest}\n");
    assert_eq!(validate_list(ListKind::Modules, &text), Ok(()));

    let mut text = String::from("modules:\n");
    for index in 0..8 {
        text.push_str(&format!("  - module-{index}\n"));
    }
    assert_eq!(validate_list(ListKind::Modules, &text), Ok(()));
    text.push_str("  - module-8\n");
    assert_eq!(
        validate_list(ListKind::Modules, &text),
        Err(super::ListError {
            line: 10,
            kind: ListErrorKind::TooManyModules,
        })
    );
}

#[test]
fn modules_reject_bad_names_duplicates_and_structure() {
    for (text, line, kind) in [
        ("modules: test-module\n", 1, ListErrorKind::Structure),
        ("other:\n  - test-module\n", 2, ListErrorKind::Structure),
        ("modules:\n  - ''\n", 2, ListErrorKind::ModuleName),
        ("modules:\n  - Upper\n", 2, ListErrorKind::ModuleName),
        ("modules:\n  - under_score\n", 2, ListErrorKind::ModuleName),
        ("modules:\n  - /absolute\n", 2, ListErrorKind::ModuleName),
        (
            "modules:\n  - test-module\n  - test-module\n",
            3,
            ListErrorKind::DuplicateModule,
        ),
    ] {
        assert_eq!(
            validate_list(ListKind::Modules, text),
            Err(super::ListError { line, kind }),
            "{text:?}"
        );
    }

    let longest = "a".repeat(MAX_MODULE_NAME + 1);
    let text = format!("modules:\n  - {longest}\n");
    assert_eq!(
        validate_list(ListKind::Modules, &text),
        Err(super::ListError {
            line: 2,
            kind: ListErrorKind::ModuleName,
        })
    );
    assert_eq!(
        validate_list(ListKind::Modules, "modules:\n  - [bad]\n"),
        Err(super::ListError {
            line: 2,
            kind: ListErrorKind::Syntax,
        })
    );
}

#[test]
fn errors_never_contain_secret_or_command_values() {
    let error = validate_list(ListKind::Modules, "modules:\n  - SUPER-SECRET\n").unwrap_err();
    let rendered = error.to_string();
    assert!(!rendered.contains("SUPER-SECRET"));
    assert!(rendered.contains("line 2"));

    let error =
        validate_list(ListKind::Startup, "programs:\n  - relative-super-secret\n").unwrap_err();
    let rendered = error.to_string();
    assert!(!rendered.contains("super-secret"));
    assert!(rendered.contains("invalid startup command"));
}
