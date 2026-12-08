ENTRY(guest_start)
PHDRS {
    code PT_LOAD FLAGS(5);
    ro PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    transfer PT_LOAD FLAGS(6);
    dma PT_LOAD FLAGS(6);
}
SECTIONS {
    . = 0x100000;
    .text : { KEEP(*(.entry)) *(.text .text.*) } :code
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) } :ro
    . = ALIGN(4096);
    .data : { *(.data .data.* .got .got.*) } :data
    .bss (NOLOAD) : { *(.bss .bss.* COMMON) } :data
    ASSERT(. <= 0x160000, "guest private image overlaps transfer page")
    . = 0x160000;
    .ipc (NOLOAD) : { KEEP(*(.ipc)) } :transfer
    ASSERT(SIZEOF(.ipc) == 4096, "exactly one guest-private transfer page")
    . = 0x180000;
    .dma (NOLOAD) : { *(.dma.rings)
        . = ALIGN(4096); rx_start = .; *(.dma.rx)
        tx_start = .; *(.dma.tx)
        . = ALIGN(4096); } :dma
    ASSERT(SIZEOF(.dma) == 0 || (rx_start == 0x181000 && tx_start == 0x189000 && . == 0x191000), "unexpected I350 DMA layout")
    ASSERT(. <= 0x1c0000, "DMA pool overlaps guest stack")
    /DISCARD/ : { *(.eh_frame*) *(.comment*) *(.note*) }
}
