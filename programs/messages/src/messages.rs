use mantos_sdk as sdk;
use sdk::service::{CallResult, Error, Service, SharedMemory};

const TIMEOUT: u64 = 100;

fn serve(share: bool) -> u64 {
    let service = match Service::register(if share { "share" } else { "echo" }) {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut buffer = [0u8; 4096];
    loop {
        match service.receive(&mut buffer, u64::MAX) {
            Ok(mut request) => {
                let length = request.len().min(buffer.len());
                let shared = request.take_shared();
                if share {
                    let Some(mut shared) = shared else { continue };
                    if shared.map().is_err() {
                        continue;
                    }
                    let Some(bytes) = shared.as_mut_slice() else {
                        continue;
                    };
                    for byte in bytes {
                        *byte ^= 0xff;
                    }
                    let replied = request.reply_shared(&buffer[..length], &shared, true);
                    let _ = shared.close();
                    if replied.is_err() {
                        continue;
                    }
                } else if request.reply(&buffer[..length]).is_err() {
                    continue;
                }
            }
            Err(Error::Ended) => return 0,
            Err(_) => {
                sdk::wait_event(1);
            }
        }
    }
}

fn hold() -> u64 {
    let service = match Service::register("echo") {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut buffer = [0u8; 4096];
    loop {
        match service.receive(&mut buffer, u64::MAX) {
            Ok(_) => {
                let _ = sdk::wait_event(1);
            }
            Err(Error::Ended) => return 0,
            Err(_) => {
                let _ = sdk::wait_event(1);
            }
        }
    }
}

fn sleep(ticks: u64) {
    let start = sdk::ticks();
    while sdk::ticks().saturating_sub(start) < ticks {
        let _ = sdk::wait_event(1);
    }
}

fn start(arguments: &[&str]) -> Option<u32> {
    let id = sdk::run_with_args("/bin/messages", arguments);
    (id >= 0).then_some(id as u32)
}

/// Waits at most a second until a service has started. Any other result than
/// `NoService`, also a timeout, means that it is there.
fn wait_for(service: &str) {
    let mut answer = [0u8; 1];
    for _ in 0..100 {
        match sdk::service::call(service, &[], &mut answer, 1) {
            Err(Error::NoService) => sleep(1),
            _ => return,
        }
    }
}

fn stop(id: u32) {
    let _ = sdk::kill(id);
    let _ = sdk::wait(id);
}

fn shared_once() -> u64 {
    let Some(before) = quiet_memory() else {
        sdk::write_str("shared-once: memory did not become quiet\n");
        return 1;
    };
    let Some(service) = start(&["share-serve"]) else {
        return 1;
    };
    sleep(5);
    let mut shared = match SharedMemory::create(65536) {
        Ok(shared) => shared,
        Err(_) => return 1,
    };
    let Some(bytes) = shared.as_mut_slice() else {
        return 1;
    };
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = index as u8;
    }
    let mut answer = [0u8; 1];
    let result = match sdk::service::call_shared("share", &[0], &mut answer, TIMEOUT, &shared, true)
    {
        Ok(result) => result,
        Err(_) => return 1,
    };
    if shared.close().is_err() || !verify_result(result, 0) {
        return 1;
    }
    stop(service);
    let Some(after) = quiet_memory() else {
        sdk::write_str("shared-once: memory did not become quiet\n");
        return 1;
    };
    if before != after {
        sdk::write_str("shared-once: memory leaked\n");
        return 1;
    }
    0
}

fn quiet_memory() -> Option<u64> {
    let mut previous = sdk::system_info().memory_used_bytes;
    for _ in 0..20 {
        sleep(5);
        let current = sdk::system_info().memory_used_bytes;
        if current == previous {
            return Some(current);
        }
        previous = current;
    }
    None
}

/// Another program can start or end in the middle and change the memory in use. A leak
/// would show every time.
fn test() -> u64 {
    for _ in 0..3 {
        match test_round() {
            Some(true) => {
                sdk::write_str("messages-test ok\n");
                return 0;
            }
            Some(false) => {}
            None => return 1,
        }
    }
    sdk::write_str("messages-test: memory leaked\n");
    1
}

/// Whether the memory in use was the same afterwards, or `None` if something failed.
fn test_round() -> Option<bool> {
    let Some(before) = quiet_memory() else {
        sdk::write_str("messages-test: memory did not become quiet\n");
        return None;
    };
    let Some(service) = start(&["hold"]) else {
        return None;
    };
    sleep(5);
    let Some(caller) = start(&["call", "wait"]) else {
        stop(service);
        return None;
    };
    sleep(10);
    let _ = sdk::kill(service);
    let caller_status = sdk::wait(caller);
    let _ = sdk::wait(service);
    if caller_status != 1 {
        sdk::write_str("messages-test: service exit did not wake caller\n");
        return None;
    }

    let Some(service) = start(&["hold"]) else {
        return None;
    };
    sleep(5);
    let Some(caller) = start(&["call", "wait"]) else {
        stop(service);
        return None;
    };
    sleep(10);
    let killed = sdk::kill(caller);
    let caller_status = sdk::wait(caller);
    sleep(25);
    let service_alive = sdk::find_process(u64::from(service)).is_some_and(|process| {
        process.state != sdk::PROCESS_EXITED && process.state != sdk::PROCESS_EMPTY
    });
    stop(service);
    if killed != 0 || caller_status == 0 || !service_alive {
        sdk::write_str("messages-test: caller exit damaged service\n");
        return None;
    }
    if shared_once() != 0 {
        sdk::write_str("messages-test: shared round trip failed\n");
        return None;
    }
    let Some(after) = quiet_memory() else {
        sdk::write_str("messages-test: memory did not become quiet\n");
        return None;
    };
    let mut output = [0u8; 64];
    let length = number(&mut output, before);
    sdk::write_str("messages-test memory-before=");
    sdk::write_bytes(&output[..length]);
    let length = number(&mut output, after);
    sdk::write_str(" memory-after=");
    sdk::write_bytes(&output[..length]);
    sdk::write_str("\n");
    Some(before == after)
}

fn call(text: &[u8]) -> u64 {
    let mut answer = [0u8; 4096];
    match sdk::service::call("echo", text, &mut answer, u64::MAX) {
        Ok(result) => {
            sdk::write_bytes(&answer[..result.length.min(answer.len())]);
            sdk::write_str("\n");
            0
        }
        Err(_) => 1,
    }
}

fn module_call(text: &[u8]) -> u64 {
    let mut answer = [0u8; 64];
    match sdk::service::call("test-module", text, &mut answer, 1000) {
        Ok(result) => {
            sdk::write_bytes(&answer[..result.length.min(answer.len())]);
            sdk::write_str("\n");
            0
        }
        Err(_) => 1,
    }
}

fn number(output: &mut [u8], mut value: u64) -> usize {
    let mut digits = [0u8; 20];
    let mut count = 0;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for index in 0..count {
        output[index] = digits[count - index - 1];
    }
    count
}

fn print_time(label: &str, ticks: u64, iterations: u64) {
    let mut output = [0u8; 64];
    let length = number(
        &mut output,
        ticks.saturating_mul(10_000) / iterations.max(1),
    );
    sdk::write_str(label);
    sdk::write_bytes(&output[..length]);
    sdk::write_str(" us\n");
}

fn speed() -> u64 {
    let before = sdk::system_info().memory_used_bytes;
    let echo = sdk::run_with_args("/bin/messages", &["serve"]);
    let share = sdk::run_with_args("/bin/messages", &["share-serve"]);
    if echo < 0 || share < 0 {
        sdk::write_str("speed: service start failed\n");
        return 1;
    }
    wait_for("echo");
    wait_for("share");
    let small = [0u8; 1];
    let mut answer = [0u8; 4096];
    let start = sdk::ticks();
    let mut iterations = 0u64;
    // Enough for an average, and at most two seconds on a slow machine.
    while sdk::ticks().saturating_sub(start) < 20
        || iterations < 1000 && sdk::ticks().saturating_sub(start) < 200
    {
        if sdk::service::call("echo", &small, &mut answer, TIMEOUT).is_err() {
            return 1;
        }
        iterations += 1;
    }
    let small_ticks = sdk::ticks().saturating_sub(start);
    let start_4k = sdk::ticks();
    let mut block = [0u8; 4096];
    for (index, byte) in block.iter_mut().enumerate() {
        *byte = index as u8;
    }
    for _ in 0..100 {
        if sdk::service::call("echo", &block, &mut answer, TIMEOUT).is_err() {
            return 1;
        }
    }
    let large_ticks = sdk::ticks().saturating_sub(start_4k);
    let start_shared = sdk::ticks();
    for chunk in 0..16u8 {
        let mut shared = match SharedMemory::create(65536) {
            Ok(shared) => shared,
            Err(error) => {
                sdk::write_str("speed: shared create failed\n");
                let _ = error;
                return 1;
            }
        };
        let Some(bytes) = shared.as_mut_slice() else {
            sdk::write_str("speed: shared slice failed\n");
            return 1;
        };
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_add(chunk);
        }
        let result =
            match sdk::service::call_shared("share", &[chunk], &mut answer, TIMEOUT, &shared, true)
            {
                Ok(result) => result,
                Err(error) => {
                    sdk::write_str("speed: shared call failed\n");
                    let _ = error;
                    return 1;
                }
            };
        if shared.close().is_err() {
            sdk::write_str("speed: shared close failed\n");
            return 1;
        }
        if !verify_result(result, chunk) {
            sdk::write_str("speed: shared verification failed\n");
            return 1;
        }
    }
    let shared_ticks = sdk::ticks().saturating_sub(start_shared);
    let _ = sdk::kill(echo as u32);
    let _ = sdk::kill(share as u32);
    let _ = sdk::wait(echo as u32);
    let _ = sdk::wait(share as u32);
    let after = sdk::system_info().memory_used_bytes;
    print_time("small-average=", small_ticks, iterations);
    print_time("4k-average=", large_ticks, 100);
    print_time("64k-shared-average=", shared_ticks, 16);
    print_time("1m-shared-total=", shared_ticks, 1);
    let mut output = [0u8; 64];
    let length = number(&mut output, before);
    sdk::write_str("memory-before=");
    sdk::write_bytes(&output[..length]);
    let length = number(&mut output, after);
    sdk::write_str(" memory-after=");
    sdk::write_bytes(&output[..length]);
    sdk::write_str("\n");
    0
}

fn verify_result(result: CallResult, chunk: u8) -> bool {
    let Some(mut shared) = result.shared else {
        return false;
    };
    if shared.map().is_err() {
        return false;
    }
    let bytes = shared.as_slice();
    let valid = bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| *byte == (index as u8).wrapping_add(chunk) ^ 0xff);
    let _ = shared.close();
    valid
}

pub fn run(command: &[u8], text: &[u8]) -> u64 {
    match command {
        b"serve" => serve(false),
        b"hold" => hold(),
        b"share-serve" => serve(true),
        b"call" => call(text),
        b"module-call" => module_call(text),
        b"speed" => speed(),
        b"test" => test(),
        b"shared-once" => shared_once(),
        _ => 2,
    }
}
