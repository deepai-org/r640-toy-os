/* SPDX-License-Identifier: GPL-2.0-only */
ENTRY(shim_start)
SECTIONS {
    . = 0x80000;
    .shim : { KEEP(*(.text.entry)) *(.text .text.*) *(.rodata .rodata.*) *(.got .got.*) }
    ASSERT(SIZEOF(.shim) <= 4096, "shim exceeds shared code page")
    .pad 0x80fff : { BYTE(0) }
    /DISCARD/ : { *(.comment*) *(.eh_frame*) }
}
