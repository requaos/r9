/*
 * r9 APEX process entry, x86_64.  The kernel enters with SP at argc:
 * [sp] argc, [sp+8] argv[0], ..., NULL, then the argument strings (r9
 * seeds no separate environment).  Pass that NULL slot as envp, keep
 * the stack's data and align SP for the C call, then run the ELF
 * .init_array constructors before main.
 */
    .text
    .globl _start
    .type _start, @function
_start:
    xorq %rbp, %rbp
    movq (%rsp), %rbx
    leaq 8(%rsp), %r12
    leaq 8(%rsp,%rbx,8), %r13
    andq $-16, %rsp
    leaq environ(%rip), %rax
    movq %r13, (%rax)
    leaq __init_array_start(%rip), %r14
    leaq __init_array_end(%rip), %r15
1:
    cmpq %r15, %r14
    jae 2f
    movq (%r14), %rdx
    addq $8, %r14
    testq %rdx, %rdx
    jz 1b
    call *%rdx
    jmp 1b
2:
    movq %rbx, %rdi
    movq %r12, %rsi
    movq %r13, %rdx
    call main
    movl %eax, %edi
    call exit
    ud2
    .size _start, .-_start

    .section .note.GNU-stack,"",@progbits
