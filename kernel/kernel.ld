/* FerrumOS kernel image layout.
 *
 * The kernel is linked at a fixed physical address: at this stage it runs on the page tables
 * the firmware left behind, which map that address to itself. The loader places each segment
 * exactly here, which is why the address may not move without the loader's copy moving too.
 *
 * Sections are page aligned so that every program header lands on a page boundary and the
 * loader can map one segment per page range.
 */
ENTRY(_start)

SECTIONS
{
    . = 0x200000;

    .text : ALIGN(4096) {
        *(.text.entry)
        *(.text .text.*)
    }

    .rodata : ALIGN(4096) {
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4096) {
        *(.data .data.*)
    }

    .bss : ALIGN(4096) {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ : {
        *(.eh_frame)
        *(.eh_frame_hdr)
        *(.comment)
        *(.note .note.*)
    }
}
