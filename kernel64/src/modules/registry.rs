use super::loader::{self, ModuleEntry};
use crate::fs::{self, DirectoryEntryInfo};

const MAX_MODULES: usize = 4;
const PATH_CAPACITY: usize = 64;

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    refs: u32,
    path: [u8; PATH_CAPACITY],
    path_len: usize,
    entry: ModuleEntry,
}

impl Slot {
    const EMPTY: Self = Self {
        used: false,
        refs: 0,
        path: [0; PATH_CAPACITY],
        path_len: 0,
        entry: ModuleEntry::EMPTY,
    };
}

static mut SLOTS: [Slot; MAX_MODULES] = [Slot::EMPTY; MAX_MODULES];

fn path_matches(slot: &Slot, path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == slot.path_len
        && bytes
            .iter()
            .zip(slot.path[..slot.path_len].iter())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn is_module_entry(entry: &DirectoryEntryInfo) -> bool {
    if entry.attributes & 0x10 != 0 {
        return false;
    }
    let has_base = entry.name[..8].iter().any(|byte| *byte != b' ');
    has_base && entry.name[8..11].eq_ignore_ascii_case(b"MOD")
}

fn make_module_path(
    directory: &str,
    name: &[u8; 11],
    output: &mut [u8; 64],
) -> Option<usize> {
    let mut length = 0usize;
    for byte in directory.as_bytes() {
        if length >= output.len() {
            return None;
        }
        output[length] = *byte;
        length += 1;
    }
    if length == 0 || output[length - 1] != b'/' {
        if length >= output.len() {
            return None;
        }
        output[length] = b'/';
        length += 1;
    }

    let base_length = (0..8)
        .rev()
        .find(|index| name[*index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);
    if base_length == 0 || length + base_length + 5 > output.len() {
        return None;
    }
    output[length..length + base_length].copy_from_slice(&name[..base_length]);
    length += base_length;

    let extension_length = (0..3)
        .rev()
        .find(|index| name[8 + *index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);
    if extension_length != 0 {
        output[length] = b'.';
        length += 1;
        output[length..length + extension_length]
            .copy_from_slice(&name[8..8 + extension_length]);
        length += extension_length;
    }
    Some(length)
}

pub fn load_all(directory: &str) -> i32 {
    let mut entries = [DirectoryEntryInfo::EMPTY; 32];
    let count = {
        let file_system = match fs::file_system() {
            Some(file_system) => file_system,
            None => return -1,
        };
        match file_system.list_directory(directory, &mut entries) {
            Some(count) => count,
            None => return -2,
        }
    };

    let mut loaded = 0i32;
    for entry in entries[..count].iter() {
        if !is_module_entry(entry) {
            continue;
        }
        let mut path = [0u8; 64];
        let path_length = match make_module_path(directory, &entry.name, &mut path) {
            Some(length) => length,
            None => return -3,
        };
        let path = match core::str::from_utf8(&path[..path_length]) {
            Ok(path) => path,
            Err(_) => return -3,
        };
        let result = load(path);
        if result != 0 {
            return result;
        }
        loaded += 1;
    }
    loaded
}

pub fn load(path: &str) -> i32 {
    if path.len() > PATH_CAPACITY {
        return -1;
    }

    unsafe {
        let slots = &mut *core::ptr::addr_of_mut!(SLOTS);
        for index in 0..MAX_MODULES {
            if slots[index].used && path_matches(&slots[index], path) {
                slots[index].refs += 1;
                return 0;
            }
        }

        let mut free = MAX_MODULES;
        for index in 0..MAX_MODULES {
            if !slots[index].used {
                free = index;
                break;
            }
        }
        if free == MAX_MODULES {
            return -2;
        }

        let entry = match loader::load(path, free) {
            Ok(entry) => entry,
            Err(error) => return error,
        };
        if loader::init(&entry) != 0 {
            if crate::drivers::registry::unregister_owner(entry.base) != 0 {
                let slot = &mut slots[free];
                *slot = Slot::EMPTY;
                slot.used = true;
                slot.path_len = path.len();
                slot.path[..path.len()].copy_from_slice(path.as_bytes());
                slot.entry = entry;
                slot.refs = 0;
                return -4;
            }
            loader::cleanup(&entry);
            return -3;
        }

        let slot = &mut slots[free];
        *slot = Slot::EMPTY;
        slot.used = true;
        slot.path_len = path.len();
        slot.path[..path.len()].copy_from_slice(path.as_bytes());
        slot.entry = entry;
        slot.refs = 1;
        0
    }
}

pub fn unload(path: &str) -> i32 {
    unsafe {
        let slots = &mut *core::ptr::addr_of_mut!(SLOTS);
        for index in 0..MAX_MODULES {
            if !slots[index].used || !path_matches(&slots[index], path) {
                continue;
            }
            if slots[index].refs > 1 {
                slots[index].refs -= 1;
                return 0;
            }

            let entry = slots[index].entry;
            if crate::drivers::registry::unregister_owner(entry.base) != 0 {
                return -3;
            }
            loader::exit(&entry);
            loader::cleanup(&entry);
            slots[index] = Slot::EMPTY;
            return 0;
        }
    }
    -2
}

pub fn reload(path: &str) -> i32 {
    let result = unload(path);
    if result != 0 && result != -2 {
        return result;
    }
    load(path)
}
