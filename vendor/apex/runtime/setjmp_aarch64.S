/*
 * setjmp/longjmp for APEX on aarch64.  jmp_buf layout (uintptr_t[24]):
 *  0..11  x19..x30 (x29 fp, x30 lr)
 *  12     sp
 *  13..20 d8..d15
 */
    .text
    .globl setjmp
    .type setjmp, %function
setjmp:
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]
    stp d8, d9, [x0, #104]
    stp d10, d11, [x0, #120]
    stp d12, d13, [x0, #136]
    stp d14, d15, [x0, #152]
    mov x0, #0
    ret
    .size setjmp, .-setjmp

    .globl longjmp
    .type longjmp, %function
longjmp:
    ldp x19, x20, [x0, #0]
    ldp x21, x22, [x0, #16]
    ldp x23, x24, [x0, #32]
    ldp x25, x26, [x0, #48]
    ldp x27, x28, [x0, #64]
    ldp x29, x30, [x0, #80]
    ldr x9, [x0, #96]
    mov sp, x9
    ldp d8, d9, [x0, #104]
    ldp d10, d11, [x0, #120]
    ldp d12, d13, [x0, #136]
    ldp d14, d15, [x0, #152]
    mov w9, w1
    cbnz w9, 1f
    mov w9, #1
1:
    mov w0, w9
    ret
    .size longjmp, .-longjmp

    .globl sigsetjmp
    .type sigsetjmp, %function
sigsetjmp:
    b setjmp
    .size sigsetjmp, .-sigsetjmp

    .globl siglongjmp
    .type siglongjmp, %function
siglongjmp:
    b longjmp
    .size siglongjmp, .-siglongjmp
    .section .note.GNU-stack,"",@progbits
