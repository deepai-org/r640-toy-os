// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
core::arch::global_asm!(r#"
.global _start
_start:
.macro check nr, expected
    mov $\nr, %eax
    mov %rsp, %r12
    syscall
    cmp $\expected, %rax
    jne fail
    cmp %rsp, %r12
    jne fail
.endm
    mov $1234, %r10
    mov $2345, %r8
    mov $3456, %r9
    mov $-1, %edi
    mov $65534, %esi
    mov $-1, %edx
    check 117,0
    check 119,0
    xor %edi, %edi
    check 117,-1
    check 119,-1
    test %edi, %edi
    jne fail
    cmp $65534, %esi
    jne fail
    cmp $-1, %edx
    jne fail
    cmp $1234, %r10
    jne fail
    cmp $2345, %r8
    jne fail
    cmp $3456, %r9
    jne fail
    check 186,1
    check 39,1
    check 102,65534
    check 104,65534
    check 107,65534
    check 108,65534
    /* The child replaces clone's clear-TID address before exit. */
    sub $32, %rsp
    /* Set the parent mask using the same address for input and output. */
    movq $32, 8(%rsp)
    lea 8(%rsp), %rsi
    mov %rsi, %rdx
    mov $2, %edi
    mov $8, %r10d
    check 14,0
    cmpq $0, 8(%rsp)
    jne fail
    movl $0, (%rsp)
    movl $-1, 4(%rsp)
    mov $0x003d0f00, %edi
    lea -4096(%rsp), %rsi
    mov %rsp, %rdx
    mov %rsp, %r10
    mov %rsp, %r8
    mov $56, %eax
    syscall
    test %rax, %rax
    js fail
    jz child
    cmp $2, %eax
    jne fail
1:
    pause
    cmpl $0, 4(%rsp)
    jne 1b
    cmpl $2, (%rsp)
    jne fail
    check 186,1
    xor %esi, %esi
    lea 8(%rsp), %rdx
    mov $8, %r10d
    check 14,0
    cmpq $32, 8(%rsp)
    jne fail
    jmp passed
child:
    check 186,2
    cmp %eax, (%rdx)
    jne fail
    check 39,1
    lea 4(%rdx), %rdi
    check 218,2
    /* The child inherits the parent mask and can change its own copy. */
    movq $4, -16(%rsp)
    lea -16(%rsp), %rsi
    lea -8(%rsp), %rdx
    mov $2, %edi
    mov $8, %r10d
    check 14,0
    cmpq $32, -8(%rsp)
    jne fail
    xor %esi, %esi
    check 14,0
    cmpq $4, -8(%rsp)
    jne fail
    xor %edi, %edi
    mov $60, %eax
    syscall
    ud2
passed:
    mov $1, %eax
    mov $1, %edi
    lea message(%rip), %rsi
    mov $19, %edx
    syscall
    xor %edi, %edi
    jmp finish
fail:
    mov $1, %edi
finish:
    mov $231, %eax
    syscall
    ud2
message: .ascii "shim identity pass\n"
"#,options(att_syntax));
