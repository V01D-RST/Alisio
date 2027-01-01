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
