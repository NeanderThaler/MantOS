# Named services and shared memory

Programs can offer named services to other programs. A service belongs to one process and ends when that process ends or its `Service` is dropped. The SDK in [`mantos_sdk::service`](../programs/sdk/src/service.rs) needs no `alloc` feature.

## Offering and calling a service

```rust
use mantos_sdk::service::{self, Service};

let service = Service::register("echo")?;
loop {
    let mut buffer = [0u8; 4096];
    let request = service.receive(&mut buffer, u64::MAX)?;
    request.reply(&buffer[..request.len()])?;
}

let mut answer = [0u8; 4096];
let result = service::call("echo", b"hello", &mut answer, 100)?;
// result.length bytes are in answer.
```

`receive` returns a request number, its length, and the caller PID. A service can receive several requests before replying and may reply out of order. `reply` accepts each request exactly once and only from its owner. `call` waits for the answer. The timeout is in 10 ms ticks: `0` looks once, and `u64::MAX` waits without a time limit. Ending either side wakes the other with `Ended`.

Names contain 1–31 bytes from `a-z`, `0-9`, and `-`. One owner owns each name. A caller may have at most 32 unanswered requests to one service; further calls return `Busy`. Request and shared-handle numbers are never reused. Requests and answers are at most 4096 bytes.

Errors are `InvalidArgument`, `NoService`, `NameTaken`, `Ended`, `Timeout`, `TooLong`, `Busy`, `InvalidHandle`, and `NoMemory`. An oversized answer writes nothing; `MessageInfo.length` contains the required length. A late reply to a timed-out or ended caller is refused.

## Shared pages

`SharedMemory::create(length)` allocates zeroed pages, up to 16 MiB, and maps them in the creator. `call_shared` and `reply_shared` pass one handle with read-only or read/write access. The receiver calls `map()` and uses `as_slice()` or `as_mut_slice()`. Handles are process-local: a number belonging to another process is refused. `SharedMemory` unmaps and releases its handle when dropped. Pages remain alive until the last binding is gone, including after the creator ends. The creator is charged for the pages in its process memory accounting.

Shared pages are user data, never executable. On the PC a distinct page-table flag keeps anonymous-page cleanup from freeing them. On the Raspberry Pi they are cached like all other memory; one way of its data cache is as large as a page, so a page at several addresses cannot show different contents.

Records and chained metadata pages come from the page allocator; there are no fixed service or request tables. Creation, mapping, and unmapping work in bounded steps. Interrupts may run between steps, and the kernel looks up the process handle again after each step, so process exit is safe. Payload copies are at most 4 KiB with interrupts disabled.

If another thread has a registered buffer in a shared range, unmapping returns `Busy` and keeps the handle and its progress. `SharedMemory::close(&mut self)` therefore leaves the handle and address intact on error; call it again after the other thread finishes. A successful close clears both. Drop and failed creation make one cleanup attempt rather than spinning: a busy handle stays on a kernel deferred-cleanup list and is retried at later syscall boundaries, with process exit as the final fallback. Explicit unmap cancels deferred cleanup and remains retryable. While creation, mapping, or unmapping is in progress, new user-buffer registrations overlapping that range are refused, so cleanup does not wait for a new buffer to appear.

The program [messages](programs/messages.md) offers `messages serve`, `messages call TEXT`, and `messages speed`. The speed command measures a small request, a 4 KiB request, and 1 MiB moved through shared memory in 64 KiB requests. `messages test` checks both crash orders, a shared round trip, and memory balance.

Measured in QEMU and on the board with 10 ms clock ticks (small and 4 KiB values are averages; shared values are per 64 KiB chunk and total per MiB):

| Target | Small request | 4 KiB request | 64 KiB shared | 1 MiB shared total |
| --- | ---: | ---: | ---: | ---: |
| PC | 200 µs | 200 µs | 1,875 µs | 30,000 µs |
| Emulated Pi | 23,240 µs | 22,100 µs | 936,250 µs | 14,980,000 µs |
| Raspberry Pi 1 B+ | 800 µs | 800 µs | 6,250 µs | 100,000 µs |

The first two rows are emulated and say nothing about real machines.
