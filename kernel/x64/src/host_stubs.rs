#[no_mangle]
extern "C" fn switch_context(_old_rsp: *mut u64, _new_rsp: u64) {
    panic!("context switching is unavailable in host tests");
}

#[no_mangle]
extern "C" fn start_thread(_new_rsp: u64) -> ! {
    panic!("thread startup is unavailable in host tests");
}

#[no_mangle]
extern "C" fn thread_trampoline() {}

#[no_mangle]
extern "C" fn user_mode_trampoline() {}

#[no_mangle]
extern "C" fn irq0_stub() {}

#[no_mangle]
extern "C" fn irq1_stub() {}

#[no_mangle]
extern "C" fn irq12_stub() {}

#[no_mangle]
extern "C" fn spurious_master_stub() {}

#[no_mangle]
extern "C" fn spurious_slave_stub() {}

#[no_mangle]
#[allow(non_upper_case_globals)]
static exception_stubs: [u64; 32] = [0; 32];

#[no_mangle]
extern "C" fn syscall_stub() {}
