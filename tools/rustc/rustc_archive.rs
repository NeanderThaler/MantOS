//! Extract ELF relocatable objects from a Unix `ar` archive.
//!
//! Returned member slices borrow the input archive. Metadata, symbol indexes,
//! and the GNU long-name table are not returned.

pub fn objects(bytes: &[u8]) -> Result<Vec<&[u8]>, String> {
    if bytes.starts_with(b"!<thin>\n") {
        return Err("thin archives are not supported".into());
    }
    if !bytes.starts_with(b"!<arch>\n") {
        return Err("input is not a Unix ar archive".into());
    }

    let mut cursor = 8;
    let mut long_names: Option<&[u8]> = None;
    let mut result = Vec::new();

    while cursor < bytes.len() {
        let header_end = cursor
            .checked_add(60)
            .ok_or_else(|| "ar member header offset overflow".to_string())?;
        let header = bytes
            .get(cursor..header_end)
            .ok_or_else(|| "truncated ar member header".to_string())?;
        if &header[58..60] != b"`\n" {
            return Err("invalid ar member header terminator".into());
        }

        let raw_name = trim_trailing_spaces(&header[..16]);
        let size = decimal(&header[48..58], "ar member size")?;
        let data_start = header_end;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| "ar member size overflow".to_string())?;
        let data = bytes
            .get(data_start..data_end)
            .ok_or_else(|| "truncated ar member data".to_string())?;
        let next = data_end
            .checked_add(size & 1)
            .ok_or_else(|| "ar member padding offset overflow".to_string())?;
        if next > bytes.len() {
            return Err("missing ar member padding".into());
        }
        if size & 1 == 1 && bytes[data_end] != b'\n' {
            return Err("invalid ar member padding".into());
        }

        if raw_name == b"//" {
            long_names = Some(data);
            cursor = next;
            continue;
        }
        if is_index(raw_name) {
            cursor = next;
            continue;
        }
        if raw_name.starts_with(b"#1/") {
            return Err("BSD extended member names are not supported".into());
        }

        let name = if raw_name.first() == Some(&b'/') {
            let offset = decimal(&raw_name[1..], "GNU long-name offset")?;
            let table = long_names
                .ok_or_else(|| "GNU long-name reference before name table".to_string())?;
            resolve_long_name(table, offset)?
        } else {
            short_name(raw_name)?
        };

        if !is_metadata(name) && is_elf_object(data) {
            result.push(data);
        }
        cursor = next;
    }

    Ok(result)
}

fn trim_trailing_spaces(mut field: &[u8]) -> &[u8] {
    while field.last() == Some(&b' ') {
        field = &field[..field.len() - 1];
    }
    field
}

fn decimal(field: &[u8], what: &str) -> Result<usize, String> {
    let start = field
        .iter()
        .position(|byte| *byte != b' ')
        .unwrap_or(field.len());
    let end = field
        .iter()
        .rposition(|byte| *byte != b' ')
        .map_or(start, |index| index + 1);
    if start == end {
        return Err(format!("invalid {what}"));
    }

    let mut value = 0usize;
    for byte in &field[start..end] {
        if !byte.is_ascii_digit() {
            return Err(format!("invalid {what}"));
        }
        value = value
            .checked_mul(10)
            .and_then(|value| value.checked_add((byte - b'0') as usize))
            .ok_or_else(|| format!("invalid {what}"))?;
    }
    Ok(value)
}

fn short_name(raw: &[u8]) -> Result<&[u8], String> {
    if raw.is_empty() {
        return Err("empty ar member name".into());
    }
    let name = if raw.last() == Some(&b'/') {
        &raw[..raw.len() - 1]
    } else {
        raw
    };
    if name.is_empty() || name.contains(&0) {
        return Err("invalid ar member name".into());
    }
    Ok(name)
}

fn resolve_long_name(table: &[u8], offset: usize) -> Result<&[u8], String> {
    if offset >= table.len() || (offset != 0 && table[offset - 1] != b'\n') {
        return Err("invalid GNU long-name offset".into());
    }
    let tail = &table[offset..];
    let newline = tail
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| "unterminated GNU long name".to_string())?;
    let mut name = &tail[..newline];
    if name.last() == Some(&b'/') {
        name = &name[..name.len() - 1];
    }
    if name.is_empty() || name.contains(&0) {
        return Err("invalid GNU long name".into());
    }
    Ok(name)
}

fn is_index(name: &[u8]) -> bool {
    name == b"/"
        || name == b"/SYM64/"
        || name == b"/SYM64"
        || name == b"__.SYMDEF"
        || name == b"__.SYMDEF SORTED"
        || name == b"__.SYMDEF_64"
        || name == b"__.SYMDEF_64 SORTED"
}

fn is_metadata(name: &[u8]) -> bool {
    name == b"lib.rmeta-link" || name.ends_with(b".rmeta") || name.ends_with(b".rmeta-link")
}

fn is_elf_object(data: &[u8]) -> bool {
    if data.len() < 18 || !data.starts_with(b"\x7fELF") || data[6] != 1 {
        return false;
    }
    let (header_size, little_endian) = match (data[4], data[5]) {
        (1, 1) => (52, true),
        (1, 2) => (52, false),
        (2, 1) => (64, true),
        (2, 2) => (64, false),
        _ => return false,
    };
    if data.len() < header_size {
        return false;
    }
    if little_endian {
        data[16] == 1 && data[17] == 0
    } else {
        data[16] == 0 && data[17] == 1
    }
}

