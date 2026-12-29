use super::range::stack_page_allowed;
use super::{range, Pc};
use mantos_core::extra_memory::Stack;
use mantos_core::program_memory;

pub use range::STACK_END as USER_STACK_TOP;

pub fn grow_stack(address: u64) -> bool {
    program_memory::grow_stack::<Pc>(address) != Stack::Refused
}

fn registered_stack_page(address: u64) -> bool {
    let (bottom, top) = program_memory::thread_stack_bounds::<Pc>();
    bottom != 0
        && top != 0
        && address >= bottom + 2 * mantos_core::pages::PAGE_SIZE
        && address < top
}

pub fn valid_user_range_write(address: u64, length: usize, write: bool) -> bool {
    crate::arch::x86_64::user::is_active()
        && range::mapped_range(address, length, |page| {
            if stack_page_allowed(page) || registered_stack_page(page) {
                grow_stack(page);
            }
            super::anonymous::physical_address(current_cr3(), page, write).is_some()
        })
}

pub fn copy_to_user(address: u64, input: &[u8]) -> bool {
    if input.is_empty() {
        return true;
    }
    crate::sched::hold();
    let result = (|| {
        if !valid_user_range_write(address, input.len(), true) {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(input.as_ptr(), address as *mut u8, input.len());
        }
        true
    })();
    crate::sched::release();
    result
}

pub(super) fn current_cr3() -> u64 {
    let value: u64;
    unsafe {
        core::arch::asm!("mov rax, cr3", out("rax") value, options(nomem, nostack));
    }
    value
}
