//! Global descriptor table: kernel segments, user segments and a TSS.
//!
//! Layout is fixed because the `syscall`/`sysret` MSRs encode the selectors:
//!
//!   0x00 null
//!   0x08 kernel code (ring 0)
//!   0x10 kernel data (ring 0)
//!   0x18 user data   (ring 3)
//!   0x20 user code   (ring 3)
//!   0x28 TSS (16-byte descriptor: 0x28 and 0x30)
//!
//! SYSCALL takes CS = STAR[47:32] (0x08) and SS = that + 8 (0x10); SYSRET takes
//! CS = STAR[63:48] + 16 (0x20) and SS = STAR[63:48] + 8 (0x18).

use core::arch::asm;
use core::mem;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct GdtEntry {
    pub limit_low: u16,
    pub base_low: u16,
    pub base_mid: u8,
    pub access: u8,
    pub limit_high_flags: u8,
    pub base_high: u8,
}

impl GdtEntry {
    const fn empty() -> Self {
        GdtEntry { limit_low: 0, base_low: 0, base_mid: 0, access: 0, limit_high_flags: 0, base_high: 0 }
    }

    /// 64-bit code or data segment covering the whole address space.
    const fn flat(access: u8) -> Self {
        GdtEntry {
            limit_low: 0xFFFF,
            base_low: 0,
            base_mid: 0,
            access,
            limit_high_flags: 0xAF,
            base_high: 0,
        }
    }
}

#[repr(C, packed)]
pub struct GdtPointer {
    pub limit: u16,
    pub base: u64,
}

/// Task state segment. Only `rsp0` is used: it is the stack the CPU switches to
/// when an interrupt arrives while running in ring 3.
#[repr(C, packed)]
pub struct Tss {
    reserved0: u32,
    pub rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    pub const fn new() -> Self {
        Tss {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            // Point the I/O bitmap past the end of the segment: no I/O ports are
            // available from ring 3.
            iomap_base: mem::size_of::<Tss>() as u16,
        }
    }
}

pub const GDT_SIZE: usize = 7;

#[repr(C, align(16))]
pub struct Gdt {
    pub entries: [GdtEntry; GDT_SIZE],
}

impl Gdt {
    pub const fn new() -> Self {
        Gdt {
            entries: [
                GdtEntry::empty(),
                GdtEntry::flat(0x9A), // 0x08 kernel code
                GdtEntry::flat(0x92), // 0x10 kernel data
                GdtEntry::flat(0xF2), // 0x18 user data
                GdtEntry::flat(0xFA), // 0x20 user code
                GdtEntry::empty(),    // 0x28 TSS, low half
                GdtEntry::empty(),    // 0x30 TSS, high half (64-bit system descriptor)
            ],
        }
    }

    /// Encode the TSS descriptor at slot 5.
    ///
    /// In long mode a system-segment descriptor is 16 bytes: the first slot is
    /// the classic 8-byte descriptor and the second holds bits 32..63 of the
    /// base address. `ltr` reads both, so both slots must be present.
    pub fn set_tss(&mut self, tss: &'static Tss) {
        let base = tss as *const Tss as u64;
        let limit = (mem::size_of::<Tss>() - 1) as u64;
        self.entries[5] = GdtEntry {
            limit_low: (limit & 0xFFFF) as u16,
            base_low: (base & 0xFFFF) as u16,
            base_mid: ((base >> 16) & 0xFF) as u8,
            access: 0x89, // present, type 0x9 = available 64-bit TSS
            limit_high_flags: ((limit >> 16) & 0x0F) as u8,
            base_high: ((base >> 24) & 0xFF) as u8,
        };
        self.entries[6] = GdtEntry {
            limit_low: (base >> 32) as u16,
            base_low: (base >> 48) as u16,
            base_mid: 0,
            access: 0,
            limit_high_flags: 0,
            base_high: 0,
        };
    }

    pub fn load(&self) {
        let ptr = GdtPointer {
            limit: (mem::size_of::<Gdt>() - 1) as u16,
            base: self as *const _ as u64,
        };

        unsafe {
            asm!("lgdt [{}]", in(reg) &ptr, options(nostack, preserves_flags));
            // Reload the data segment registers with the kernel data selector,
            // then far-return through the kernel code selector.
            asm!(
                "mov ax, 0x10",
                "mov ds, ax",
                "mov es, ax",
                "mov fs, ax",
                "mov gs, ax",
                "mov ss, ax",
                "push 0x08",
                "lea {tmp}, [rip + 2f]",
                "push {tmp}",
                "retfq",
                "2:",
                tmp = out(reg) _,
                options(nostack, preserves_flags)
            );
        }
    }
}
