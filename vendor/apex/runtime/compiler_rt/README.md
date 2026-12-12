# compiler-rt quad-precision builtins

AArch64's C ABI makes `long double` IEEE binary128, so APEX's musl-derived
`vfprintf` needs the `__*tf2`/`__*tf3` soft-float helpers for `printf(3)`
even when the caller only formats a `double`.  This directory is the
subset of LLVM compiler-rt 21.1.8's `lib/builtins` that supplies them.

* Upstream: `https://github.com/llvm/llvm-project`
* Source: compiler-rt 21.1.8 `compiler-rt/lib/builtins` and
  `compiler-rt/LICENSE.TXT` (both copied verbatim)
* Compiled into `libapex.a` for aarch64 only; x86_64's x87 `long double`
  needs none of these.
* `fp_mode.c` is compiler-rt's generic round-to-nearest implementation;
  r9's freestanding APEX does not have an `fenv` to query.

The files retain their Apache License v2.0 with LLVM Exceptions headers
and `SPDX-License-Identifier: Apache-2.0 WITH LLVM-exception`.
