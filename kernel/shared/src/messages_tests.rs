#![cfg(test)]

extern crate std;

use super::*;
use crate::runtime::tests::{
    fail_map, kill_on_pause, message_blocks, reset_messages, set_available, set_current_id,
    set_running, set_ticks, user_memory, with_messages, Machine,
};
use std::vec;
use std::vec::Vec;

fn memory<T>(value: &T, input: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 8192];
    unsafe {
        core::ptr::copy_nonoverlapping(
            (value as *const T).cast::<u8>(),
            bytes.as_mut_ptr(),
            size_of::<T>(),
        );
    }
    bytes[1024..1024 + input.len()].copy_from_slice(input);
    bytes
}

fn invoke(id: u32, function: fn(u64) -> i64, address: u64, bytes: &[u8]) -> i64 {
    set_running(None, bytes);
    set_current_id(id);
    function(address)
}

fn register(id: u32, text: &str) {
    let mut name = [0; 32];
    name[..text.len()].copy_from_slice(text.as_bytes());
    let bytes = memory(&name, &[]);
    assert_eq!(
        invoke(
            id,
            |address| crate::messages::register::<Machine>(address),
            0,
            &bytes
        ),
        0
    );
}

fn process() -> u32 {
    crate::runtime::start::<Machine>("/bin/good", &[]).unwrap()
}

fn register_module(id: u32, text: &str) {
    let mut name = [0; 32];
    name[..text.len()].copy_from_slice(text.as_bytes());
    let bytes = memory(&name, &[]);
    set_running(None, &bytes);
    set_current_id(id);
    assert_eq!(module_register_name::<Machine>(name, 0), 0);
    assert_eq!(module_ready::<Machine>(name, id, 0), 0);
}

fn call(name: &str) -> Call {
    Call {
        name: {
            let mut n = [0; 32];
            n[..name.len()].copy_from_slice(name.as_bytes());
            n
        },
        input: 1024,
        output: 2048,
        capacity: 4096,
        length: 0,
        timeout: u64::MAX,
        info: 3072,
        share: 0,
        share_write: 0,
    }
}

fn enqueue(id: u32, service: &str, input: &[u8]) -> u64 {
    let mut call = call(service);
    call.length = input.len() as u64;
    let bytes = memory(&call, input);
    set_running(None, &bytes);
    set_current_id(id);
    with_messages(|messages| {
        let service = messages.service(b"echo", None).unwrap();
        messages.enqueue::<Machine>(&call, id, service).unwrap()
    })
}

fn receive_named(id: u32, service: &str) -> i64 {
    let call = Receive {
        name: {
            let mut n = [0; 32];
            n[..service.len()].copy_from_slice(service.as_bytes());
            n
        },
        output: 2048,
        capacity: 4096,
        timeout: 0,
        info: 3072,
    };
    let bytes = memory(&call, &[]);
    invoke(id, |address| receive_service::<Machine>(address), 0, &bytes)
}

fn receive(id: u32) -> i64 {
    receive_named(id, "echo")
}

fn reply_named(id: u32, service: &str, number: u64, answer: &[u8]) -> i64 {
    let call = Reply {
        name: {
            let mut n = [0; 32];
            n[..service.len()].copy_from_slice(service.as_bytes());
            n
        },
        request: number,
        input: 1024,
        length: answer.len() as u64,
        share: 0,
        share_write: 0,
    };
    let bytes = memory(&call, answer);
    invoke(id, |address| reply_service::<Machine>(address), 0, &bytes)
}

fn reply(id: u32, number: u64, answer: &[u8]) -> i64 {
    reply_named(id, "echo", number, answer)
}

fn collect(id: u32, number: u64) -> i64 {
    set_running(None, &vec![0; 8192]);
    set_current_id(id);
    with_messages(|messages| {
        let request = messages.caller_request::<Machine>(id, number).unwrap();
        messages
            .collect::<Machine>(request)
            .map_or_else(|error| error as i64, |length| length)
    })
}

