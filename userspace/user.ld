/* Devine userspace — static, non-PIE image linked at 4 MiB.
 *
 * The kernel maps the image at a fixed address, so userspace must not be
 * position independent and must not request a dynamic interpreter.
 */

ENTRY(_start)

IMAGE_BASE = DEFINED(IMAGE_BASE) ? IMAGE_BASE : 0x400000;

PHDRS
{
    text PT_LOAD FLAGS(5); /* R E */
    data PT_LOAD FLAGS(6); /* RW  */
}

SECTIONS
{
    . = IMAGE_BASE;

    .text : ALIGN(4K)
    {
        *(.text .text.*)
    } :text

    .rodata : ALIGN(4K)
    {
        *(.rodata .rodata.*)
    } :text

    .data : ALIGN(4K)
    {
        *(.data .data.*)
    } :data

    .bss : ALIGN(4K)
    {
        __bss_start = .;
        *(COMMON)
        *(.bss .bss.*)
        __bss_end = .;
    } :data

    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr)
        *(.note .note.*)
        *(.comment)
    }
}
