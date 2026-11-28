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

pub fn io_wait() {
    unsafe {
        asm!("out 0x80, al", in("al") 0u8, options(nomem, nostack));
    }
}
