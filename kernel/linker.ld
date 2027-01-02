/*
 * Copyright 2027 V01D-RST
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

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

    __text_start = .;
    .text : {
        *(.text .text.*)
        /* Programs can read this: nothing else may share its pages. See gateway.rs. */
        . = ALIGN(4096);
        __entry_start = .;
        *(.entry)
        . = ALIGN(4096);
        __entry_end = .;
    } :text

    . = ALIGN(4096);
    __rodata_start = .;
    .rodata : { *(.rodata .rodata.*) } :rodata

    . = ALIGN(4096);
    __data_start = .;
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data

    . = ALIGN(4096);
    __data_end = .;

    /* An unmapped page below the stack turns an overflow into a fault. */
    . += 4096;
    .stack (NOLOAD) : { *(.stack) } :stack

    . = ALIGN(4096); /* each of these has its own guard page */
    .emergency_stacks (NOLOAD) : { *(.emergency_stacks) } :emergency_stacks

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .note.* .comment) }
}
