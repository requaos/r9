/* An r9 user program's link layout: a static ELF64, which the kernel loads
 * by its program headers (port/src/elf.rs, the loader in x86_64/src/exec.rs;
 * plan 09-18):
 *   - the image begins at 0x200000, on a page.  The ELF header and the
 *     program headers are in the file before it, on a page no load names;
 *   - one load per permission — the text (executable), the rodata (read
 *     only), the data and the bss (writable) — and each starts on a page of
 *     its own, so no page carries two permissions;
 *   - the heap (brk) grows from the page after the image to USTOP: _end is
 *     the bss's end, the highest byte of the image, and the std's allocator
 *     rounds it up to that page;
 *   - the symbols (.symtab, .strtab) stay in the file after the loads for
 *     `cargo xtask symbolize`; no load names them.  The examples' profiles
 *     emit no DWARF;
 *   - the stack is the kernel's (USTACKTOP), not the link's. */
ENTRY(_start)
SECTIONS
{
    . = 0x200000;
    .entry : {
        KEEP(*(.text._start))
    }
    .text : {
        *(.text .text.*)
    }
    . = ALIGN(0x1000);
    .rodata : {
        *(.rodata .rodata.*)
        *(.gcc_except_table .gcc_except_table.*)
    }
    . = ALIGN(0x1000);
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