fn release(id: u32) {
    release_process::<Machine>(id);
}

#[test]
fn names_replies_and_memory_are_checked() {
    reset_messages();
    let server = process();
    let caller = process();
    register(server, "echo");
    let mut bad = [0; 32];
    bad[0] = b'A';
    assert_eq!(
        invoke(
            server,
            |address| crate::messages::register::<Machine>(address),
            0,
            &memory(&bad, &[])
        ),
        Error::InvalidArgument as i64
    );
    assert_eq!(
        invoke(
            server,
            |address| crate::messages::register::<Machine>(address),
            0,
            &memory(
                &{
                    let mut n = [0; 32];
                    n[..4].copy_from_slice(b"echo");
                    n
                },
                &[]
            )
        ),
        Error::NameTaken as i64
    );
    let number = enqueue(caller, "echo", b"abc");
    assert_eq!(receive(server), number as i64);
    assert_eq!(&user_memory()[2048..2051], b"abc");
    assert_eq!(reply(caller, number, b"no"), Error::NoService as i64);
    assert_eq!(reply(server, number, b"yes"), 0);
    assert_eq!(
        reply(server, number, b"again"),
        Error::InvalidArgument as i64
    );
    assert_eq!(collect(caller, number), 3);
    assert_eq!(&user_memory()[2048..2051], b"yes");
    release(server);
    release(caller);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn audio_service_cannot_be_registered_by_ordinary_program() {
    reset_messages();
    let pid = process();
    let mut name = [0; 32];
    name[..13].copy_from_slice(b"audio-service");
    let bytes = memory(&name, &[]);
    set_running(None, &bytes);
    set_current_id(pid);
    assert_eq!(
        crate::messages::register::<Machine>(0),
        Error::InvalidArgument as i64
    );
    release(pid);
}

#[test]
fn audio_service_rejects_user_calls() {
    reset_messages();
    let caller = process();
    let mut call = call("audio-service");
    call.timeout = 0;
    let bytes = memory(&call, &[]);
    assert_eq!(
        invoke(
            caller,
            |address| crate::messages::call_service::<Machine>(address),
            0,
            &bytes
        ),
        Error::InvalidArgument as i64
    );
    release(caller);
}

#[test]
fn kernel_async_reply_frees_the_request() {
    reset_messages();
    let server = process();
    let caller = process();
    register_module(server, "audio-service");
    let before = message_blocks();
    assert_eq!(
        enqueue_async::<Machine>("audio-service", caller, b"close"),
        Ok(())
    );
    set_ticks(10_000);
    let number = receive_named(server, "audio-service");
    assert!(number > 0);
    assert_eq!(&user_memory()[2048..2053], b"close");
    assert_eq!(reply_named(server, "audio-service", number as u64, b"ok"), 0);
    assert_eq!(message_blocks(), before);
    release(server);
    release(caller);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn kernel_async_service_exit_frees_requests() {
    reset_messages();
    let server = process();
    let caller = process();
    register_module(server, "audio-service");
    let before = message_blocks();
    assert_eq!(
        enqueue_async::<Machine>("audio-service", caller, b"close"),
        Ok(())
    );
    release(server);
    assert!(message_blocks() < before);
    release(caller);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn either_side_can_end_without_leaking_requests() {
    for service_first in [false, true] {
        reset_messages();
        let server = process();
        let first = process();
        let second = process();
        register(server, "echo");
        let a = enqueue(first, "echo", b"one");
        let b = enqueue(second, "echo", b"two");
        assert_eq!(receive(server), a as i64);
        if service_first {
            release(server);
            assert_eq!(collect(first, a), Error::Ended as i64);
            assert_eq!(collect(second, b), Error::Ended as i64);
        } else {
            release(first);
            assert_eq!(reply(server, a, b"late"), Error::Ended as i64);
            release(server);
            assert_eq!(collect(second, b), Error::Ended as i64);
        }
        release(first);
        release(second);
        assert_eq!(message_blocks(), 1);
    }
}

#[test]
fn timeout_late_reply_and_numbers_are_not_reused() {
    reset_messages();
    set_ticks(0);
    let server = process();
    let caller = process();
    register(server, "echo");
    let number = enqueue(caller, "echo", b"x");
    with_messages(|messages| unsafe {
        (*messages.caller_request::<Machine>(caller, number).unwrap()).deadline = 1;
    });
    assert_eq!(receive(server), number as i64);
    set_ticks(1);
    assert_eq!(reply(server, number, b"late"), Error::Timeout as i64);
    assert_eq!(collect(caller, number), Error::Timeout as i64);
    let next = enqueue(caller, "echo", b"y");
    assert!(next > number);
    release(server);
    release(caller);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn one_caller_cannot_fill_a_service() {
    reset_messages();
    let server = process();
    let caller = process();
    register(server, "echo");
    for _ in 0..MAX_PENDING {
        enqueue(caller, "echo", b"x");
    }
    let mut call = call("echo");
    call.length = 1;
    let bytes = memory(&call, b"x");
    set_running(None, &bytes);
    set_current_id(caller);
    let result = with_messages(|messages| {
        let service = messages.service(b"echo", None).unwrap();
        messages
            .enqueue::<Machine>(&call, caller, service)
            .unwrap_err()
    });
    assert_eq!(result, Error::Busy);
    release(server);
    release(caller);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn shared_pages_survive_creator_and_refuse_foreign_handles() {
    reset_messages();
    let creator = process();
    let recipient = process();
    set_running(None, &vec![0; 8192]);
    set_current_id(creator);
    assert_eq!(share_create::<Machine>(8192, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    let handle = info.handle;
    let passed = with_messages(|messages| {
        messages
            .pass_share::<Machine>(creator, handle, recipient, true)
            .unwrap()
    });
    let recipient_handle = unsafe { (*passed).number };
    Messages::link_handle::<Machine>(passed);
    set_current_id(recipient);
    assert_eq!(share_map::<Machine>(handle), Error::InvalidHandle as i64);
    release(creator);
    assert!(message_blocks() >= 3);
    set_current_id(recipient);
    assert_eq!(share_unmap::<Machine>(recipient_handle), 0);
    release(recipient);
    assert_eq!(message_blocks(), 1);
}

#[test]
fn shared_creation_failures_and_exit_during_a_step_leave_no_blocks() {
    for mode in 0..3 {
        reset_messages();
        let creator = process();
        set_running(None, &vec![0; 8192]);
        set_current_id(creator);
        let before = message_blocks();
        match mode {
            0 => set_available(3),
            1 => fail_map(true),
            _ => kill_on_pause(true),
        }
        assert!(share_create::<Machine>(8192, 3072) < 0);
        set_available(usize::MAX);
        fail_map(false);
        kill_on_pause(false);
        assert_eq!(message_blocks(), before);
        release(creator);
        assert_eq!(message_blocks(), before);
    }
}

#[test]
fn busy_create_can_be_unmapped_without_leaking_blocks() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let first = 0x1000_0000;
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, first, PAGE_SIZE as usize)
    }));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    crate::runtime::tests::fail_map_at(Some(first + PAGE_SIZE as u64));
    assert_eq!(
        share_create::<Machine>(2 * PAGE_SIZE as u64, 3072),
        Error::Busy as i64
    );
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    crate::runtime::tests::fail_map_at(None);
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, first, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    assert_eq!(share_unmap::<Machine>(info.handle), 0);
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn busy_failed_creation_is_discarded_after_the_buffer_is_released() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let first = 0x1000_0000;
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, first, PAGE_SIZE as usize)
    }));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    crate::runtime::tests::fail_map_at(Some(first + PAGE_SIZE as u64));
    assert_eq!(
        share_create::<Machine>(2 * PAGE_SIZE as u64, 3072),
        Error::Busy as i64
    );
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    crate::runtime::tests::fail_map_at(None);
    assert_eq!(
        share_discard::<Machine>(info.handle),
        Error::Busy as i64
    );
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, first, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    retry_discards::<Machine>();
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn busy_unmap_can_be_retried_without_losing_the_handle() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, info.address, PAGE_SIZE as usize)
    }));
    assert_eq!(
        share_unmap::<Machine>(info.handle),
        Error::Busy as i64
    );
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, info.address, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    assert_eq!(share_unmap::<Machine>(info.handle), 0);
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn busy_discard_is_retried_after_the_buffer_is_released() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, info.address, PAGE_SIZE as usize)
    }));
    assert_eq!(
        share_discard::<Machine>(info.handle),
        Error::Busy as i64
    );
    assert!(message_blocks() > before);
    assert_eq!(
        crate::syscall::dispatch::<Machine>(crate::syscall::SYS_YIELD, 0, 0, 0),
        0
    );
    assert!(message_blocks() > before);
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, info.address, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    let invalid = Share {
        handle: u64::MAX,
    };
    let bytes = memory(&invalid, &[]);
    set_running(Some(program), &bytes);
    set_current_id(creator);
    assert_eq!(
        crate::syscall::dispatch::<Machine>(crate::syscall::SYS_SHARE_UNMAP, 1024, 0, 0)
            as i64,
        Error::InvalidHandle as i64
    );
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn process_exit_removes_a_deferred_handle() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, info.address, PAGE_SIZE as usize)
    }));
    assert_eq!(
        share_discard::<Machine>(info.handle),
        Error::Busy as i64
    );
    release(creator);
    retry_discards::<Machine>();
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, info.address, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    assert_eq!(message_blocks(), before);
}

