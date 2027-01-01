use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

extern "C" {
    fn float_yield_xmm0(value: f64) -> f64;
    fn float_set_fp_control(mxcsr: u32, fcw: u16);
    fn float_get_fp_control(mxcsr: *mut u32, fcw: *mut u16);
}

static READY: AtomicUsize = AtomicUsize::new(0);
static GO: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);

struct DirtyFpControl;

impl Drop for DirtyFpControl {
    fn drop(&mut self) {
        unsafe { float_set_fp_control(0x7f80, 0x007f) }
    }
}

#[inline(never)]
unsafe fn yield_xmm(value: f64) -> f64 {
    float_yield_xmm0(value)
}

fn check_fp_control(mxcsr: u32, fcw: u16) {
    unsafe { float_set_fp_control(mxcsr, fcw) };
    let result = std::panic::catch_unwind(|| {
        let _dirty = DirtyFpControl;
        panic!("expected unwind");
    });
    assert!(result.is_err());
    let (mut actual_mxcsr, mut actual_fcw) = (0, 0);
    unsafe { float_get_fp_control(&mut actual_mxcsr, &mut actual_fcw) };
    assert_eq!((actual_mxcsr, actual_fcw), (mxcsr, fcw));
}

fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let child = thread::spawn(|| {
        READY.store(1, Ordering::Release);
        while GO.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        let value = unsafe { yield_xmm(9.25) };
        assert!(value == 9.25);
        check_fp_control(0x5f80, 0x037f);
        DONE.store(1, Ordering::Release);
    });
    while READY.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    GO.store(1, Ordering::Release);
    let value = unsafe { yield_xmm(3.5) };
    assert!(value == 3.5);
    check_fp_control(0x3f80, 0x027f);
    while DONE.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    child.join().unwrap();
    println!("float thread ok");
}
