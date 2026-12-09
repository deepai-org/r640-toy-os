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
    check 39,1
    check 102,65534
    check 104,65534
    check 107,65534
    check 108,65534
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
