/* SPDX-License-Identifier: GPL-2.0-only */
/* Initial non-root CPL0 entry on the private shim stack. The boot
 * record starts one page below RSP. */
.section .text.entry,"ax"
.global shim_start
shim_start:
    leaq -4096+{shape}(%rsp), %rsi
    mov ${process_root}, %edi
    call initial_address_space
    test %rax, %rax
    jz .Linvalid
    mov %rax, %cr3
    mov ${user_sp}, %edi
    leaq -4096(%rsp), %rsi
    call initial_stack
    test %rax, %rax
    jz .Linvalid
    mov %rax, %rdi
    xor %edx, %edx /* rtld_fini at ELF entry */
    mov $27, %eax
    mov %eax, %ds
    mov %eax, %es
    pushq %rax
    pushq ${user_sp}
    pushq $2
    pushq $35
    pushq %rdi
    xor %eax, %eax
    xor %edi, %edi
    xor %esi, %esi
    iretq
.Linvalid:
    ud2

/* The monitor reflects a native SYSCALL #UD for identity queries.
 * The interrupt gate switches to this vCPU's RSP0. RCX and R11 are
 * the only syscall-clobbered registers besides the result in RAX. */
.org 128
.global shim_identity
shim_identity:
    cmp $39, %rax
    mov $65534, %eax
    jne 1f
    mov $1, %eax
1:
    mov (%rsp), %rcx
    add $2, %rcx
    mov %rcx, (%rsp)
    andq $-65537, 16(%rsp) /* discard RF added by fault delivery */
    mov 16(%rsp), %r11
    iretq
