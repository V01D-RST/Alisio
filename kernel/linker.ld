/* Kernel image layout. Each permission set gets its own segment and its own pages;
   the loader refuses anything writable and executable at once. */
ENTRY(_start)

PHDRS {
    text   PT_LOAD FLAGS(5); /* read, execute */
    rodata PT_LOAD FLAGS(4); /* read */
    data   PT_LOAD FLAGS(6); /* read, write */
    stack  PT_LOAD FLAGS(6);
    emergency_stacks PT_LOAD FLAGS(6);
}

SECTIONS {
    . = 0xffffffff80000000; /* KERNEL_BASE in abi/src/boot.rs */

    .text : { *(.text .text.*) } :text

    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) } :rodata

    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data

    /* An unmapped page below the stack turns an overflow into a fault. */
    . = ALIGN(4096) + 4096;
    .stack (NOLOAD) : { *(.stack) } :stack

    . = ALIGN(4096) + 4096;
    .emergency_stacks (NOLOAD) : { *(.emergency_stacks) } :emergency_stacks

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .note.* .comment) }
}
