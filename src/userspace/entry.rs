//! Architectural transition into userspace.
//!
//! On x86_64 this installs the user-capable GDT plus a TSS (so a fault or
//! interrupt taken in ring 3 has a kernel stack to land on), programs the
//! `syscall` MSRs, and returns to ring 3 with `iretq`.

#[cfg(target_arch = "x86_64")]
pub use x86_64::*;

#[cfg(target_arch = "x86_64")]
mod x86_64 {
    use crate::x86_64::gdt::{Gdt, Tss};
    use core::arch::asm;

    const KERNEL_STACK_SIZE: usize = 64 * 1024;

    #[repr(C, align(16))]
    struct KernelStack([u8; KERNEL_STACK_SIZE]);

    static mut KERNEL_STACK: KernelStack = KernelStack([0; KERNEL_STACK_SIZE]);
    static mut GDT: Gdt = Gdt::new();
    static mut TSS: Tss = Tss::new();

    /// GDT + TSS + SYSCALL/SYSRET MSRs, all pointing at the same segments the
    /// kernel already uses (0x08 code, 0x10 data, 0x18/0x20 user).
    pub unsafe fn init() {
        let gdt = &mut *core::ptr::addr_of_mut!(GDT);
        let tss = &mut *core::ptr::addr_of_mut!(TSS);

        let stack_top = core::ptr::addr_of!(KERNEL_STACK) as u64 + KERNEL_STACK_SIZE as u64;
        tss.rsp0 = stack_top;

        gdt.set_tss(tss);
        gdt.load();

        // Load the TSS so the CPU knows where to switch on a ring-3 interrupt.
        asm!("ltr ax", in("ax") 0x28u16, options(nostack));

        // STAR: SYSCALL target CS in [47:32], SYSRET base in [63:48].
        // SYSRET computes CS = base + 16 and SS = base + 8, so base 0x10
        // yields SS 0x18 and CS 0x20, the user data/code selectors.
        let star: u64 = ((0x10u64) << 48) | ((0x08u64) << 32);
        write_msr(0xC000_0081, star);
        // LSTAR: the `syscall` entry point.
        write_msr(0xC000_0082, syscall_entry_addr());
        // FMASK: clear IF, DF and AC on entry so the handler runs with
        // interrupts masked, exactly like a normal interrupt gate. AC (bit 18)
        // is the SMAP bypass: leaving it set would let a ring 3 program hand
        // ring 0 a window in which every user page is readable. `sysret`
        // restores the caller's own flags from r11, so the program keeps AC.
        write_msr(0xC000_0084, 0x200 | 0x400 | 0x4_0000);
        // NX must be live before ring 3 touches a read-only segment: the
        // loaders mark those pages no-execute.
        crate::x86_64::paging::enable_nx();
        // EFER.SCE enables `syscall`/`sysret` in 64-bit mode.
        let efer = read_msr(0xC000_0080);
        write_msr(0xC000_0080, efer | 1);
    }

    unsafe fn write_msr(msr: u32, value: u64) {
        let low = value as u32;
        let high = (value >> 32) as u32;
        asm!("wrmsr", in("ecx") msr, in("eax") low, in("edx") high, options(nostack));
    }

    unsafe fn read_msr(msr: u32) -> u64 {
        let low: u32;
        let high: u32;
        asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nostack));
        ((high as u64) << 32) | low as u64
    }

    extern "C" {
        fn syscall_entry();
    }

    fn syscall_entry_addr() -> u64 {
        syscall_entry as usize as u64
    }

    /// Drop to ring 3 at `entry` with `stack` as the user stack.
    ///
    /// `iretq` pops SS, RSP, RFLAGS, CS and RIP, which is the only way to change
    /// privilege level other than `sysret`.
    pub unsafe fn enter_user(entry: u64, stack: u64) -> ! {
        const USER_CS: u64 = 0x20 | 3;
        const USER_SS: u64 = 0x18 | 3;
        const RFLAGS: u64 = 0x002; // interrupts stay masked: cooperative switches only

        asm!(
            "push {ss}",
            "push {rsp}",
            "push {rflags}",
            "push {cs}",
            "push {rip}",
            "iretq",
            ss = in(reg) USER_SS,
            rsp = in(reg) stack,
            rflags = in(reg) RFLAGS,
            cs = in(reg) USER_CS,
            rip = in(reg) entry,
            options(noreturn)
        );
    }
}
