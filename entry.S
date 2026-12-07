// Microsoft x64 ABI: RCX is the kernel's physical PML4 address.
.text
.globl enter_kernel
enter_kernel:
    cli
    cld
    lea stack_top(%rip), %rsp
    lea gdt(%rip), %rax
    sub $16, %rsp
    movw $(gdt_end-gdt-1), (%rsp)
    movq %rax, 2(%rsp)
    lgdt (%rsp)
    // A far return loads CS with the new GDT code selector (entry 1).
    pushq $8
    lea segments_ready(%rip), %rax
    pushq %rax
    lretq
segments_ready:
    mov $16, %eax
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %ss
    xor %eax, %eax
    mov %ax, %fs
    mov %ax, %gs
    // Clear global-page enable to flush old global translations; CR3 then
    // selects the kernel identity map. RIP and RSP keep their addresses.
    mov %cr4, %rax
    btr $7, %rax
    mov %rax, %cr4
    mov %rcx, %cr3
    // Reserve the caller-provided shadow space required by the x64 C ABI.
    sub $32, %rsp
    call kernel
.globl fault_halt
fault_halt:
    cli
    hlt
    jmp fault_halt
.globl ignore_nmi
ignore_nmi:
    iretq
.p2align 3
gdt:
    .quad 0                       // Selector 0: required null descriptor
    .quad 0x00af9b000000ffff      // Selector 8: ring-0, readable 64-bit code
    .quad 0x00cf93000000ffff      // Selector 16: ring-0, writable data
gdt_end:
.bss
.p2align 4
    .space 32 * 1024   // Kernel stack, growing downward
stack_top:

// Explicit section layout keeps the hardware tables physically page-aligned.
.section .tables,"bw"
.p2align 12
.globl pml4
pml4: .space 4096
.globl pdpt
pdpt: .space 4096
.globl directories
directories: .space 8 * 4096  // Eight page directories
