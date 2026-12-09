/* SPDX-License-Identifier: GPL-2.0-only */
/* Initial non-root CPL0 entry on the private shim stack. The boot
 * record starts one page below RSP. */
.section .text.entry,"ax"
.global shim_start
shim_start:
    leaq -4096+{shape}(%rsp), %rsi
    mov ${process_root}, %edi
    call initial_address_space
    test %al, %al
    jz .Linvalid
    mov ${process_root}, %eax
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
