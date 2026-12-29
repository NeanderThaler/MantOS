extern crate std;

use std::cell::RefCell;
use std::vec::Vec;

use super::*;
use crate::extra_memory::fake::{Fake, STACK, START};

const ID: u32 = 7;

struct State {
    tables: Fake,
    running: bool,
    busy: Option<u64>,
    calls: Vec<&'static str>,
}

std::thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        tables: Fake::new(),
        running: true,
        busy: None,
        calls: Vec::new(),
    });
}

fn state<R>(operation: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|state| operation(&mut state.borrow_mut()))
}

fn log(call: &'static str) {
    state(|state| state.calls.push(call));
}

struct Kernel;

impl Caller for Kernel {
    fn held<R>(operation: impl FnOnce() -> R) -> R {
        log("hold");
        let result = operation();
        log("release");
        result
    }

    fn masked<R>(operation: impl FnOnce() -> R) -> R {
        log("save");
        let result = operation();
        log("restore");
        result
    }

    fn running() -> Option<*mut Process> {
        state(|state| state.running.then_some(state.tables.process))
    }

    fn running_id() -> u32 {
        ID
    }

    fn record_of(id: u32) -> Option<*mut Process> {
        state(|state| (id == ID).then_some(state.tables.process))
    }

    fn in_use(id: u32, address: u64, length: u64) -> bool {
        log("busy");
        assert_eq!(id, ID);
        state(|state| state.busy.is_some_and(|busy| (address..address + length).contains(&busy)))
    }

    fn allocate_work_page() -> Option<(u64, *mut u8)> {
        unimplemented!("only the loader needs it")
    }

    fn free_work_page(_: u64) {
        unimplemented!("only the loader needs it")
    }
}

impl ProgramMemory for Kernel {
    type Tables = Fake;

    fn with_tables<R>(process: *mut Process, operation: impl FnOnce(&mut Fake) -> R) -> R {
        state(|state| {
            assert_eq!(process, state.tables.process);
            state.calls.push("tables");
            operation(&mut state.tables)
        })
    }

    fn loaded_page(_: &Process, _: u64) -> Option<*mut u8> {
        unimplemented!("the fake pages have no memory")
    }

    fn free_memory(_: &Process) {}

    fn user_memory(_: u64, _: usize, _: bool) -> Option<*mut [u8]> {
        None
    }
}

fn counted() -> u64 {
    state(|state| state.tables.counted())
}

fn next() -> u64 {
    state(|state| unsafe { (*state.tables.process).extra_next })
}

#[test]
fn extra_memory_is_mapped_guarded_and_returned() {
    assert_eq!(map::<Kernel>(2 * PAGE_SIZE), START as i64);
    assert_eq!((counted(), next()), (2, START + 2 * PAGE_SIZE));
    state(|state| state.calls.clear());
    assert_eq!(guard::<Kernel>(START), 0);
    assert_eq!(
        state(|state| core::mem::take(&mut state.calls)),
        ["hold", "save", "busy", "tables", "restore", "release"]
    );
    assert!(is_guard::<Kernel>(START + 1));
    assert_eq!(
        state(|state| core::mem::take(&mut state.calls)),
        ["save", "tables", "restore"],
        "the fault handler does not hold"
    );
    assert_eq!(guard::<Kernel>(START + 1), INVALID);
    assert_eq!(guard::<Kernel>(START - PAGE_SIZE), INVALID);
    assert_eq!(guard::<Kernel>(START + 5 * PAGE_SIZE), NOT_MAPPED);

    state(|state| state.busy = Some(START + PAGE_SIZE));
    assert_eq!(unmap::<Kernel>(START, 2 * PAGE_SIZE), i64::from(ERROR_BUSY));
    assert_eq!(guard::<Kernel>(START + PAGE_SIZE), i64::from(ERROR_BUSY));
    assert_eq!(counted(), 2);
    state(|state| state.busy = None);
    assert_eq!(unmap::<Kernel>(START, 2 * PAGE_SIZE), 0);
    assert_eq!(counted(), 0);
}

#[test]
fn without_a_program_there_is_no_memory() {
    state(|state| state.running = false);
    assert_eq!(map::<Kernel>(PAGE_SIZE), NOT_USER);
    assert_eq!(unmap::<Kernel>(START, PAGE_SIZE), NOT_USER);
    assert_eq!(guard::<Kernel>(START), NOT_USER);
    assert!(!is_guard::<Kernel>(START));
    assert_eq!(grow_stack::<Kernel>(STACK + PAGE_SIZE), Stack::Refused);
}

#[test]
fn shared_pages_are_not_counted_and_stay_while_in_use() {
    let page = core::ptr::without_provenance_mut(3);
    assert_eq!(Kernel::shared_range(ID + 1, 1), None);
    assert_eq!(Kernel::shared_range(ID, usize::MAX), None);
    let address = Kernel::shared_range(ID, 1).unwrap();
    assert!(!Kernel::map_shared_page(ID + 1, address, page, true));
    assert!(Kernel::map_shared_page(ID, address, page, true));
    assert!(!Kernel::map_shared_page(ID, address, page, true));
    state(|state| state.busy = Some(address));
    assert!(!Kernel::unmap_shared_page(ID, address));
    state(|state| state.busy = None);
    assert!(Kernel::unmap_shared_page(ID, address));
    assert!(!Kernel::unmap_shared_page(ID, address));
    assert_eq!(counted(), 0);
}

#[test]
fn stack_of_the_running_program_grows() {
    assert_eq!(grow_stack::<Kernel>(STACK + PAGE_SIZE), Stack::Grown);
    assert_eq!(grow_stack::<Kernel>(STACK + PAGE_SIZE), Stack::There);
    assert_eq!(counted(), 1);
}
