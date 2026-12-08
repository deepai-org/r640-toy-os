/* SPDX-License-Identifier: GPL-2.0-only */
/* Initial non-root CPL0 entry. RDI and RSI are the validated ELF entry
 * and initial userspace SP. Interrupts are masked and the stack is private.
 * GDT user data is slot 3, and user 64-bit code is slot 4. */
.section .text.entry,"ax"
.global shim_start
shim_start:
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