#[test]
fn process_exit_removes_all_busy_handles_after_round_robin_retries() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let owner = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(owner).unwrap());
    let (first_thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let (second_thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let (third_thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(owner);
    let before = message_blocks();
    let threads = [first_thread, second_thread, third_thread];
    let mut infos = Vec::new();
    let mut base = 0;

    for index in 0..3 {
        assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
        let bytes = user_memory();
        let mut info: SharedInfo =
            unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
        if index == 0 {
            base = info.address;
        }
        info.address = base + index as u64 * PAGE_SIZE as u64;
        with_messages(|messages| {
            let handle = messages.handle::<Machine>(owner, info.handle).unwrap();
            unsafe { (*handle).address = info.address };
        });
        assert!(crate::runtime::locked::<Machine, _>(|table| {
            table.register_user_range(threads[index], info.address, PAGE_SIZE as usize)
        }));
        infos.push(info);
    }

    // Push the queue into a non-trivial order while every handle is Busy.
    for index in [1, 2, 0] {
        assert_eq!(
            share_discard::<Machine>(infos[index].handle),
            Error::Busy as i64
        );
    }
    let deferred_order = || {
        with_messages(|messages| {
            let mut order = Vec::new();
            let mut handle = messages.discards;
            while !handle.is_null() {
                order.push(unsafe { (*handle).number });
                handle = unsafe { (*handle).discard_next };
            }
            order
        })
    };
    let mut expected = vec![infos[0].handle, infos[2].handle, infos[1].handle];
    assert_eq!(deferred_order(), expected);
    let with_all_busy = message_blocks();
    assert!(with_all_busy > before);

    // Every retry selects the next handle, even though none can make progress.
    for _ in 0..3 {
        let selected = expected.remove(0);
        retry_discards::<Machine>();
        expected.push(selected);
        assert_eq!(deferred_order(), expected);
    }
    assert_eq!(message_blocks(), with_all_busy);

    release(owner);
    with_messages(|messages| {
        assert!(messages.discards.is_null());
        for info in &infos {
            assert!(messages.handle::<Machine>(owner, info.handle).is_none());
        }
    });
    retry_discards::<Machine>();
    crate::runtime::locked::<Machine, _>(|table| {
        for (index, thread) in threads.into_iter().enumerate() {
            table.unregister_user_range(thread, infos[index].address, PAGE_SIZE as usize);
            table.remove_thread(thread);
        }
    });
    assert_eq!(message_blocks(), before);
    release(owner);
    assert_eq!(message_blocks(), before);
}

#[test]
fn busy_discard_retries_later_handles() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (first_thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let (second_thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();

    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let first: SharedInfo =
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let second: SharedInfo =
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    let second_address = first.address + PAGE_SIZE as u64;
    with_messages(|messages| {
        let handle = messages.handle::<Machine>(creator, second.handle).unwrap();
        unsafe { (*handle).address = second_address };
    });
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(first_thread, first.address, PAGE_SIZE as usize)
            && table.register_user_range(second_thread, second_address, PAGE_SIZE as usize)
    }));

    // Queue the permanently busy first handle ahead of the second handle.
    assert_eq!(
        share_discard::<Machine>(second.handle),
        Error::Busy as i64
    );
    assert_eq!(
        share_discard::<Machine>(first.handle),
        Error::Busy as i64
    );
    let with_both = message_blocks();
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(second_thread, second_address, PAGE_SIZE as usize);
        table.remove_thread(second_thread);
    });

    retry_discards::<Machine>();
    assert_eq!(message_blocks(), with_both);
    retry_discards::<Machine>();
    assert!(message_blocks() < with_both);
    with_messages(|messages| {
        assert!(messages.handle::<Machine>(creator, first.handle).is_some());
        assert!(messages.handle::<Machine>(creator, second.handle).is_none());
    });

    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(first_thread, first.address, PAGE_SIZE as usize);
        table.remove_thread(first_thread);
    });
    retry_discards::<Machine>();
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn explicit_unmap_cancels_deferred_cleanup() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(creator).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(share_create::<Machine>(PAGE_SIZE as u64, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, info.address, PAGE_SIZE as usize)
    }));
    assert_eq!(
        share_discard::<Machine>(info.handle),
        Error::Busy as i64
    );
    assert_eq!(
        share_unmap::<Machine>(info.handle),
        Error::Busy as i64
    );
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, info.address, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    retry_discards::<Machine>();
    assert!(message_blocks() > before);
    assert_eq!(share_unmap::<Machine>(info.handle), 0);
    assert_eq!(message_blocks(), before);
    release(creator);
    assert_eq!(message_blocks(), before);
}

