/* Devine kernel — x86_64 (Multiboot2, long mode) */

OUTPUT_FORMAT("elf64-x86-64")
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

SECTIONS
{
    . = 1M;

    __kernel_start = .;

    /* Boot headers (Multiboot 1 + 2) must sit in the first 8 KiB. */
    .boot : ALIGN(8)
    {
        KEEP(*(.multiboot))
    }

    /* PVH entry note: how QEMU boots a 64-bit ELF via `-kernel`. Must end up
       in a PT_NOTE program header, so it gets its own note section. */
    .note.Xen : ALIGN(4)
    {
        KEEP(*(.note.Xen))
    }

    .text : ALIGN(4K)
    {
        *(.text.boot)
        *(.text .text.*)
    }

    .rodata : ALIGN(4K)
    {
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4K)
    {
        *(.data .data.*)
    }

    .bss : ALIGN(4K)
    {
        __bss_start = .;
        *(COMMON)
        *(.bss .bss.*)
        __bss_end = .;
    }

    .got : ALIGN(4K)
    {
        *(.got)
        *(.got.plt)
    }

    __kernel_end = .;

    /DISCARD/ :
    {
        *(.eh_frame)
        *(.eh_frame_hdr)
        *(.comment)
        *(.note.gnu.*)
    }
}