#[cfg(test)]
mod tests {
    use super::objects;

    fn elf_object() -> Vec<u8> {
        let mut data = vec![0; 64];
        data[..4].copy_from_slice(b"\x7fELF");
        data[4] = 2;
        data[5] = 1;
        data[6] = 1;
        data[16] = 1;
        data
    }

    fn append_member(archive: &mut Vec<u8>, name: &[u8], data: &[u8]) {
        assert!(name.len() <= 16);
        let mut header = [b' '; 60];
        header[..name.len()].copy_from_slice(name);
        let size = format!("{:<10}", data.len());
        header[48..58].copy_from_slice(size.as_bytes());
        header[58..60].copy_from_slice(b"`\n");
        archive.extend_from_slice(&header);
        archive.extend_from_slice(data);
        if data.len() & 1 == 1 {
            archive.push(b'\n');
        }
    }

    fn archive(members: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut bytes = b"!<arch>\n".to_vec();
        for (name, data) in members {
            append_member(&mut bytes, name, data);
        }
        bytes
    }

    #[test]
    fn returns_borrowed_elf_objects_and_skips_other_members() {
        let first = elf_object();
        let second = elf_object();
        let metadata = elf_object();
        let executable = {
            let mut data = elf_object();
            data[16] = 2;
            data
        };
        let bytes = archive(&[
            (b"/", &executable),
            (b"first.o/", &first),
            (b"lib.rmeta/", &metadata),
            (b"notes.txt/", b"not an object"),
            (b"second.o/", &second),
            (b"lib.rmeta-link/", &metadata),
        ]);
        let result = objects(&bytes).unwrap();
        assert_eq!(result, vec![first.as_slice(), second.as_slice()]);
        assert!(result[0].as_ptr() >= bytes.as_ptr());
        assert!(result[0].as_ptr() < bytes.as_ptr().wrapping_add(bytes.len()));
    }

    #[test]
    fn resolves_gnu_long_names_including_metadata() {
        let object = elf_object();
        let metadata = elf_object();
        let table = b"a-very-long-object-name-for-rustc.o/\nlib.rmeta/\n";
        let metadata_offset = b"a-very-long-object-name-for-rustc.o/\n".len();
        let reference = format!("/{metadata_offset}");
        let mut bytes = b"!<arch>\n".to_vec();
        append_member(&mut bytes, b"//", table);
        append_member(&mut bytes, b"/0", &object);
        append_member(&mut bytes, reference.as_bytes(), &metadata);
        let result = objects(&bytes).unwrap();
        assert_eq!(result, vec![object.as_slice()]);
    }

    #[test]
    fn handles_odd_member_padding_and_elf32() {
        let mut object = elf_object();
        object[4] = 1;
        object.truncate(52);
        object.push(7);
        let next = elf_object();
        let bytes = archive(&[(b"odd.o/", &object), (b"next.o/", &next)]);
        let result = objects(&bytes).unwrap();
        assert_eq!(result, vec![object.as_slice(), next.as_slice()]);
    }

    #[test]
    fn rejects_bad_archive_structure() {
        assert!(objects(b"not an archive").is_err());
        assert!(objects(b"!<thin>\n").is_err());
        assert!(objects(b"!<arch>\nshort").is_err());

        let object = elf_object();
        let mut bad_terminator = archive(&[(b"object.o/", &object)]);
        bad_terminator[8 + 58] = b' ';
        assert!(objects(&bad_terminator).is_err());

        let mut bad_size = archive(&[(b"object.o/", &object)]);
        bad_size[8 + 48..8 + 58].copy_from_slice(b"not-a-size");
        assert!(objects(&bad_size).is_err());

        let mut truncated = b"!<arch>\n".to_vec();
        append_member(&mut truncated, b"object.o/", &object);
        truncated.truncate(truncated.len() - 1);
        assert!(objects(&truncated).is_err());

        let mut missing_padding = b"!<arch>\n".to_vec();
        append_member(&mut missing_padding, b"odd/", b"x");
        missing_padding.pop();
        assert!(objects(&missing_padding).is_err());

        let mut bad_padding = b"!<arch>\n".to_vec();
        append_member(&mut bad_padding, b"odd/", b"x");
        *bad_padding.last_mut().unwrap() = 0;
        assert!(objects(&bad_padding).is_err());
    }

    #[test]
    fn rejects_invalid_long_name_references() {
        let object = elf_object();
        let before_table = archive(&[(b"/0", &object)]);
        assert!(objects(&before_table).is_err());

        let mut bad_offset = b"!<arch>\n".to_vec();
        append_member(&mut bad_offset, b"//", b"name.o/\n");
        append_member(&mut bad_offset, b"/99", &object);
        assert!(objects(&bad_offset).is_err());

        let mut middle = b"!<arch>\n".to_vec();
        append_member(&mut middle, b"//", b"name.o/\n");
        append_member(&mut middle, b"/2", &object);
        assert!(objects(&middle).is_err());

        let mut unterminated = b"!<arch>\n".to_vec();
        append_member(&mut unterminated, b"//", b"name.o/");
        append_member(&mut unterminated, b"/0", &object);
        assert!(objects(&unterminated).is_err());
    }
}