#[test]
fn failed_map_busy_can_be_finished_by_unmap() {
    crate::runtime::tests::reset_processes();
    set_running(None, &[]);
    let creator = process();
    let recipient = process();
    set_running(None, &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(
        share_create::<Machine>(2 * PAGE_SIZE as u64, 3072),
        0
    );
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    let passed = with_messages(|messages| {
        messages
            .pass_share::<Machine>(creator, info.handle, recipient, true)
            .unwrap()
    });
    let handle = unsafe { (*passed).number };
    Messages::link_handle::<Machine>(passed);
    let program = crate::runtime::locked::<Machine, _>(|table| table.find(recipient).unwrap());
    let (thread, _) =
        crate::runtime::locked::<Machine, _>(|table| table.add_thread(program));
    let address = 0x1000_0000;
    assert!(crate::runtime::locked::<Machine, _>(|table| {
        table.register_user_range(thread, address, PAGE_SIZE as usize)
    }));
    set_running(Some(program), &vec![0; 8192]);
    set_current_id(recipient);
    crate::runtime::tests::fail_map_at(Some(address + PAGE_SIZE as u64));
    assert_eq!(share_map::<Machine>(handle), Error::Busy as i64);
    let before_cleanup = message_blocks();
    crate::runtime::tests::fail_map_at(None);
    crate::runtime::locked::<Machine, _>(|table| {
        table.unregister_user_range(thread, address, PAGE_SIZE as usize);
        table.remove_thread(thread);
    });
    assert_eq!(share_unmap::<Machine>(handle), 0);
    assert_eq!(message_blocks() + 1, before_cleanup);
    release(creator);
    release(recipient);
    assert_eq!(message_blocks(), before);
}

#[test]
fn mapping_failure_at_a_metadata_boundary_leaves_no_blocks() {
    for metadata_pages in 1..=2 {
        reset_messages();
        let creator = process();
        set_running(None, &vec![0; 8192]);
        set_current_id(creator);
        let before = message_blocks();
        let pages = LIST_CAP * metadata_pages + 1;
        let available = 3 + pages + metadata_pages;
        set_available(available);
        crate::runtime::tests::fail_map_at(Some(
            0x1000_0000 + (pages - 1) as u64 * PAGE_SIZE as u64,
        ));
        assert!(share_create::<Machine>((pages * PAGE_SIZE as usize) as u64, 3072) < 0);
        set_available(usize::MAX);
        crate::runtime::tests::fail_map_at(None);
        assert_eq!(message_blocks(), before);
        release(creator);
        assert_eq!(message_blocks(), before);
    }
}

#[test]
fn mapping_failure_rolls_back_and_unmap_releases_the_handle() {
    reset_messages();
    let creator = process();
    let recipient = process();
    set_running(None, &vec![0; 8192]);
    set_current_id(creator);
    let before = message_blocks();
    assert_eq!(share_create::<Machine>(4096, 3072), 0);
    let bytes = user_memory();
    let info: SharedInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(3072).cast()) };
    let passed = with_messages(|messages| {
        messages
            .pass_share::<Machine>(creator, info.handle, recipient, true)
            .unwrap()
    });
    let handle = unsafe { (*passed).number };
    Messages::link_handle::<Machine>(passed);
    set_current_id(recipient);
    fail_map(true);
    assert_eq!(share_map::<Machine>(handle), Error::NoMemory as i64);
    fail_map(false);
    assert_eq!(share_unmap::<Machine>(handle), 0);
    release(creator);
    release(recipient);
    assert_eq!(message_blocks(), before);
}

