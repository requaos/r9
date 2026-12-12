/*
 * APEX's aarch64 stdarg shim.  Clang's builtins implement the arm64 C ABI;
 * APEX's amd64 header cannot be reused because its va_list is a pointer
 * into the register save area.
 */
#ifndef _STDARG_H
#define _STDARG_H

typedef __builtin_va_list va_list;
typedef __builtin_va_list __isoc_va_list;

#define va_start(v, l) __builtin_va_start(v, l)
#define va_end(v) __builtin_va_end(v)
#define va_arg(v, l) __builtin_va_arg(v, l)
#define va_copy(d, s) __builtin_va_copy(d, s)

#endif
