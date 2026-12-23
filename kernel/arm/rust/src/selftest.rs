//! Checks the kernel on the Pi: threads on the shared scheduler, protected memory,
//! and the same programs as on the PC. Uses no storage, USB or network.
//!
//! The result is shown like that of the SD log images: steady light and a reset
//! after 60 seconds, or flashes that count the failed [`Stage`].
#![no_std]
#![no_main]

use core::ptr::{addr_of_mut, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

use mantos_core::files::{RamEntry, RamFileSystem};
use mantos_core::runtime::{self, Target};

use mantos_arm_smoke::{
    board, console,
    interrupts::{self, interrupt_restore, interrupt_save, TICKS_PER_SECOND},
    memory,
    native_card::{native_log_feed_watchdog, Report},
    process::{self, Pi},
    sched::{self, State, SPAWN_ERROR},
};

const RESULT_PASSED: u32 = 0x600d_0000;
const TICK_MICROS: u32 = 1_000_000 / TICKS_PER_SECOND;
const SECOND: u32 = 1_000_000;

#[derive(Clone, Copy)]
enum Stage {
    Timer = 1,
    Preemption = 2,
    Registers = 3,
    Sleep = 4,
    Wake = 5,
    Reuse = 6,
    Memory = 7,
    Programs = 8,
}

macro_rules! program {
    ($name:literal) => {
        RamEntry::file(
            $name,
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/", $name)),
        )
    };
}

static FILES: [RamEntry; 2] = [
    RamEntry::directory(
        "bin",
        &[program!("demo"), program!("hello"), program!("parent"), program!("worker")],
    ),
    RamEntry::file("hello.txt", b"Hello\n"),
];

/// Zero while running, `RESULT_PASSED`, or the failed [`Stage`].
#[no_mangle]
pub static mut SELFTEST_RESULT: u32 = 0;
static mut REPORT: Option<Report> = None;
/// How long the programs took. The watchdog waits 12 seconds for them.
#[no_mangle]
pub static mut SELFTEST_PROGRAM_MICROS: u32 = 0;

static STOP: AtomicBool = AtomicBool::new(false);
static CORRUPTED: AtomicBool = AtomicBool::new(false);
static LAST_BUSY: AtomicU32 = AtomicU32::new(0);
static TURNS: AtomicU32 = AtomicU32::new(0);
static WOKEN: AtomicU32 = AtomicU32::new(0);
static LAST_ID: AtomicU32 = AtomicU32::new(0);

// Fills r0 to r11 with consecutive values, spins, and checks them again. r12 and lr
// count down together, so damage to either or to the flags leaves one nonzero.
core::arch::global_asm!(
    r#"
    .section .text.hold_registers, "ax"
    hold_registers:
        push {{r0, r4-r11, lr}}
        add r1, r0, #1
        add r2, r0, #2
        add r3, r0, #3
        add r4, r0, #4
        add r5, r0, #5
        add r6, r0, #6
        add r7, r0, #7
        add r8, r0, #8
        add r9, r0, #9
        add r10, r0, #10
        add r11, r0, #11
        mov r12, #4096
        mov lr, #4096
    1:  sub lr, lr, #1
        subs r12, r12, #1
        bne 1b
        orrs r12, r12, lr
        ldreq r12, [sp]
        cmpeq r12, r0
        subeq r1, r1, #1
        cmpeq r1, r0
        subeq r2, r2, #2
        cmpeq r2, r0
        subeq r3, r3, #3
        cmpeq r3, r0
        subeq r4, r4, #4
        cmpeq r4, r0
        subeq r5, r5, #5
        cmpeq r5, r0
        subeq r6, r6, #6
        cmpeq r6, r0
        subeq r7, r7, #7
        cmpeq r7, r0
        subeq r8, r8, #8
        cmpeq r8, r0
        subeq r9, r9, #9
        cmpeq r9, r0
        subeq r10, r10, #10
        cmpeq r10, r0
        subeq r11, r11, #11
        cmpeq r11, r0
        moveq r0, #1
        movne r0, #0
        add sp, sp, #4
        pop {{r4-r11, pc}}
    "#
);

extern "C" {
    fn hold_registers(first: u32) -> bool;
}

fn ticks() -> u32 {
    sched::cpu_stats().0 as u32
}

/// Gives the processor to others until the condition holds.
fn within(micros: u32, condition: impl Fn() -> bool) -> bool {
    let start = board::now();
    while !condition() {
        if board::now().wrapping_sub(start) > micros {
            return false;
        }
        sched::yield_now();
    }
    true
}

fn require(ok: bool, stage: Stage) -> Result<(), Stage> {
    ok.then_some(()).ok_or(stage)
}

/// Never yields, so that every turn of another thread is a preemption.
fn keep_busy(number: u32, stop: impl Fn() -> bool) {
    while !stop() {
        if !unsafe { hold_registers(number << 24) } {
            CORRUPTED.store(true, SeqCst);
        }
        if LAST_BUSY.swap(number, SeqCst) != number {
            TURNS.fetch_add(1, SeqCst);
        }
    }
}

extern "C" fn busy() {
    keep_busy(2, || STOP.load(SeqCst));
}

extern "C" fn wait_for_notify() {
    if sched::wait_event(60 * TICKS_PER_SECOND) {
        WOKEN.fetch_add(1, SeqCst);
    }
}

extern "C" fn wait_for_wake() {
    sched::block_current();
    WOKEN.fetch_add(1, SeqCst);
}

extern "C" fn short_life() {
    LAST_ID.store(sched::current_id(), SeqCst);
}

/// The tick has the right speed even though no thread gives way.
fn check_timer() -> Result<(), Stage> {
    let start = board::now();
    let first = ticks();
    while ticks().wrapping_sub(first) < 20 {
        require(board::now().wrapping_sub(start) < SECOND, Stage::Timer)?;
    }
    let elapsed = board::now().wrapping_sub(start);
    require(elapsed.abs_diff(20 * TICK_MICROS) <= 2 * TICK_MICROS, Stage::Timer)
}

fn check_preemption() -> Result<(), Stage> {
    let other = sched::spawn(busy);
    require(other != SPAWN_ERROR, Stage::Preemption)?;
    let start = board::now();
    keep_busy(1, || {
        TURNS.load(SeqCst) >= 40 || board::now().wrapping_sub(start) > SECOND
    });
    require(TURNS.load(SeqCst) >= 40, Stage::Preemption)?;
    STOP.store(true, SeqCst);
    require(
        within(SECOND, || sched::state(other) == State::Exited),
        Stage::Preemption,
    )?;
    require(!CORRUPTED.load(SeqCst), Stage::Registers)
}

/// Sleeps for the requested time while the idle thread runs.
fn check_sleep() -> Result<(), Stage> {
    sched::wait_event(0); // clears earlier events
    let idle = sched::cpu_stats().1;
    let start = board::now();
    require(!sched::wait_event(20), Stage::Sleep)?;
    let elapsed = board::now().wrapping_sub(start);
    require(elapsed.abs_diff(20 * TICK_MICROS) <= 2 * TICK_MICROS, Stage::Sleep)?;
    require(sched::cpu_stats().1 - idle >= 18, Stage::Sleep)
}

fn check_wake() -> Result<(), Stage> {
    let waiting = |entry| {
        let other = sched::spawn(entry);
        let blocked =
            other != SPAWN_ERROR && within(SECOND, || sched::state(other) == State::Blocked);
        require(blocked, Stage::Wake).map(|()| other)
    };
    let ended = |other| within(SECOND, || sched::state(other) == State::Exited);

    let other = waiting(wait_for_notify)?;
    sched::notify(mantos_core::sched::EVENT_OTHER);
    require(ended(other) && WOKEN.load(SeqCst) == 1, Stage::Wake)?;

    // An event is not enough for a thread that waits for something else.
    let other = waiting(wait_for_wake)?;
    sched::notify(mantos_core::sched::EVENT_OTHER);
    sched::wait_event(0);
    sched::wait_event(3);
    require(sched::state(other) == State::Blocked, Stage::Wake)?;
    sched::wake(other);
    require(ended(other) && WOKEN.load(SeqCst) == 2, Stage::Wake)
}

/// Ended threads can be replaced again and again.
fn check_reuse() -> Result<(), Stage> {
    for _ in 0..100 {
        let before = LAST_ID.load(SeqCst);
        let other = sched::spawn(short_life);
        require(other != SPAWN_ERROR, Stage::Reuse)?;
        require(
            within(SECOND, || sched::state(other) == State::Exited)
                && LAST_ID.load(SeqCst) > before,
            Stage::Reuse,
        )?;
    }
    Ok(())
}

/// Programs reach their own memory, and nothing else.
fn check_memory() -> Result<(), Stage> {
    const CASES: [(u32, bool, bool); 9] = [
        (memory::IMAGE_START, false, true),
        (memory::IMAGE_START, true, false),
        (memory::STACK_START, true, false),
        (memory::STACK_END - 0x4000, true, true),
        (memory::STACK_END - 4, true, true),
        (0x1000, false, false),
        (0x60_0000, false, false),
        (0x100_0000, false, false),
        (0x2020_0000, false, false),
    ];
    console::forget();
    // The program must not run before its memory is checked.
    let status = interrupt_save();
    let id = runtime::start::<Pi>("/bin/hello", &[]).unwrap_or(0);
    let space = runtime::locked::<Pi, _>(|table| {
        table.find(id).map(|index| table.get(index).page_directory as usize)
    });
    let protected = space.is_some_and(|space| unsafe {
        memory::activate(space);
        let protected = CASES
            .iter()
            .all(|&(address, write, allowed)| memory::user_access(address, write) == allowed);
        memory::activate(memory::kernel_space());
        protected
    });
    interrupt_restore(status);
    require(protected, Stage::Memory)?;
    let greeted = runtime::wait::<Pi>(id) == Ok(0) && console::text() == b"Hello from MantOS!\n";
    require(greeted, Stage::Programs)
}

/// Runs the PC's own test of processes, then several at the same addresses.
fn check_programs() -> Result<(), Stage> {
    let check = |ok| require(ok, Stage::Programs);
    let start = |path| runtime::start::<Pi>(path, &[]).map_err(|_| Stage::Programs);
    let printed = |text: &str| {
        console::text().windows(text.len()).any(|part| part == text.as_bytes())
    };
    for _ in 0..3 {
        console::forget();
        let parent = start("/bin/parent")?;
        check(runtime::wait::<Pi>(parent) == Ok(0))?;
        for text in ["private-io-ok\n", "preempt-ok\n", "worker done\n", "parent wait ok\n"] {
            check(printed(text))?;
        }
    }
    let workers = [start("/bin/worker")?, start("/bin/worker")?, start("/bin/worker")?];
    sched::wait_event(0);
    check(runtime::kill::<Pi>(workers[1]) == Ok(()))?;
    check(runtime::wait::<Pi>(workers[0]) == Ok(42) && runtime::wait::<Pi>(workers[2]) == Ok(42))?;
    check(runtime::locked::<Pi, _>(|table| table.count()) == 0)?;
    // The kernel keeps the memory of its tables.
    let used = memory::used_pages();

    // More than the kernel once had places for.
    let mut programs = [0; 40];
    for id in &mut programs {
        *id = start("/bin/hello")?;
    }
    check(programs.iter().all(|&id| runtime::wait::<Pi>(id) == Ok(0)))?;

    // Requests, fills, verifies and returns memory, twice at the same time.
    let users = ["1", "2"].map(|seed| {
        runtime::start::<Pi>("/bin/demo", &["worker", seed, "2", "50000"]).unwrap_or(0)
    });
    require(users.iter().all(|&id| runtime::wait::<Pi>(id) == Ok(0)), Stage::Memory)?;
    require(memory::used_pages() == used, Stage::Memory)
}

fn finish(result: Result<(), Stage>) -> ! {
    let failed = result.err().map_or(0, |stage| stage as u32);
    if failed != 0 {
        // Show the failure without depending on what has just failed.
        let _ = interrupt_save();
    }
    unsafe {
        let result = if failed == 0 { RESULT_PASSED } else { failed };
        write_volatile(addr_of_mut!(SELFTEST_RESULT), result);
        board::drain();
        (*addr_of_mut!(REPORT)).take().unwrap().finish(failed)
    }
}

extern "C" fn first() {
    let result = check_timer()
        .and_then(|()| check_preemption())
        .and_then(|()| check_sleep())
        .and_then(|()| check_wake())
        .and_then(|()| check_reuse())
        .and_then(|()| require(sched::spawn(last) != SPAWN_ERROR, Stage::Reuse));
    if result.is_err() {
        finish(result);
    }
}

/// Continues in the other thread, after the first one has ended as well. The
/// timer keeps running, so a later fault would shorten the time to the reset.
extern "C" fn last() {
    let ended = within(SECOND, || sched::state(0) == State::Exited);
    if !ended || sched::current_slot() != 1 {
        finish(Err(Stage::Reuse));
    }
    unsafe { native_log_feed_watchdog() };
    let start = board::now();
    let result = check_memory().and_then(|()| check_programs());
    let elapsed = board::now().wrapping_sub(start);
    unsafe { write_volatile(addr_of_mut!(SELFTEST_PROGRAM_MICROS), elapsed) };
    finish(result)
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
    unsafe {
        *addr_of_mut!(REPORT) = Some(Report::start());
        // The firmware must leave the memory of the kernel and programs alone.
        if board::check_tree_with_image_end(dtb, memory::MEMORY_START as u64).is_err() {
            finish(Err(Stage::Memory));
        }
        console::initialize();
        process::mount(RamFileSystem::new(&FILES));
        if !memory::initialize(dtb) {
            finish(Err(Stage::Memory));
        }
        interrupts::initialize();
        sched::spawn(first);
        sched::start()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    let _ = interrupt_save();
    loop {}
}