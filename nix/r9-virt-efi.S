// QEMU virt, 1 GiB, GICv3. The firmware identity maps the loaded image.
.text
.globl entry
entry:
    adrp x2, entry
    mov x3, #0x50000000
    cmp x2, x3
    b.hs 1f
    mov x0, #-1
    ret
1:
    stp x29, x30, [sp, #-32]!
    stp x19, x20, [sp, #16]
    mov x19, x0
    ldr x20, [x1, #96]              // EFI_SYSTEM_TABLE.BootServices
    sub sp, sp, #32
    mov x0, sp
    mov x1, #0x20000
    str x1, [sp]
    adrp x1, map
    add x1, x1, :lo12:map
    add x2, sp, #8
    add x3, sp, #16
    add x4, sp, #24
    ldr x5, [x20, #56]              // GetMemoryMap
    blr x5
    cbnz x0, failed
    mov x0, x19
    ldr x1, [sp, #8]
    ldr x2, [x20, #232]             // ExitBootServices
    blr x2
    cbnz x0, failed

    msr daifset, #15
    adrp x1, payload
    add x1, x1, :lo12:payload
    ldr x0, =0x40000000
    ldr x2, =kernel - payload
    bl copy
    ldr x0, =0x40080000
    ldr x2, =archive - kernel
    bl copy
    ldr x0, =0x48000000
    ldr x2, =end_data - archive
    bl copy
    dsb sy
    ic iallu
    dsb sy
    isb
    mov x0, #0x40000000
    mov x4, #0
    ldr x3, =0x40080000
    mrs x1, sctlr_el1
    bic x1, x1, #1
    bic x1, x1, #4
    msr sctlr_el1, x1
    isb
    br x3

failed:
    add sp, sp, #32
    ldp x19, x20, [sp, #16]
    ldp x29, x30, [sp], #32
    ret

copy:
    ldp x5, x6, [x1], #16
    stp x5, x6, [x0]
    dc cvac, x0
    add x0, x0, #16
    subs x2, x2, #16
    b.ne copy
    ret

.bss
map: .space 0x20000
.section .rdata,"dr"
.p2align 4
payload: .incbin "virt.dtb"
.p2align 4
kernel: .incbin "kernel.bin"
.p2align 4
archive: .incbin "bootfs.paq"
.p2align 4
end_data:
