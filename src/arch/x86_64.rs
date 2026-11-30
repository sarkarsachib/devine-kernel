use core::arch::asm;

pub fn init() {
    init_gdt();
    init_idt();
    init_pic();
    crate::arch::interrupts::init_timer();
    enable_interrupts();
}

pub fn init_gdt() {
    // The boot stub (`crate::x86_64::boot64`) installs and loads a flat 64-bit
    // GDT before entering long mode, so there is nothing left to do here.
}

pub fn init_idt() {
    crate::arch::interrupts::init_idt();
}

/// Remap the 8259 PIC so that IRQ0..15 arrive as vectors 32..47.
///
/// Without this the timer would still raise vector 8, where no handler is
/// installed, and the first tick would fault.
pub fn init_pic() {
    unsafe {
        outb(0x20, 0x11); // ICW1: start init, ICW4 will follow
        outb(0xA0, 0x11);
        outb(0x21, 0x20); // ICW2: master IRQ0 -> vector 32
        outb(0xA1, 0x28); // ICW2: slave IRQ8 -> vector 40
        outb(0x21, 0x04); // ICW3: slave is on master IRQ2
        outb(0xA1, 0x02); // ICW3: slave cascade identity
        outb(0x21, 0x01); // ICW4: 8086/88 mode
        outb(0xA1, 0x01);
        outb(0x21, 0xFE); // unmask IRQ0 (timer) only
        outb(0xA1, 0xFF); // mask the slave
    }
}

unsafe fn outb(port: u16, value: u8) {
    asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack));
}

pub fn enable_interrupts() {
    unsafe {
        asm!("sti", options(nomem, nostack));
    }
}

pub fn disable_interrupts() {
    unsafe {
        asm!("cli", options(nomem, nostack));
    }
}

pub fn halt() {
    unsafe {
        asm!("hlt", options(nomem, nostack));
    }
}

pub fn read_rsp() -> u64 {
    let rsp: u64;
    unsafe {
        asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack));
    }
    rsp
}

pub fn read_cr3() -> u64 {
    let cr3: u64;
    unsafe {
        asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack));
    }
    cr3
}

pub fn write_cr3(value: u64) {
    unsafe {
        asm!("mov cr3, {}", in(reg) value, options(nostack));
    }
}

pub fn read_cr4() -> u64 {
    let cr4: u64;
    unsafe {
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
    }
    cr4
}

pub fn write_cr4(value: u64) {
    unsafe {
        asm!("mov cr4, {}", in(reg) value, options(nostack));
    }
}

/// Set CR4.SMEP and CR4.SMAP when the CPU advertises them.
///
/// Both bits are gated on CPUID.7.0:EBX so the kernel still boots under a CPU
/// model without them; the returned pair says which bits are actually live, so
/// the usercopy stubs only emit `stac`/`clac` when SMAP is really enforced.
///
/// SMEP stops ring 0 from executing a user page. SMAP stops ring 0 from reading
/// or writing one unless RFLAGS.AC is set, which is why every user buffer goes
/// through `syscall::usercopy` once this runs.
pub fn enable_smep_smap() -> (bool, bool) {
    // The CPUID feature bits are not the CR4 bits: CPUID.7.0:EBX has SMEP at
    // bit 7 and SMAP at bit 20, while CR4 has SMEP at bit 20 and SMAP at bit
    // 21. Using the CPUID positions for CR4 would set PGE and SMEP and leave
    // SMAP off entirely.
    const CPUID_SMEP: u32 = 1 << 7;
    const CPUID_SMAP: u32 = 1 << 20;
    const CR4_SMEP: u64 = 1 << 20;
    const CR4_SMAP: u64 = 1 << 21;

    let leaf = crate::x86_64::cpu::cpuid(7, 0);
    let has_smep = leaf.ebx & CPUID_SMEP != 0;
    let has_smap = leaf.ebx & CPUID_SMAP != 0;
    if !has_smep && !has_smap {
        return (false, false);
    }

    let mut cr4 = read_cr4();
    if has_smep {
        cr4 |= CR4_SMEP;
    }
    if has_smap {
        cr4 |= CR4_SMAP;
    }
    write_cr4(cr4);

    // Re-read: the bits only count if the write really took them.
    let live = read_cr4();
    (
        has_smep && live & CR4_SMEP != 0,
        has_smap && live & CR4_SMAP != 0,
    )
}

pub fn io_wait() {
    unsafe {
        asm!("out 0x80, al", in("al") 0u8, options(nomem, nostack));
    }
}
