use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

extern "C" {
    fn float_yield_xmm0(value: f64) -> f64;
}

static READY: AtomicUsize = AtomicUsize::new(0);
static GO: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);

#[inline(never)]
unsafe fn yield_xmm(value: f64) -> f64 {
    float_yield_xmm0(value)
}

fn main() {
    let child = thread::spawn(|| {
        READY.store(1, Ordering::Release);
        while GO.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        let value = unsafe { yield_xmm(9.25) };
        assert!(value == 9.25);
        DONE.store(1, Ordering::Release);
    });
    while READY.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    GO.store(1, Ordering::Release);
    let value = unsafe { yield_xmm(3.5) };
    assert!(value == 3.5);
    while DONE.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    child.join().unwrap();
    println!("float thread ok");
}
