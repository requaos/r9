/* r9 APEX x86_64 user layout (modeled on sys/src/libstd_r9/ld/).  One
 * load per permission, page-aligned; the ELF and program headers sit in
 * the file before 0x200000 and no load names them. */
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
        *(.data.rel.ro .data.rel.ro.*)
        . = ALIGN(8);
        __init_array_start = .;
        KEEP(*(.init_array .init_array.*))
        __init_array_end = .;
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
        *(.tm_clone_table)
    }
}
