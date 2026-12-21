.section .text.entry
.globl start
start:
	la	sp, stack	// set the stack pointer
	li	t0, 4096 * 4
	add	sp, sp, t0	// add stack length
	call	main9
1:
	wfi
	j	1b

// Secondary hart entry installed through OpenSBI HSM hart_start:
// a0 = hartid, a1 = opaque (hartid).
.globl secondary_start
secondary_start:
	la	sp, secondary_stacks
	slli	t1, a0, 14
	add	sp, sp, t1
	li	t0, 4096 * 4
	add	sp, sp, t0
	call	secondary_main
1:
	wfi
	j	1b

.bss
.balign 4096
stack:	.space 4096 * 4
.balign 16
secondary_stacks:
	.space 4096 * 4 * 64
