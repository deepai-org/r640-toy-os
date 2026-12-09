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
    /* The two TID addresses alias so the parent observes both clone's
     * published child ID and the zero written at thread exit. */
    sub $32, %rsp
    movl $0, (%rsp)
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
    cmpl $0, (%rsp)
    jne 1b
    check 186,1
    jmp passed
child:
    check 186,2
    cmp %eax, (%rdx)
    jne fail
    check 39,1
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
