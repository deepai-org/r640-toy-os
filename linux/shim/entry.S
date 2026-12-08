/* SPDX-License-Identifier: GPL-2.0-only */
/* Initial non-root CPL0 entry. RDI and RSI are the validated ELF entry
 * and initial userspace SP. Interrupts are masked and the stack is private.
 * GDT user data is slot 3, and user 64-bit code is slot 4. */
.section .text.entry,"ax"
.global shim_start
shim_start:
    pushq %rsi
    pushq %rdi
    leaq 16-4096+48(%rsp), %rsi
    mov ${process_root}, %edi
    call initial_address_space
    test %al, %al
    jz .Linvalid
    mov ${process_root}, %eax
    mov %rax, %cr3
    movq 8(%rsp), %rsi
    leaq 16-4096(%rsp), %rax
    leaq 512(%rsi), %rdx
    movq %rsi, %rdi
    movq %rax, %rsi
    call initial_stack
    test %al, %al
    jz .Linvalid
    popq %rdi
    popq %rsi
    xor %edx, %edx /* rtld_fini at ELF entry */
    mov $27, %eax
    mov %eax, %ds
    mov %eax, %es
    pushq %rax
    pushq %rsi
    pushq $2
    pushq $35
    pushq %rdi
    xor %eax, %eax
    xor %edi, %edi
    xor %esi, %esi
    iretq
.Linvalid:
    ud2
