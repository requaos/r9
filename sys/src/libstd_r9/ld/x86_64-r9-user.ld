/* An r9 user program's link layout (Plan 9 amd64 a.out, the kernel's
 * loader in x86_64/src/exec.rs):
 *   - the image is mapped at 0x200000 from file offset 0, the 40-byte
 *     header included, so the first instruction sits at 0x200028 and these
 *     40 bytes are what elf2aout overwrites with the header;
 *   - data lands at the next 2 MiB boundary above the text's end (6l's
 *     INITRND), and the file keeps it at offset 40 + textsize;
 *   - the heap (brk_) grows from _end, after bss, to USTOP;
 *   - the stack is the kernel's (USTACKTOP), not the link's. */
ENTRY(_start)
SECTIONS
{
    . = 0x200000;
    .aout.header : { . += 40; }
    . = 0x200028;
    /* _start alone in its section: .text is 16-byte aligned, and the
     * entry must be the segment's very first byte. */
    .entry : {
        KEEP(*(.text._start))
    }
    .text : {
        *(.text .text.*)
    }
    .rodata : {
        *(.rodata .rodata.*)
        *(.gcc_except_table .gcc_except_table.*)
    }
    . = ALIGN(0x200000);
    .data : {
        *(.data .data.*)
    }
    .bss (NOLOAD) : {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        _end = .;
    }
    /DISCARD/ : {
        *(.eh_frame*)
        *(.comment)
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