#[test]
fn many_callers_follow_a_simple_model_for_a_thousand_steps() {
    reset_messages();
    set_ticks(0);
    let server = process();
    let callers: Vec<u32> = (0..8).map(|_| process()).collect();
    let before = message_blocks();
    register(server, "echo");
    let mut model: Vec<(u64, u32, u8)> = Vec::new();
    let mut random = 0x4d59_4e44_5f52_4e44u64;
    let mut next = || {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        (random >> 32) as usize
    };
    for _ in 0..1000 {
        match next() % 4 {
            0 => {
                let caller = callers[next() % callers.len()];
                let pending = model
                    .iter()
                    .filter(|(_, id, state)| *id == caller && *state != 2)
                    .count();
                if pending < MAX_PENDING {
                    let number = enqueue(caller, "echo", b"x");
                    model.push((number, caller, 0));
                }
            }
            1 => {
                let result = receive(server);
                if result >= 0 {
                    let number = result as u64;
                    let request = model
                        .iter_mut()
                        .find(|(id, _, state)| *id == number && *state == 0)
                        .unwrap();
                    request.2 = 1;
                } else {
                    assert_eq!(result, Error::Timeout as i64);
                }
            }
            2 => {
                let choices: Vec<usize> = model
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, _, state))| (*state == 1).then_some(index))
                    .collect();
                if let Some(index) = choices.get(next() % choices.len().max(1)).copied() {
                    let (number, _, _) = model[index];
                    assert_eq!(reply(server, number, b"ok"), 0);
                    model[index].2 = 2;
                }
            }
            _ => {
                let choices: Vec<usize> = model
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, _, state))| (*state == 2).then_some(index))
                    .collect();
                if let Some(index) = choices.get(next() % choices.len().max(1)).copied() {
                    let (number, caller, _) = model[index];
                    assert!(collect(caller, number) >= 0);
                    model.remove(index);
                }
            }
        }
    }
    release(server);
    for caller in callers {
        release(caller);
    }
    assert_eq!(message_blocks(), before);
}
