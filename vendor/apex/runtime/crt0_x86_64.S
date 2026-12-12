/*
 * r9 APEX process entry, x86_64.  The kernel enters with SP at argc:
 * [sp] argc, [sp+8] argv[0], ..., NULL, envp...  Keep the stack's data
 * and align SP for the C call.
 */
    .text
    .globl _start
    .type _start, @function
_start:
    xorq %rbp, %rbp
    movq (%rsp), %rdi
    leaq 8(%rsp), %rsi
    leaq 16(%rsp,%rdi,8), %rdx
    andq $-16, %rsp
    call main
    movl %eax, %edi
    call exit
    ud2
    .size _start, .-_start

    .section .note.GNU-stack,"",@progbits
