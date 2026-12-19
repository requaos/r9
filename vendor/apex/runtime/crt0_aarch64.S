/*
 * r9 APEX process entry, aarch64.  The kernel enters with SP at argc:
 * [sp] argc, [sp+8] argv[0], ..., NULL, then the argument strings (r9
 * seeds no separate environment).  Pass that NULL slot as envp, keep
 * the stack's data and align SP for the C call, then run the ELF
 * .init_array constructors before main.
 */
    .text
    .globl _start
    .type _start, %function
_start:
    ldr x19, [sp]
    add x20, sp, #8
    add x21, x20, x19, lsl #3
    mov x29, #0
    mov x30, #0
    mov x10, #-16
    mov x9, sp
    and x9, x9, x10
    mov sp, x9
    ldr x9, =environ
    str x21, [x9]
    ldr x22, =__init_array_start
    ldr x23, =__init_array_end
1:
    cmp x22, x23
    b.hs 2f
    ldr x24, [x22], #8
    cbz x24, 1b
    blr x24
    b 1b
2:
    mov x0, x19
    mov x1, x20
    mov x2, x21
    bl main
    bl exit
    brk #0
    .size _start, .-_start

    .section .note.GNU-stack,"",@progbits
