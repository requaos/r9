// S-mode trap entry/exit for riscv64.
//
// Kernel mode keeps sscratch == 0; entering a user proc through
// trap_restore sets sscratch to the proc's kernel-stack top.  On a trap
// from U-mode the csrrw swaps sp with that kernel stack; from S-mode the
// swap is undone immediately.

.section .text

.equ FRAME_SIZE, 288

.globl trap_entry
.balign 4
trap_entry:
	csrrw	sp, sscratch, sp
	bnez	sp, .Lfrom_user
	csrrw	sp, sscratch, sp
	addi	sp, sp, -FRAME_SIZE
	sd	x1, 8(sp)
	sd	x3, 24(sp)
	sd	x4, 32(sp)
	sd	x5, 40(sp)
	addi	t0, sp, FRAME_SIZE
	sd	t0, 16(sp)
	j	.Lsave_rest

.Lfrom_user:
	addi	sp, sp, -FRAME_SIZE
	sd	x1, 8(sp)
	sd	x3, 24(sp)
	sd	x4, 32(sp)
	sd	x5, 40(sp)
	csrr	t0, sscratch
	sd	t0, 16(sp)
	csrw	sscratch, zero

.Lsave_rest:
	sd	x6, 48(sp)
	sd	x7, 56(sp)
	sd	x8, 64(sp)
	sd	x9, 72(sp)
	sd	x10, 80(sp)
	sd	x11, 88(sp)
	sd	x12, 96(sp)
	sd	x13, 104(sp)
	sd	x14, 112(sp)
	sd	x15, 120(sp)
	sd	x16, 128(sp)
	sd	x17, 136(sp)
	sd	x18, 144(sp)
	sd	x19, 152(sp)
	sd	x20, 160(sp)
	sd	x21, 168(sp)
	sd	x22, 176(sp)
	sd	x23, 184(sp)
	sd	x24, 192(sp)
	sd	x25, 200(sp)
	sd	x26, 208(sp)
	sd	x27, 216(sp)
	sd	x28, 224(sp)
	sd	x29, 232(sp)
	sd	x30, 240(sp)
	sd	x31, 248(sp)
	sd	zero, 0(sp)

	csrr	t0, sepc
	sd	t0, 256(sp)
	csrr	t0, sstatus
	sd	t0, 264(sp)
	csrr	t0, scause
	sd	t0, 272(sp)
	csrr	t0, stval
	sd	t0, 280(sp)

	mv	a0, sp
	call	trap_rust
	# fall through to the shared restore tail with sp == frame base

.globl trap_restore
trap_restore:
	ld	t0, 264(sp)
	andi	t1, t0, 0x100
	bnez	t1, .Lret_kernel
	addi	t1, sp, FRAME_SIZE
	csrw	sscratch, t1
	j	.Lcommit
.Lret_kernel:
	csrw	sscratch, zero
.Lcommit:
	ld	t0, 256(sp)
	csrw	sepc, t0
	ld	t0, 264(sp)
	csrw	sstatus, t0

	# x3 (gp) and x4 (tp) stay anchored to the kernel's values in this
	# bring-up; user TLS/global-pointer state is not restored yet.
	mv	x5, sp
	ld	x1, 8(x5)
	ld	x6, 48(x5)
	ld	x7, 56(x5)
	ld	x8, 64(x5)
	ld	x9, 72(x5)
	ld	x10, 80(x5)
	ld	x11, 88(x5)
	ld	x12, 96(x5)
	ld	x13, 104(x5)
	ld	x14, 112(x5)
	ld	x15, 120(x5)
	ld	x16, 128(x5)
	ld	x17, 136(x5)
	ld	x18, 144(x5)
	ld	x19, 152(x5)
	ld	x20, 160(x5)
	ld	x21, 168(x5)
	ld	x22, 176(x5)
	ld	x23, 184(x5)
	ld	x24, 192(x5)
	ld	x25, 200(x5)
	ld	x26, 208(x5)
	ld	x27, 216(x5)
	ld	x28, 224(x5)
	ld	x29, 232(x5)
	ld	x30, 240(x5)
	ld	x31, 248(x5)
	ld	sp, 16(x5)
	ld	x5, 40(x5)
	sret
