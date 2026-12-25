use core::arch::asm;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, Ordering};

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

/// Interrupt-stack-table slot reserved for double faults.
pub const FAULT_IST: u8 = 1;
const FAULT_STACK_SIZE: usize = 8192;

#[repr(align(16))]
struct FaultStack { _bytes: [u8; FAULT_STACK_SIZE] }

static mut FAULT_STACK: FaultStack = FaultStack { _bytes: [0; FAULT_STACK_SIZE] };
static mut TSS: Tss = Tss::empty();
static mut GDT: Gdt64 = Gdt64::empty();

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserStart {
    pub entry: u64,
    pub stack: u64,
    pub argument: u64,
    pub thread_pointer: u64,
}

impl UserStart {
    pub const fn empty() -> Self {
        Self { entry: 0, stack: 0, argument: 0, thread_pointer: 0 }
    }
}

static USER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_active(active: bool) {
    USER_ACTIVE.store(active, Ordering::Release);
}

pub fn set_kernel_stack_top(stack_top: u64) {
    unsafe {
        core::ptr::addr_of_mut!(TSS.rsp0).write_unaligned(stack_top);
    }
}

#[cfg(target_os = "none")]
pub fn set_fs_base(pointer: u64) {
    unsafe {
        asm!(
            "mov rcx, 0xc0000100",
            "mov rax, r8",
            "mov rdx, rax",
            "shr rdx, 32",
            "wrmsr",
            in("r8") pointer,
            out("rax") _,
            out("rcx") _,
            out("rdx") _,
            options(nostack)
        );
    }
}

#[cfg(not(target_os = "none"))]
pub fn set_fs_base(_pointer: u64) {}

pub fn is_active() -> bool {
    USER_ACTIVE.load(Ordering::Acquire)
}

pub fn init() {
    USER_ACTIVE.store(false, Ordering::Relaxed);
    unsafe {
        core::ptr::addr_of_mut!(TSS.ist1).write_unaligned(
            core::ptr::addr_of!(FAULT_STACK) as u64 + FAULT_STACK_SIZE as u64,
        );
        core::ptr::addr_of_mut!(TSS.io_map_base).write_unaligned(size_of::<Tss>() as u16);
        GDT = Gdt64::new(core::ptr::addr_of!(TSS) as u64);
        let pointer = GdtPointer {
            limit: (size_of::<Gdt64>() - 1) as u16,
            base: core::ptr::addr_of!(GDT) as u64,
        };
        asm!("lgdt [{}]", in(reg) &pointer, options(nostack));
        asm!("ltr ax", in("ax") 0x28u16, options(nostack));
    }
}
