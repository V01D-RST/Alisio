/* Layout of a program. Each permission set gets its own segment and its own pages; the kernel
   refuses anything else. */
ENTRY(_start)

PHDRS {
    text   PT_LOAD FLAGS(5); /* read, execute */
    rodata PT_LOAD FLAGS(4); /* read */
    data   PT_LOAD FLAGS(6); /* read, write */
}

SECTIONS {
    . = 0x400000; /* anywhere within ADDRESSES in abi/src/program.rs, below 2 GiB */

    .text : { *(.text .text.*) } :text

    . = ALIGN(4096);
    __rodata_start = .;
    .rodata : { *(.rodata .rodata.*) } :rodata

    . = ALIGN(4096);
    __data_start = .;
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data
    __end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .note.* .comment) }
}
