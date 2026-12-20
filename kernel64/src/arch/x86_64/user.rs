use core::arch::asm;
use core::mem::size_of;

#[repr(C, packed)]
pub struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist1: u64,
    ist2: u64,
    ist3: u64,
    ist4: u64,
    ist5: u64,
    ist6: u64,
    ist7: u64,
    reserved2: u64,
    reserved3: u16,
    io_map_base: u16,
}

impl Tss {
    const fn empty() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist1: 0,
            ist2: 0,
            ist3: 0,
            ist4: 0,
            ist5: 0,
            ist6: 0,
            ist7: 0,
            reserved2: 0,
            reserved3: 0,
            io_map_base: 104,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GdtEntry {
    limit_low: u16,
    base_low: u16,
    base_middle: u8,
    access: u8,
    granularity: u8,
    base_high: u8,
}

impl GdtEntry {
    const fn empty() -> Self {
        Self {
            limit_low: 0,
            base_low: 0,
            base_middle: 0,
            access: 0,
            granularity: 0,
            base_high: 0,
        }
    }

    const fn new(access: u8, granularity: u8) -> Self {
        Self {
            limit_low: 0,
            base_low: 0,
            base_middle: 0,
            access,
            granularity,
            base_high: 0,
        }
    }
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct TssDescriptor {
    limit_low: u16,
    base_low: u16,
    base_middle: u8,
    access: u8,
    granularity: u8,
    base_high: u8,
    base_upper: u32,
    reserved: u32,
}

impl TssDescriptor {
    const fn empty() -> Self {
        Self {
            limit_low: 0,
            base_low: 0,
            base_middle: 0,
            access: 0,
            granularity: 0,
            base_high: 0,
            base_upper: 0,
            reserved: 0,
        }
    }

    fn new(base: u64) -> Self {
        Self {
            limit_low: (size_of::<Tss>() - 1) as u16,
            base_low: (base & 0xffff) as u16,
            base_middle: ((base >> 16) & 0xff) as u8,
            access: 0x89,
            granularity: 0,
            base_high: ((base >> 24) & 0xff) as u8,
            base_upper: (base >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, packed)]
struct Gdt64 {
    entries: [GdtEntry; 5],
    tss: TssDescriptor,
}

impl Gdt64 {
    const fn empty() -> Self {
        Self {
            entries: [GdtEntry::empty(); 5],
            tss: TssDescriptor::empty(),
        }
    }

    fn new(tss_base: u64) -> Self {
        Self {
            entries: [
                GdtEntry::empty(),
                GdtEntry::new(0x9a, 0x20),
                GdtEntry::new(0x92, 0x00),
                GdtEntry::new(0xf2, 0x00),
                GdtEntry::new(0xfa, 0x20),
            ],
            tss: TssDescriptor::new(tss_base),
        }
    }
}

#[repr(C, packed)]
struct GdtPointer {
    limit: u16,
    base: u64,
}

static mut TSS: Tss = Tss::empty();
static mut GDT: Gdt64 = Gdt64::empty();

#[no_mangle]
pub static mut USER_ENTRY: u64 = 0;
#[no_mangle]
pub static mut USER_STACK_POINTER: u64 = 0;
static mut KERNEL_CONTEXT_RSP: u64 = 0;
static mut USER_TRAMPOLINE_STACK: [u8; 128] = [0; 128];

extern "C" {
    fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    fn start_thread(new_rsp: u64) -> !;
    fn user_mode_trampoline();
}

pub fn enter_user_mode(entry: u64, stack: u64) {
    unsafe {
        USER_ENTRY = entry;
        USER_STACK_POINTER = stack;
        let stack_start = core::ptr::addr_of_mut!(USER_TRAMPOLINE_STACK) as *mut u8 as u64;
        let entry_rsp = ((stack_start + 128) & !0xfu64) - 8;
        let return_slot = (entry_rsp - 8) as *mut u64;
        return_slot.write(user_mode_trampoline as *const () as usize as u64);
        switch_context(core::ptr::addr_of_mut!(KERNEL_CONTEXT_RSP), entry_rsp - 56);
    }
}

pub fn exit_user_mode() -> ! {
    unsafe {
        asm!("sti", options(nomem, nostack));
        start_thread(KERNEL_CONTEXT_RSP)
    }
}

pub fn init() {
    unsafe {
        core::ptr::addr_of_mut!(TSS.rsp0).write_unaligned(0x300000);
        core::ptr::addr_of_mut!(TSS.io_map_base).write_unaligned(size_of::<Tss>() as u16);
        GDT = Gdt64::new(core::ptr::addr_of!(TSS) as u64);
        let pointer = GdtPointer {
            limit: (size_of::<Gdt64>() - 1) as u16,
            base: core::ptr::addr_of!(GDT) as u64,
        };
        asm!("lgdt [{}]", in(reg) &pointer, options(readonly, nostack));
        asm!("ltr ax", in("ax") 0x28u16, options(nostack));
    }
}
