//! aarch64 kernel entry point.
//!
//! QEMU's `-kernel` for `-machine virt` enters the image at its load address
//! with the MMU off, EL1 or EL2, and the device tree pointer in `x0`. The
//! stub below masks interrupts, picks a stack, clears `.bss`, records the DTB
//! pointer and calls into Rust (`kmain`).
//!
//! Written with `global_asm!` so the integrated LLVM assembler emits it.

use core::arch::global_asm;

global_asm!(
    r#"
    .section .text.boot, "ax"
    .global _start
    .type _start, @function
_start:
    // Only the boot CPU continues; every other core parks.
    mrs x9, mpidr_el1
    and x9, x9, #0xff
    cbnz x9, 1f

    // Mask all interrupts while we set the world up.
    msr daifset, #0xf

    // Drop from EL2 to EL1 when the loader started us at EL2.
    mrs x9, CurrentEL
    lsr x9, x9, #2
    cmp x9, #2
    b.ne 2f
    // EL2 -> EL1: HCR_EL2.RW = 1 (AArch64 EL1), SPSR_EL2 = EL1h, ELR_EL2 = 2f
    mov x9, #(1 << 31)
    msr hcr_el2, x9
    mov x9, #0x3c5                  // EL1h, DAIF masked
    msr spsr_el2, x9
    adr x9, 2f
    msr elr_el2, x9
    eret
2:
    // Enable floating point / SIMD at EL1 and EL0: Rust's compiler builtins use
    // NEON for memcpy and friends, so an unset CPACR_EL1 makes them fault.
    mov x9, #(3 << 20)              // CPACR_EL1.FPEN = 0b11
    msr cpacr_el1, x9
    isb

    // Stack, then clear .bss.
    ldr x9, =__boot_stack_top
    mov sp, x9

    ldr x9, =__bss_start
    ldr x10, =__bss_end
3:
    cmp x9, x10
    b.hs 4f
    str xzr, [x9]
    add x9, x9, #8
    b 3b
4:
    // x0 still holds the device tree pointer from the loader.
    b kmain

1:
    // Secondary cores wait until the boot CPU brings them up.
    wfi
    b 1b

    .size _start, . - _start

    .section .bss, "aw", @nobits
    .align 12
__boot_stack_bottom:
    .skip 65536
__boot_stack_top:
"#
);
