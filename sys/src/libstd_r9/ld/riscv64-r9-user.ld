/* An r9 RISC-V user program's link layout: a static ELF64 in the Sv39
 * user window above the kernel's low identity map (USER_BASE =
 * 0x20_0000_0000, 128 GiB).
 *   - the image begins at 0x2000000000, on a page.  The ELF header and
 *     program headers are in the file before it, on a page no load names;
 *   - one load per permission — text (executable), rodata (read only),
 *     data and bss (writable) — each starting on a page of its own;
 *   - _end is the bss's end, the highest byte of the image. */
ENTRY(_start)
SECTIONS
{
    . = 0x2000000000;
    .entry : {
        KEEP(*(.text._start))
    }
    .text : {
        *(.text .text.*)
    }
    . = ALIGN(0x1000);
    .rodata : {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
        *(.gcc_except_table .gcc_except_table.*)
    }
    . = ALIGN(0x1000);
    .data : {
        *(.data .data.*)
        *(.sdata .sdata.*)
    }
    .bss (NOLOAD) : {
        *(.bss .bss.*)
        *(.sbss .sbss.*)
        *(COMMON)
        . = ALIGN(16);
        _end = .;
    }
    /DISCARD/ : {
        *(.eh_frame*)
        *(.comment)
        *(.riscv.attributes)
        *(.llvm_addrsig)
        *(.interp)
        *(.dynsym)
        *(.dynstr)
        *(.hash)
        *(.gnu.hash)
        *(.dynamic)
        *(.got .got.*)
        *(.rela.*)
        *(.plt.*)
        *(.init_array)
        *(.fini_array)
        *(.tm_clone_table)
        *(.data.rel.ro .data.rel.ro.*)
    }
}
