// Win64 RCX = GPR/FX context, EDX = previously launched. Enter with IF=0.
// VM exits restore host RIP/RSP from the VMCS, but leave GPRs and FP state live.
.text
.globl run_vcpu
run_vcpu:
    push %rbp
    push %rbx
    push %rdi
    push %rsi
    push %r12
    push %r13
    push %r14
    push %r15
    sub $520, %rsp
    fxsave64 (%rsp)
    mov %cr2, %rax
    mov %rax, 512(%rsp)
    push %rcx
    mov $0x6c14, %eax       // HOST_RSP
    vmwrite %rsp, %rax
    jbe enter_failed
    lea vm_exit(%rip), %r8
    mov $0x6c16, %eax       // HOST_RIP
    vmwrite %r8, %rax
    jbe enter_failed
    fxrstor64 128(%rcx)
    mov 120(%rcx), %rax
    mov %rax, %cr2
    test %edx, %edx
    mov 0(%rcx), %rax
    mov 8(%rcx), %rbx
    mov 24(%rcx), %rdx
    mov 32(%rcx), %rsi
    mov 40(%rcx), %rdi
    mov 48(%rcx), %rbp
    mov 56(%rcx), %r8
    mov 64(%rcx), %r9
    mov 72(%rcx), %r10
    mov 80(%rcx), %r11
    mov 88(%rcx), %r12
    mov 96(%rcx), %r13
    mov 104(%rcx), %r14
    mov 112(%rcx), %r15
    mov 16(%rcx), %rcx
    jnz resume
    vmlaunch
    jmp enter_failed
resume:
    vmresume
enter_failed:
    mov $1, %eax
    jmp restore_host
vm_exit:
    push %r15
    push %r14
    push %r13
    push %r12
    push %r11
    push %r10
    push %r9
    push %r8
    push %rbp
    push %rdi
    push %rsi
    push %rdx
    push %rcx
    push %rbx
    push %rax
    cld
    mov 120(%rsp), %rdi
    fxsave64 128(%rdi)
    mov %cr2, %rax
    mov %rax, 120(%rdi)
    mov %rsp, %rsi
    mov $15, %ecx
    rep movsq
    add $120, %rsp
    xor %eax, %eax
restore_host:
    add $8, %rsp
    mov 512(%rsp), %r8
    mov %r8, %cr2
    fxrstor64 (%rsp)
    add $520, %rsp
    pop %r15
    pop %r14
    pop %r13
    pop %r12
    pop %rsi
    pop %rdi
    pop %rbx
    pop %rbp
    ret
