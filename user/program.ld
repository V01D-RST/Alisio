/* Layout of a program. Each permission set gets its own segment and its own pages; the kernel
   refuses anything else. */
ENTRY(_start)

PHDRS {
    text   PT_LOAD FLAGS(5); /* read, execute */
    rodata PT_LOAD FLAGS(4); /* read */
    data   PT_LOAD FLAGS(6); /* read, write */
}

SECTIONS {
    /* The highest part that programs can have: see UPPER_PART in abi/src/program.rs. */
    . = 0x7f8000400000;

    __text_start = .;
    .text : { *(.text .text.*) } :text

    . = ALIGN(4096);
    __rodata_start = .;
    /* The last ones would be written when the program is loaded, if somebody had to move it. */
    .rodata : { *(.rodata .rodata.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) } :rodata

    . = ALIGN(4096);
    __data_start = .;
    .data : { *(.data .data.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data
    __end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .note.* .comment) }
}
