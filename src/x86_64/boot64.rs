//! x86_64 kernel entry point.
//!
//! The kernel is loaded by a Multiboot2-compliant loader in 32-bit protected
//! mode, so `_start` has to build the initial page tables, switch the CPU to
//! long mode and only then jump into Rust (`kmain`).
//!
//! Written with `global_asm!` so that the integrated LLVM assembler emits it;
//! the crate has no C/assembly build step.

use core::arch::global_asm;

global_asm!(
    r#"
    .set MB2_MAGIC,     0xE85250D6
    .set MB2_ARCH,      0
    .set MB2_HDR_LEN,   (multiboot2_header_end - multiboot2_header)
    .set MB2_CHECKSUM,  -(MB2_MAGIC + MB2_ARCH + MB2_HDR_LEN)

    // ---------------------------------------------------------------
    // Multiboot 2 header, for GRUB and Limine. Must be 8-byte aligned and
    // inside the first 32 KiB of the image.
    //
    // Deliberately no Multiboot 1 header: it cannot describe a 64-bit ELF, and
    // QEMU prefers it over PVH whenever it is present, which would stop QEMU
    // from booting the image at all.
    // ---------------------------------------------------------------
    .section .multiboot, "a"
    .align 8
multiboot2_header:
    .long MB2_MAGIC
    .long MB2_ARCH
    .long MB2_HDR_LEN
    .long MB2_CHECKSUM
    // end tag
    .short 0
    .short 0
    .long 8
multiboot2_header_end:

    .section .text
    .code32
    .global _start
    .type _start, @function
_start:
    cli

    // Save the boot information pointer handed over in EBX. EAX carries the
    // loader magic (0x2BADB002 for Multiboot 1, 0x36D76289 for Multiboot 2);
    // the information block is self-describing, so it is not needed here.
    mov [boot_info_ptr], ebx

    // ---------------------------------------------------------------
    // Identity-map the first 4 GiB with 2 MiB pages
    // ---------------------------------------------------------------
    // PML4[0] -> PDPT[0..4] -> PD[0..4]
    mov edi, offset boot_pml4
    mov cr3, edi
    xor eax, eax
    mov ecx, 6 * 4096 / 4          // clear PML4, PDPT and four PDs
    rep stosd

    mov edi, offset boot_pml4
    mov eax, offset boot_pdpt
    or eax, 0x3                     // present | writable
    mov [edi], eax

    // PDPT[i] -> PD_i, for the four 1 GiB windows below 4 GiB.
    mov edi, offset boot_pdpt
    mov eax, offset boot_pd
    or eax, 0x3
    mov ecx, 4
    xor ebx, ebx
1:
    mov [edi + ebx * 8], eax
    add eax, 4096                   // next page directory
    inc ebx
    loop 1b

    // 2048 * 2 MiB = 4 GiB, identity mapped, present | writable | huge
    mov edi, offset boot_pd
    mov eax, 0x83
    mov ecx, 2048
2:
    mov [edi], eax
    add eax, 0x200000
    add edi, 8
    loop 2b

    // ---------------------------------------------------------------
    // Enable PAE and long mode
    // ---------------------------------------------------------------
    // Enable PAE plus SSE: the optimised build uses SSE for bulk copies, and
    // `xorps`/`movups` fault unless OSFXSR and OSXMMEXCPT are set.
    mov eax, cr4
    or eax, (1 << 5)                // CR4.PAE
    or eax, (1 << 9)                // CR4.OSFXSR
    or eax, (1 << 10)               // CR4.OSXMMEXCPT
    mov cr4, eax

    // Clear CR0.EM and CR0.TS so SSE/FPU instructions execute natively.
    mov eax, cr0
    and eax, ~((1 << 2) | (1 << 3))
    mov cr0, eax

    // Program the x87 control word to a sane default.
    fninit

    mov ecx, 0xC0000080             // IA32_EFER
    rdmsr
    or eax, (1 << 8)                // EFER.LME
    wrmsr

    mov eax, cr0
    or eax, (1 << 31)               // CR0.PG
    or eax, (1 << 0)                // CR0.PE
    mov cr0, eax

    // Load a 64-bit GDT and far jump into the 64-bit code segment.
    lgdt [boot_gdt_ptr]
    ljmp 0x08, offset long_mode_entry

    // ---------------------------------------------------------------
    // 64-bit land
    // ---------------------------------------------------------------
    .code64
long_mode_entry:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax

    // Fresh stack, then hand control to Rust.
    mov rsp, offset boot_stack_top
    xor rbp, rbp

    // kmain(boot_info: *const u8) -> !
    mov edi, [boot_info_ptr]
    call kmain

2:
    cli
    hlt
    jmp 2b

    .size _start, . - _start

    // ---------------------------------------------------------------
    // PVH boot note.
    //
    // QEMU's `-kernel` only loads 32-bit ELF images for Multiboot, so a 64-bit
    // kernel is booted through PVH instead: the loader reads this note, maps
    // the ELF segments and jumps to `_start` in 32-bit protected mode with
    // paging off and the `hvm_start_info` pointer in EBX. That is exactly the
    // state the stub above expects.
    // ---------------------------------------------------------------
    .section .note.Xen, "a", @note
    .align 4
    .long 4                     // namesz
    .long 4                     // descsz
    .long 18                    // XEN_ELFNOTE_PHYS32_ENTRY
    .asciz "Xen"
    .align 4
    .long _start                // 32-bit entry point
    .align 4

    // ---------------------------------------------------------------
    // Boot GDT: null, 64-bit code, 64-bit data
    // ---------------------------------------------------------------
    .section .rodata, "a"
    .align 8
boot_gdt:
    .quad 0x0000000000000000
    .quad 0x00AF9A000000FFFF        // 0x08: 64-bit code, ring 0
    .quad 0x00CF92000000FFFF        // 0x10: 64-bit data, ring 0
boot_gdt_end:
boot_gdt_ptr:
    .short (boot_gdt_end - boot_gdt - 1)
    .quad boot_gdt

    // ---------------------------------------------------------------
    // Boot page tables (must be 4 KiB aligned)
    // ---------------------------------------------------------------
    .section .bss, "aw", @nobits
    .align 4096
boot_pml4:
    .skip 4096
boot_pdpt:
    .skip 4096
boot_pd:
    .skip 4096 * 4

    .align 16
boot_stack_bottom:
    .skip 65536
boot_stack_top:

    .align 8
boot_info_ptr:
    .skip 8
"#
);
