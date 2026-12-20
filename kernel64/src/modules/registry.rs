use super::loader::{self, ModuleEntry};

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
            .all(|(left, right)| left == right)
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
