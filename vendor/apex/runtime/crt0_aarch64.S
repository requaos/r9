/*
 * r9 APEX process entry, aarch64.  The kernel enters with SP at argc:
 * [sp] argc, [sp+8] argv[0], ..., NULL, then the argument strings (r9
 * seeds no separate environment).  Pass that NULL slot as envp, keep
 * the stack's data and align SP for the C call.
 */
    .text
    .globl _start
    .type _start, %function
_start:
    ldr x0, [sp]
    add x1, sp, #8
    add x2, x1, x0, lsl #3
    mov x29, #0
    mov x30, #0
    mov x10, #-16
    mov x9, sp
    and x9, x9, x10
    mov sp, x9
    bl main
    bl exit
    brk #0
    .size _start, .-_start

    .section .note.GNU-stack,"",@progbits
