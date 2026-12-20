pub const PATH_CAPACITY: usize = 512;
pub const MAX_PATH: usize = PATH_CAPACITY - 1;
const COMBINED_CAPACITY: usize = PATH_CAPACITY * 2;

fn push_byte(buffer: &mut [u8], length: &mut usize, byte: u8) -> Option<()> {
    if *length >= buffer.len() {
        return None;
    }
    buffer[*length] = byte;
    *length += 1;
    Some(())
}

fn push_slice(buffer: &mut [u8], length: &mut usize, bytes: &[u8]) -> Option<()> {
    for byte in bytes {
        push_byte(buffer, length, *byte)?;
    }
    Some(())
}

pub fn resolve(cwd: &[u8], input: &[u8], output: &mut [u8; PATH_CAPACITY]) -> Option<usize> {
    if cwd.len() > MAX_PATH || input.len() > MAX_PATH {
        return None;
    }

    let mut combined = [0u8; COMBINED_CAPACITY];
    let mut combined_length = 0usize;
    if input.first() == Some(&b'/') {
        push_slice(&mut combined, &mut combined_length, input)?;
    } else {
        if cwd.is_empty() {
            push_byte(&mut combined, &mut combined_length, b'/')?;
        } else {
            push_slice(&mut combined, &mut combined_length, cwd)?;
            if cwd.len() > 1 && cwd.last() != Some(&b'/') {
                push_byte(&mut combined, &mut combined_length, b'/')?;
            }
        }
        push_slice(&mut combined, &mut combined_length, input)?;
    }

    output[0] = b'/';
    let mut output_length = 1usize;
    let mut index = 0usize;
    while index < combined_length {
        while index < combined_length && combined[index] == b'/' {
            index += 1;
        }
        if index == combined_length {
            break;
        }
        let component_start = index;
        while index < combined_length && combined[index] != b'/' {
            index += 1;
        }
        let component = &combined[component_start..index];
        if component == b"." {
            continue;
        }
        if component == b".." {
            while output_length > 1 && output[output_length - 1] != b'/' {
                output_length -= 1;
            }
            if output_length > 1 {
                output_length -= 1;
            }
            continue;
        }

        if output_length > 1 {
            if output_length + 1 >= PATH_CAPACITY {
                return None;
            }
            output[output_length] = b'/';
            output_length += 1;
        }
        let end = output_length + component.len();
        if end >= PATH_CAPACITY {
            return None;
        }
        output[output_length..end].copy_from_slice(component);
        output_length = end;
    }

    output[output_length] = 0;
    Some(output_length)
}

pub fn resolve_executable(
    cwd: &[u8],
    search_path: &[u8],
    input: &[u8],
    output: &mut [u8; PATH_CAPACITY],
    mut exists: impl FnMut(&[u8]) -> bool,
) -> Option<usize> {
    if input.is_empty() || cwd.len() > MAX_PATH {
        return None;
    }

    if input.contains(&b'/') {
        let length = resolve(cwd, input, output)?;
        return exists(&output[..=length]).then_some(length);
    }
    if search_path.is_empty() {
        return None;
    }

    for entry in search_path.split(|byte| *byte == b':') {
        let mut directory = [0u8; PATH_CAPACITY];
        let directory_length = if entry.is_empty() {
            directory[..cwd.len()].copy_from_slice(cwd);
            cwd.len()
        } else {
            let Some(length) = resolve(cwd, entry, &mut directory) else {
                continue;
            };
            length
        };
        let mut candidate = [0u8; PATH_CAPACITY];
        let Some(length) = resolve(&directory[..directory_length], input, &mut candidate) else {
            continue;
        };
        if exists(&candidate[..=length]) {
            output.copy_from_slice(&candidate);
            return Some(length);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_path(cwd: &[u8], input: &[u8], expected: &[u8]) {
        let mut output = [0u8; PATH_CAPACITY];
        let length = resolve(cwd, input, &mut output).unwrap();
        assert_eq!(&output[..length], expected);
        assert_eq!(output[length], 0);
    }

    #[test]
    fn resolves_relative_and_absolute_paths() {
        assert_path(b"/bin", b"msh", b"/bin/msh");
        assert_path(b"/", b"modules/example.mod", b"/modules/example.mod");
        assert_path(b"/bin", b"/modules/example.mod", b"/modules/example.mod");
    }

    #[test]
    fn normalizes_dot_segments() {
        assert_path(
            b"/bin",
            b"../modules/./example.mod",
            b"/modules/example.mod",
        );
        assert_path(b"/a/b", b"../../", b"/");
        assert_path(b"/a/b", b"./", b"/a/b");
    }

    #[test]
    fn keeps_root_for_parent_components() {
        assert_path(b"/", b"..", b"/");
        assert_path(b"/a", b"../../..", b"/");
    }

    #[test]
    fn rejects_overlong_input() {
        let input = [b'a'; MAX_PATH + 1];
        let mut output = [0u8; PATH_CAPACITY];
        assert!(resolve(b"/", &input, &mut output).is_none());
    }

    fn assert_executable(
        cwd: &[u8],
        search_path: &[u8],
        input: &[u8],
        expected: &[u8],
    ) {
        let mut output = [0u8; PATH_CAPACITY];
        let length = resolve_executable(cwd, search_path, input, &mut output, |path| {
            path.len() == expected.len() + 1
                && &path[..expected.len()] == expected
                && path[expected.len()] == 0
        })
        .unwrap();
        assert_eq!(&output[..length], expected);
        assert_eq!(output[length], 0);
    }

    #[test]
    fn finds_bare_executables_through_search_path() {
        assert_executable(b"/", b"/bin", b"HELLO", b"/bin/HELLO");
        assert_executable(b"/", b"/missing:/bin", b"HELLO", b"/bin/HELLO");
    }

    #[test]
    fn absolute_executable_paths_bypass_search_path() {
        assert_executable(b"/", b"/other", b"/bin/HELLO", b"/bin/HELLO");
        assert_executable(b"/bin", b"/other", b"./HELLO", b"/bin/HELLO");
    }

    #[test]
    fn empty_search_path_entry_uses_current_directory() {
        assert_executable(b"/bin", b":/other", b"HELLO", b"/bin/HELLO");
    }

    #[test]
    fn missing_executables_are_not_accepted() {
        let mut output = [0u8; PATH_CAPACITY];
        assert!(resolve_executable(b"/", b"/bin", b"MISSING", &mut output, |_| false).is_none());
        assert!(resolve_executable(b"/", b"/bin", b"/bin/MISSING", &mut output, |_| false).is_none());
    }
}
