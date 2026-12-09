/* SPDX-License-Identifier: GPL-2.0-only */
ENTRY(shim_start)
SECTIONS {
    . = 0x80000;
    .shim : { KEEP(*(.text.entry)) *(.text .text.*) }
    ASSERT(shim_syscall_entry == 0x80080, "guest IDT handler address")
    ASSERT(SIZEOF(.shim) <= 4096, "shim exceeds shared code page")
    .constants 0x82000 : { *(.rodata .rodata.*) *(.data.rel.ro*) *(.got .got.*) }
    ASSERT(SIZEOF(.constants) < 12288, "shim constants exceed mapping")
    .pad 0x84fff : { BYTE(0) }
    /DISCARD/ : { *(.comment*) *(.eh_frame*) }
}
