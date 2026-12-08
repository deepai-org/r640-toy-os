// Position-independent SIPI entry. The BSP fills the trailer before each launch.
// DS=CS in real mode; ESI keeps the physical base across the long-mode jump.
.text
.globl ap_blob
.globl ap_blob_end
.code16
ap_blob:
    cli
    cld
    mov %cs,%ax
    mov %ax,%ds
    movzwl %ax,%esi
    shll $4,%esi
    lgdtl 0x100
    mov %cr4,%eax
    orl $0x620,%eax       // PAE, OSFXSR, OSXMMEXCPT
    mov %eax,%cr4
    leal 4096(%esi),%eax
    mov %eax,%cr3
    movl $0xc0000080,%ecx
    rdmsr
    orl $0x100,%eax       // EFER.LME
    wrmsr
    mov %cr0,%eax
    andl $0xfffffff3,%eax // clear EM and TS
    orl $0x80010023,%eax // PG, WP, NE, MP, PE
    mov %eax,%cr0
    ljmpl *0x108
.org ap_blob + 0x80
.code64
    mov $16,%eax
    mov %ax,%ds
    mov %ax,%es
    mov %ax,%ss
    mov 0x110(%rsi),%rax
    mov %rax,%cr3
    mov 0x118(%rsi),%rsp
    mov 0x120(%rsi),%rcx
    sub $40,%rsp
    jmp *0x128(%rsi)
.org ap_blob + 0x100
.space 0x30
.quad 0,0x00af9b000000ffff,0x00cf93000000ffff
ap_blob_end:
