//! Additional threads of a program and futex waiting.

use crate::sched::{State, EVENT_OTHER};
use crate::runtime::{
    self, Target, ThreadStart, ERROR_INVALID, ERROR_NO_MEMORY,
};

fn error(value: i32) -> u64 {
    i64::from(value) as u64
}

fn user_u32<T: Target>(address: u64) -> Option<u32> {
    let mut bytes = [0; 4];
    T::copy_from_user(address, &mut bytes).then(|| u32::from_le_bytes(bytes))
}

/// Starts an additional thread in the running program's address space.
pub fn start<T: Target>(address: u64) -> u64 {
    let mut start = ThreadStart {
        entry: 0,
        stack_top: 0,
        argument: 0,
        thread_pointer: 0,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts_mut((&mut start as *mut ThreadStart).cast::<u8>(), core::mem::size_of::<ThreadStart>())
    };
    if !T::copy_from_user(address, bytes)
        || start.entry == 0
        || T::user_memory(start.entry as u64, 1, false).is_none()
        || start.stack_top == 0
        || start.stack_top & (core::mem::size_of::<usize>() - 1) != 0
        || !T::writable((start.stack_top - 1) as u64, 1)
        || !T::writable(start.thread_pointer as u64, core::mem::size_of::<usize>())
    {
        return error(ERROR_INVALID);
    }
    let Some(program) = T::current_process() else {
        return error(ERROR_INVALID);
    };
    if locked_ending::<T>(program) {
        return error(ERROR_INVALID);
    }

    // Reuse an ended record before growing the table. Its old stack is no longer
    // in use because the calling thread is different.
    if let Some(old) = runtime::locked::<T, _>(|table| table.reusable_thread()) {
        T::release_thread(old);
        runtime::locked::<T, _>(|table| table.remove_thread(old));
    }
    if runtime::make_place::<T>().is_err() {
        return error(ERROR_NO_MEMORY);
    }
    let (thread, id) = runtime::locked::<T, _>(|table| table.add_thread(program));
    let memory = runtime::locked::<T, _>(|table| *table.get(program));
    if !T::start_additional_thread(thread, id, &memory, start) {
        runtime::locked::<T, _>(|table| table.remove_thread(thread));
        return error(ERROR_NO_MEMORY);
    }
    u64::from(id)
}

fn locked_ending<T: Target>(program: usize) -> bool {
    runtime::locked::<T, _>(|table| table.get(program).ending.is_some())
}

/// Ends only the calling thread. If it was the last one, ends the program too.
pub fn exit<T: Target>(address: u64) -> ! {
    let _ = T::interrupt_save();
    T::hold();
    let Some(program) = T::current_process() else {
        T::clear_hold();
        T::exit_thread()
    };
    let current = T::current_thread_process();
    let last = runtime::locked::<T, _>(|table| {
        !table.has_running_thread(program, |thread| {
            thread != current && T::process_state(thread) != State::Exited
        })
    });
    T::clear_hold();

    // A joiner may unmap this thread's user stack as soon as it is woken. Stop
    // scheduling it first, but keep running on its kernel stack until the write.
    T::stop_thread(current);
    runtime::locked::<T, _>(|table| {
        if table.is_thread(current) {
            unsafe { (*table.record(current)).state = State::Exited };
        }
        table.clear_futex(current);
    });
    if address != 0 && T::writable(address, 4) && T::copy_to_user(address, &[0; 4]) {
        runtime::locked::<T, _>(|table| {
            table.wake_futex(program, address, |thread| T::wake(thread));
        });
        T::notify(EVENT_OTHER);
    }
    if last {
        runtime::exit::<T>(0)
    }
    T::exit_thread()
}

/// Sleeps until `address` changes, a wake arrives, or the deadline expires.
pub fn futex_wait<T: Target>(address: u64, expected: u32, ticks: u32) -> u64 {
    if T::current_process().is_none() {
        return error(ERROR_INVALID);
    }
    let current = T::current_thread_process();
    let deadline = (ticks != 0).then(|| T::now().saturating_add(u64::from(ticks)));
    let saved = T::interrupt_save();
    loop {
        T::hold();
        let value = user_u32::<T>(address);
        T::clear_hold();
        let Some(value) = value else {
            T::interrupt_restore(saved);
            return error(ERROR_INVALID);
        };
        if value != expected {
            T::interrupt_restore(saved);
            return 1;
        }
        if deadline.is_some_and(|end| T::now() >= end) {
            runtime::locked::<T, _>(|table| table.clear_futex(current));
            T::interrupt_restore(saved);
            return 2;
        }
        runtime::locked::<T, _>(|table| table.set_futex(current, address));
        let remaining = deadline.map_or(u32::MAX, |end| {
            end.saturating_sub(T::now()).min(u64::from(u32::MAX)) as u32
        });
        let happened = T::wait_event_kind(remaining, EVENT_OTHER);
        let waiting = runtime::locked::<T, _>(|table| table.futex_waiting(current, address));
        if !waiting {
            T::interrupt_restore(saved);
            return 0;
        }
        if deadline.is_some_and(|end| T::now() >= end) || deadline.is_some() && !happened {
            runtime::locked::<T, _>(|table| table.clear_futex(current));
            T::interrupt_restore(saved);
            return 2;
        }
        // Another EVENT_OTHER can wake us. Keep the registration and try again.
    }
}

/// Wakes up to `count` waiters of this program and address.
pub fn futex_wake<T: Target>(address: u64, count: u32) -> u64 {
    if T::user_memory(address, 4, false).is_none() {
        return error(ERROR_INVALID);
    }
    let Some(program) = T::current_process() else {
        return error(ERROR_INVALID);
    };
    let woken = runtime::locked::<T, _>(|table| {
        let mut woken = 0;
        // The table method visits all waiters; stop after the requested count by
        // temporarily using a closure that only wakes the first ones is not
        // possible without a second pass, so use the same bounded scan here.
        for index in 0..table.len() {
            if woken == count {
                break;
            }
            if table.get(index).id != 0
                && table.program_index(index) == program
                && table.futex_waiting(index, address)
            {
                table.clear_futex(index);
                T::wake(crate::sched::FIRST_PROCESS_THREAD + index);
                woken += 1;
            }
        }
        woken
    });
    if woken != 0 {
        T::notify(EVENT_OTHER);
    }
    u64::from(woken)
}

pub fn number<T: Target>() -> u64 {
    u64::from(T::current_thread_number())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::runtime::tests::{
        reset_processes, set_running, wake_futex_on_wait, Machine,
    };

    fn running(memory: &[u8]) -> usize {
        reset_processes();
        let id = crate::runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let index = runtime::locked::<Machine, _>(|table| table.find(id).unwrap());
        set_running(Some(index), memory);
        index
    }

    #[test]
    fn futex_zero_is_a_real_address() {
        running(&[7, 0, 0, 0]);
        wake_futex_on_wait(0);
        assert_eq!(futex_wait::<Machine>(0, 7, 1), 0);
    }

    #[test]
    fn futex_distinguishes_a_wake_a_change_and_a_timeout() {
        let index = running(&[0, 0, 0, 0, 7, 0, 0, 0]);
        wake_futex_on_wait(4);
        assert_eq!(futex_wait::<Machine>(4, 7, 1), 0);

        set_running(Some(index), &[0, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!(futex_wait::<Machine>(4, 7, 1), 1);

        set_running(Some(index), &[0, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(futex_wait::<Machine>(4, 7, 1), 2);
        assert_eq!(futex_wait::<Machine>(100, 7, 1), u64::MAX);
    }
}
