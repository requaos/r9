# r9 unsafe-surface inventory

## Current source — `34ec05da` (Phase 18)

Count one site per explicit `unsafe` **block**, **function** definition or
declaration (including methods), **impl** or **extern block**. An `unsafe
extern "C" fn` is one function; an unqualified declaration inside a foreign
block is not another site. Count nested blocks separately. Also list unsafe
**traits**, **attributes** and function **pointer types** separately so every
`unsafe` keyword is accounted for without calling a signature an operation.

This is the union of tracked Rust source, including tests, host seams, build
scripts, standalone programs and mutually exclusive cfg arms. It counts a file
once even if mounted several times. It does not expand macros, evaluate cfgs,
scan generated output, count assembly instructions or inspect dependencies
outside the checkout. Neither the number of `SAFETY:` comments nor the number
of sites Clippy sees in any one build is a substitute for this inventory.

**1,190 files · 125 paths with sites · 1,332 sites · 1,468 keywords**
including the three additional categories. The seven workspace lint opt-ins
account for **875 sites**
(767 blocks, 77 functions, 19 impls, 12 extern blocks). `riscv64` is counted
separately from those kernel gates; the standalone code is counted even when
it targets another OS. The two planning probes and four vendored Rust files
contribute zero. `sys` below means the remainder after the four named subtrees.

| Source | Blocks | Functions | Impls | Extern blocks | Traits | Attrs | Fn types | Sites (first four) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| .planning | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| aarch64 | 356 | 12 | 2 | 8 | 0 | 11 | 0 | 378 |
| crypto | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| ds | 15 | 9 | 0 | 0 | 0 | 0 | 0 | 24 |
| fossil | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| port | 79 | 23 | 15 | 0 | 1 | 0 | 0 | 117 |
| riscv64 | 22 | 0 | 0 | 0 | 0 | 3 | 0 | 22 |
| sys | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| sys/src/lib/r9-venus | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 2 |
| sys/src/libstd_r9/examples | 205 | 64 | 0 | 2 | 0 | 50 | 2 | 271 |
| sys/src/libstd_r9/overlay | 85 | 45 | 6 | 1 | 0 | 17 | 3 | 137 |
| sys/src/libstd_r9/tests | 12 | 0 | 0 | 0 | 0 | 0 | 0 | 12 |
| tools | 9 | 2 | 1 | 1 | 0 | 26 | 0 | 13 |
| vendor | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| venti | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| x86_64 | 317 | 33 | 2 | 4 | 0 | 22 | 1 | 356 |
| xtask | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| total | 1102 | 188 | 26 | 16 | 1 | 129 | 6 | 1332 |

### Test split within the seven lint opt-ins

Count `tests/`, `port/src/allocator_tests.rs` (mounted under `cfg(test)`),
and sites inside items marked `#[test]` or `#[cfg(test)]` as tests. Include
`cfg(any(test, dev_exec))` in the remainder. This is a source partition, not
a claim that all remaining sites ship. In particular both SIMD backends and
the scalar fallback are present in `ds/src/setops_simd.rs`. The guest probes
under `examples` are programs in their own right, outside this split.

| Crate | Test B/F/I/E | Remaining B/F/I/E |
|---|---:|---:|
| aarch64 | 29/0/0/0 | 327/12/2/8 |
| x86_64 | 53/2/0/0 | 264/31/2/4 |
| port | 49/12/5/0 | 30/11/10/0 |
| ds | 3/0/0/0 | 12/9/0/0 |
| crypto, fossil, venti (each) | 0/0/0/0 | 0/0/0/0 |
| **Total** | **134/14/5/0** | **633/63/14/12** |

### Policy and review boundaries

`[lints] workspace = true` imports `clippy::undocumented_unsafe_blocks =
"deny"` in those seven crates. It checks blocks and impls in the targets
actually linted. It does not prove pointer lifetimes, cross-CPU transfer,
device ownership or the validity of an `unsafe fn` contract. `xtask` and
`riscv64` are workspace members without that opt-in. `crypto`, `fossil` and
`venti` forbid unsafe code at their library roots; this says nothing about
upstream dependencies. `port` depends on both `crypto` and `ds`.

- **Architecture floor.** The two active ports own trap entry, context and
  SIMD state, page tables, frame aliases, executable cache maintenance,
  platform registers and DMA. An alias must remain mapped and owned for the
  whole access. In particular `maplog` supplies `Frames` implementations,
  `proc_mig` handles live leaves and snapshots, and `aead_fault` commits
  pages under the architecture's SIMD guard. `unsafe extern` declarations
  also bind assembly entries and linker symbols. `riscv64` is inventory-only.
- **Portable kernel.** The four approved `port` floors are `globalalloc`
  (arena pointers, copies and allocation traits), `mcslock` (queue links,
  guard borrows, publication and ownership transfer), `devip_waker`
  (`devip/waker.rs`, static slots and the raw waker vtable), and `framestore`
  (`Frames` at line 69; `frame_ref` at 91 requires a live, aligned, initialized
  slot of the requested type). The heap-backed `Frames` implementation is a
  test double. `OnceStatic` acquires a static pointer, but cross-CPU sharing
  still requires a `Sync` payload. `Lock<T>` and `IrqSpinLock<T>` implement
  `Send` and `Sync` without a `T: Send` bound: callers must establish that
  transferring the payload between owners is valid. `BusyCell` has the bound.
- **Data structures.** `ds` permits `tpht` and `setops_simd`. A growing table's
  `Slot::get` borrows from the published pointer; `Retired::drop` reconstructs
  the box. Readers must have quiesced before reclamation, even if a seqlock
  would detect a concurrent change. SIMD dispatch needs the appropriate CPU
  features and a registered save/restore bracket in kernel use. Adding a
  portable floor in either crate requires owner approval.
- **Standard library.** `xtask/src/overlay_lints.rs` separately checks the
  overlay. Under `overlay/files/std/src`, operations belong only in
  `sys/alloc/r9.rs`, `sys/pal/r9/{mod,raw,rt}.rs` and
  `sys/thread_local/key/r9.rs` (allocator, synchronization, syscall ABI,
  runtime/threads and TLS). `os/fd` and `os/r9` may declare unsafe functions
  without performing unsafe operations. The 45 functions include the trait
  declaration at `os/fd/raw.rs:104`. Tests and examples have their own rows.
- **Venus.** `sys/src/lib/r9-venus/src/mapped.rs:81,87` project shared and
  mutable slices. `MappedBlob::map` checks size, non-null base and address
  overflow. `GpuTransport::segattach` (and `FsOps::segattach_fd` behind it)
  must supply one live, initialized, stable, exclusively writable range through
  detach. `&mut self` excludes only borrows through this wrapper. `attach`
  retains the blob until after the detach attempt; `attach_ref` retains the
  context but neither owns the blob nor ties the mapping's lifetime to its
  borrow. These safe traits leave validity and alias exclusion to the transport.
- **Other standalone code.** Guest programs include raw ABI and memory probes,
  `rc` and `factotum`; the std suite also exercises unsafe interfaces. The
  tool sites are in `r9term-android-ffi`: JNI, descriptor ownership, Android
  native window references and surface creation. The NDK declaration at
  `surface_vk.rs:323` is an extern block, not a function.

## Reproduce from the repository root

Use Python 3 with `tree-sitter==0.25.2` and `tree-sitter-rust==0.24.0` on
a clean checkout. The grammar needs two byte-width-preserving workarounds:
mask `unsafe` on foreign **blocks** (then check the original prefix), and
disambiguate borrows of identifiers named `raw` from raw pointer syntax.
The assertions reject parse errors and unclassified macro tokens. The macro
cases here are blocks in assertions and an attribute inside `cfg_attr`.

```python
from collections import Counter, defaultdict
from pathlib import Path
import re, subprocess
from tree_sitter import Language, Parser, Query, QueryCursor
import tree_sitter_rust

lang = Language(tree_sitter_rust.language())
parser = Parser(lang)
query = QueryCursor(Query(lang, '"unsafe" @u (identifier) @id (foreign_mod_item) @ext'))
kinds = dict(unsafe_block='B', function_item='F', function_signature_item='F',
             impl_item='I', trait_item='T', attribute='A', function_type='P')

def test_site(path, node):
    if '/tests/' in path or path == 'port/src/allocator_tests.rs':
        return True
    while node:
        prev = node.prev_named_sibling
        while prev and prev.type in ('attribute_item', 'line_comment', 'block_comment'):
            if prev.text in (b'#[test]', b'#[cfg(test)]'):
                return True
            prev = prev.prev_named_sibling
        node = node.parent
    return False

files = subprocess.check_output(['git', 'ls-files', '-z', '*.rs']).decode().split('\0')[:-1]
totals = defaultdict(Counter)
tests = defaultdict(Counter)
for path in files:
    src = Path(path).read_bytes()
    data = re.sub(rb'\bunsafe(?=\s+extern "C" \{)', b'      ', src)
    data = re.sub(rb'&raw\b(?!\s+(?:mut|const)\b)', b'&r_w', data)
    root = parser.parse(data).root_node
    assert not root.has_error, path
    hits = query.captures(root)
    sites = defaultdict(list)
    nodes = hits.get('u', []) + [x for x in hits.get('id', []) if x.text == b'unsafe']
    for n in nodes + hits.get('ext', []):
        parent = n.parent
        if parent.type == 'function_modifiers':
            parent = parent.parent
        if n.type == 'foreign_mod_item':
            assert src[n.start_byte-7:n.start_byte] == b'unsafe ', path
            kind = 'E'
        elif parent.type == 'token_tree':
            token = n.next_sibling.text[:1]
            assert token in (b'{', b'('), (path, n.start_point)
            kind = 'B' if token == b'{' else 'A'
        else:
            kind = kinds[parent.type]
        sites[kind].append(n.start_point.row + 1)
        if kind in 'BFIE' and test_site(path, n):
            tests[path.split('/')[0]][kind] += 1
    group = next((s for s in ['sys/src/libstd_r9/overlay', 'sys/src/libstd_r9/examples',
                              'sys/src/libstd_r9/tests', 'sys/src/lib/r9-venus']
                  if path.startswith(s + '/')), path.split('/')[0])
    counts = Counter({k: len(v) for k, v in sites.items()})
    totals[group].update(counts)
    if counts:
        print(path, *(k + ':' + ','.join(map(str, sorted(sites[k])))
                      for k in 'BFIETAP' if sites[k]))
print(len(files), 'files')
totals['total'] = sum(totals.values(), Counter())
for group, counts in totals.items():
    print(group, *(counts[k] for k in 'BFIETAP'), sum(counts[k] for k in 'BFIE'))
for crate in ('aarch64', 'x86_64', 'port', 'ds', 'crypto', 'fossil', 'venti'):
    print(crate, 'test', *(tests[crate][k] for k in 'BFIE'),
          'remaining', *((totals[crate] - tests[crate])[k] for k in 'BFIE'))
```

## Current locations

One-based lines of the keyword, grouped by kind; repeated numbers are distinct
sites. Paths with no sites are omitted. `B` block · `F` function · `I` impl ·
`E` extern block · `T` trait · `A` attribute · `P` function pointer type.

```text
aarch64/src/aead_fault.rs B:34,41,56,74,104,124,133,140,146,153,169,179,194,238,243,269 F:25,96
aarch64/src/allocator.rs B:19,52
aarch64/src/cache.rs B:18,27,33
aarch64/src/exec.rs B:616,957,1023,1048,1084,1100,1110,1138
aarch64/src/fault.rs B:239,454,673
aarch64/src/fpu.rs B:212,232,246,252,346,391,404,433,470,520,538 F:206,226
aarch64/src/io.rs B:26,37,49,60,73,83,93,103,113
aarch64/src/kmem.rs B:40,47,54,61,68,75,82,89,96,103 E:5
aarch64/src/main.rs B:127,129,188,308,695,812,831,863 E:118 A:137,678
aarch64/src/maplog.rs B:90,121,127,135,362 I:153,227
aarch64/src/pagealloc.rs B:41,310,404,450,457
aarch64/src/platform/raspi3b/devcons.rs B:46
aarch64/src/platform/raspi3b/mailbox.rs B:153,167
aarch64/src/platform/virt/churngate.rs B:264,296
aarch64/src/platform/virt/devcons.rs B:27,94
aarch64/src/platform/virt/gic/gicv2.rs B:157
aarch64/src/platform/virt/gic/gicv3.rs B:323,327,437,446,453,458,464,471,478,485
aarch64/src/platform/virt/gic/mod.rs B:45,56,67,76,89,102
aarch64/src/platform/virt/pci.rs B:491,504,510,521,532,552,784,877,1012,1204,1246,1407,1645,1665,1722,1737,1948,1956,2003,2014,2023,2055,2085,2211,2225,2509,2728,2988,3307
aarch64/src/platform/virt/pl011.rs B:54,82,114,189,232
aarch64/src/platform/virt/rtc.rs B:52
aarch64/src/pre_mmu/util.rs B:45,58,86,105,123,172,183 F:168,181 A:35,92,101,114
aarch64/src/pre_mmu/vminit.rs B:58,65,72,79,86,93,100,107,114,121,128,135,180,204,249,301,339,449,571,589,599,628,640,645 E:21 A:162
aarch64/src/proc.rs B:598,824,845,862,897,934,966,1875,1919,1993,2078,2140,2183,2487,2630,2638,2706,2762,2850,2881,2952,3013,3052,3117,3122,3130,3330,3373,4478,4533,4546,4587,4731,4753,4982,4995,5149,6113,6143,6181,6668,6743,6777,6810,6893 E:2698
aarch64/src/proc_mig.rs B:106,609,644,895,973,1457,2038,2280,2482,2507,2508,2522,2527,2533,2561,2662,2679,2762,2874,2913,2925,3004
aarch64/src/registers.rs B:336,359,372
aarch64/src/sharedseg.rs B:346,367,382,389,405,512,974,1230,1236,1358,1367,1446,1522,1683,1705,1710,1788,1943,2027,2068,2221,2224
aarch64/src/smp.rs B:209,214,225,234,249,273,289,403,451,519,534,572,588 E:279,436 A:167,257
aarch64/src/swap_arch.rs B:52,69,130,140,205,224,495,513,532,539,558,699,757,1512,1686,1752,1782,1812,1920,3043,3062
aarch64/src/swtch.rs E:56
aarch64/src/syscall.rs B:1361
aarch64/src/textcopy.rs B:40,103,111,138,147,152,160,164,209,216,217,218,225 F:38,100
aarch64/src/trap.rs B:41,63,82,95,108,121,132,212,239,398,662,674,738,805 F:658 E:17 A:393,657
aarch64/src/usermem.rs B:176,189,218,224,236,261,295
aarch64/src/vm.rs B:82,137,462,497,726,738,742,820,826,829,859,865,868,873,926,937,1130,1136,1139,1145,1181,1204,1221,1241,1270,1347,1355,1369,1390,1406,1422,1467,1488,1505,1537,1557,1621,1657,1689,1840 F:1365,1416,1462
aarch64/src/vmdebug.rs B:91,139
aarch64/src/vmm.rs B:50,61,72
ds/src/setops_simd.rs B:61,85,107,129,157,193,231,279,323,368,464,483,502 F:148,187,223,269,316,361,409,422,435
ds/src/tpht/growing.rs B:333,360
port/src/allocator_tests.rs B:22,28,33,63,134,168,197,205,224,245,260,268,286,293,295,300,304,316,321,334,347,351,355,394,456,469,475,478,484,498,508
port/src/devip/waker.rs B:81,131 F:92,98,108,117
port/src/framestore.rs B:91,414,420,428 I:408 T:69
port/src/globalalloc.rs B:36,52,71,101,181,294,360,379 F:50,69,85,129,341,352,355 I:60,119,340
port/src/mcslock.rs B:62,116,177,242,255,275,296,328,336,351,419,433,453,469,509,517,532,587,594 I:204,207,387,390,555,558,607
port/tests/aead_tlv.rs B:46,51,58,64 F:43,49,54,61 I:42
port/tests/devproc_test.rs B:55,60,67,73 F:52,58,63,70 I:51
port/tests/devsd_heap_rank.rs B:119,128,136,144 F:116,124,132,141 I:115
port/tests/two_tier_swap.rs B:164,169,176 I:160
riscv64/src/allocator.rs B:17
riscv64/src/main.rs B:32 A:23
riscv64/src/platform/nezha/devcons.rs B:26
riscv64/src/platform/virt/devcons.rs B:26
riscv64/src/runtime.rs B:33 A:11,28
riscv64/src/sbi.rs B:25,77
riscv64/src/smp.rs B:89,118,168,193,219,225,280,285,308,355,376
riscv64/src/uart16550.rs B:27,43,62,72
sys/src/lib/r9-venus/src/mapped.rs B:81,87
sys/src/libstd_r9/examples/bigblock/src/main.rs B:143,151,157,161,165,169,176,182,186,190,194,209,396,405,421,457,462,477,483,508,511,514,541,603,616,628,636,644,648,658,682,696,717,752,755,770,788,798,820,823,852 F:43,75,86,98,118,164,181,185,200,389,400 A:42,74,85,97,117,199,504
sys/src/libstd_r9/examples/clitest/src/main.rs B:145
sys/src/libstd_r9/examples/elftest/src/main.rs B:152,162,170,175,181,187,198,210,221,227,232,238,244,399,416,472,482,496,507,525,530,565,576,586,595,602,615,940,944,1002 F:76,94,113,133,196,208,219,471,480,493,505 E:262 A:75,93,112,132,1099 P:508,522
sys/src/libstd_r9/examples/factotum/src/main.rs B:411
sys/src/libstd_r9/examples/gateprobes/src/arch_probe.rs B:129,165,293,306
sys/src/libstd_r9/examples/perfbench/src/main.rs B:230,239,248,256,261,267,273,278,285,293,299,305,311,404,411,418,506,563,567,574,579,593,597,601,609,615,621,641,650 F:59,72,86,101,123,151,156,167,179,199,266,272,292,298 A:58,71,85,100,122,150,155,166,178,198,475
sys/src/libstd_r9/examples/proctest/src/main.rs B:318,697,712
sys/src/libstd_r9/examples/rc/src/main.rs B:76,81,89,127,205
sys/src/libstd_r9/examples/ringtest/src/main.rs B:142,156,185,223 A:114
sys/src/libstd_r9/examples/sdtest/src/main.rs B:141,151,159,164,170,176,182,341,347,423 F:65,83,102,122 A:64,82,101,121,957
sys/src/libstd_r9/examples/segshare/src/main.rs B:108,117,125,134,170,178,191,217,235 F:115,123,131 A:143
sys/src/libstd_r9/examples/segtest/src/main.rs B:110,138,152,155,174,177,193,196,202,214,224,226 A:113
sys/src/libstd_r9/examples/semrace/src/main.rs B:172,181,190,198,205,212,218,330,384,406,418,487 F:58,71,85,100,120,125,136,148,197 A:57,70,84,99,119,124,135,147,401
sys/src/libstd_r9/examples/srvtest/src/main.rs B:211,268,367,374
sys/src/libstd_r9/examples/swapstress/src/main.rs B:120,128,134,138,142,146,150,157,163,167,171,263,291,296,300,384,395,414,429,505,547,604,605,623,670 F:52,63,75,95,141,145,162 E:182 A:51,62,74,94,455
sys/src/libstd_r9/examples/synctest/src/main.rs B:445,456,501,649,654,660,669,678,691,717,727,736,786,815,831 F:594,610,631,875,893 A:593,609,630,874,892
sys/src/libstd_r9/overlay/files/std/src/os/fd/owned.rs F:87,172
sys/src/libstd_r9/overlay/files/std/src/os/fd/raw.rs F:104,160,179,317,342
sys/src/libstd_r9/overlay/files/std/src/os/r9/mod.rs F:400
sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs B:100,402,445,449,487,553,561,568,600,617,625,639,665,675 F:587,606,631,646 I:117,394,583 E:66
sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/mod.rs B:185 F:50,59,71,79 I:158
sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs B:478,490,499,505,519,534,638,658,668,677,688,718,730,739,801,841,853,874,899,911,925,934,943,952,960,974,983,990,1000,1008,1015,1026,1033,1045,1056,1069,1088 F:200,219,239,260,282,306,337,354,371,389,408,430,516,530,556,605,655,755,779,908,921 A:199,218,238,259,281,305,336,353,370,388,407,429,555,604,754,778 P:559,608
sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs B:140,265,275,277,290,292,304,306,321,331,334,337,347,363,374,388,417,451,483,487,547,579,609,636,658,667,678 F:136,187,358,480 I:121,125 A:76
sys/src/libstd_r9/overlay/files/std/src/sys/thread_local/key/r9.rs B:70,77,87,109,119,166,172,175,178,206 F:105,116,126,190 P:30
sys/src/libstd_r9/tests/stdsuite/alloc.rs B:107,117
sys/src/libstd_r9/tests/stdsuite/env.rs B:15,24,42
sys/src/libstd_r9/tests/stdsuite/os_r9.rs B:429,466
sys/src/libstd_r9/tests/stdsuite/process.rs B:320,324,326,488,505,527,561,588
tools/r9term/crates/r9term-android-ffi/src/android_host.rs B:246
tools/r9term/crates/r9term-android-ffi/src/jni_bridge.rs B:130,393 A:91,110,143,154,166,185,203,217,234,253,270,341,354,364,376,412,434,446,476,488,502,518,531,548,568,583
tools/r9term/crates/r9term-android-ffi/src/saf_fd.rs B:18,32,40 F:12
tools/r9term/crates/r9term-android-ffi/src/surface_vk.rs B:351,364,412 F:345 I:335 E:323
x86_64/src/aead_fault.rs B:23,38,42,61,80,104,108,123,138,240,261,264,295,302,311,325,370,380 F:33,99,252
x86_64/src/allocator.rs B:23,59
x86_64/src/cache.rs B:41,52
x86_64/src/cpu.rs B:72,83,101,120,152,177,206,256,272,290,312,356,369,417,440,462 F:96,112,145,171,269,286,457
x86_64/src/dat.rs B:179,196,512,520,536,576,593 F:505
x86_64/src/directmap.rs B:623,637,704,713
x86_64/src/exec.rs B:661,992,1815,1818,1924
x86_64/src/fault.rs B:493
x86_64/src/fpu.rs B:335,349,365,392,409,426,435,529,566,613,686,706,718,747,848,866,981 F:329,385
x86_64/src/kstack.rs B:120,171,209,216
x86_64/src/main.rs B:142,156,187,487,516,556,618,631,645,657,798,814,1113,1148 F:508 E:136 A:81,98,101,145,613
x86_64/src/maplog.rs I:45,65
x86_64/src/pagealloc.rs B:33,546
x86_64/src/pio.rs B:6,18,30,47 F:1,13,25,42
x86_64/src/platform/q35/acpi.rs B:727
x86_64/src/platform/q35/churngate.rs B:254,286
x86_64/src/platform/q35/devcons.rs B:39,57
x86_64/src/platform/q35/dmar.rs B:65
x86_64/src/platform/q35/ioapic.rs B:159,166,172,235,278,292
x86_64/src/platform/q35/lapic.rs B:185,195,206,216,253,308,326,375,380,417,441,491,498
x86_64/src/platform/q35/mod.rs B:43,99
x86_64/src/platform/q35/netgate.rs B:251,270
x86_64/src/platform/q35/pci.rs B:396,430,467,474,481,490,974,1112,1118,1124,1130,1136,1146,1153,1230,1235,1240,1245,1250,1255,1270,1491,1715,1764,1926,2104,2183,2247,2262,2503,2511,2558,2569,2578,2607,2729,2749,2774,2794,3040,3367
x86_64/src/platform/q35/rtc.rs B:187
x86_64/src/platform/q35/timer.rs B:144,175,209,230,239,445
x86_64/src/proc.rs B:742,775,807,838,851,878,884,893,1040,1141,1150,1177,1216,1289,1307,1349,1367,1384,1396,1404,1412,1591,1644,1659,1682,1949,1962,1979,2007,2017,2025,2066,2096,2119,2141,3110,3144,3147,3162,3571,3579,3726,3834,3873,3958,4025,4056,4142,4345,5480,5809,6270,6296,6740,6834,6908,7045,7214,7244,7288,7688,7718,7999,8018,8025,8029,8054,8081,8091,8095,8207,8239,8374 F:3927,3940 E:1584,1608 A:3926
x86_64/src/proc_mig.rs B:160,168,176,367,727,1664
x86_64/src/seg.rs B:254,396,427 F:250,390,423
x86_64/src/sharedseg.rs B:346,354,362,380,487,1256,1387,1727,2098,2170,2174,2241,2275,2278,2382,2393,2524,2593
x86_64/src/smp.rs B:146,184,190,201,312,330,352,372,410,422 E:115
x86_64/src/swap_arch.rs B:57,74,345,353,415,431,744,749,926,986,3112,3328,3365,3399,3406,4150,4167
x86_64/src/swtch.rs F:56,92 A:54,55
x86_64/src/syscall.rs B:201,216,1397,2988,3965
x86_64/src/trap.rs B:67,141,635,658,703,713,750,768 F:59,153,182,227,255,421,508,579 A:150,151,180,181,225,226,253,254,419,420,506,507,577,578 P:52
x86_64/src/uart16550.rs B:48,61,82,94
x86_64/src/usermem.rs B:199,212,245,251,263,286,328
```

## Historical audit notes

The following change records describe their respective revisions only. Their
counts, line numbers, policy snapshots and build results are **superseded** by
the inventory above. They preserve the reasoning behind the wrappers, prior
eliminations and the third-party dependency review. References within these
notes to earlier reconciliation or per-file tables refer to the historical
version (`git show 34ec05da:UNSAFE-AUDIT.md`).

<details>
<summary>Revision-specific notes through the native desktop cutover</summary>

**Phase 3 delta (crypto/ and ds/ join, 2026-11-24):** two workspace crates join
the contract (CONTEXT D-09, D-10, D-11, D-12).  `ds/` is per-module forbidden
with `ds/src/tpht/` as its one unsafe-holding module; it adds **1** lint-visible
block (`FlattenedTphtShard::deref_tiny`'s unchecked arena read,
`ds/src/tpht/flattened.rs:440`; re-measured `ds/src/tpht/flattened.rs:473` on
2026-11-24), **0** unsafe impls, **0** unsafe fns, **0**
unsafe extern blocks and **0** test-only blocks.  `crypto/` is crate-level
`#![forbid(unsafe_code)]` and adds **0** sites of every kind.  SAFETY
annotations 152 → 153; ds lint-visible 0 → 1, crypto 0 → 0; the reconciliation
holds.  Neither crate is linked into a kernel in this phase, so the kernel-byte
evidence is unchanged (D-21).

**Phase 4 delta (port links crypto/ and ds/, 2026-11-24):** `port` gains its
dependency on the two crates and the engine lands in the guide's sites
(CONTEXT D-22, D-25).  `port::chan` (with its submodules) and `port::fid` join
`port` as `#[forbid(unsafe_code)]` modules, so nothing in the new wire code can
hold unsafe; no new unsafe-holding module exists, so no IG-D07 approval was
needed.  Re-measured at this commit with the Phase 3 method (lint-visible
unsafe blocks + impls, non-test production): `port` **22** (14 blocks + 8
impls; the module breakdown is `globalalloc` 8, `mcslock` 12, `devip_waker` 2 =
22, one below the 23 the reconciliation table carries from Phase 3, whose own
module breakdown also sums to 22 — the current measured value is 22), `crypto`
**0** (crate-level `#![forbid(unsafe_code)]`), and `ds` **1**
(`FlattenedTphtShard::deref_tiny`'s unchecked arena read, re-measured at
`ds/src/tpht/flattened.rs:473`; the Phase 3 delta's `flattened.rs:440` above is
the old line).  The reversed link is now the fact: `port` depends on `crypto/`
and `ds/`, so the pinned upstream crates' unsafe code is reachable from both
kernel images, including the BLAKE3 SSE2, SSE4.1 and AVX2 routines that are
compiled as scalar code for the soft-float target and never selected.  No new
unsafe site of any kind was added in this phase, and the third-party record is
unchanged.

**Phase 5 delta (x86_64 joins, CORR-05, 2026-11-26):** `x86_64` opts into
`[lints] workspace = true`, becoming the fifth gated crate.  05-03 documented
the 7 aarch64 virtshell sites and the first 24 x86_64 sites (allocator, cpu,
dat, pio, seg); 05-04 documented the remaining 8 (`trap.rs` ×2, `uart16550.rs`,
`proc.rs` ×2 — SMP-03 audit sites, `main.rs` ×3) and flipped the manifest.
Comments and one manifest line only: no unsafe site was added or removed, and
kernel `.text` is unchanged.  The x86_64 per-file inventory below replaces the
legacy table's deleted-file row, and the static lint
contract's R6 now pins the opt-in on both arch manifests with both arch clippy
legs in CI.

**Plan 05-07 delta (SMP-02/03/07/12, 2026-11-26):** `port/src/smp.rs` lands
`#[forbid(unsafe_code)]` (the SmpArch hook boundary, LockRank table, debug
rank stack + watchdog, ShootdownCoordinator — zero unsafe of its own); the one
pointer bridge it needs, the publish-once `OnceStatic<SmpArch>` cell behind
`register_arch`, lives in the `mcslock` floor.  `mcslock` also gains
`IrqSpinLock`/`IrqLockGuard`, `MCSLock::try_lock`, `Lock::new_ranked`,
`Lock::try_lock` and the rank/watchdog hooks (Task 2).  Port 22 → 32,
mcslock 12 → 22, SAFETY 384 → 394 across the plan's commits.  Task 3
(SMP-03): `GlobalQuickAlloc` drops the single-CPU `AtomicPtr::swap` panic
hazard for an `IrqSpinLock<*mut QuickFit>` at `LockRank::HeapAlloc` (80),
with `arena_stats`/`split_census` serialized under it and the census tally
running into fixed stack arrays (no allocation under the lock);
`x86_64/allocator.rs` loses its `static mut` HEAP/ALLOC to SyncUnsafeCell
and both arch allocators lose their unlocked diagnostic reads (aarch64
186 → 184, x86_64 158 → 156, SAFETY 394 → 390); `riscv64/allocator.rs`
keeps its `static mut` init (never gate-compiled; Phase 7 audit horizon)
and only tracks the constructor.

**Plan 05-09 delta (SMP-02/04/07, 2026-11-26):** `aarch64/src/smp.rs` lands
the per-CPU `PerCpu` state (TPIDR_EL1), DTB `/cpus` + `/psci` discovery,
PSCI `CPU_ON`, IRQ mask/restore, TLB flush and the `SmpArch` registration
(10 blocks: the TPIDR_EL1 mrs/deref pair, the BSP TPIDR_EL1 msr, the
write-once cpu_id store, the hvc/smc PSCI call pair, the secondary_start
link-sym read, the DAIF save/restore pair, the two local_tlb_flush arms;
plus 1 unsafe extern block for the `secondary_start` link-sym declaration).
`aarch64/src/main.rs` gains the temporary `secondary_main` spin stub (1
block: the wfi park) and the init_bsp + publish_boot_state boot ordering.
The GIC SGI IPI delivery and secondary-CPU init land:
`platform/virt/gic/mod.rs` gains the `send_sgi` and `init_secondary_cpu`
dispatches (2 blocks: the write-once cell reads), `gicv2.rs` the
`GICD_SGIR` SGI write (1 block: the dsb ishst barrier) and the banked
GICC/ISENABLER0/IPRIORITYR0 secondary init (no new blocks — the existing
RegBlock writes carry the unsafe), `gicv3.rs` the `ICC_SGI1R_EL1` SGI
emission (3 blocks: the dsb ishst + isb barriers and the msr write helper)
and the per-CPU GICR RD wake + SGI frame secondary init (no new blocks —
the existing ICC helpers and RegBlock reads/writes carry the unsafe).
aarch64 184 → 202 blocks, 6 → 7 extern blocks, SAFETY 390 → 408; the
reconciliation holds.

**Plan 05-10 delta (SMP-02/03/11, 2026-11-26):** the aarch64 single-CPU
statics migrate to per-CPU/locked form.  `aarch64/src/proc.rs`: the
`CURKSTACK`/`CURFRAME` no_mangle statics and their three accessor blocks
(`read_curframe`/`write_curframe`/`write_curkstack`) are GONE — trap.S
already reads/writes `PerCpu::cur_frame` via `[tpidr_el1, #0]` (05-09),
and the scheduler's swap now stores atomically into the owning CPU's
`PerCpu` slots (safe code); the `SCHED_CONTEXT`/`SCHED_SEEDED` statics
and the churn profile's `BOOT_CTX` static move into `PerCpu`
(`sched_context`/`sched_seeded`/`park_context`/`sched_stack_top`), with
`sched_context()`'s seed-once block now carrying a per-CPU SAFETY
discipline; `PROC_TABLE` becomes `IrqSpinLock` at `LockRank::ProcTable`
(50) and `SHARED_PAGES`/`RFMEM_FAMILIES`/`SEM_WAITERS` at
`LockRank::VmShared` (30); `Proc::wake_pending: AtomicBool` plus the one
`wake_locked` critical section (flag publish + Blocked→Ready + run-queue
enqueue under PROC_TABLE) and `block()`'s flag-consume close Pitfall 4;
`pick_next` pops `port::sched::RunQueues` via `pop_or_steal` and
`enqueue_ready` wires every Ready transition.  `aarch64/src/fpu.rs`:
`this_cpu()` drops the MPIDR_EL1-indexed `CPUS` static (its `mrs` asm
block is gone) for `&smp::this_cpu().fpu`.  `aarch64/src/pagealloc.rs`:
`PAGE_ALLOC` becomes `IrqSpinLock` at `LockRank::PageAlloc` (70).
aarch64 202 → 198 blocks, SAFETY 408 → 404; the reconciliation holds.

**Plan 05-10 Task 2 delta (SMP-03, 2026-11-26):** the two IRQ-shared
mutable `SyncUnsafeCell` globals in `aarch64/src/platform/virt/` take
ranked `IrqSpinLock`s.  `pl011.rs`: `CONS_RX` is `IrqSpinLock<ConsRx>` at
`LockRank::Console` (100) — the RX IRQ writer, the `cons_rx_drain`
syscall reader, the tick's FIFO poll and the gatedbg peeks all serialize
through it (the four raw cell derefs are gone).  `pci.rs`: `VIRTIO_NET`
is `IrqSpinLock<Option<VirtioNetState>>` at `LockRank::NetIrq` (90) — the
bind publish, `virtnet_tx_post`, `virtnet_ifstats` and the IRQ handler's
ISR/TX/RX/replenish phases run under it, and the handler NEVER holds the
guard across the port-side wake/ingress callbacks (devether
`rx_ingress`/`tx_retired`, devip `note_rx_pending` — their own NetIrq-90
locks would equal-rank-nest, a D-26 violation): RX frames copy to a
2 KiB stack buffer under the guard and ingress after it drops.  The
publish-once cells (`PL011_RANGE`, `PCI_DISCOVERY`, `VIRTIO_NET_INTID`)
stay `SyncUnsafeCell` — write-once-at-boot/read-never-written-again is
not IRQ-shared-mutable state.  pl011.rs 9 → 5, pci.rs 10 → 7;
aarch64 198 → 191 blocks, SAFETY 404 → 397; the reconciliation holds.

**Plan 05-22 delta (SMP-04/07/12, 2026-11-26):** the aarch64 two-CPU
boot wiring lands.  `main.rs`: the 05-09 `secondary_main` wfi spin stub
(1 block) is REPLACED by the real bring-up tail (`gic::init_secondary_cpu`
→ `timer::init_secondary` → `mark_online` → `unmask_irq` →
`enter_sched_loop_from_boot`) — all safe calls, so the block leaves with
the stub; the new code (the `register_port_smp` call, the BSP-side SGI
0/1 enables, `start_secondaries_and_self_check`, `wait_cpu_online`, the
exec_bootstrap DT threading) adds zero unsafe.  `trap.rs`: gains the
`current_sp` primitive (1 block: the mov-from-sp read — the secondary's
sched-stack seed), placed in the trap floor per the wave-3 asm!
consolidation; the SGI 0/1 dispatch arms call safe fns only.
`smp.rs::start_secondaries` now returns the started count (safe code;
counts unchanged).  `proc.rs::enter_sched_loop_from_boot` drops its
`#[cfg(dev_churn)]` gate so the secondary entry can call it (an
attribute change; counts unchanged).  `churngate.rs::bootstrap_and_run`
takes the DT and calls `start_secondaries_and_self_check` after the
prologue (safe code; the churn profile's 2 blocks are unchanged), so
every virt config starts secondaries uniformly.  `platform/virt/timer.rs` gains
`init_secondary`, `raw_counter`/`raw_counter_freq` and the CPU-0-only
TICKS + per-CPU watchdog tick split — all safe (the register accesses
ride the pinned aarch64-cpu crate's safe wrappers).  main.rs 7 → 6,
trap.rs 8 → 9; aarch64 191 → 191 blocks, SAFETY 397 → 397; the
reconciliation holds.

**Plan 05-22 Task 2 delta (SMP-04/09, 2026-11-26):** the `-smp 2` boot
proof surfaced a chain of latent defects, each fixed at the cause.
`main.rs`: `secondary_main` gains the CPACR_EL1.FPEN=TrapNothing write
(safe tock-registers wrapper, mirroring vminit's BSP fix-up — PSCI
CPU_ON enters the secondary with FPEN at its trap-all reset value, so
the first EL0 process scheduled onto CPU 1 trapped EC=0x07) plus ONE
unsafe block (the `isb` that must follow the FPEN write), so main.rs
6 → 7; `exec_bootstrap` starts secondaries only AFTER
`activate_first` published pid 1 Running (claim-then-start — a
secondary in sched_loop would otherwise steal pid 1 inside
exec_into's Ready→Running window and double-run it) — safe code.
`gicv3.rs::init_secondary_cpu`'s redistributor frame selection gains
the HVF fallback: a nonzero GICR_TYPER affinity match stays
authoritative (TCG's userspace GICv3), an all-zero TYPER (the HVF
in-kernel vGIC does not model RD-frame TYPER/WAKER) selects by qemu
virt's cpu-order frame numbering (frame == MPIDR Aff0) — safe code,
counts unchanged.  `trap.rs`: `dispatch_irq` dispatches on the masked
INTID field (`raw & 0x3ff`) and EOIs with the raw IAR — GICv2's
GICC_IAR carries an SGI's source CPUID at [12:10], so a CPU-1 SGI 0
read as 0x400 and fell to "unhandled" (dropping every cross-CPU
resched; qemu's own EOIR masks to 0x3ff at arm_gic.c:1742);
`preempt`/`tick` gain the EL0-origin gate (an idle CPU's stale PerCpu
`current` can name a proc now Running on a sibling — a flagless
Running check rescheduled it off the sibling mid-run); the
synchronous-return note boundary reloads `cur_frame` like the IRQ
path (sys_sleep's yield switches procs mid-dispatch — delivering into
the entry frame wrote the CURRENT proc's note context over the
yielder's frame).  `proc.rs`: `preempt(interrupted_user)` gates on
the trap origin; `reschedule` picks from the RUN QUEUES (pop_or_steal
+ the Ready check), never a raw table scan that could pick a
mid-construction rfork/exec child (Ready-in-table, null frame — the
-smp 2 wild pc=0); exit's root-table + kstack frees move to the
deferred moribund reap (`defer_root_kstack_reap` 1 block + the sched
loop's `reap_moribund` 1 block — under a sibling CPU the old
"nothing allocates until the hand-off" invariant is gone, and a
just-freed kstack page was re-handed-out and written while the
exiting CPU still ran on it), so proc.rs 26 → 28.  `vm.rs`: the
kernel root table's slot-511 recursive dance is serialized across
CPUs by the new `KERNEL_VM` IrqSpinLock at `LockRank::KernelVm` (25 —
below PageAlloc 70, whose allocation runs inside the walk) — two CPUs
building procs concurrently interleaved the save/replace-walk/restore
and wrote PTEs into wrong physical pages (the wild MMIO writes);
`map_to` gains zero unsafe (the lock guard is safe code).
`smp.rs`: PerCpu gains the `moribund_reap` SyncUnsafeCell slot (no new
blocks).  `port/src/smp.rs`: `LockRank::KernelVm = 25` + the table
row (no unsafe).  `aarch64/lib/kernel.ld`: `.bootdata` moves from the
`.text.boot` output section to `.data` — vminit maps boottext+text
with `Entry::ro_kernel_text()` (RX), so 05-09's `publish_boot_state`
writes to the SECONDARY_* globals faulted on a read-only mapping
before VBAR_EL1 was installed (a silent wedge predating this plan,
latent since 05-09); the linker script carries no unsafe tokens,
counts unchanged.  `syscall.rs`: the yield's `preempt(true)` + the
exit_tail deferral call — safe code, counts unchanged.  aarch64
191 → 194 blocks, SAFETY 397 → 400; the reconciliation holds.

**05-23 debug-session delta (2026-11-26, the HVF `-smp 2` fork-sweep
corruption — aarch64-smp2-hvf-corruption):** the scheduler's kernel-stack
handoff became explicit.  `Proc` gains `on_cpu` (a safe AtomicBool: the
kstack-ownership token) and the sched loop's new `release_left_proc`
derefs the per-CPU `current_proc` pointer to read its pid (the ONE new
proc.rs block — the pointer names a PROC_TABLE-resident Proc, slots are
never freed this era, read on the owning CPU under the table lock);
`reschedule` parks this CPU's kernel context with `swtch` (its
`vm::switch` block becomes the `swtch` block — 1:1) instead of
publishing the preempted proc while still on its stack, and `pick_next`
refuses an `on_cpu` proc and carries a debug-build tripwire that panics
when another CPU's `cur_kstack` still names the candidate's stack.
`trap.rs` gains `mask_irq` (+1 block: DAIFSet #2, the sched loop's
entry discipline) and `dispatch_irq` defers `preempt` until after the
GIC EOI (safe reordering — the park makes the pre-EOI call leave the
line active while the preempted proc is off-CPU).  `main.rs`: the
secondary's premature `unmask_irq` before `enter_sched_loop_from_boot`
is gone (safe code, counts unchanged); `platform/virt/timer.rs`'s `tick`
loses its preempt call (safe code).  `port/src/sched.rs`: the new
`RunQueues::any_enqueued` probe (safe code) and its host test.
aarch64 194 → 196 blocks, SAFETY 400 → 402 (proc.rs 28 → 29, trap.rs
9 → 10); the reconciliation holds.

**05-24 follow-up delta (2026-11-26, the x86_64 port of the 05-23
kstack-ownership hardening — 339036f + 665c94e re-keyed, closing the
"Plan 05-12 residuals" deferred item before 05-14's live `-smp 2`
proof):** the same explicit kernel-stack handoff lands on x86_64.
`Proc` gains `on_cpu` (a safe AtomicBool: the kstack-ownership token);
`reschedule` drops its PROC_TABLE publish (state-mark + enqueue) and
only PARKS with `swtch` — its one unsafe block (the swtch) is 1:1 with
the pre-port shape — while the sched loop's new `release_left_proc`
derefs the per-CPU `Mach.current_proc` pointer to read its pid (+1
block: a PROC_TABLE-resident Proc, slots never freed this era, read on
the owning CPU under the table lock); `pick_next` refuses an `on_cpu`
proc (requeue + cycle guard, the pure `owned_pick_give_up` host-pinned)
and carries the debug-build tripwire panicking when another CPU's
`Mach.cur_kstack` still names the candidate's stack (the record rides
beside the TSS rsp0 re-point — rsp0 itself is never the witness: it is
not retracted on the park).  The deferred moribund reap lands:
`Proc::defer_root_kstack_reap` writes the exiting proc's PML4/kstack/
table PAs into the CPU's new `Mach.moribund_reap` slot (+1 block, the
exit_tail contract) and the loop-top `reap_moribund` takes it (+1
block), so `sched_from_moribund` no longer runs after an in-place free
(syscall.rs's call swap is safe code).  `Mach` gains `cur_kstack`,
`sched_from` and `moribund_reap` (safe fields; +1 block for `Mach::init`'s
explicit Option write, the `fpu` pattern); `smp.rs` gains
`cur_kstack_of` (+1 block, debug-only: the tripwire's cross-CPU Mach
deref); `trap.rs` gains `mask_irq` (a safe `cpu::cli()` wrapper, the
sched-loop entry discipline — the dev_churn boot context reaches it
with IF=1) and `dispatch_irq` defers `preempt` until after the LAPIC
EOI (safe reordering; the timer/IPI lines are edge-triggered, so the
Pitfall 5 level-line caveat does not move).  `port/src` is untouched
(`RunQueues::any_enqueued` already served x86_64's fast path).
x86_64 170 → 175 blocks, SAFETY 417 → 422 (proc.rs 27 → 30, dat.rs
6 → 7, smp.rs 10 → 11); the reconciliation holds.  aarch64 counts
unchanged (no aarch64 source touched).

**Plan 05-15 Task 1 delta (MEM-18, D-20, 2026-11-26):** the CPUID-gated
AVX/XSAVE enable lands on x86_64.  `cpu.rs`: gains `cr4` (+1 block: the
mov-from-CR4 read), `write_cr4` (+1 block, +1 fn: the mov-to-CR4 write,
contract: preserve every l.S/trampoline-armed bit) and `xsetbv` (+1
block, +1 fn: XCR0 = 0x7, contract: OSXSAVE first + CPUID-settable bits
only), plus the `CR4_OSXSAVE` constant — the fpu.rs arm path's
primitives.  `fpu.rs`: `FpState` grows to 832 bytes at 64-byte alignment
(the XSAVE header + YMM_Hi128 region; `FpState::DEFAULT`'s xstate_bv = 0
is the XRSTOR64 all-init exec reset); `save_raw` splits into the
format-dispatched FXSAVE64/XSAVE64/XSAVEOPT64 arms (1 → 3 blocks),
`restore_raw` into FXRSTOR64/XRSTOR64 (1 → 2 blocks); `arm_xsave` is the
shared BSP/AP CR4.OSXSAVE + XCR0 arm (+1 block); `init_bsp` carries the
defensive over-832 back-out arm (+1 block: xsetbv(0,1) + OSXSAVE clear —
never taken on conforming hardware, T-05-26); `KernelSimd::drop` gains
the format-gated `vzeroupper` (+1 block: clears kernel AVX residue before
the parked user state restores, AVX-only so gated off the FxSave path).
`init_ap` applies the BSP's published format per-AP with its own CPUID
leaf-1 re-verified (a heterogeneous CPU is a named panic, not a silent
#GP).  All dispatch is on the BSP-published `FP_FORMAT` cell; the
host-test build never arms XSAVE (XSETBV is CPL 0-only), so the tests
exercise the FxSave path permanently.  x86_64 175 → 184 blocks, fns
30 → 32, SAFETY 422 → 431 (fpu.rs 10 → 16, cpu.rs 13 → 16 blocks /
6 → 8 fns); the reconciliation holds.  (main.rs's `init_bsp`/`init_ap`
call wiring and proc.rs/exec.rs/syscall.rs's doc updates are safe code —
counts unchanged.)

**Plan 05-17 delta (MEM-17, D-19, 2026-11-26):** the reserved Roaring SIMD
module lands.  `ds/src/setops_simd.rs` (mounted at the crate root; the module
carries no `#[forbid(unsafe_code)]` so its inline asm can exist) adds the
AVX2 (`x86_64`) and NEON (`aarch64`) `bitmap_and_simd` / `bitmap_or_simd` /
`bitmap_andnot_simd` kernels — three `unsafe fn`, each with one
`core::arch::asm!` block and a concrete `// SAFETY:` contract — plus one
`unsafe` `transmute` block in `run_guarded` that restores the registered
`fn(&mut dyn FnMut())` bracket from its stored address.  Per compiled arch
config that is **4 lint-visible blocks + 3 unsafe fns**; the three
`#[cfg(not(any(x86_64, aarch64)))]` scalar fallbacks add three more unsafe
fns (no blocks) and the `#[cfg(test)]` direct entry points add three
test-only blocks (not lint-gated in a clippy leg).  All SIMD execution is
strictly inside the registered bracket (the arch boot passes
`fpu::with_simd`; `ds/src/setops.rs` stays `#[forbid(unsafe_code)]` and only
dispatches), the x86_64 kernels issue `vzeroupper` on exit, and `qemu64`
(`avx2=off`) keeps the scalar path.  `ds` unsafe blocks, non-test,
production 1 → 5 and unsafe fns 0 → 3 on a compiled config; SAFETY 431 → 435
plus the test-only sites; the reconciliation holds.

**Plan 05-18 delta (MEM-07/10/15/16, D-14/D-15/D-17/D-21, 2026-11-26):** the
aarch64 arch side of the memory architecture lands.  `aarch64/src/vm.rs` adds
`Entry::ro_user_text()` / `Entry::ro_user_data()` and the leaf helpers
(`RootPageTable::leaf_entry_mut`, `retarget_kernel_leaf`, `set_user_leaf`,
`clear_leaf_pte`, `tlbi_vae1is`): each `write_volatile`/recursive walk carries
a concrete `// SAFETY:` contract, and `tlbi_vae1is` is one asm block (pure TLB
maintenance).  `aarch64/src/pagealloc.rs` swaps the bitmap allocator for the
portable `PageAlloc`: two `AtomicPtr` published-at-boot handles (`Box::into_raw`
+ `&*`, SAFETY-documented), one reusable zero-alias retarget, and the one asm
free path (`zero_frame` writes through the alias).  `aarch64/src/fault.rs`
fills RO frames through the `KZERO + pa` alias (one `from_raw_parts_mut` per
page) and adds the live evictor.  `aarch64/src/proc.rs` adds
`evict_user_frame` (PROC_TABLE-held `map_to` clears, SAFETY-documented) and the
shared-text / untouched-data map arms in rfork.  `aarch64/src/usermem.rs` adds
the RAII `PinGuard` (no unsafe: it calls the safe `PageAlloc` pin API).
Net aarch64 non-test delta: **+14 unsafe blocks, +0 unsafe fns** (all
`undocumented_unsafe_blocks`-clean); the reconciliation holds.

**Plan 05-19 Task 1 delta (MEM-14/15/16, D-15/D-16/D-18, 2026-11-26):** the
x86_64 side of the demand pager lands.  `x86_64/src/fault.rs` is new: one
`from_raw_parts_mut` page fill through the boot tables' shared `KZERO` alias
(+1 block, SAFETY-documented) and the ring-3 `#PF` decoder/mapper — the
`pml4_map_user` call itself is safe at this boundary.  `x86_64/src/pagealloc.rs`
swaps the bitmap allocator for the portable `PageAlloc`: two `AtomicPtr`
published-at-boot handles (`Box::into_raw` + `&*`, SAFETY-documented) and one
`write_bytes` zero frame through `KZERO` (+1 block).  `x86_64/src/exec.rs`
DELETES the eager `map_text_eager`/`map_data_bss_eager` bodies and their two
`from_raw_parts_mut` blocks (−2).  `proc.rs` mounts `#[path = "fault.rs"] pub
mod fault` and adds the image identity/`exec_gen` keys, the cache-aware
`free_user_mappings` and the RFMEM dirty-marking arm (no new unsafe).  Net
x86_64 non-test delta: **0 blocks, 0 fns**; the reconciliation holds.

**Plan 05-19 Task 2 delta (MEM-07/10/15, D-14/D-15/D-17/D-21, 2026-11-26):**
the x86_64 live evictor and RAII `PinGuard` land.  `x86_64/src/proc.rs`
adds `pml4_leaf_slot` (one `phys_ptr_mut` pointer derivation, SAFETY-
documented), `pte_swap_zero` (one `AtomicU64::swap` on a live leaf, the
Pitfall-3/T-05-34 atom) and `pte_restore` (one atomic store) — **+3 unsafe
blocks**.  `x86_64/src/usermem.rs` adds the RAII `PinGuard` (no unsafe: it
calls the safe `PageAlloc` pin API; the host-test build pins nothing) and
adds the `resident_phys`/writable-ensure trait surface.  `x86_64/src/syscall.rs`
gains the eight-sleeping-path audit note (no unsafe).  Net x86_64 non-test
delta for the plan: **+3 blocks, 0 fns**; the reconciliation holds.

**Plan 05-11 Task 1 delta (SMP-01/07, 2026-11-26):** the x86_64 dual
xAPIC/x2APIC IPI delivery and AP LAPIC init land.  `acpi.rs`: the MADT
walk records enabled/online-capable processors (type-0 LAPIC and type-9
x2APIC entries) into `Madt::cpus` (capped at `MAX_CPUS` with a counted
`dropped_cpus`) — pure bounds-checked parsing, zero new unsafe.
`lapic.rs`: gains `send_icr` (xAPIC ICR_HI/ICR_LO MMIO pair with the
delivery-status poll; x2APIC `mfence; lfence; wrmsr(0x830)` per Intel
SDM Vol 3A §10.12.9 — T-05-19's mitigation) (+1 block), the
hardware-derived `current_apic_id` (+2 blocks: the IA32_APIC_BASE read
and the EXTD-gated IA32_X2APIC_ID read), and `init_ap` (+2 blocks: the
AP-side IA32_APIC_BASE read-modify-write and the CPUID-gated
IA32_TSC_DEADLINE arm from the BSP's published calibration), plus
`send_init`/`send_sipi`/`send_ipi` over the existing wrappers (safe
code), so lapic.rs 8 → 13.  `timer.rs`: the new `state()` getter reads
the publish-once STATE cell (+1 block), so timer.rs 5 → 6.  x86_64
156 → 162 blocks, SAFETY 402 → 408; the reconciliation holds.  (The
x86_64 per-file inventory header below was stale at 158 — the rows
summed to 156 since 05-07's allocator change; the header now reads the
measured 162.)

**Plan 05-11 Task 2 delta (SMP-01/02/07, 2026-11-26):** the x86_64
SIPI trampoline and SMP bring-up module land.  `ap_trampoline.S` is
position-independent assembly (no unsafe tokens — the file is data to
the linked kernel).  `smp.rs` (new): the trampoline link-sym read and
the `copy_nonoverlapping` into PA 0x8000 (2 blocks), the AP Mach
`alloc_zeroed` + zero-valid reborrow + the five volatile mailbox word
writes (3 blocks), the registry slot reads in `num_online_cpus` and
`apic_id_of` (2 blocks), the IRQ save/restore asm pair (2 blocks), and
the `invlpg`/CR3-reload TLB flush arms (2 blocks) — 11 blocks plus ONE
unsafe extern block (the trampoline link-syms).  `dat.rs`: `mach_ptr`'s
`mov %gs:0` read and `this_mach`'s deref (2 blocks); the Mach layout
itself gains the per-CPU SMP fields with `me: u64` pinned at offset 0
(safe code — `SyncUnsafeCell` doesn't implement zerocopy's FromZeros,
so Mach drops the marker derive; no caller used it, and both
construction sites (l.S zeroing + `Mach::init`, `alloc_zeroed` +
`init_ap_identity`) stand on their own SAFETY text).  `main.rs`: the
`mod smp` mount and the temporary `ap_main` stub (2 blocks: the online
handshake store and the cli/hlt park).  (Baseline correction, not new
code: the main.rs inventory row read 9 — measured 10 at the plan's
base; the row now reads 12.)  x86_64 162 → 178 blocks, extern 2 → 3,
SAFETY 408 → 424 (the +1 past the +15 delta is the same main.rs
correction); the reconciliation holds.

**Plan 05-11 Task 3 delta (SMP-02/07, 2026-11-26):** count-neutral
content change inside existing audited sites.  `trap.rs`'s
`intrspecial` replaces the hardcoded `movabsq $KMACH; cmpq; je` GS-base
test with the canonical kernel-half sign test (`testq %rax, %rax; js`)
— every kernel Mach VA has bit 63 set (CPU 1's Mach lives at a distinct
kernel-half VA the constant compare could never recognize), and every
user GS base is 0 on r9 (the closed syscall list offers no GS-base
write path, and CR4.FSGSBASE is never set), so bit 63 is the exact
discriminator (T-05-20's mitigation).  The IDT already gates all 256
vectors, so the IPI work is dispatch only: `dispatch_irq` arms
`smp::TLB_SHOOTDOWN_VECTOR` (0xF0 → `port::smp::service_shootdown_ipi`)
and `smp::RESCHED_VECTOR` (0xF1 → `proc::preempt`, the tick's existing
reschedule mechanism), both retired by the shared LAPIC EOI tail.  No
new unsafe blocks or fns: trap.rs stays 6 blocks / 9 fns; x86_64 stays
178 blocks, SAFETY 424.  (dat.rs's Task-3-listed surface — the
offset-0 `me` pin and `mach_ptr`/`this_mach` — landed in Task 2's
commit: `start_aps` writes those very fields, so the seam could not
compile split; see the plan's SUMMARY deviations.)

**Plan 05-12 Task 1 delta (SMP-02/03/11, 2026-11-26):** the x86_64
single-CPU-invariant migration (the aarch64 05-10 twin).  `proc.rs`:
`CURRENT_PROC`, `CURFRAME`, `SCHED_CONTEXT`, `SCHED_SEEDED` and
`BOOT_CTX` retire as statics — their state moves to the per-CPU `Mach`
slots (`%gs:0`-indexed: `current_proc`/`cur_frame` atomics,
`sched_context`/`sched_seeded`, and the new `park_context` — dat.rs's
field additions are safe code, its count unchanged).  The CURFRAME
accessor pair and `scheduler_stack_top`'s hardcoded `KMACH` deref are
gone (-3 blocks); `set_tss_rsp0` keeps its one block, now writing the
calling CPU's own `Mach.tss` through `mach_ptr()`.  `PROC_TABLE` is an
`IrqSpinLock` at `LockRank::ProcTable` (50); `SHARED_PAGES`,
`RFMEM_FAMILIES` and `SEM_WAITERS` are `IrqSpinLock`s at
`LockRank::VmShared` (30) — type-level conversions, count-neutral.
`Proc::wake_pending` + `wake_locked` + `sched()`'s flag-consume close
Pitfall 4; `RUN_QUEUES` (`port::sched::RunQueues<64>`) drives
`pick_next`'s `pop_or_steal` and every Ready transition's
`enqueue_ready` (exec.rs's exec_into tail joins the invariant — safe
code).  proc.rs 30 → 27 blocks.  `fpu.rs`: `this_cpu()` reads
`&dat::this_mach().fpu` — the hardcoded `*(dat::KMACH as *const Mach)`
deref is gone (-1 block), 11 → 10.  `platform/q35/pci.rs`: `VIRTIO_NET`
becomes `IrqSpinLock<Option<VirtioNetState>>` at `LockRank::NetIrq` (90)
— the three raw cell derefs (tx_post, ifstats, the IRQ handler) are gone
(-3 blocks; the handler's frame read keeps its one block, now the
locked per-frame stack-copy extraction) — and the 0xCF8/0xCFC config
pair serializes under `PCI_CFG_PORTS` at `LockRank::DevTop` (10)
(T-05-22; count-neutral — the pair's blocks already existed).  pci.rs
28 → 25.  `uart16550.rs`: the dev_exec `cons_rx` ring's three raw
`SyncUnsafeCell` derefs are gone (-3 blocks) — the ring is an
`IrqSpinLock` at `LockRank::Console` (100), and the not(dev_exec)
`rx_echo` sweep serializes under `SERIAL` (same rank) against per-CPU
ticks; the `putb`/`getb` port-I/O pair stays.  uart16550.rs 5 → 2.
`trap.rs`: `dispatch_irq` takes the ring-3-origin `user_interrupted`
gate into `proc::preempt(interrupted_user)` (the 05-22 double-run-tear
gate — an idle CPU's stale per-CPU `current_proc` can name a proc now
Running on a sibling) — count-neutral; the tick's own preempt call
moves to the gated dispatch arm (timer.rs, count-neutral).  `smp.rs`'s
`prepare_block` hook now dispatches to `proc::prepare_block_current`
(safe code).  x86_64 178 → 168 blocks, SAFETY 424 → 414; the
reconciliation holds.

**Plan 05-12 Task 2 delta (SMP-01/07/12, 2026-11-26):** the x86_64 AP
bring-up goes live.  `main.rs`: the 05-11 `ap_main` stub's 2 blocks (the
online store and the cli/hlt park) are replaced IN PLACE by the full
bring-up's 4 — the Mach reborrow, the GS-base MSR writes
(IA32_FS/GS/KERNEL_GS_BASE), the GDT/IDT/TSS Mach init, and the
`arm_syscall_entry` call (SYSCALL MSRs: STAR/LSTAR/SFMASK/EFER.SCE) —
plus the BSP's LAPIC identity publish (safe code).  The
`start_aps_and_self_check` helper runs the publish-once release fence,
`smp::start_aps`, and the boot-time `request_shootdown(None)` proof
(safe code).  main.rs 12 → 14 blocks.  `smp.rs`: `num_online_cpus`
reads the plain `ONLINE_CPUS` atomic (the per-slot Mach deref is gone,
-1 block); `publish_ap_mach`/`mark_cpu_online` are safe code; the AP
self-publishes its Mach slot before its online store (the BSP's
`start_one_ap` no longer registers it).  smp.rs 11 → 10 blocks.
`proc.rs`: `boot_pml4_pa` declares the `bootpml4` link-sym beside
`kernel_half_entries`' (extern blocks 1 → 2; blocks unchanged — the
helper reads only the symbol's address).  `timer.rs`: the per-CPU tick
rework (CPU-0-only TICKS, per-CPU heartbeat, CPU-0 watchdog check with
the TCG/KVM threshold split) is safe code — `cpu::cpuid` carries the
asm.  x86_64 168 → 170 blocks, extern 3 → 4, SAFETY 414 → 417; the
reconciliation holds.

**Plan 05-12 Task 3 delta (SMP-01/03, 2026-11-26):** the cross-tree
`rg -i "single[- ]cpu"` sweep (the plan's audit step) reconciled the
remaining stale references — comment-only, zero unsafe tokens added or
removed anywhere.  Two classes: (a) SAFETY/doc justifications that
rested on single-CPU execution for SHARED mutable state, re-justified
on the real guarantee: `x86_64/syscall.rs`'s `sem_try_acquire` (the
aligned-u32 no-tear + the register→check→block retry loop, the aarch64
05-10 wording), `x86_64/swtch.rs`'s contract (per-CPU context pairs,
never cross-CPU), both crates' `fpu.rs` `kernel_begin_on` (per-CPU CpuFp
ownership + IF=0 on this CPU), `x86_64/fpu.rs`'s selftest slot (runs on
CPU 0 before start_aps), both devcons `set_uart`s and aarch64's
`smp.rs` `publish_boot_state` + `devcons::set_dtb_va` (boot-context
publication BEFORE secondaries start), `aarch64/vm.rs`'s
`root_page_table` guard (per-CPU current TTBR0 / KERNEL_VM-serialized
TTBR1), `aarch64/exec.rs`'s `map_one_user_page` (the proc is
unpublished, no TTBR0 names its table yet), `aarch64/trap.S`'s stale
CURKSTACK sentence (the symbols are PerCpu slots since 05-10),
`port/allocator.rs`'s two census diagnostics (under the heap's
IrqSpinLock since 05-07), `port/devip/proto.rs`'s TCP connect block
(prepare_block/wake_pending, 05-08), and aarch64's `rtc.rs` lazy PL031
map (idempotent publish; the KERNEL_VM lock serializes the map).  (b)
Accurate descriptive references left in place by design: the
"single-CPU defaults" language in `port/src/smp.rs` (the
pre-registration hooks), the migration-history notes in
`port/src/{devip/stack,netif,globalalloc,fid}.rs` and both
`proc.rs`/`main.rs` files, `port/src/devip_tests.rs`'s rejected-design
note, and `raspi3b`'s set_uart (a platform that never starts a second
CPU).  `port/src/devmnt.rs` and `port/src/devssl.rs`'s BusyCell
rationale gained the SMP phrasing (a guard held across a park
spin-deadlocks a contender on ANY cpu).  UNSAFE-AUDIT's own wording is
untouched by this delta (its references are the audit's history);
block/SAFETY counts unchanged from Task 2's.

**AP bring-up debug-session delta (x86_64-ap-bringup, 2026-11-27):** the
COM1 `ap_mark` helper the KVM AP bring-up diagnosis added to
`x86_64/src/main.rs` (8be2d10 — one `unsafe {…}` port-I/O block with its
SAFETY comment, never entered here) is gone again with the markers
(5c22f03, branch `debug/x86_64-ap-bringup`).  Against `main` at
`0e783a0` the branch's whole unsafe-surface change is that one site:
`main.rs` 15 → 14 blocks and 15 → 14 SAFETY comments, every other file
identical (`git grep -c` over both commits: `unsafe` token lines 265 →
264, `// SAFETY:` lines 200 → 199, lint-visible sites 239 → 238 — all
three differences in `main.rs`).  The per-file inventory row below
stands at 14 blocks and its 184-block total is unchanged.  No other
commit on the branch moves an `unsafe` token: the trampoline descriptor
and the AP-start call site are not Rust `unsafe` sites, the timer,
kstack-identity and host-test repairs add none, and the `lapic.rs` edit
only removes two marker calls from inside an existing block.

**Two-CPU kernel-stack delta (fix/x86_64-smp2-kstack, 2026-11-27):** the
per-process kernel-stack window is gone — PML4[400], its three table pages
per proc and the page-by-page stack allocation in `x86_64/src/proc.rs`
carried no `unsafe` of their own, so proc.rs is unchanged at 30 blocks
and its SAFETY count with it.  The replacement, `x86_64/src/kstack.rs`,
adds three sites, each with its SAFETY comment: `init`'s one
`write_bytes` over the boot-reserved arena (lint-visible, counted above:
184 → 185) and, under `cfg(test)` only, the host seam's `alloc_zeroed`
and `dealloc` (test-only: 8 → 10).  `port/src/devcons.rs`'s whole-line
console lock adds none (0 → 0), and neither does `3ff89ab`'s scheduler change (it calls the
existing `read_cr3`/`switch_cr3`; the halt report's new line is a `println!`).

**Direct-map delta (feat/x86_64-memory-model, 2026-11-28):** `x86_64/src/directmap.rs` adds
two lint-visible blocks (185 → 187), each with its SAFETY comment: `init`'s `write_bytes` over a
new table page, and the first-and-last-frame write/read-back that proves each mapped span.  The
rest of the memory work adds none.  `proc.rs` swaps `kernel_half_entries` for `copy_kernel_half`
(30 → 30: one block for one block) and widens `table_entry`/`set_table_entry` to `pub(crate)` for
the map (their blocks are unchanged); `pagealloc.rs`, `maplog.rs` (the mapping index reaches its
node pages through those two accessors), `fault.rs`, `main.rs` and `l.S` add none.  `port/src`
adds none: `palloc.rs`'s sparse pin counts and bounded targets carry no `unsafe`.

**Paths delta (feat/x86_64-paths, 2026-11-28):** `x86_64/src/exec.rs` goes from 5 blocks to 4
(187 → 186 lint-visible): the seed's two blocks, the argument strings and the pointer array
written through the one seed page's alias, become one, `write_stack_bytes`, which writes a byte
span through each eager stack page's alias with its SAFETY comment; the arguments may now run
down through those pages.  One test-only block is added in `syscall.rs` (10 → 11 test-only: the
seeding test's page-by-page read of a mock proc's stack).  The path bound, the process name,
`namec.rs`, `devenv.rs` and aarch64's syscall layer add none.

**CI-gates delta (2026-11-28):** `x86_64/src/directmap.rs` adds two lint-visible blocks
(186 → 188) in `arm_guards`: the zeroing of each page-table page taken from the boot
reservation, and the `invlpg` of each guard page, each with its SAFETY comment.
`x86_64/src/trap.rs` adds one (188 → 189): the CR2 read in the kernel halt report, which
names the faulting address and, on a guard page, the proc that ran off its kernel stack.
`x86_64/src/kstack.rs` keeps its three: `init`'s one `write_bytes` now runs once per slot
over the slot's mapped pages (one block in a loop; the guard page is never touched), and
`arm` adds none — it calls `directmap::arm_guards` and the existing `read_cr3`/`switch_cr3`.
One test-only block is added in `x86_64/src/proc.rs` (11 → 12: the RFMEM sweep test's read of
the mock parent's data page).  `port/src/devpipe.rs` (the piecewise oversized write) and
`port/src/sched.rs` (the steal pin) add none, and aarch64's sweep mirror adds none (216
blocks, as at `9daa0d5`).  `x86_64/src` SAFETY comments 204 → 208, one per new block.

**Evictor delta (2026-11-28):** the live evictors stop walking process logs and act on the
page cache's reverse map instead (`PageCache::evict_one`, `claim` and `insert_or_claim` in
`port/src/pagecache.rs`).  No lint-visible block is added or removed.  `x86_64/src/proc.rs`'s
`evict_user_frame` works through the existing `pml4_leaf_slot`, `pte_swap_zero` and
`pte_restore` helpers (189 blocks, as at `b2d3527`).  `aarch64/src/proc.rs` keeps its one block
in `evict_user_frame` and its one in rfork's shared-text arm, each SAFETY comment re-worded in
place (216 blocks).  Two test-only blocks are added in `x86_64/src/proc.rs` (12 → 14): the
evictor tests' read of a leaf through `pml4_leaf_slot`, and their store of `PTE_D` on that leaf.
`x86_64/src` SAFETY comments 208 → 210.  `port/src/pagecache.rs` holds no `unsafe` and adds
none.

**TPHT mapping log delta (2026-11-28):** x86_64's per-process mapping log leaves its radix tree
for a growing Flattened TPHT built on frames (`x86_64/src/maplog.rs`; `ds/src/tpht/store.rs` and
`growing.rs`).  `ds` keeps TWO lint-visible blocks, neither of them the one it had:
`flattened.rs`'s `deref_tiny` no longer reads its arena slot unchecked — the words live behind
the `TphtStore` trait and the read is the store's checked slot read, which the same `slot_mask`
keeps in range — so that site is gone; `growing.rs` adds two in `Slot`, the atomic pointer to a
table the log owns: `get` dereferences it (sound because the box is released only by `take`,
which takes `&mut self`, as `set` does, so the borrow checker keeps every `get` reference from
outliving it) and `take` releases it (`Box::from_raw` of the pointer the swap took).  Each
carries its SAFETY comment: `ds/src/tpht` SAFETY comments 1 → 2.  `store.rs` and `chained.rs`
hold none.  x86_64 adds one lint-visible block in `maplog.rs` (189 → 190): `frame_ref`, the
reference to a `T` at an offset in a frame the log holds, the one place the frame-backed store
turns a frame address into a reference; every other line of the store reaches its words through
it and the trait's accessors.  The radix tree's `maplog.rs` held none (it read its nodes through
the audited `table_entry`/`set_table_entry`), and the fork's page copy keeps its block, moved
into `rfork_copy_mapping` unchanged.  Test-only blocks are unchanged: the log's tests reach
frames through the seam.  `x86_64/src` SAFETY comments 210 → 211.  `port/src/lib.rs` gains the
`tpht` re-export module under `#[forbid(unsafe_code)]` and no `unsafe`.

**Frame-backed TPHT delta (2026-11-28):** the store and the two-CPU log move out of
`x86_64/src` into `port`, so that aarch64's mapping log and the page cache's table are
built on them; the page cache's table becomes a growing TPHT on frames.  Measured by
the counting rule above — a comment-stripping static scan of each crate, before and
after: the deltas are exact, and where a test item's extent is read from its braces
the scan is the scanner's.

- `port/src/framestore.rs`, the fourth floor module (the uniform policy above):
  **+1** lint-visible block, `frame_ref`, with its SAFETY comment.  The module also
  declares `pub unsafe trait Frames`, the contract an architecture's three functions
  answer (a trait is not a site by the rule; the impls carry the SAFETY comments).
  Its tests add **4** test-only sites (the heap `Frames`: one impl, three blocks).
  Port lint-visible **32 → 33**, test-only +4; `port/src` SAFETY comments 36 → 41.
  `port/src/proclog.rs`, the log over the store, is `#[forbid(unsafe_code)]` and
  holds none: the protocol's danger was never an `unsafe` of its own.
- `x86_64/src/maplog.rs`: `frame_ref` is gone (−1) and `unsafe impl Frames for
  ArchFrames` takes its place (+1); `x86_64/src/pagealloc.rs` loses the page cache
  accessor's `Box::into_raw` deref (−1), the cache being a static now.  x86_64
  lint-visible **190 → 189**; `x86_64/src` SAFETY comments 212 → 211; test-only
  unchanged (the log's tests moved to `port` and hold no `unsafe`).
- `aarch64/src/maplog.rs` (new): `unsafe impl Frames for ArchFrames` (+1) — aarch64
  has no permanent mapping of RAM, so `take` maps the page's `KZERO + pa` alias in
  the kernel table before the address is handed out, `give` tears it down before
  the page goes back (the owner's requirement: back in the allocator it may be
  anyone's page), and `at` is mapped for exactly as long as the frame is held.
  `maplog::selftest`, run once at boot, writes one byte pattern through a taken
  frame's alias (**+1** block, production code under `#[cfg(not(test))]`, with its
  SAFETY comment) and asserts the alias is gone once the frame is given back.
  `aarch64/src/proc.rs` adds `unmap_user` (+1), the fork's
  unwinds; `aarch64/src/exec.rs` adds the unwind of a page whose record could not
  be had (+1); `aarch64/src/pagealloc.rs` loses the accessor's deref (−1).
  aarch64 lint-visible **196 → 199**; test-only +4 (the host seam's three blocks
  and one in a test); `aarch64/src` SAFETY comments 216 → 223.
- `ds/src/tpht` is unchanged in its sites: the two of the growing table's `Slot`
  (the mapping-log delta above), none elsewhere.

**Plan 09-05b — lazily shared segments (2026-12-01; `1f1f1c3`, `e35cfe0`,
`48f803d`).**  `ds/src/tpht` keeps its two sites — `Slot::get`'s
`as_ref` and the table box's one release, moved from `Slot::take` into
`Retired`'s drop — with their SAFETY comments rewritten to the new rule:
*a published table never moves and is not owned again until it is freed*,
so a lock-free read or placement may hold a reference across a step (the
steps take `&self` since this plan; the consumer's lock is the
exclusivity).  No new module in `ds/` holds unsafe.
`x86_64/src/sharedseg.rs` adds **+1** production block: the shared
reference to a slot's box, taken under the slot lock and used after it —
the box stands while the caller holds the handle, since a release finds
no holder while one does; test-only +3 (a leaf read, two through the
seam's alias).  `aarch64/src/sharedseg.rs` adds **+3** production blocks:
the same shared reference; the zero of a new frame through the kernel's
alias before the map can name it; and another holder's leaf cleared as
the evictor clears one — `map_to` of an empty entry under `PROC_TABLE`, a
shootdown before any frame goes; test-only +1 (a mock reached by
pointer).  Each block carries its SAFETY comment (4 and 4).

**Plan 09-06 — TCP and UDP over IPv6 (2026-12-01; `25c4adc`,
`df227e8`): no site.**  The change is in `port/src/devip/` — `port/` is
`#![forbid(unsafe_code)]` — and in the gate drivers.
- The three fixes that precede the series (a written data page leaves the page
  cache; aarch64's fault handler waits an eviction out; the fork's unwind frees
  no frame the cache owns) add no site: `leaf_present` walks the live table
  through `leaf_entry_mut`, and `frame_is_cached` is an ordinary lookup.  The
  counts above are those of the tree with them.

**Plan 17-01 — the clock in the page cache (2026-12-02): no site.**  The
counters are atomics in the Flattened TPHT's reserved header word
(`ds/src/tpht/flattened.rs`: `touch`, `sweep_home`, the header's two nibble
helpers, one read-modify-write each in `insert` and `remove`), the cap is a
`Growth` field (`growing.rs`), the cache's reclaim and its insert-time
eviction are `port/src/pagecache.rs` under `#![forbid(unsafe_code)]`, and
the two architectures register the hooks and set the cap with two ordinary
calls.  `ds/src/tpht` keeps its two sites (`growing.rs`: the retired
table's `Box::from_raw` and the published pointer's `as_ref`) — eight
`unsafe` tokens before and after, none of them this plan's; `cargo xtask
check`'s unsafe gate is green on the tree with it.

**Plan 17-02 — swap at 4 KiB (2026-12-02; `c23947b`..`cd86953`): zero sites in
`ds/` and `port/`; +13 lint-visible sites in `x86_64/` and +20 in `aarch64/`.**
- `ds/`: **0 new sites.**  `ds/src/lz4.rs` is mounted under `#[forbid(unsafe_code)]`;
  `ds/src/tpht/growing.rs::walk_block_held` is safe code; `ds/src/tpht` keeps
  its 8 `unsafe` tokens unchanged.
- `port/`: **0 new sites.**  All four new modules (`kproc.rs`, `swapindex.rs`,
  `swap.rs`, `pageout.rs`) carry `#[forbid(unsafe_code)]`; no fifth floor
  module is added; `smp.rs`, `proclog.rs`, `palloc.rs`, `devpipe.rs`, and
  `devcons.rs` add zero `unsafe` blocks.
- `x86_64/`: **+12 blocks + 1 `unsafe impl`**, all with concrete `// SAFETY:`
  contracts verified by `clippy::undocumented_unsafe_blocks = deny`:
  - `cpu.rs` (+2 blocks): SSE4.2 `crc32q`/`crc32b` inline asm in `crc32c_hw`.
  - `maplog.rs` (+1 `unsafe impl Frames for ArchFramesNoEvict`): non-evicting
    frame supplier for `SwapIndex`.
  - `proc.rs` (+2 blocks): atomic `pte_load` and `pte_test_and_clear_accessed`
    on live leaf PTE slots.
  - `swap_arch.rs` (+8 blocks): publish-once `ENGINE` deref, direct-map
    `copy_nonoverlapping` for page/arena reads and writes (4), RFMEM
    `FamilyArm` member derefs (2), and direct-map page copy (1).
- `aarch64/`: **+19 blocks + 1 `unsafe impl`**, all with concrete `// SAFETY:`
  contracts verified by `clippy::undocumented_unsafe_blocks = deny`:
  - `maplog.rs` (+1 `unsafe impl Frames for ArchFramesNoEvict`): non-evicting
    frame supplier for `SwapIndex`.
  - `registers.rs` (+3 blocks): `ID_AA64ISAR0_EL1` feature read and ARMv8
    `crc32cx`/`crc32cb` inline asm in `crc32c_hw`.
  - `swap_arch.rs` (+12 blocks): publish-once `ENGINE` deref (1),
    `copy_nonoverlapping` through boot-mapped `SWAP_ALIAS_VA` (4),
    `with_user_leaf_mut` / `root_table` derefs under `PROC_TABLE` (5), and
    RFMEM `FamilyArm` member derefs (2).
  - `usermem.rs` (+1 block): per-page pinned user byte read in
    `UserString::copy_from` after residency enforcement.
  - `vm.rs` (+2 blocks): `load_ttbr0_local` (per-CPU `TTBR0_EL1` switch with
    local `tlbi vmalle1; dsb nsh; isb` replacing shared slot-511 mutation on
    `RootPageTableType::User`, `cd86953`) and `ensure_user_leaf_accessed`
    (volatile `AF=1` update + `dsb ishst; isb`).
All three CI clippy legs exit 0 under `undocumented_unsafe_blocks = deny` at
unchanged warning counts (`ds` 2, `port` 43, `x86_64` 16 / `q35cpu` 32,
`aarch64` `virtshell` 50).

**Plan 17-03 — the 2 MiB block class (2026-12-03; `44e11be`..`5667d8f`): zero sites in
`ds/` and `port/`; +25 lint-visible blocks in `x86_64/` (10 in production
code, 15 in tests) and +32 in `aarch64/` (24 and 8).**  Measured with the
counting rule above on every file the plan changed (`0d58675` against
`5667d8f`), comment-stripped lines carrying `unsafe {` and the like, a
`#[cfg(test)]` region counted as test.  Every new site carries its
`// SAFETY:` contract, and the three clippy legs that compile them exit 0
under the workspace's `undocumented_unsafe_blocks = deny`.
- `ds/`: **0 new sites** (no file changed).  `port/`: **0 new sites** in
  the five files the plan changed — `palloc.rs` and `superpage.rs` (the
  block class over `SuperpageResidency`), `pageout.rs` and `swapindex.rs`
  (the whole-block swap and its handle-table entry), `devcons.rs` (the
  `blocks` line of `#c/swap`, `#c/sysstat`'s until 2026-12-04); no fifth floor module.
- `x86_64/` — production, +10:
  - `proc.rs` (+5): `pml4_leaf_slot_with_size` (+2: the page-directory
    slot of a `PTE_PS` entry and the page-table slot, each an address
    into a live table page), `pml4_map_user_2m` (+1), `pml4_pd_slot` (+1),
    `pml4_demote_user_2m_with_table` (+1: the Release store that puts the
    new table under the entry), `pte_swap_zero_block` (+1: the entry as an
    `AtomicU64`); `pml4_leaf_slot` −1, its body having moved into
    `pml4_leaf_slot_with_size`.
  - `sharedseg.rs` (+3): the promotion's copy of the resident pages into
    the block and the one other holder it reaches by pointer under
    `OpArm` (`promote_window`, +2), `demote_window`'s holder by pointer
    (+1), and `pin_for_pager`'s deref of the box's address under
    `SHARED_SEGMENTS` (+1).
  - `swap_arch.rs` (+2): the handle-table frame read and written through
    the direct map (`read_handle_table_frame`,
    `write_handle_table_frame`).
- `aarch64/` — production, +24:
  - `vm.rs` (+8): the leaf walker `leaf_entry_with_size_mut` (+3;
    `leaf_entry_mut` −3, the one walker having replaced the other),
    `with_user_l2_slot_mut` (+3: a live table's L2 slot, reached through
    the per-CPU `TTBR0_EL1` switch), `reclaim_empty_l3` (+4), and
    `fill_demoted_l3_table` (+2: volatile leaf writes).
  - `sharedseg.rs` (+10): `promote_window` (+5: the page copies through a
    kernel alias and holders by pointer under `OpArm`), `demote_window`
    (+3), `pin_for_pager` (+1), `demote_incompressible_block` (+1).
  - `swap_arch.rs` (+5): the handle-table frame's read and write through
    boot-mapped `SWAP_ALIAS_VA` (+2), and the root-table derefs under
    `PROC_TABLE` of `restore_proc_leaf_2m`, `check_and_clear_af_on_proc_2m`
    and `clear_leaf_on_proc_2m` (+3).
  - `proc.rs` (+1): `unmap_user_2m`'s root-table deref.
- In tests, +15 on x86_64 and +8 on aarch64: host mocks reached by
  pointer and direct-map reads and writes of mock frames (the promotion,
  demotion and whole-block swap pins), the block allocator's two mocks
  (`alloc_phys_block`, `free_phys_block`), and the thread-local test
  engine each `swap_arch.rs` serves to `engine()` (`test_engine`), which
  exists only under `cfg(test)`.
All three CI clippy legs exit 0 at `x86_64` 16 / `q35cpu` 32 and
`aarch64` `virtshell` 49 — the 17-02 baseline, less one.  `port` read 46
against 43 at `5667d8f`: three `manual_is_multiple_of` findings in
`port/src/palloc.rs`, cleared by the owner's approved diff `51bdb92`
(no site changes).

**Plan 17-03's follow-ups (2026-12-03; `51bdb92`..`fbd3da8`, after the
records): zero sites in `ds/`, `port/` and `x86_64/`; `aarch64/` +5 in
production code and +1 in tests.**  Measured with the counting rule
above, `8383fc6` against `fbd3da8`, on the six files the three commits
changed.  Every new site carries its `// SAFETY:` contract; the three
clippy legs exit 0 at the baseline counts above.
- `x86_64/` — **0**: the attached list's change under `PROC_TABLE`
  (`sharedseg::push_attached`, `remove_attached`) and the release path's
  table reclaim (`reclaim_emptied_table`, `pml4_pt_is_empty`, over the
  existing `pml4_reclaim_empty_pt`) are safe code over the existing
  walkers.
- `aarch64/` — production, +5: `vm.rs` `with_user_l3_table_mut` (+4: the
  walk's two table derefs, the Level 2 slot, and the Level 3 table it
  names, through the per-CPU `TTBR0_EL1` switch, interrupts off), and
  `proc.rs` `reclaim_emptied_l3` (+1: the current proc's root table by
  pointer, as `unmap_user` reaches it).
- `aarch64/` — tests, +1: the mock reached by pointer in
  `sharedseg::tests::an_attached_list_changes_under_proc_table`.

**The performance reading (2026-12-03; `b96e251`..`b64e1ca`, the twelve
commits after the follow-ups' records): zero sites in `ds/`, `port/` and
`xtask/`; `x86_64/` +1 in tests; `aarch64/` +4 in production code.**
Measured with the counting rule above, `fbd3da8` against `b64e1ca`, on
every file the twelve commits changed (`b64e1ca`, the last of them — the
block walk's second chance — adds none over `d80716c`).  Every new site
carries its `// SAFETY:` contract; the three clippy legs exit 0 at the
baseline counts above.  The branch `perf-port` adds none either
(`5e705f4`..`3238567` against `b64e1ca`: `palloc` stays free of `unsafe`
with the lock-free pin counts, and `OnceStatic::republish` in `mcslock`
is a store).
- `x86_64/` — production, **0**.  The fault and syscall paths lost locks
  and clones and gained none: no `Segments` clone per fault and no
  `PROC_TABLE` for a present leaf (`a91ce2a`), one walk of the table in
  `ensure_user_resident` (`e0d5f0b`), one reading of the pool
  (`2a34694`), and the epoch waiter's ask and spin (`d80716c`) over the
  existing `send_shootdown_ipi`.  A waiter's accessed page is read through
  the existing `pml4_leaf_slot`/`pte_load` wrappers (`af79eac`).
- `x86_64/` — tests, **+1**: `proc::tests::evictor_leaves_a_waiters_accessed_page`
  sets a mock leaf's accessed bit by pointer (`fetch_or` on the slot).
- `aarch64/` — production, **+4**:
  - `proc.rs` (+2): `free_user_mappings`' deref of the proc's root table
    for `free_user_tables` (`6bd3ee3`; behind a null test since
    `e5d864c`, the idiom `check_and_clear_af_on_proc` uses), and
    `evict_user_frame`'s walk of a waiter's leaf through
    `with_user_leaf_mut` (`af79eac`).
  - `vm.rs` (+2): `RootPageTable::take_user_tables`' Level 1 and Level 2
    table derefs through the recursive slot (`6bd3ee3`).
- `aarch64/` — tests, **0**.

The lint contract's R7 (its module documentation) keeps the heap-backed store out
of every kernel crate's production code.

**Scale-closure delta (2026-11-29; the lock fix, the large-memory legs and the four leftovers
of `.planning/SCALE-AUDIT.md` section 10).** Measured with the counting rule above on each
file before and after (comment-stripped lines carrying `unsafe {` or `unsafe impl`); every
new site carries its SAFETY comment, and the clippy legs that compile them exit 0.

- `port/src/mcslock.rs` **22 → 26**.  The lock fix for Miri changes the form of six sites
  (`&mut *self.lock.get()` → `&*self.lock.get()` at `Lock::lock`, `Lock::try_lock`, the
  guards' `Drop`, `IrqSpinLock::lock`, `IrqSpinLock::try_lock`: the protocol needs a shared
  reference, and a `&mut` there was a race of references on a cpu that might not be alone)
  and the four places a guard was built (`&mut *self.data.get()` → `NonNull::new_unchecked`).
  The four new blocks are `LockGuard`'s and `IrqLockGuard`'s `Deref` and `DerefMut`: a guard
  holds the data as a pointer and makes the reference on each deref, because a stored
  `&'a mut T` was still live in the guard's `Drop` after the `Drop` released the lock.
  Miri is clean over every port module that takes these locks (mcslock, proclog, pagecache,
  sched, smp, palloc).
- `port/src/globalalloc.rs` **8 → 11**: `carve_chunk` (the side table's storage — a block of
  the heap's tail written as a zeroed `[Slot; 256]` and returned as `&'static mut`; the one
  place the table's memory is materialized, so `port::allocator` stays `forbid(unsafe_code)`),
  the extent supplier's publication (a `transmute` of the function pointer an atomic
  carries), and `GlobalAlloc::realloc`'s two explicit blocks where it had one.  The `unsafe
  impl Sync for QuickFit` proof is re-worded for what QuickFit holds since the heap grows
  (each extent's base as a `NonNull<u8>`, the chunks as `&'static mut` slices, both reached
  only through `&mut self`).  `port/src/allocator.rs` stays UNSAFE-FREE: its side table is
  indexed through `Index`/`IndexMut`, and its extents carry `NonNull`s they never
  dereference.  Port lint-visible **33 → 40**; `port/src` adds no module that may hold
  `unsafe` — no IG-D07 approval is involved.
- `x86_64/src/allocator.rs` **1 → 2**: the extent supplier's `Block::new_from_raw_parts`
  over the run of frames the page allocator gave, at the address it resolved.
  `x86_64/src/platform/q35/dmar.rs` (new) holds **1**: the volatile read of a unit's Global
  Status Register.  `directmap.rs` keeps its 4 (the device windows go through the `Tables`
  trait and the audited `table_entry`/`set_table_entry`), `platform/q35/pci.rs` keeps its 25
  (the BAR and ECAM accesses are the same sites, reached through `kaddr` wherever the window
  is), and `cpu.rs`, `proc.rs`, `pagealloc.rs`, `acpi.rs`, `mb2.rs`, `main.rs` add none.
  x86_64 lint-visible **189 → 191**; test-only unchanged.  The network clock fix of the same
  day (`timer::millis`, a plain function, and its registration in `main.rs`) adds none.
- `ds/src/roaring.rs` (a `forbid(unsafe_code)` module) and `port/src/palloc.rs` add none.

aarch64's host tests are compiled and run by CI's arm runner (`test-aarch64-host`)
and by nothing on this x86_64 host: the devshell's toolchain carries no
`aarch64-unknown-linux-gnu` standard library, and `cargo xtask test` picks the
architecture crate's leg by the host.  They were run here all the same, under
`qemu-aarch64` with the pinned nightly and a cross linker (the method is in the
debug knowledge base, `frame-backed-tpht`): 74 and 90 tests at the two cfg legs, 72
and 88 at the commit before.

### Userland delta — the r9 std overlay (Phase 9, 2026-11-29; `09-01`)

The first userland code in the tree is not a crate of the workspace: it is the r9
overlay (`sys/src/libstd_r9/overlay/files/std/src/sys/…`), compiled inside `std` by
`cargo -Zbuild-std` (`xtask::std_build`), where the workspace's
`undocumented_unsafe_blocks = deny` cannot reach it.  The policy is the kernel's
(Phase 9's D-08) and it is carried by the files' own attributes, so the build
enforces it: a module that may hold no `unsafe` says
`#![forbid(unsafe_code)]`, and one that may says
`#![deny(undocumented_unsafe_blocks)]` (or `…_unsafe_code` where std's signature
makes the function `unsafe` and the body holds no operation).  Measured in the tree
(`grep` counts of the files):

| Overlay file | Unsafe blocks | Unsafe fns | Other | Its lock |
|---|---|---|---|---|
| `pal/r9/raw.rs` — the syscall wire form: naked `unsafe extern "C"` wrappers (x86_64 `SYSCALL` + aarch64 `SVC #0` since `09-14`), the safe typed calls, `brk` | 7 (12 since `09-05`; 22 since `09-07`; 24 since `09-08`; 27 since `09-09`; 29 since `09-10`; 31 since `09-11`; 35 since `09-19`; 36 since `09-14`: aarch64 `CNTVCT_EL0` in `rdtsc`) | 5 (8 since `09-05`; 9 since `09-07`; 10 since `09-09`; 11 since `09-11`; 12 since `09-16`; 13 since `09-19`; 21 since `09-14`: +8 aarch64 naked stubs `sys0`..`sys5`, `rfork_stack`, `note_handler`) | — | every `unsafe` under a `SAFETY:` comment, by `cargo xtask test`'s overlay lints (since the repair below) |
| `pal/r9/rt.rs` — the entry point in module assembly (x86_64 + aarch64 since `09-14`), the seed block read; since `09-08` the thread backend's raw half (the fork, the packet a join is made of; since `09-11` a child's fork and exec; since `09-16` the fork that starts a thread on the stack of its own) | 3 (17 since `09-08`; 19 since `09-11`; 18 since `09-16`: the trampoline's block went with it; 22 since `09-19`: `adopt`, `borrowed`, `stdio_fd`, `fork_under`; 23 since `09-13`: the thread's pid written into its packet) | 1 (`c_str`; 5 since `09-08`: the naked trampoline, its entry, the packet's free, `Thread::new` — `unsafe` by std's signature; 4 since `09-16`: the naked trampoline is gone) | 2 `global_asm!` (1 x86_64, +1 aarch64 since `09-14`); 2 unsafe impls since `09-08` (`Send`, `Sync`: the join packet) | every `unsafe` under a `SAFETY:` comment, by `cargo xtask test`'s overlay lints (since the repair below) |
| `alloc/r9.rs` — dlmalloc over `brk` and, since `09-17`, a process's large buffers in one shared segment: the userland twin of `port`'s `globalalloc` | 5 (6 before the repair below: one block was unnecessary; 12 since `09-17`; 14 since `09-19`: `left_the_parent`) | 4 (`GlobalAlloc`'s methods) | 2 unsafe impls (`dlmalloc::Allocator`, `GlobalAlloc`; 3 since `09-17`: `Sync` for the arena's cell), 1 extern block (`_end`) | the same |
| `pal/r9/mod.rs` — `init`, `cleanup` (std's signature); since `09-09` `Locked`, the spin lock the sync backend's waiter queue stands on | 0 (1 since `09-09`: the queue behind `Locked`, handed to the caller's closure) | 2 (4 since `09-11`: `setenv` and `unsetenv`, by std's signature) | 1 unsafe impl since `09-09` (`Sync` for `Locked<T>`, `T: Send`) | the same |
| `thread_local/key/r9.rs` — the key protocol's `set`, `get`, `destroy`; since `09-08` the table each thread finds through its Tos page | 0 (10 since `09-08`) | 3 (4 since `09-08`: `run_dtors`) | — | the same |
| `pal/r9/os.rs`, `pal/r9/r9err.rs`, `io/error/r9.rs`, `random/r9.rs`, `stdio/r9.rs`, `args/r9.rs`, `fs/r9.rs` (since `09-07`), `io/is_terminal/r9.rs` (since `09-07`), `thread/r9.rs` (since `09-08`), `futex.rs` and `waiters.rs` (since `09-09`), `family.rs` (since `09-13`), `time/r9.rs` (since `09-10`), `process/r9.rs` and its `waitmsg.rs`, `env/r9.rs`, `pipe/r9.rs` (since `09-11`), `net/connection/r9.rs` and `net/hostname/r9.rs` (since `09-12`) | 0 | 0 | — | forbid unsafe code |
| Signature directories (since `09-19`, D-22): `os/fd/{mod,raw,owned}.rs` and `os/r9/{mod,fs}.rs` — `unsafe fn` declarations only, no operation | 0 | 8 (`os/fd/owned.rs` 2, `os/fd/raw.rs` 5, `os/r9/mod.rs` 1) | — | `#![deny(unsafe_op_in_unsafe_fn)]` + `xtask/src/overlay_lints.rs` (`SIGNATURES`) |

**16 unsafe blocks, 15 unsafe fns, 2 unsafe impls, 1 extern block, 1 `global_asm!`**
(21 and 18 since plan `09-05`; 31 and 19 since plan `09-07`, both below; 30 and 19 since
the repair of 2026-12-04, below; 56 blocks, 24 fns and 4 impls since plan `09-08`, below;
60 blocks, 25 fns and 5 impls since plan `09-09`, below; 66 blocks and 28 fns since
plan `09-11`, below; 65 blocks and 28 fns since plan `09-16`, below; 72 blocks and 6 impls since plan `09-17`, below; 82 blocks, 37 fns and 6 impls since plan `09-19`, below; 83 blocks since plan `09-13`, below) —
none of it in the kernel's counts: no kernel byte changed.  The floor modules are
`raw`, `rt` and the allocator's.  D-08 named `raw`, `rt` and `tls`: the `tls` floor
was not needed — the key table sits behind `std`'s own mutex and its operations
hold no unsafe block — and the allocator's took its place, as `globalalloc` is a
floor in `port/`.  The error table (`r9err.rs`) was built the same way.  Every
block carries its `SAFETY:` comment; the allocator impls carry theirs on the
`impl`.  A new floor module among these is the owner's approval, as in `port/`.

**Since plan `09-08` (2026-12-04) the floors are five, as they were.**  The `tls` floor the
paragraph above says was not needed is needed now: a table per thread is reached through a
raw pointer in the Tos page, so `thread_local/key/r9.rs` holds ten blocks.  The thread
backend's raw half — the fork, the stack's two segments, the packet a join is made of and the
handshake on it, the thread's first instructions on its own stack — is in `rt`, a floor the
plan names; `Thread::new` is defined there too, for the reason `pal/r9/mod.rs` is a floor
(it is an `unsafe fn` by std's own signature, every backend's is), and `sys/thread/r9.rs`
re-exports it and says `#![forbid(unsafe_code)]` — the split the plan drew (its floors:
"`rt`/`tls`").  No floor was added.  The first draft of the plan made `thread/r9.rs` a sixth
one; the rule here is why it does not.

**Correction, 2026-12-04 (plan 09-07's verification — `09-07-SUMMARY.md`, "Found while
verifying").**  The paragraph above says the build enforces these attributes.  It does
not.  cargo compiles every crate `-Zbuild-std` rebuilds with `--cap-lints allow` (the
rustc commands `cargo rustc … -v` prints carry it — `std`, `core` and `alloc` alike), and
under that cap no lint fires from any source: a probe with a deliberate `unsafe` block in
`fs/r9.rs` (which says `#![forbid(unsafe_code)]`) and an undocumented one in `raw.rs`
(which says `#![deny(undocumented_unsafe_blocks)]`) built clean.  So since plan 09-01 the
locks in the last column have been declarations, counted here by grep and never read by
the compiler.  Two defects lie under that: `undocumented_unsafe_blocks` is not a
rustc lint at all — it is clippy's (the kernel's lint legs'
`clippy::undocumented_unsafe_blocks`), and rustc answers `unknown lint` to it — and
`undocumented_unsafe_code`, the name in two files above, is no lint at all (the
paragraph's "or `…_unsafe_code`" was wrong).  What the cap hid, by one build with it
lifted: three errors by std's own `#![deny(fuzzy_provenance_casts)]`
(`library/std/src/lib.rs:248`) against the overlay's integer-to-pointer casts
(`alloc/r9.rs:60`, `rt.rs:61`, `thread_local/key/r9.rs:64`) and 21 warnings (the unknown
lints, two unused imports, an unnecessary `unsafe` block, and the floors built ahead of
their plans).  The counts in this section are right as counts.  The repair — the cap
lifted for the crate `std` and the overlay clean under it — is the commit after these
records.

**Repaired, 2026-12-04 (the commit after `c343c05`).**  Two locks, because the overlay
is compiled inside a crate cargo rebuilds:

- **rustc's own lints, enforced by the build.**  `cargo xtask std` sets
  `RUSTC_WRAPPER` to the xtask binary and `R9_XTASK_RUSTC_WRAPPER=1` on its cargo; cargo
  re-enters the binary for every crate it compiles, and the wrapper drops
  `--cap-lints allow` from the `std` crate's command alone
  (`xtask/src/std_build.rs`: `uncapped`, `wrap_rustc`, two tests).  Every other crate's
  command is passed on as cargo wrote it.  The proof, both ways on the same probe: on
  `68df1f0` a deliberate `unsafe` block appended to `fs/r9.rs` built clean; with the
  repair it is `error: usage of an `unsafe` block`, the level defined by the file's own
  `#![forbid(unsafe_code)]`.  A deliberate integer-to-pointer cast in `raw.rs` is
  likewise `error: strict provenance disallows casting integer`, by std's own
  `#![deny(fuzzy_provenance_casts)]`.
- **the SAFETY comments, by `cargo xtask test`.**  clippy's rule cannot reach the
  overlay, so `xtask/src/overlay_lints.rs` reads it: a file that holds `unsafe` is one
  of the five named floors or fails; a floor that holds none fails; every other file
  says `#![forbid(unsafe_code)]` or fails; every `unsafe` block, function, impl, trait
  or extern block has a `// SAFETY:` comment above it — or, a function, an impl or a
  trait, a `# Safety` section — or fails.  Since plan 09-19 (D-22), the root is the
  whole `std/src` and a third category — `SIGNATURES` (`os/fd`, `os/r9`) — may declare
  `unsafe fn` signatures under `#![deny(unsafe_op_in_unsafe_fn)]` with zero unsafe
  operations; no new floor module was added.

What the lifted cap showed, and what was done (the overlay builds with no warning from
`std` now):

- the three casts.  `rt.rs` kept `argv` as an address in an atomic and cast it back:
  it is an `AtomicPtr` now, a pointer throughout.  The key table kept its values as
  addresses: they are `AtomicPtr<u8>`s now.  The allocator's new span has no pointer
  to come from — it is memory the kernel's `brk` named by address — so `grow` converts
  it with `ptr::with_exposed_provenance_mut`, as std's other backends do with what
  their kernels hand back (xous, solid, motor); the cast is named, not hidden.
- the five unknown lints are gone (`alloc/r9.rs`, `raw.rs`, `rt.rs` said
  `undocumented_unsafe_blocks`; `pal/r9/mod.rs`, `thread_local/key/r9.rs` said
  `undocumented_unsafe_code`); the rule is the test's.
- `alloc/r9.rs`: `(&raw const _end).addr()` needed no `unsafe` block (5 blocks, not 6);
  the `GlobalAlloc` impl and its four methods had no `SAFETY:` comment above them —
  the comments stood inside the bodies, a line away from the blocks they explained.
  They stand where the rule reads them now.
- `r9err.rs` imported `Ordering` twice; `fs/r9.rs` mounts upstream's
  `fs/unsupported.rs` by path, whose own `common::Dir` import is unused here (the
  module's `#[expect(dead_code, unused_imports)]` names both).
- `raw.rs` allows dead code at the module, said why: its wrappers are built ahead of
  the plans that call them, and a raw program includes the file by path and calls what
  `std` does not yet (so `#[expect]` would be unfulfilled there).  `pal/r9/os.rs`'s
  `page_size` was the same case, one item: allowed, with the plan that wires it — plan
  `09-08` wired it, and its allow is gone.

The first paragraph of this section stands as it was written, for the record of what
was believed; its "so the build enforces it" is true since this repair and was not
before.

### Exit-sweep delta — a dead process's table slot is used again (Phase 9, 2026-11-30; `09-02`)

Measured with the counting rule above on `fbed249` and `53dafea` (the comment-stripping
scan of every file, before and after); the clippy legs that compile the changed code
exit 0 at their usual counts.

- `x86_64/src/proc.rs` **29 → 27** blocks.  The two dereferences of a raw parent pointer are
  gone with the pointer: `Proc.parent` is a `ParentRef` — the table slot and the pid — and
  `post_wait_record` finds the parent under `PROC_TABLE` through the guard, where before it
  dereferenced the pointer; the wedge dump reads the pid off the locked payload, where before
  it followed the pointer behind a range check.  The exit sweep itself holds no `unsafe`: the
  reap record carries the slot and the pid, and `free_dead_slot` takes the `Proc` out under
  the lock and drops it after.
- The six blocks of brk's family arm (`rfmem_brk_set`) are the same sites with another
  argument (counted again with plan 09-03 on 2026-11-30: six, where this entry and
  the commit's message first said four).  They said the slots are never freed; a slot
  is freed now, so they say what makes a member the arm's: `FAMILY_ARMS` is raised
  before the family is read, and a member that
  leaves (exit or exec) leaves the family first and waits the arms out before it touches its
  own mappings.  So do the three that named the never-freed slot for the owning CPU's current
  pointer (`release_left_proc`), the guard's dereference and `pick_next`'s context: a slot is
  emptied only by the sweep, on the CPU that ran the exit, after its hand-off.
- `x86_64/src/kstack.rs` **3 → 4**: `free` zeroes a returned slot's mapped pages before the
  slot's bit clears — a slot is handed out again since the sweep, and `init`'s zeroing was
  once, at boot.  The guard page below the slot is not touched.
- x86_64 lint-visible **191 → 190**; `x86_64/src` SAFETY comments **212 → 212** (two fewer
  in production, one more in `kstack.rs`, two more in tests).  Two test-only blocks are added
  in `x86_64/src/proc.rs`: the arm test's read of a member's pid, and the leaver's
  dereference of the child it alone holds.
- `port/src/pagecache.rs` gains `PageCache::rmap_count_for` — a read under `PAGE_CACHE`
  alone, with no `unsafe` — for the sweep's assertion over the reverse map, which is a
  `debug_assert!` in `free_dead_slot` and adds none.  The `port/src` edit is the owner's
  approval of 2026-11-30 (`5517368`); port lint-visible stays 40.  aarch64 adds none: its
  sweep is plan 09-03.

### Exit-sweep delta, aarch64 — and the kernel-stack windows (Phase 9, 2026-11-30; `09-03`)

Measured with the comment-stripping scan on `328e0f9` and `e3a4b2e`, before and after.

- `aarch64/src/proc.rs` loses two production blocks: the dereferences of the raw parent
  pointer — `post_wait_record`'s and the wedge dump's — gone with the pointer
  (`Proc.parent` is a `ParentRef`, found under the lock).  The sweep itself (`reap`,
  `free_dead_slot`) holds no `unsafe`: the slot is taken out under the lock and the
  `Proc` dropped after it.  The six blocks of brk's family arm (`rfmem_brk_set`) are
  the same sites; five of their SAFETY comments say what makes a member the arm's
  (`FAMILY_ARMS`), where they said the slots are never freed — the sixth, the zeroing
  of a growth page through its kernel alias, is as it was; so do the four that named
  the never-freed slot for the owning CPU's current pointer, `reschedule`'s saved
  context, the guard's dereference and `pick_next`'s returned pointers.
- `aarch64/src/kstack.rs` (new) holds **none**: the kernel table is edited through
  `vm`'s wrappers (`map_phys_range`, `clear_kernel_leaf`), whose own blocks are
  counted under `vm.rs`.
- By the scan: aarch64 production blocks **207 → 205**, test-only **20 → 23** (the
  arm test's read of a member's pid and its two dereferences of a member it alone
  holds); `aarch64/src` SAFETY comments **222 → 223** (two fewer in production, three
  more in tests).  Clippy on virtshell, virtcpu and virtchurn: 51, as before.
- `port/src` and `x86_64` add none.

### Wall-clock delta (Phase 9, 2026-11-30; `09-04`, part A)

- `x86_64/src/platform/q35/rtc.rs` (new) holds **1** block: `read_register`'s port I/O —
  the index byte out at 0x70, the data byte in at 0x71 — with its SAFETY comment.  The
  register decoding, the calendar arithmetic and the TSC anchoring hold none (rdtsc is
  `cpu.rs`'s).  x86_64 lint-visible **190 → 191**; `x86_64/src` SAFETY comments
  **212 → 213**.
- `#c/bintime`'s half (`port/src/devcons.rs`, `2e9b314` — the owner's approval of
  2026-11-30) adds no `unsafe`: the record is built with `to_ne_bytes`, the clock hook
  is a plain function pointer behind the pid hook's lock, and the boot self-tests
  (each `main.rs`) only call it.  aarch64's `rtc.rs` refactoring adds none.

### Attached-segment delta (Phase 9, 2026-11-30; `09-05`)

- **No production `unsafe` is new in either kernel.**  x86_64 (`9af4f47`, `fcb52eb`,
  `9c8411e`): the family's paths call the existing leaf, map and unmap helpers, and
  `attach.rs` is pure arithmetic.  aarch64 (`b263d7c`, `9c8411e`): release and exec's two
  halves reuse `unmap_user` and the active-table helper `fault::map_active_user` (now
  `pub(crate)`), and the first touch's fill is the block that filled bss's pages before.
  The comment-stripping count (blocks / unsafe fns, non-test): x86_64 177 / 22 and
  aarch64 205 / 8, as before the plan.
- **In tests:** x86_64's `proc::attach_tests` holds two blocks (a leaf read through the
  mock seam's slot pointer; a child reached as its own CPU would reach it), aarch64's
  four (a mock proc reached by pointer outside the table lock); each with its SAFETY
  comment.  Test blocks: x86_64 35 → 37, aarch64 23 → 27.
- **The overlay's floor** (`pal/r9/raw.rs`, `270b887`): five blocks, each with its
  `SAFETY:` comment — `rfork` (an `unsafe fn`: the call returns in two processes),
  `segdetach` and `segfree` (`unsafe fn`s: they take mappings and their contents away),
  `await_child` and `segattach` (safe).  `raw.rs` 7 → 12 blocks, 5 → 8 unsafe fns; the
  floor gains no module.
- **The tree's first raw program** (`sys/src/libstd_r9/examples/segtest`, `270b887`): a
  program, not a floor — twelve blocks (volatile reads and writes of the segments' own
  pages, the floor's unsafe calls, one `from_utf8_unchecked` over the kernel's own
  NUL-terminated text) and one `global_asm!` entry, every block with its SAFETY comment;
  the workspace's deny cannot reach an example crate, and the floor's own deny is a lint
  only the compiler's crates know.  It compiles inside no kernel count.

### Filesystem delta — `std::fs` over Plan 9 files (Phase 9, 2026-12-04; `09-07`)

Measured by the table's grep counts on the tree with plan 09-07; the kernel's counts do
not move — no kernel byte changed (the plan touched no file under `port/`, `x86_64/` or
`aarch64/`).

- **The overlay's floor** (`pal/r9/raw.rs`): ten blocks, each with its `SAFETY:` comment —
  `chdir`, `create`, `remove` and `wstat` (safe: a name is checked here to be NUL-terminated
  with no NUL inside it, through the one helper `name` that `open` and `segattach` use now
  too), `fd2path`, `stat` and `fstat` (safe: a buffer and its size, the size checked to be
  an int's), `fwstat` and `dup` (safe), and `seek` (safe: the new offset is written through
  a `&mut u64` the wrapper owns for the call).  One more naked wrapper, `sys3` — an
  `unsafe fn` with no block, the three-argument trap that `create`, `fd2path`, `stat`,
  `fstat`, `wstat` and `fwstat` needed.  `raw.rs` 12 → 22 blocks, 8 → 9 unsafe fns; the
  floor gains no module.
- **The two new backends hold none**: `sys/fs/r9.rs` (`File`, `OpenOptions`, the stat(5)
  decoder, `ReadDir`, the `wstat` family, the copy; `#![forbid(unsafe_code)]`, which the
  build has read since the repair the userland section records — at this plan's
  verification it did not) and
  `sys/io/is_terminal/r9.rs` (the console by `fd2path`; the same lock).  Where a path comes
  back from the kernel as bytes, it is an `OsString` by the crate's own safe conversion
  (`OsString::from_inner(Buf::from_inner(bytes))`), where `from_encoded_bytes_unchecked`
  would have been the unsafe one; a record is decoded by indexing a fixed buffer under a
  length check.
- **The example** (`sys/src/libstd_r9/examples/fstest`, the gate's leg) is a program with
  `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 31 unsafe blocks, 19 unsafe fns, 2 unsafe impls, 1 extern block,
  1 `global_asm!` (21 and 18 before the plan).

### Thread delta — `std::thread` and thread-locals over `rfork` and the Tos page (Phase 9, 2026-12-04; `09-08`)

Measured on the tree with plan 09-08 by the scanner that holds the overlay to its rule
(`xtask/src/overlay_lints.rs`: `sites`, `undocumented`, `findings` — the last empty), so
these are the counts the rule reads.  The floors are the five they were; what moved:

- **`pal/r9/rt.rs`** (3 → 17 blocks, 1 → 5 unsafe fns, + 2 unsafe impls): the thread
  backend's raw half.  `spawn` — the stack segment and its guard by `segattach`, three
  unwinds of the packet on a refusal, `rfork(RFPROC|RFMEM|RFNOWAIT)`, the trampoline's call
  in the child, the spawner's two `segdetach`s (8 blocks); the naked trampoline
  `r9_thread_start` and its entry `thread_entry` (2 unsafe fns, 1 block); the packet's
  `free` (an unsafe fn and its block); `JoinPacket::enter`, `exit`, `join` and its `Drop`
  (4 blocks); `Thread::new`, `unsafe` by std's signature with no operation (the case
  `pal/r9/mod.rs` is a floor for); and `Send` and `Sync` for the join packet, whose bytes
  are the family's shared heap.  Each under its `SAFETY:` comment or `# Safety` section.
- **`thread_local/key/r9.rs`** (0 → 10 blocks, 3 → 4 unsafe fns): the table each thread
  finds through the pointer in the top of its own Tos page (`USTACKTOP - 8`, a safe fn
  returning the slot's address, converted with `ptr::with_exposed_provenance_mut` — the
  kernel's own address, as the allocator's new span is).  `table` (read, write),
  `reset`, `set`, `get`, `destroy_tls` (3), `run_dtors`; the key protocol's three unsafe
  fns and `run_dtors`.  `register_dtor` needed no `unsafe` at all: the list is an
  `AtomicPtr` and the pushes compare-exchange.  `destroy_tls` is a safe fn: it acts on
  the calling thread's own table, and a second call finds none.
- **`pal/r9/raw.rs`** (22 → 24 blocks): `sleep` and `rendezvous`, safe, two blocks; and
  four more words for the kernel's (`SG_RONLY`, `RFPROC`, `RFMEM`, `RFNOWAIT`).
- **`sys/thread/r9.rs` holds none**: it re-exports `rt::Thread` and
  `DEFAULT_MIN_STACK_SIZE`, and holds the backend's safe functions — `available_parallelism`
  (it reads `#c/sysstat`, Plan 9's file since 2026-12-04, and counts its lines; the read is
  `raw`'s), `current_os_id`, `sleep`, `yield_now`.
  `#![forbid(unsafe_code)]`.
- **The kernel** (`x86_64`): two host tests, five blocks in test code and nothing else —
  `the_seed_leaves_the_tos_page_top_to_userland` (`exec.rs`: one, the Tos page read through
  the kernel alias) and `an_rfmem_fork_keeps_the_tos_page_and_a_memory_segment_the_childs_own`
  (`proc.rs`: four, a byte written and read in each of the parent's frames, the child's and
  the parent's again).  No path that runs changed: the kernel's unsafe surface outside
  `#[cfg(test)]` is what it was.
- **The example** (`sys/src/libstd_r9/examples/thrtest`, the gate's leg) is a program with
  `std`, not a floor: it holds no `unsafe` at all (the span a thread fills is `Box::leak`'d
  to the thread and returned through the join).
- **The overlay's totals**: 56 unsafe blocks, 24 unsafe fns, 4 unsafe impls, 1 extern block,
  1 `global_asm!` (30, 19 and 2 before the plan).

What the backend rests on, in the kernel: a `memory` segment is copied for an `rfork` child
and never shared (a thread's stack is its own); the Tos page is a fresh copy (a thread's
thread-local pointer is its own); under RFMEM a data page is the parent's frame (the heap is
the family's); the kernel moves every family member's break together when one grows the
heap, the growth pages born shared.  The two tests pin the first three.

What it leaves open (none of it corruption observed; each is a limit of this plan, to the
plan's summary): `std`'s mutexes and condition variables stay single-threaded until plan
09-09, so threads must not contend on them (the standard output's lock and the error
table's among them); a thread that panics dies alone and its joiner waits (the profile
aborts); a thread killed holding the allocator's spin lock leaves the family's heap locked
(nothing under that lock can fault but a stack's guard); and a kernel finding for the owner,
read from the code: the family's break arm checks the caller's attached segments alone, so a
sibling's attached segment above the family's break would be mapped over, page by page, by
a growth.  The thread stacks hang from the top of the heap's room — `USTOP` less their
size, some 128 TiB above any heap a machine could back — so no thread of this backend
reaches it.

### Sync delta — `std::sync` over the kernel's rendezvous (Phase 9, 2026-12-04; `09-09`)

Measured on the tree with plan 09-09 by the same scanner (`sites`, `undocumented` — the
last empty).  The floors are the five they were; what moved:

- **`pal/r9/raw.rs`** (24 → 27 blocks, 9 → 10 unsafe fns): the notes' three.  `notify`,
  safe: the kernel is told the handler's address (a block); `noted`, safe: the action as
  the int it is (a block); `note_taken`, the handler's body in Rust — the kernel's message
  read as `ERRMAX` bytes ending in a NUL, which `deliver_notes` writes before it enters the
  handler (a block).  The naked `note_handler` is the unsafe fn: the kernel enters it with
  the `Ureg*` in BP and the message's address at SP+16, it moves the message to the first
  argument and calls `note_taken`; its contract is a `# Safety` section.
- **`pal/r9/mod.rs`** (0 → 1 block, + 1 unsafe impl): `Locked`, the spin lock the sync
  backend's waiter queue stands on — no lock of `std` can be under `std`'s own locks.  Its
  `lock` hands the data behind it to the caller's closure (a block), released on the
  closure's return; `Sync` for `Locked<T>` where `T: Send`, the data reached only between
  that acquire and its release.
- **`pal/r9/futex.rs` and `pal/r9/waiters.rs` hold none** (`#![forbid(unsafe_code)]`): the
  futex and its queue are plain memory over `raw`'s `rendezvous`, `sleep`, `notify`,
  `noted`, `open`, `pwrite` and `close`.  The queue is compiled on the host too
  (`xtask/tests/futex_waiters.rs`, seven checks: it was red on the removal that dropped
  the waiters behind a woken one).
- **The kernel**: no byte changed.
- **The example** (`sys/src/libstd_r9/examples/synctest`, the gate's leg) is a program with
  `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 60 unsafe blocks, 25 unsafe fns, 5 unsafe impls, 1 extern block,
  1 `global_asm!` (56, 24 and 4 before the plan).

What it leaves open (none of it corruption observed; each is a limit of this plan, to the
plan's summary): the waiter queue's nodes come from the family's heap, so a thread killed
holding `Locked` — nothing under it can fault but a stack's guard — leaves every lock of
the family asleep for good; a waiter that dies between its queueing and its syscall — a
fault, or the console's interrupt — leaves its node, and the next waker of that futex
takes it and parks on a tag nobody will come to; and a thread that panics still dies
alone.

### Time delta — `std::time` on the TSC and `#c/bintime` (Phase 9, 2026-12-04; `09-10`)

Measured on the tree with plan 09-10 by the same scanner (`sites`, `undocumented` — the
last empty; `cargo xtask test`, 1,578 passed).  The floors are the five they were; what
moved:

- **`pal/r9/raw.rs`** (27 → 29 blocks, 10 unsafe fns — unchanged): the two reads a clock
  is.  `rdtsc`, safe: the counter's reading — `core::arch::x86_64::_rdtsc`, which needs
  no privilege and touches no memory (the kernel never sets CR4.TSD); `cyclefreq`, safe:
  the eight bytes the kernel writes at `tos->cyclefreq` at every exec, read through a
  pointer made from the address (a block): the kernel maps the stack's top page for the
  process's life and writes the word before the program runs, so it is aligned,
  initialised and this process's own.  Both are `x86_64`'s by a `cfg` on the
  architecture, as the note handler is.
- **`sys/time/r9.rs` holds none** (`#![forbid(unsafe_code)]`): `Instant` is the counter's
  nanoseconds — a `u128` multiply and divide by the rate, read once into a `OnceLock` —
  and `SystemTime` is `#c/bintime`'s first eight bytes through `raw`'s `open`, `pread`
  and `close`.  The arithmetic is `Duration`'s and the unix backend's `Timespec`, ported.
- **The kernel** (the plan's other half, `#c/bintime`'s three writes): no
  unsafe block, function or impl added anywhere.  `port/src/tod.rs` is new
  and holds none (declared under `port`'s per-module `forbid`, as every
  port module is): five atomics and the writers' `Lock`, the arithmetic
  in `i128`.  `port/src/devcons.rs` gains the write path and its second
  clock hook over the locks it had.  `x86_64/src/platform/q35/rtc.rs`
  and `aarch64/src/platform/virt/rtc.rs` read their state through `tod`
  now; the one unsafe either file had (the port I/O, the register read)
  is what it was.  port's, x86_64's and aarch64's counts stand.
- **The example** (`sys/src/libstd_r9/examples/timetest`, the gate's leg) is a program
  with `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 62 unsafe blocks, 25 unsafe fns, 5 unsafe impls, 1 extern
  block, 1 `global_asm!` (60 before the plan).

What it leaves open (none of it corruption observed; each is a limit of this plan, to the
plan's summary): `SystemTime::now` takes a descriptor for the length of its read and
panics — the kernel's words in the message — when the file cannot be opened, which a
process at its 32 descriptors cannot; `Instant::now` panics in the same way if the kernel
publishes a rate of 0; and the wall clock is as right as the RTC's whole second, measured
against the host's clock at 0.3 to 1.3 s behind it, until something sets the time.

### Process delta — `std::process`, `std::env` and pipes over a fork and an exec (Phase 9, 2026-12-05; `09-11`)

Measured on the tree with plan 09-11 by the same scanner (`sites`, `undocumented` — the
last empty; `cargo xtask test`, below).  The floors are the five they were; what moved:

- **`pal/r9/raw.rs`** (29 → 31 blocks, 10 → 11 unsafe fns): the two calls a spawn stands
  on.  `exec`, the unsafe fn: its second argument is an array of pointers into this
  process's memory that the kernel reads — the caller vouches for it (`rt::Exec` builds
  it and keeps it alive for the call; its contract is a `# Safety` section).  `pipe`, safe:
  one argument, a writable array of two descriptors (a block).
- **`pal/r9/rt.rs`** (17 → 19 blocks, 5 unsafe fns — unchanged): the raw half of a spawn,
  where the thread backend's is.  `fork_child`, safe: `rfork(RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND)`
  returns twice (a block) — the child's return goes at once into the closure it is given,
  which never returns and touches no lock and no heap; `Exec::exec`, safe: the call the
  image was built for (a block) — it returns only when the exec failed.  Between the fork
  and the exec the child is the unix backend's child: raw syscalls on memory the parent
  built before the fork.
- **`pal/r9/mod.rs`** (1 block — unchanged, 2 → 4 unsafe fns): `setenv` and `unsetenv`,
  `unsafe fn` by std's signature (edition 2024 made the two so for the unix backend's
  array); neither body holds an unsafe operation — a variable is a file the environment's
  lock serialises — and each carries a `# Safety` section that says so.  (The scanner
  found them without one first: `cargo xtask test` would have refused the tree.)
- **`process/r9.rs`, `process/r9/waitmsg.rs`, `env/r9.rs` and `pipe/r9.rs` hold none**
  (`#![forbid(unsafe_code)]`): the builder, the waiter thread and its slot, the wait
  message read back, `/env` and the pipes are plain memory over `raw`'s calls.  The wait
  message is compiled on the host too (`xtask/tests/process_waitmsg.rs`, seven checks,
  the kernel's own `quote_status` copied as the oracle).
- **The kernel** (the plan's kernel half, landed 2026-12-05 at the owner's word after
  the diff was shown, as `port`'s rule is): `x86_64/src/exec.rs` and `aarch64/src/exec.rs` move five
  statements, the exec's note reset, from after the close-on-exec sweep to right before
  it, where nothing above can still fail.  No `unsafe` was added or moved: the two files
  hold the blocks they held.
- **The example** (`sys/src/libstd_r9/examples/proctest`, the gate's leg) is a program with
  `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 66 unsafe blocks, 28 unsafe fns, 5 unsafe impls, 1 extern
  block, 1 `global_asm!` (62 and 25 before the plan).

What it leaves open (none of it corruption observed; each is a limit of this plan, to the
plan's summary): the child between its fork and its exec runs on a copy of a stack another
thread (the waiter) was running on a moment before, as the unix backend's child does; and
a spawn costs the fork's eager copy of the
parent's image — 7 ms and more with every page the parent has touched.

### Network delta — `std::net` over the kernel's conversations (Phase 9, 2026-12-05; `09-12`)

Measured on the tree with plan 09-12 by the same scanner (`sites`, `undocumented` — the
last empty; `cargo xtask test`, below).  The floors are the five they were and none of
them moved: the plan's two files are not floors.

- **`net/connection/r9.rs` and `net/hostname/r9.rs` hold none**
  (`#![forbid(unsafe_code)]`): a socket is two or three descriptors and plain memory —
  the destination a UDP socket is connected to is three atomics — over `raw`'s `open`,
  `read`, `write`, `seek` and `close`, which were there.  `hostname` reads
  `#c/sysname` the same way.
- **The example** (`sys/src/libstd_r9/examples/nettest`, the gate's leg) is a program
  with `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 66 unsafe blocks, 28 unsafe fns, 5 unsafe impls, 1 extern
  block, 1 `global_asm!` — as they were after plan 09-11.
- **The kernel** (the plan's kernel half, shown as a diff and landed at the owner's
  word, as `port`'s rule is: `port/src/devip/proto.rs`, `port/src/devip.rs` and
  `x86_64/src/platform/q35/timer.rs`): no `unsafe` was added or moved — the loops that
  block in devip register their waker and look under the one lock, three of them ask by
  doing the send itself, and the sweep is handed `millis()`.  The three files hold the
  blocks they held.

What it leaves open (none of it corruption observed; each is a limit of this plan, to
the plan's summary): a scoped thread's borrow of a local of the stack it was spawned
from is a copy — the fork copies the stack while it shares the heap — which upstream
`std::thread::scope` does not mean; and no socket has a timeout, non-blocking mode or
a resolved name.  (The first is closed by the thread-stack delta below; the second
stands.)

### Thread-stack delta — a thread on the spawner's stack (`RFSTACK`; Phase 9, 2026-12-05; `09-16`)

Measured on the tree with plan 09-16 by the same scanner (`sites`, `undocumented` — the
last empty; `cargo xtask test`, below).  The floors are the five they were; two of them
moved, and by one construct each.

- **`pal/r9/raw.rs`** (31 blocks — unchanged, 11 → 12 unsafe fns): `rfork_stack`, the
  naked `unsafe extern "C"` fn a thread's fork stands on — the trap with the flag and
  the stack pointer the child starts on, the entry and the packet in two registers the
  child keeps.  A naked fn holds a `naked_asm!` and no unsafe block; its contract is a
  `# Safety` section.  Its number and arguments take the wire form of the five wrappers
  below it: the number in `rbp`, the arguments on the stack after the return address.
- **`pal/r9/rt.rs`** (19 → 18 blocks, 5 → 4 unsafe fns, 2 unsafe impls — unchanged):
  the raw half of a spawn.  The naked trampoline `r9_thread_start` and its block in the
  child's return are gone — the kernel starts the child on its own stack — and the
  spawn's call is `raw::rfork_stack` (the one block); `thread_entry` stays the unsafe
  fn the child enters.
- **The example** (`sys/src/libstd_r9/examples/thrtest`, the gate's leg) is a program
  with `std`, not a floor: it holds no `unsafe` at all; its four checks are plain.
- **The overlay's totals**: one unsafe block fewer and the unsafe fns net unchanged —
  66 blocks and 28 fns before the plan, 65 and 28 with it alone; 72 unsafe blocks, 28
  unsafe fns, 6 unsafe impls, 1 extern block and 1 `global_asm!` on the tree with the
  allocator's delta (`09-17`, next) too.
- **The kernel** (the plan's kernel half, shown as a diff and landed at the owner's
  word, 2026-12-06, as `port`'s rule is: `port/src/rfork.rs`, `x86_64/src/syscall.rs`,
  `x86_64/src/proc.rs`, `x86_64/src/swap_arch.rs`, `x86_64/src/exec.rs` and the three
  aarch64 files beside them): `RFSTACK` is one flag bit more in each arch's supported
  mask and a second argument read off the wire; the fork's walk shares the stack pages
  where it copied them, and two tests pin it.  No `unsafe` was added or moved in any
  of them.

### Semaphore delta — the word as an atomic, and `semrace` (CI's quick gate at three cores, 2026-12-06)

The kernel's two semaphore calls, on both architectures (`x86_64/src/syscall.rs`,
`aarch64/src/syscall.rs`), took the donor's `cmpswap` in place of a load, a test and a
store.  The word is user memory that several processors change at once, so each
architecture gained one unsafe block — `sem_word`, a shared reference to an
`AtomicI32` over the pinned four-byte slice (both calls already refuse an address that
is not four-aligned) — and nothing else: the three accesses it replaces were safe on
their own and were not one operation together.  The block carries its SAFETY comment;
the workspace's deny holds it, and `cargo xtask clippy`'s warning sets are the tree's
own.  No floor was added: both modules were floors already.

- **The example** (`sys/src/libstd_r9/examples/semrace`, the gate's leg) is a raw
  program as `perfbench` is — a program, not a floor: the wire's naked stubs (four an
  architecture), one unsafe fn (`rfork`), twelve blocks (the calls into the wire, two
  `from_utf8_unchecked` over the kernel's own text, the argument array's reads), every
  block with its SAFETY comment; one `global_asm!` entry.  It compiles inside no
  kernel count.
- **The kernel's other change** (`sem_wake` on both architectures, the test in
  `x86_64/src/proc.rs`): no unsafe token.

### Allocator delta — `std::alloc`'s large buffers in one shared segment (Phase 9, 2026-12-06; `09-17`)

Measured on the tree with plan 09-17 by the same scanner (`sites`, `undocumented` — the
last empty; `cargo xtask test`, below).  The floors are the five they were and none was
added: the plan's one overlay file is the allocator's floor, which grew.

- **`alloc/r9.rs`**: 12 unsafe blocks (5 before), 4 unsafe fns (`GlobalAlloc`'s methods,
  as before), 3 unsafe impls (2 before), 1 extern block (`_end`).  The seven blocks: the
  arena's bookkeeping behind the lock (`&mut *ARENA.0.get()`); `segfree` of a span; the
  carries of a buffer's bytes into its new place (a copy within the arena, a malloc on
  the heap's side of a resize and its copy, and the heap's block grown into the arena's,
  its copy and its free); and the impl is `Sync` for the arena's cell, reached through
  `arena` alone under the allocator's lock.
- **The example** (`sys/src/libstd_r9/examples/alloctest`, the gate's leg) is a program
  with `std`, not a floor: it holds no `unsafe` at all.
- **The overlay's totals**: 73 unsafe blocks, 28 unsafe fns, 6 unsafe impls, 1 extern
  block, 1 `global_asm!` — 66 blocks and 5 impls after plan 09-12, and 72 blocks on a
  tree with the thread-stack delta (`09-16`, above) too, the one block it took out of
  `rt.rs`.
- **The kernel**: no kernel byte changed.  The arena is `segattach` and `segfree` as the
  kernel has them (the attached-segment delta below, `09-05`).

What it leaves open (none of it corruption observed; each is a limit of this plan, to the
plan's summary): the unit is the page, so a large buffer is rounded up to one; the table
of spans keeps 1,024 buffers alive at once and the rest are the heap's; a layout aligned
above the page is the heap's; and a child forked to exec allocates nothing between its
fork and its exec, as every plan before it has had it.

### Entry delta — `_start` exits with what `main` returned (2026-12-06; the backport plan's Initiative 3)

Found by `wc`'s port, the first program whose `main` returns its code — a core's
`ExitCode`, given back by the shell — instead of calling `process::exit`.  On the locked
toolchain `std::rt::lang_start_internal` RETURNS the code to the C `main` rustc generates
(it hands the code to the C runtime on the targets that have one), and the entry's
fallthrough was `exits(nil)`: the guest said `process N exited: ""` for `/bin/rhello 7`,
the std gate's `rhello-code-exited` (red first).  No program had met it since `09-01` —
each exited through `process::exit`, and a zero code spells the same empty message either
way.  Observed: a wrong status (a failing command read as success to rc), never
corruption.

- **`pal/r9/rt.rs`**: 18 unsafe blocks, 4 unsafe fns, 2 unsafe impls — each as it was —
  and one `unsafe` attribute more, `#[unsafe(no_mangle)]` on
  `r9_main_returned(code: i32) -> !`, which holds no unsafe operation: it gives the code
  to `os::exit`, the function `process::exit` already stood on.  The `global_asm!` is the
  one it was, two instructions longer — `mov edi, eax` and a call, in place of the
  `exits(nil)` the fallthrough spelled (`xor esi, esi; push rsi; push rsi; mov ebp, 8;
  syscall`).  The stack is as `main` left it — the C ABI's callee restored it, 16 bytes
  aligned — so the second call is made as the first was, and it never returns.
- **The floors** are the five they were.  **The kernel**: no byte changed.
- **The gate**: `rhello-code-exited`, and `wc`'s legs pin the failing exit end to end —
  `process N exited: "1"` for a file that is not there and for an unknown letter, and
  `echo $status` answering `1`.

### Memory-reclaim delta (Phase 17, 2026-12-03; `17-03` after its records:
A7, the fork window, the second window — `5012d63`, `d36ad34`, `6fd3f24`,
`aa46221`, `39adde4`, with the gate program's `3fbba68` and `e2c9a44` and a
test's `0ca2896`, which hold none)

- **No production `unsafe` is new in `port/`, `ds/`, `xtask` or the gate's
  program**, and no `unsafe fn` in either kernel.  What moved is the takers'
  step on the leaf: *mark, look, clear*.
- x86_64: `proc.rs` gains three blocks — `pte_retire_with` (the mark: a bit
  set in a leaf that stays present), `pte_clear_retiring` (the clear of the
  marked leaves) and `pte_unretire` (its undo, as a refused commit's) — each
  a cast of an 8-byte-aligned leaf entry in a live page table to an
  `AtomicU64`, each with its SAFETY comment.  `swap_arch.rs` holds what it
  held.
- aarch64: `fault.rs` gains one (`leaf_holds`: a leaf read under the mark),
  and the clear of marked leaves stands in `swap_arch.rs` in place of the
  one `proc.rs` and `sharedseg.rs` each had (`leaf_retire_sized`,
  `leaf_clear_retiring_sized`, `leaf_unretire_sized`): 43 → 42, 18 → 19,
  15 → 14, 2 → 3.
- The fork mark (`aa46221`) and the pressure-gone guard (`39adde4`) are
  plain atomics, a thread-local test seam and one call into the pool: none.
- Counted by a comment-stripping scan of `unsafe` tokens outside the
  `cfg(test)` modules, `dabb942` against the code tip `0ca2896`: x86_64 `proc.rs` 48 →
  51 and every other file as it was; aarch64 as above; `port/src/palloc.rs`,
  `pageout.rs`, `swap.rs` 0 → 0.  In tests: x86_64's suite gained the scan
  pins over mock leaves (264 passed), aarch64's the seam's pin (105).
- **2026-12-04, after the push** — `299597f` (two orderings), `0d6fd0c`
  (what `pte_clear_retiring` returns), `9ce923b` (the fork's arms:
  `proc::pin_source`, which reads the leaf through `leaf_holds` and holds
  no `unsafe` of its own; `try_cancel_evicting` takes `&Proc`; `FramePin`
  is the host tests' own count), `7971304` (two expect drivers), `4e10cac`
  (two call sites): none new, in either kernel or `port/`.  The same scan,
  `0ca2896` against `4e10cac`:
  x86_64 `proc.rs` 51, `swap_arch.rs` 11, `pagealloc.rs` 2, `usermem.rs` 7;
  aarch64 `proc.rs` 42, `swap_arch.rs` 19, `fault.rs` 3;
  `port/src/{palloc,pageout,swap,smp}.rs` 0 — every one as it was.  In
  tests: x86_64's suite 266, aarch64's 105.

### Console delta — the two print paths (2026-12-06; the backport plan's Initiative 1)

The kernel's console — the print lock, `print!`/`println!` and the byte sink — left
`port/src/devcons.rs` for `port/src/console.rs`, and gained `iprint!`/`iprintln!` for
interrupt, exception-dump and panic context: interrupts masked for the call's whole
length, the thread-context print lock never taken, the interrupt path's own lock only
ever tried (once without a clock, for at most 100 ms with one — then the report prints
anyway).  The new module is declared `#[forbid(unsafe_code)]` in `port/src/lib.rs` as
every port module but the floors is, and holds no `unsafe` token; no floor was added,
and `devcons.rs` keeps the device and none either.

The architectures changed calls and comments only: `enter_interrupt`/`leave_interrupt`
around each `dispatch_irq`, the handler-proper prints, both panic handlers' and both
exception dumps' lines through `iprint!`, and each `main.rs`'s clock registration.
A comment-stripping scan of `unsafe` tokens before the `cfg(test)` modules, `1db2f52`
against the code tip: 318 over the branch's 28 source files on each side, every file
as it was — x86_64 `trap.rs` 31, `pci.rs` 25, `main.rs` 21, `smp.rs` 12, `lapic.rs` 13,
`timer.rs` 6; aarch64 `trap.rs` 14, `main.rs` 11, `pci.rs` 7; riscv64's `runtime.rs`
3; `port/src/{console,devcons,allocator,lib}.rs` and the x86_64 and aarch64
`runtime.rs` 0.

### Image delta — the image table and native ELF64 (Phase 9, 2026-12-07; `09-18`)

The kernel half of plan 09-18 (19 files under `port/`, `x86_64/` and
`aarch64/`; `09-18-ELF64-DIFF.patch`) adds no production site.  Its two
new modules, `port/src/image.rs` and `port/src/elf.rs`, are
`#![forbid(unsafe_code)]` and hold none.  `aarch64/src/exec.rs`'s block
that fills an eager data page is reshaped one for one: its slice is the
whole page, zero-filled and then given the table's bytes where the file
has them, where before it was the clamped run of the bytes written into
it; its SAFETY comment says so.  One test-only block is added, in
`x86_64/src/proc.rs`: a test reads a data page's first bytes through the
kernel's alias.  Measured by a comment-stripping static scan, as the
paragraph under the reconciliation table describes, on the base
(`5f24203`) and on `7f290b0`: aarch64 259 lint-visible blocks+impls and
40 test-only, on both; x86_64 203 on both, test-only 71 to 72; port 35
and 33 on both.  The userland side adds none: `elftest` is a raw program
outside the overlay, its sites hand-documented since `2c3ee55` (38
sites, a SAFETY comment or a `# Safety` doc on each, as segtest's and
segshare's).

**Recorded, not reconciled:** the reconciliation table above carries
the counts of 2026-11-26 — 191, 156 and 32 in its rows, 186, 158 and 22
in the paragraph beneath — and this delta, like the sections between,
adds its own line rather than re-deriving them.  The scan gives 259, 203
and 35 on the base tree of this plan and the same on its tip, bar the one
test-only block above; whether the distance from the table's numbers is
the phases between or the rule's reading of `impl`, this plan has not
settled.

### Block delta — virtio-blk and the disk device (Phase 13, 2026-12-07; `13-01`)

The kernel half of plan 13-01 (21 files under `port/`, `x86_64/` and
`aarch64/`; `13-01-DIFF.patch`) adds `unsafe` in the two PCI drivers alone:
`aarch64/src/platform/virt/pci.rs` 7 to 17 and `x86_64/src/platform/q35/pci.rs`
25 to 33 — each a config-register, BAR or ECAM access, the mapping of the
queue's pages, or a read (one a write) of a publish-once fact held in a
`SyncUnsafeCell`, each with a SAFETY comment.  None is removed, and no other
file of the half carries a site more.  The transport's additions
(`port/src/virtio.rs`: `negotiate_with`, `BlkQueue`) and the new device
(`port/src/devsd.rs`) are `#![forbid(unsafe_code)]` and hold none, as their two
test modules at the crate root (`virtio_blk_tests`, `devsd_tests`).  Test-only:
`port/tests/devsd_heap_rank.rs`, an integration test outside the crate's
forbid, holds nine tokens — an `unsafe impl GlobalAlloc` over the system
allocator, its four `unsafe fn` signatures and the four blocks under them, each
documented; it is the binary that sees D-26's trip, a free under a ranked lock,
which the unit tests cannot (their heap is unranked).  No floor module is
added: `port`'s stay `globalalloc`, `mcslock`, `devip_waker` and
`framestore`.

Measured by a comment-stripping static scan, a file's production part ending
at its first `#[cfg(test)]` module, on the base (`d5ebd72`) and on `89f5e8c`: aarch64
283 lint-visible blocks+impls and 26 test-only on the base, 293 and 26 on the
tip; x86_64 253 and 44, then 261 and 44; port 68 and 0 on both.  `pci.rs`'s 7
is the Image delta's own figure for that file; the crate totals here are not
that delta's (259, 203 and 35) nor the reconciliation table's, by the distance
the paragraph below records, and this plan does not settle it either.  The
record is the delta: +10, +8 and 0 in production, all of them in the two files
named; the test-only parts unmoved.

### Service-surface delta — `std::os::fd`, `std::os::r9`, the fork and `r9-9p` (Phase 9, 2026-12-08; `09-19`)

No kernel byte changed (`git diff ba28971..3f6a2a2 -- port/ x86_64/ aarch64/ riscv64/ crypto/ ds/`
is empty), so all kernel counts are unchanged.  Measured on `3f6a2a2` by the overlay scanner
(`xtask/src/overlay_lints.rs`: `findings` empty, 0 undocumented sites):

- **Existing floors (5, none added):** `sys/pal/r9/raw.rs` 31 -> 35 blocks (+4: `bind`,
  `unmount`, `mount`, `rfork_here`) and 12 -> 13 unsafe fns (+1: naked `sys5`);
  `sys/pal/r9/rt.rs` 18 -> 22 blocks (+4: `adopt`, `borrowed`, `stdio_fd`, `fork_under`);
  `sys/alloc/r9.rs` 12 -> 14 blocks (+2: `left_the_parent` detaching the parent's shared
  arena); `sys/pal/r9/mod.rs` (1/4/1) and `sys/thread_local/key/r9.rs` (10/4/0) unchanged.
- **Signature directories (`SIGNATURES = ["os/fd", "os/r9"]`, D-22):** 0 unsafe
  operations, 8 `unsafe fn` declarations (`os/fd/owned.rs` 2: `borrow_raw`, `from_raw_fd`;
  `os/fd/raw.rs` 5: `FromRawFd::from_raw_fd` and four impls; `os/r9/mod.rs` 1: `fork`),
  each file carrying `#![deny(unsafe_op_in_unsafe_fn)]` and a `# Safety` section.
- **Overlay totals (28 files under `std/src`):** 82 unsafe blocks (+10),
  37 unsafe fns (+9: +1 in `raw.rs`, +8 signatures), 6 unsafe
  impls, 0 unsafe traits, 1 extern block, 1 `global_asm!`.
- **Userland crates outside the overlay:** `examples/r9-9p` is `#![forbid(unsafe_code)]`
  (0 sites); `examples/srvtest` holds 4 unsafe blocks (calling `fork` ×2, `borrow_raw`,
  `from_raw_fd`).

### Factotum delta — `examples/factotum` and `examples/factotumtest` (Phase 6, 2026-12-08; `06-01`)

No kernel byte changed (`git diff 2dd55ae..286887b -- port/ x86_64/ aarch64/ riscv64/ crypto/ ds/`
is empty) and no overlay file changed, so all kernel and overlay counts are unchanged
(overlay remains 82 blocks / 37 fns / 6 impls / 1 extern block / 1 `global_asm!`).

- **`examples/factotum` pure core (`src/lib.rs` and all 13 modules):** crate-level
  `#![forbid(unsafe_code)]`, **0 sites**, zero external crates.io dependencies.
- **`examples/factotum/src/main.rs` (thin r9 shell):** **1** `unsafe` block
  (`main.rs:406`, calling `std::os::r9::fork` while the process is
  single-threaded, documented with `// SAFETY:`).
- **`examples/factotumtest`:** crate-level `#![forbid(unsafe_code)]`, **0 sites**.

### Deferred-fixes delta — plan 13-01's six kernel fixes (Phase 13, 2026-12-08; `13-01`)

The kernel half (17 files under `port/`, `x86_64/` and `aarch64/`;
`13-01-DEFERRED-DIFF.patch`) adds no `unsafe` and removes none: none of its
added or removed lines holds the word.  One module joins `port`,
`port/src/errstr.rs` — the error string's bound, ERRSTR(41)'s swap and the
words a refused name is reported in — as `#[forbid(unsafe_code)] pub mod errstr;`
in `port/src/lib.rs`'s list.  The per-device read dispatch that moved from the
two arches' `sys_pread` into `port/src/namec.rs` carries none with it, and the
two integration tests the half grows (`port/tests/namespace_test.rs`,
`port/tests/devmnt_test.rs`) and the tests inside the touched files add no
token.  No floor module is added.  The userland half — `swapstress`, `srvtest`,
`sdtest` and the std overlay's error kinds — adds none either; no overlay file
outside `sys/io/error/r9.rs` changed.

Measured by the comment-stripping static scan (`names/unsafe-crate-totals.py`),
on the base (`2e47428`) and on `c6c1c66`, the same on both: aarch64 293 lint-visible blocks+impls (17 signatures) and 26 test-only;
x86_64 261 lint-visible blocks+impls (38 signatures) and 44 test-only; port 68 lint-visible blocks+impls (12 signatures) and 0 test-only — the per-file lines of the two scans
identical.  The record is the delta: +0, +0 and 0 in production, the
test-only parts unmoved.

### Suite delta — `#p/<pid>/ctl`'s `waitstop`, the join's answer and the exit's threads (Phase 9, 2026-12-09; `09-13`)

The kernel half (7 files under `port/`, `x86_64/` and `aarch64/`) adds no
`unsafe` and removes none: none of its added or removed lines holds the word.
Measured by the comment-stripping static scan (`names/unsafe-crate-totals.py`),
on the base (`f98b345`) and on the kernel commit, the same on both: aarch64 293
lint-visible blocks+impls (17 signatures) and 26 test-only; x86_64 261 (38
signatures) and 44 test-only; port 68 (12 signatures) and 0 test-only.  No floor
module is added.

Measured on the plan's std half by the overlay scanner
(`xtask/src/overlay_lints.rs`: `findings` empty, 0 undocumented sites; the base
reads 28 files, 82 blocks, 37 fns, 6 impls, 1 extern block and 1 `global_asm!`,
the totals above):

- **Existing floors (5, none added):** `sys/pal/r9/rt.rs` 22 -> 23 blocks (+1: the
  thread's pid written into its packet once its fork answered); `raw.rs` (35/13/0),
  `alloc/r9.rs` (14/4/3), `pal/r9/mod.rs` (1/4/1) and `thread_local/key/r9.rs`
  (10/4/0) unchanged — the join no longer parks on a rendezvous of its own, and
  nothing replaced it in the floors.
- **`sys/pal/r9/family.rs` holds none** (`#![forbid(unsafe_code)]`): the family's
  thread table is atomics under no lock.  It is compiled on the host too
  (`xtask/tests/family_threads.rs`, eight checks).
- **`sys/pal/r9/os.rs` holds none, as it did** (`#![forbid(unsafe_code)]`): the
  exit's first half — the note `kill` to each thread, the bounded wait, the
  `waitstop` a join writes — is `raw`'s safe wrappers.
- **Signature directories** (`os/fd`, `os/r9`): 0 operations, 8 `unsafe fn`
  declarations, unchanged.
- **Overlay totals (29 files under `std/src`):** 83 unsafe blocks (+1), 37 unsafe
  fns, 6 unsafe impls, 0 unsafe traits, 1 extern block, 1 `global_asm!`.
- **The example** (`examples/thrtest`, the gate's leg) holds no `unsafe`, as it
  did not: its five new checks are programs with `std`.

What the kernel half rests on: `waitstop`'s wake is published under PROC_TABLE
in `exit_tail` (`wake_exit_waiter`), in `post_wait_record`'s shape, and its wait
is the blocking idiom every kernel wait uses (`prepare_block`, the record under
the table lock, `sched` consuming the flag under the same lock).  What the plan
leaves open (none of it corruption observed; each is a limit of the plan, to its
summary): a thread that ends without its last step runs no destructor and leaks
its closure and its thread-local table; a `thread::scope` does not return round
such a thread; a main thread the kernel kills outright leaves its threads; and a
thread no note ends — a child waiter in `await(2)` on a live child — is left by
an exit once its bound is past.

### Suite delta, the rest of the plan — the four kernel fixes, the suite, upstream's tests and the gate (Phase 9, 2026-12-09; `09-13`)

The kernel half whole — five commits, `aa61f89` to `2bb29ab` — adds no `unsafe` and
removes none: none of its added or removed lines holds the word, and the
comment-stripping static scan (`names/unsafe-crate-totals.py`) reads the
base's totals at the tip: aarch64 293 lint-visible blocks+impls (17
signatures) and 26 test-only; x86_64 261 (38 signatures) and 44 test-only;
port 68 (12 signatures) and 0 test-only.

Measured at the std branch's tip by the overlay scanner
(`xtask::overlay_lints`: `findings` empty, 0 undocumented sites):

- **Overlay totals** (29 files under `std/src`): 83 unsafe blocks, 37 unsafe
  fns, 6 unsafe impls, 0 unsafe traits, 1 extern block, 1 `global_asm!`.
  Since the entry above: +0 — the three edits to `sync/mpmc/zero.rs` borrow
  the packet by `&raw`, which is no unsafe operation, and the exit's release
  is `raw`'s safe wrappers.
- **The suite** (`sys/src/libstd_r9/tests`, the crate `stdsuite`): 6 `unsafe`
  sites, a `SAFETY` comment above each — both read from the tip by
  `git grep`: `env.rs`'s 3, the std's `set_var` and `remove_var` on the
  test process's one thread; `alloc.rs`'s 2, `alloc` and `dealloc` by a
  layout; and `os_r9.rs`'s 1, `r9::fork`, the child exiting at once.
- **Upstream's own tests** carry what upstream wrote: the scanner reads the
  overlay's `std/src` alone, and `library/std/tests` is not under it — their
  `unsafe` is upstream's, and uncounted here.
- **The example** (`examples/thrtest`) holds no `unsafe`, as it did not: the
  word is in none of its lines at the tip.

### Phase 9 Closing Reconciliation — aarch64 floor, kernel half, and userland audit (Phase 9, 2026-12-10; `09-14`, `09-15`)

Measured mechanically on the final Phase 9 tree (`27aa5933`, after `ac8d41bc` + `09-14` `bee11228`..`6b08a144`) via `xtask/src/overlay_lints.rs` (`cargo test --manifest-path xtask/Cargo.toml overlay_lints`: 9/9 passed, `the_overlay_keeps_its_policy` green, 0 undocumented sites, 0 findings), `cargo xtask clippy` (rc=0 under `undocumented_unsafe_blocks = deny`), and `cargo xtask test` (1,855 passed, 0 failed, 4 ignored):

- **Kernel delta (`ac8d41bc`..`6b08a144`):** `aarch64/src/exec.rs` +1 documented `unsafe` block (writing `cyclefreq` into the Tos page through its `KZERO+PA` alias; 293 -> 294 lint-visible blocks+impls); `x86_64` +0 (261), `port` +0 (68), `ds` +0, `crypto` +0. No new floor module in any kernel crate.
- **Overlay floors (5, none added; 29 `.rs` files under `sys/src/libstd_r9/overlay/files/std/src`):**
  - `sys/pal/r9/raw.rs`: 36 unsafe blocks (+1: aarch64 `CNTVCT_EL0` in `rdtsc`), 21 unsafe fns (+8: aarch64 naked `sys0`..`sys5`, `rfork_stack`, `note_handler`), 0 impls.
  - `sys/pal/r9/rt.rs`: 23 unsafe blocks, 4 unsafe fns, 2 unsafe impls (`Send`/`Sync` for `JoinPacket`), 2 `global_asm!` (+1: aarch64 `_start`).
  - `sys/alloc/r9.rs`: 14 unsafe blocks, 4 unsafe fns, 3 unsafe impls, 1 extern block (`_end`).
  - `sys/pal/r9/mod.rs`: 1 unsafe block, 4 unsafe fns, 1 unsafe impl (`Sync` for `Locked<T>`).
  - `sys/thread_local/key/r9.rs`: 10 unsafe blocks, 4 unsafe fns, 0 impls (Tos slot unified at `USTACKTOP - 8` on both arches).
- **Signature directories (`SIGNATURES = ["os/fd", "os/r9"]`, 5 files):** 0 unsafe operations, 8 `unsafe fn` declarations (`os/fd/owned.rs` 2, `os/fd/raw.rs` 5, `os/r9/mod.rs` 1), all carrying `#![deny(unsafe_op_in_unsafe_fn)]` and `# Safety` docs.
- **Remaining 19 overlay files:** `#![forbid(unsafe_code)]`, 0 sites.
- **Overlay closing totals (29 files under `std/src`):** **84 unsafe blocks, 45 unsafe fns, 6 unsafe impls, 0 unsafe traits, 1 extern block, 2 `global_asm!`** — 0 undocumented sites, 0 policy findings.
- **Userland crates outside the overlay:** unchanged from `09-13`/`09-19`/`06-01` (`r9-9p`, `factotum` lib, `factotumtest`, `fstest`, `thrtest`, `synctest`, `timetest`, `proctest`, `nettest`, `alloctest` all `#![forbid(unsafe_code)]` / 0 sites; `examples/factotum/src/main.rs` 1 documented block; `examples/srvtest` 4 documented blocks; `tests` (`stdsuite`) 6 documented blocks; raw programs `segtest`, `segshare`, `semrace`, `elftest` carry their documented low-level blocks).

## ds/ and crypto/ (Phase 3)

Both crates take `[lints] workspace = true`, so
`clippy::undocumented_unsafe_blocks = "deny"` applies to each (CONTEXT D-11);
`cargo xtask clippy` (the default form hosted CI runs) rejects an undocumented
`unsafe` block in either.  The probe that proves it is recorded in
`.planning/phases/03-guide-phase-1-crypto-and-ds-foundations/evidence/closing-suite.md`
(`VERDICT clippy-rejects-undocumented-unsafe`).

### Module states (the regression locks)

| Module | State |
|---|---|
| `ds/src/tpht/` | **the named unsafe-holding module this phase** — 1 block (`flattened.rs:440`, `deref_tiny`); `tpht/mod.rs` and `tpht/chained.rs` hold none |
| `ds/src/tpht/feistel.rs` | unsafe-free, `#![forbid(unsafe_code)]` (the safe submodule inside `tpht`) |
| `ds/src/setops_simd.rs` | **the reserved audited Roaring SIMD module** (D-09, D-19; MEM-17) — 4 production blocks per compiled arch config (the `GUARD` transmute + the three inline-asm kernel blocks) and 3 unsafe fns; mounted at the crate root because the forbid on `roaring`/`setops` reaches submodules |
| `ds/src/roaring.rs` | unsafe-free, `#[forbid(unsafe_code)]` |
| `ds/src/setops.rs` | unsafe-free, `#[forbid(unsafe_code)]` (the D-20 kernel seam; dispatches to `setops_simd`) |
| `ds/src/clientset.rs` | unsafe-free, `#[forbid(unsafe_code)]` |
| `crypto/` | crate-level `#![forbid(unsafe_code)]`, **0 sites** |

A third unsafe-holding module in `ds/` needs the owner's approval (D-09).  The
`crypto/` forbid covers r9's own code, not the pinned crates it wraps (D-10).

### Classification — `ds/src/tpht/`

| File + identifier | Kind | Why it is needed | Invariant |
|---|---|---|---|
| `ds/src/tpht/flattened.rs:440` `FlattenedTphtShard::deref_tiny` | block ×1 (`get_unchecked` on the arena) | DS-03 requires one arena slot read with no header read; the bound check is elided on that path.  The equivalent safe index (`&self.arena[slot]`) is what every other reader uses (`read_value`) | `slot_index` masks the slot with `self.slot_mask`, and `with_probe` allocates the arena with exactly `slot_mask + 1` slots (`HOME_SLOTS * num_blocks`).  Both quantities are fixed in the constructor and never mutated, so `slot < self.arena.len()` for every block index and every tiny pointer, including a pointer that runs past the arena end |

There is no `unsafe fn`, `unsafe impl`, `unsafe extern` block or test-only
`unsafe` block anywhere in `ds/`, and no `unsafe` site at all in `crypto/`.

### Third-party dependency record (D-10 discretion item)

`crypto/` wraps eight pinned crates.io crates and `ds/` takes one dev-dependency
oracle; every one of them is compiled from upstream sources that contain
`unsafe` of their own.  **Upstream sites are not enumerated or audited here**:
the r9 contract governs r9's own code, and the pins, the committed `Cargo.lock`
and the provenance comments are the supply-chain record (CONTEXT D-04, D-10).
The `unsafe` counts below are raw `grep -ow unsafe` counts over each crate's
upstream `src/` directory (`03-RESEARCH.md` F10; the counts for the crates F10
does not list were taken the same way at audit time).  They include code for
backends r9 never selects — SIMD, assembly and C paths that the `pure` and
`no_*` features or the soft-float kernel specs switch off.

Direct dependencies of `crypto/` (all `default-features = false`, exact `=`
pins, one provenance comment each in `crypto/Cargo.toml`):

| Crate | Version | Features r9 enables | Contains upstream `unsafe`? | Raw `unsafe` tokens |
|---|---|---|---|---|
| `sha2` | `=0.11.1` | none (no default features) | yes — software and hardware SHA paths | 39 |
| `hmac` | `=0.13.0` | none | no | 0 |
| `hkdf` | `=0.13.0` | none | no | 0 |
| `chacha20` | `=0.10.2` | `cipher` | yes — NEON/AVX2/SSE2 backends | 66 |
| `blake3` | `=1.8.7` | `pure`, `no_sse2`, `no_sse41`, `no_avx2`, `no_avx512`, `no_neon` | yes — SIMD intrinsics and C/assembly backends | 238 |
| `zeroize` | `=1.9.2` | none | yes — the volatile-write primitive | 21 |
| `x25519-dalek` | `=2.0.1` | `static_secrets`, `zeroize` (no default features) | no in `src/` | 0 |
| `ed25519-dalek` | `=2.1.1` | `zeroize` (no default features) | yes | 4 |

Transitive crates the six above bring into `Cargo.lock` (version only; r9 sets
no feature on any of them):

| Crate | Version | Contains upstream `unsafe`? | Raw `unsafe` tokens |
|---|---|---|---|
| `digest` | `0.11.3` | no | 0 |
| `cipher` | `0.5.2` | no | 0 |
| `inout` | `0.2.6` | yes | 31 |
| `crypto-common` | `0.2.2` | no | 0 |
| `block-buffer` | `0.12.1` | yes | 22 |
| `hybrid-array` | `0.4.15` | yes | 43 |
| `typenum` | `1.20.1` | no | 0 |
| `cpufeatures` | `0.3.1` | yes — CPUID / `mrs` feature detection | 11 |
| `cfg-if` | `1.0.5` | no | 0 |
| `arrayvec` | `0.7.8` | yes | 58 |
| `constant_time_eq` | `0.4.2` | yes | 54 |
| `ctutils` | `0.4.8` | yes | 1 |
| `cmov` | `0.5.4` | yes | 28 |
| `libc` | `0.2.191` | yes — pulled by `cpufeatures` on the hosts that use it | 810 |
| `cc` | `1.11.3` | yes — `blake3`'s build dependency | 36 |
| `shlex` | `2.0.1` | yes — `cc`'s dependency | 7 |
| `find-msvc-tools` | `0.1.15` | yes — `cc`'s dependency | 55 |
| `curve25519-dalek` | `4.1.3` | yes — field arithmetic and the serial backend | 37 |
| `curve25519-dalek-derive` | `0.1.1` | no — a proc-macro build dependency | 0 |
| `ed25519` | `2.2.3` | no | 0 |
| `fiat-crypto` | `0.2.9` | no — the fiat field implementation | 0 |
| `subtle` | `2.6.1` | yes — constant-time choice | 2 |
| `rand_core` | `0.6.4` | yes — `x25519-dalek`'s static-secret helper | 2 |
| `cpufeatures` | `0.2.17` | yes — CPUID / `mrs` feature detection | 11 |

`roaring =0.11.5` is a **dev-dependency of `ds/` only**: it is a test oracle,
it never links into a kernel, and it never reaches a `cargo build` or a
bare-metal cross leg (CONTEXT D-19; `Cargo.lock` records it with no
dependencies at this feature set).  It is not part of the audited surface and
is listed here only so the record is complete.

**08-02 delta (the phase-08 waker bridge):** `port/src/devip/waker.rs` — the
smoltcp socket-waker → r9 wake bridge (D-05) — is the ONE named
unsafe-bearing devip module, mounted at the crate root as `devip_waker` via
`#[path]` because the `#[forbid(unsafe_code)]` on the `devip` module
propagates into submodules (the named exception would be uncompilable as
`devip::waker`).  It adds 2 lint-visible blocks (the RawWaker data-pointer
deref in the vtable's shared wake path; the `Waker::from_raw` construction)
and 4 unsafe fns (the RawWakerVTable's clone/wake/wake_by_ref/drop —
`# Safety`-doc'd; `RawWakerVTable::new` is a SAFE const fn on the pinned
nightly-2026-01-30 toolchain).  Port lint-visible 21 → 23, SAFETY 150 →
152, unsafe fns 12 → 16; the reconciliation holds.

**Wave-3 deltas:** `port/allocator.rs` is UNSAFE-FREE (forbidden) — the
QuickFit internals are the index/arena model (side-table headers as
Option<Idx> chains, arena-offset blocks, no raw-pointer free-list surgery);
the GlobalAlloc shim (`port/globalalloc.rs`) holds the remaining unsafe
(the trait surface, the arena-edge Block constructor, realloc + its copy,
the QuickFit Sync proof).  The 05 review-fix semantics are preserved as
index-model equivalents: unlink's head-preserving mid-list removal +
no-match-returns-unchanged (index-chain splices), the cycle tripwire (loud
panic — the new test splices a cycle via a safe cfg(test) hook),
align_prefix's clamp-not-assert, free_misc's emergency-header fallback
(reserve header slots), BumpAlloc's (size, align) order + overflow checks,
realloc's same-size fast path + copy-then-free order.  The carve-from-the-
freed-block fallback variant is gone (a freed misc block now frees WHOLE —
the audit's sanctioned index-model equivalent).  asm! consolidation: asm!
exists ONLY in the named floor modules — trap.rs (trap vector interface +
halt/idle/debug-brk primitives), swtch.rs (context switch), vm.rs
(MMU-register access, TLB/barrier, the D-09 cache maintenance + the ctr_el0
read), pre_mmu/{vminit,util}.rs (the pre-MMU sequences), main.rs (the boot
entry global_asm! only).  fault.rs/proc.rs/syscall.rs/exec.rs carry no asm!.

### port module states (the regression locks)

| Module | State |
|---|---|
| `allocator` | **UNSAFE-FREE, `#[forbid(unsafe_code)]`** (the index/arena model) |
| `globalalloc` | the named floor (the GlobalAlloc shim) — 11 blocks + impls + 7 fns, all SAFETY/doc'd (8 → 11 on 2026-11-29: the side table's chunk storage, the extent supplier's publication, and `realloc`'s explicit blocks; the scale-closure delta below) |
| `mcslock` | the named floor (Lock + BusyCell + OnceStatic + IrqSpinLock primitives + the MntCore proof) — 26 blocks (22 → 26 on 2026-11-29: the two guards' `Deref`/`DerefMut` make the data's reference on each deref, since the lock fix; the scale-closure delta below) |
| `devip_waker` (`devip/waker.rs`) | the named 08-02 bridge (the smoltcp waker RawWaker vtable) — 2 blocks + 4 fns, all SAFETY/doc'd; mounted via `#[path]` so the `devip` parent's forbid cannot reach it |
| `framestore` | the fourth floor module (the owner's decision, 2026-11-28) — the frame-backed TPHT store: 1 block (`frame_ref`, the reference into a frame the store holds), SAFETY'd, and the declaration `pub unsafe trait Frames`, whose contract each architecture's impl answers with its own SAFETY comment (x86_64: the direct map's alias; aarch64: the `KZERO + pa` alias, mapped when the frame is taken) |
| every other port module | unsafe-free, `#[forbid(unsafe_code)]` (the devip subtree carries per-module forbids: `devip.rs` shell + `stack`/`phyadapt`; Phase 4 adds the wire modules `chan` and its submodules, and `fid`, all forbidden) |

The `#[forbid(unsafe_code)]` attributes are the regression locks: a new
unsafe site in a forbidden module fails the build — the honesty rule is
mechanical (T-p64-04).

### Wave-2 deltas (kept for the wave history)

devmnt's 4 sites (2 accessor blocks + 2 impls) are GONE — the session core
rides mcslock's `BusyCell` primitive (the try-enter, never-spin sibling of
Lock: an MCS lock held across the blocking 9P receive would spin-deadlock an
IRQ-masked contender) with msize/version as frozen set-once plain fields;
mcslock gained BusyCell's blocks/impls + the MntCore Send proof (the floor
module holds the primitive AND its proof — the `MntIo: Send` supertrait
would have worked but breaks the unmodified host tests' Rc fid-table
sharing).  fdt's 3 sites are GONE — `from_usize`'s two-pass raw-pointer
dance moved to the boot callers (aarch64 main9/vminit, riscv64 main) as
safe `header_totalsize` + `new`; fdt is unsafe-free.

### Typed MMIO (wave-2a)

`aarch64/src/regblock.rs` is the typed register-block wrapper over a mapped
VirtRange: drivers access registers by offset through `read`/`write`/
`write_or`; the volatile ops live only in `io.rs`'s primitives.  Migrated:
virt pl011 (PL011_RANGE now publishes the RegBlock; the lock-free IRQ echo
path is byte-identical in behavior), gic, raspi3b mailbox (the MMIO register
half — the DMA request buffer's volatile ops stay floor), raspi3b uartmini +
uartpl011 (tree-wide: no driver touches io.rs directly anymore).  The
`virtnotes` DEL-echo profile is the IRQ-path behavior proof.

## Eliminated (wave 1 — these sites no longer exist)

| Site (file + identifier) | Was | Elimination |
|---|---|---|
| aarch64/proc.rs `static mut CURRENT_PROC` | static mut | `AtomicPtr<Proc>` — data-race-free by construction |
| aarch64/proc.rs `static mut CURKSTACK` / `CURFRAME` | static mut | `SyncUnsafeCell<u64>` (repr(transparent) — same symbol names + layout for trap.S; T-p64-05) |
| aarch64/proc.rs `static mut SCHED_CONTEXT` / `SCHED_SEEDED` | static mut | `SyncUnsafeCell` |
| aarch64/vm.rs `static mut USER_PAGETABLE` + `user_pagetable()` + `init_user_page_tables()` | static mut + 2 fns | DELETED (dead since the 04-05 per-process root tables — zero callers) |
| aarch64/allocator.rs `static mut HEAP` / `ALLOC` | static mut | `SyncUnsafeCell` statics + the const-init chain |
| aarch64/syscall.rs `user_slice` / `user_slice_mut` free fns + all 21 call-site blocks | raw slice ctors | usermem module (UserSlice/UserSliceMut fused constructors) |
| aarch64/syscall.rs `sargs`' slot-read block, `copy_user_str`'s byte-read loop, sys_noted's 3 sites, sys_fversion's 2, sys_exec's argv read, sys_seek's write | raw ptr IO | usermem (UserSlice::validated_only / UserPtr / UserString / write_u64) + `TrapFrame::restore_from_saved` |
| aarch64/syscall.rs + trap.rs `deliver_notes` + fault.rs ×2 + proc.rs ×9 current-proc derefs | `&mut *current_proc()` | `proc::current()` → `ProcGuard` (one guarded accessor; T-p64-01's twin for the proc pointer) |
| port/devmnt.rs 11 ad-hoc `&mut *self.core.get()` sites | UnsafeCell derefs | `Mnt::core_mut(&Busy)` / `core_ref()` — two accessors behind the busy-token discipline |
| port/fdt.rs 8 sites (4 byte-extractors, transmute, property_value_contains, inline_str, parse_token) | MaybeUninit dance | internal representation is now `&[u8]` — the DTB is always initialized memory |
| aarch64 `&'static mut` signatures: `root_page_table`, `kernel_pagetable`, `new_user_proc`, `allocate_virtpage`, `recursive_root_page_table`; port/devcons `Lock<Option<&'static mut dyn Uart>>` + the Uart factory | 'static-mut refs | guard newtypes (`RootTableGuard`, `ProcGuard`, `VirtPage4KGuard`), shared `&'static` refs |

## Remaining sites — classification (aarch64 + port)

(The two Phase 3 crates are classified in `## ds/ and crypto/ (Phase 3)` above.)

### `encapsulated` — unsafe lives only inside a named safe-ish wrapper

| File + identifier | Kind | Wrapper / invariant |
|---|---|---|
| aarch64/usermem.rs `UserSlice::as_slice`, `read_u64`; `UserSliceMut::as_slice_mut`, `as_slice`, `write_u64`; `UserPtr::read_u64`; `UserString::copy_from` (7 blocks) | block ×7 | THE single user-memory materialization point (T-p64-01): constructors fuse validate_user_range + fault::ensure_user_resident; the calling proc's TTBR0 is live in its syscall context.  **05-06 overlap: yes** (the cold-buffer class is now un-forgettable) |
| aarch64/trap.rs `TrapFrame::copy_to_saved` / `restore_from_saved` (2 blocks) | block ×2 | the frame↔280-byte-Ureg reinterpretation pair, homed (syscall.rs/trap.rs carry none) |
| aarch64/vm.rs `RootTableGuard::deref/deref_mut` (2 blocks) | block ×2 | TTBR-resolved root-table handle; single CPU, boot/IRQ-masked context |
| aarch64/pagealloc.rs `VirtPage4KGuard::deref/deref_mut` (2 blocks) | block ×2 | freshly mapped page's handle |
| aarch64/proc.rs `ProcGuard::deref/deref_mut` (2 blocks) | block ×2 | PROC_TABLE-resident proc handle (slots never freed this era) |
| aarch64/proc.rs `sched_context` (1 block) | block ×1 | per-CPU seed-once cell discipline (the owning CPU's PerCpu slot, IRQ-masked) — 05-10: the CURFRAME/CURKSTACK accessor trio is GONE (PerCpu atomic stores are safe code) |
| aarch64/platform/virt/pl011.rs `Pl011Uart::new` + `init_rx` + `rx_irq_cons_buffer`'s range read + `cons_rx_fifo_pending` + `rx_irq_echo` (5 blocks) | block ×5 | PL011_RANGE (publish-once before unmask) — the research-P8 lock-free IRQ path; 05-10: CONS_RX's four raw ring derefs are GONE (the ring is an IrqSpinLock at LockRank::Console 100 — safe code) |
| aarch64/platform/virt/gic/mod.rs `init`/`enable`/`ack`/`eoi` (4 blocks) + gic/gicv3.rs redistributor wake, ICC system-register access and SGI emission (7 blocks) | block ×11 | GIC write-once cell, lock-free IRQ reads (research P8); the v3 redistributor/SGI paths are the same MMIO-volatility floor |
| aarch64/platform/{virt,raspi3b}/devcons.rs `init` (1 block each) | block ×2 | write-once UART cell at platform init |
| port/devmnt.rs — NONE (wave 2) | — | the session core rides mcslock::BusyCell; msize/version are frozen set-once plain fields.  **05-09 overlap: preserved** (the four-string stat + one-outstanding-RPC discipline are byte-identical semantics) |
| aarch64/main.rs `main9`'s DTB two-pass + initrd `from_raw_parts`; `exec_bootstrap`'s `&*proc.frame` (3 blocks) | block ×3 | vminit-live DTB mapping (the header_totalsize + new two-step, wave 2); the reserved+mapped initrd; the seeded frame |
| aarch64/vmdebug.rs `recursive_root_page_table` + `print_table_at_level` (2 blocks) | block ×2 | read-only recursive-mapping walk (print path) |

### `floor` — the provably irreducible kernel floor

| File + identifier | Kind | Justification |
|---|---|---|
| aarch64/trap.rs `init` (vbar_el1), `unmask_irq` (DAIFClr), `trap_unsafe` (the trap.S entry ABI), `trap`'s 2 wfi blocks, `current_sp` (05-22's mov-from-sp) | block ×5 + extern ×1 | the trap-vector interface: asm entry/exit, vector-base install, IRQ mask, clean-halt parks, the secondary sched-stack seed read.  trap.S gate-diffed (WINDOWS #70 adds `resume_el0_notes_exec` — see the delta section); the extern is `unsafe extern trap_return` |
| aarch64/swtch.rs `unsafe extern swtch` | extern ×1 | the context-switch ABI (swtch.S) |
| aarch64/vm.rs `PhysPage4K::clear`; `next_mut` ×2; `init_empty_root_page_table` (fn+block); `ttbr0_el1`/`ttbr1_el1`; `switch` (fn+block); `invalidate_all_tlb_entries` (fn+block); `write_entry`; `write_recursive_entry` | fn ×3, block ×9 | page-table machinery: TTBR/TLB/barrier asm, volatile hardware-visible entry writes, recursive-mapping resolution.  The MMU floor |
| aarch64/kmem.rs extern block + 10 link-sym fns | extern ×1, block ×10 | kernel.ld boundary symbols — only the zero-sized markers' addresses are read (never contents) |
| aarch64/pre_mmu/vminit.rs extern block + 24 blocks (12 link-syms, isb/tlbi asm, DTB parse, pre-MMU identity-map page-table construction, EarlyPageAllocator) | extern ×1, block ×24 | pre-MMU boot: identity-map derefs of freshly allocated pages, the architected MMU-enable sequence.  **05-review overlap: no** |
| aarch64/pre_mmu/util.rs `write_or_volatile`/`write_and_volatile` (fns+blocks) + `init_early_uart` ×3 + `init_early_uart_putc` ×2 | fn ×2, block ×7 | pre-driver early console: fixed-PA MMIO, identity-mapped pre-MMU |
| aarch64/io.rs `read_reg`/`write_reg`/`write_or_reg` | block ×3 | the MMIO-volatility primitives (drivers' only volatile access; wave 2's regblock rides these) |
| aarch64/platform/raspi3b/mailbox.rs `request` ×2 | block ×2 | the mailbox's mapped request page (MMIO volatility) |
| aarch64/main.rs `print_stacks` extern+2 blocks; `brk #0`; the idle `wfi`; `ctr_el0` read; `vm::switch` call; `trap_return` call | extern ×1, block ×7 | link-syms, the deliberate dev_panic trigger, the idle/halt asm, the cache-register read, the boot-time TTBR0 switch + first EL0 entry (the ABI boundary) |
| aarch64/proc.rs `interrupt_stack_top` extern+block; `free_user_mappings`/`new_user_proc`/`rfork_copy` ×3 map_to/copy blocks; `reschedule`/`pick_next` `vm::switch` calls; `sched`/`sched_from_moribund`/`sched_loop` ×3 swtch/trap_return/wfi blocks; `post_wait_record` parent deref | extern ×1, block ×11 | the process machinery's floor: link-syms, the KZERO+PA-alias table/page writes, the switch/resume ABI calls, the locked parent-proc post |
| aarch64/fault.rs `page_in_from_image`/`page_in_zeroed` fills, `flush_icache_user_range` asm, `kill_current_process` wfi | block ×4 | user-page writes through the live TTBR0 (the demand-pager); the D-09 cache-maintenance sequence; the halt park |
| aarch64/exec.rs 6 blocks (data/staging writes, seed-stack/argv construction, map_one_user_page, frame seed) | block ×6 | exec's KZERO+PA-alias page writes + the seed-frame ABI |
| aarch64/syscall.rs `exit_tail`'s wfi | block ×1 | the all-exited clean halt |
| aarch64/allocator.rs the arena Block construction in the SyncUnsafeCell init | block ×1 | the global allocator's arena — one-time static construction (05-07 removed the two unlocked diagnostic-read blocks; heap_stats/heap_census now delegate through the IrqSpinLock-guarded GlobalQuickAlloc) |
| port/allocator.rs — NONE (wave 3: `#[forbid(unsafe_code)]`) | — | the index/arena model — internals carry no raw-pointer free-list surgery; the pin tests pass with byte-verbatim bodies (pointer identity holds: base+offset materialization).  05-07 adds the non-allocating `split_census_snapshot` (fixed-capacity tally under the heap lock — SMP-03) |
| port/globalalloc.rs — the GlobalAlloc shim (wave-3 split) | fn ×7, block ×8 | THE named allocator floor: the trait's unsafe fn surface, `Block::new_from_raw_parts` (the arena edge), `QuickFit::realloc` + `copy_live_bytes`, `unsafe impl Sync for QuickFit`, the `unsafe impl Allocator for BumpAlloc`, with_allocator's IrqSpinLock-guard deref (05-07: the single-CPU AtomicPtr swap trick is gone; `IrqSpinLock` at `LockRank::HeapAlloc` serializes the heap across all cpus — SMP-03) |
| port/mcslock.rs — the sync-primitives floor: `lock`/`unlock`/`Lock::lock` ×2/`Lock::try_lock` ×2/`drop` + Send/Sync impls (7 sites), plus wave-2's BusyCell (`enter` guard's Deref/DerefMut blocks, its Send/Sync impls) + the `unsafe impl Send for devmnt::MntCore` proof (5 sites), plus 05-07's OnceStatic (`get`'s published-pointer deref — 1 site), plus 05-07's IrqSpinLock (`lock`/`try_lock` UnsafeCell protocol entries + guard data borrows + `IrqLockGuard::drop`'s unlock — 7 blocks) and its Send/Sync impls (2) | impl ×7, block ×15 | the MCS queue's raw node pointers + the try-enter cell are the synchronization protocol; the MntCore proof is the BusyCell discipline's other half; OnceStatic is the publish-once boot cell behind smp::register_arch (SMP-02); IrqSpinLock is the IRQ-safe ranked lock (SMP-07/SMP-12) — its UnsafeCell entries are the same protocol, with the IRQ mask/restore closing same-cpu IRQ re-entry |
| port/devip/waker.rs (mounted as `devip_waker`) — the 08-02 smoltcp waker bridge: the RawWaker vtable (clone/wake/wake_by_ref/drop fns + the shared wake path's slot deref block) + `Waker::from_raw` in `waker_for` | fn ×4, block ×2 | constructing a `core::task::Waker` is irreducibly unsafe (no safe constructor exists).  **Invariant: the wakee-pid slot is armed (written) before registration, read at wake, and never outlives the conv** (`&'static WakeSlot` makes it mechanical — slots live in conv-table/test statics).  The vtable wake records into the seam's pending-wake set only — never the wake hook directly (wake-after-drop, stack.rs's header).  Host pins (a)/(b) in `port/src/devip_tests.rs` exercise the wake path. |
| port/fdt.rs — NONE (wave 2) | — | `from_usize` removed; `header_totalsize` + `new` are fully safe (the raw-pointer two-pass lives at the aarch64/riscv64 boot callers) |

## asm! consolidation note (wave 3 — landed)

asm! exists ONLY in the named floor modules (aarch64): trap.rs (the vector
interface: vbar install, DAIFClr, + the consolidated halt/idle/debug-brk/
sp-read primitives `park_forever`/`idle_wait`/`debug_sync_trap`/
`current_sp`), swtch.rs (the
context-switch global_asm!), vm.rs (MMU-register reads ttbr0/ttbr1/ctr_el0,
the switch + TLB/barrier sequences, the D-09 cache maintenance),
pre_mmu/vminit.rs (isb + tlbi in the MMU-enable), main.rs (the boot entry's
global_asm!(l.S) only).  Everything formerly ad-hoc — fault.rs's cache
sequence + park, proc.rs's sched idle arm, syscall.rs's all-exited halt,
main.rs's brk/wfi/ctr — now calls those primitives.  trap.S/swtch.S/l.S
remain byte-untouched (the gate's diff check), except WINDOWS #70's `resume_el0_notes_exec` SP-handoff symbol (see the delta section).

## Descopes

None at wave-1 completion.  (Any wave-2/3 descope records here as
"attempted, reverted, reason" — never landed broken.)

## Phase 6 plan 06-07 delta — legacy bounce-frame cache maintenance

`port/src/legacy_9p.rs` is a new `#![forbid(unsafe_code)]` module (no
floor, no approval).  The two arch cache-clean routines it registers are
new unsafe-bearing files, every site SAFETY-commented:

| File | Blocks | Surface |
|---|---|---|
| `x86_64/src/cache.rs` | 2 | CLFLUSHOPT/CLFLUSH over the bounce range (one CPUID-gated block), then MFENCE |
| `aarch64/src/cache.rs` | 3 | CTR_EL0 line-size read, DC CIVAC loop, DSB ISH |

No other file in the delta adds an unsafe site (`port/src/dat.rs`,
`namec.rs`, `pgrp.rs`, `fdgrp.rs` are safe code; the arch `proc.rs` and
`syscall.rs` edits add only plain fields and branches).

## Syscall ABI delta — `segattach`'s five arguments (2026-12-11)

The `SEGATTACH`(30)/`SEGFREE`(32) ABI bump adds no unsafe site anywhere:
no tracked file's block or unsafe-fn count moves.

- **The kernels**: `x86_64/src/syscall.rs` and `aarch64/src/syscall.rs`
  change argument decoding and one branch (`fd != -1` refused for the
  anonymous classes); x86_64's `proc.rs` family-gate test places the
  fifth argument slot in its mock block.  No `unsafe` token is added or
  removed in either arch.
- **The overlay's floor** (`pal/r9/raw.rs`): `segattach`'s one block
  moves into the private `segattach_at` that both `segattach` (fd -1) and
  the new safe `segattach_fd` call, and the two `len <= u32::MAX`
  debug asserts are gone.  `raw.rs` 35 → 35 blocks, 13 → 13 unsafe
  fns; overlay totals 82 blocks, 37 unsafe fns, 6 impls, 1 extern
  block, 1 `global_asm!` — unchanged.
- **The standalone raw examples** (`swapstress`, `bigblock`,
  `perfbench`) gain a private naked `sys5` each (aarch64 in the first
  two, both arches in `perfbench`) and switch `segattach` to it; they
  are programs outside the overlay and the kernel counts, and each new
  block is under a `# Safety` section.

## Phase M.3 delta — arch `ProcMigHooks`: PTE harvest, `RFMEM` freeze, snapshot

The two new arch backends carry exactly two unsafe blocks each; the
portable `port/src/pgrp.rs` accessor (`mount_snapshot`) is safe code and
the `{x86_64,aarch64}/src/proc.rs` delta adds only four plain per-proc
atomic fields plus two scheduler branches (no unsafe token).

| File & Function | Target Arch | Invariant & Safety Justification |
|---|---|---|
| `x86_64/src/proc_mig.rs::leaf_at` | `x86_64` | Views the 8-byte leaf entry returned by `pml4_leaf_slot_with_size` as an `AtomicU64`; the entry is 8-byte-aligned inside a live page table, `PROC_TABLE` keeps it allocated, and every writer (the hardware walker included) updates the same word atomically, so the alias is the same location with atomic access. |
| `x86_64/src/proc_mig.rs::capture_threads` | `x86_64` | Copies the frozen thread's 184-byte saved `Ureg` from `Proc::frame`; the caller holds `PROC_TABLE` and the `RFMEM` group is parked (`on_cpu == false`), so the kernel-stack frame is stable for the copy. |
| `aarch64/src/proc_mig.rs::with_leaf` | `aarch64` | Dereferences `Proc::root_table` for the leaf walk; the caller holds `PROC_TABLE` (no exit/exec can free the root) and `with_user_leaf_with_size_mut` restores the active table's recursive slot before returning. |
| `aarch64/src/proc_mig.rs::capture_threads` | `aarch64` | Calls `TrapFrame::copy_to_saved` on the frozen thread's `Proc::frame`; the caller holds `PROC_TABLE` and the group is off-CPU, so the 280-byte frame is stable. |

Counts: x86_64 lint-visible blocks 156 → 158; aarch64 191 → 193
(+4 `// SAFETY:` annotations).  No new unsafe fn, unsafe impl or extern
block, and the new mock-table tests carry no `unsafe` token.

## WINDOWS #70 delta — note-pending EL0 resume (2026-12-12)

The aarch64 scheduler's note-delivery trampoline adds three production unsafe
sites and one assembly symbol; no other tracked file's counts move.

| File + identifier | Kind | Wrapper / invariant |
|---|---|---|
| `aarch64/src/proc.rs` `sched_loop`'s `Resume::ReturnWithNotes` arm | block ×1 | calls trap.S's `resume_el0_notes_exec` with the picked proc's live frame after `pick_next` claimed the proc's kstack token under `PROC_TABLE`; the lock is released, IRQs masked, and the scheduler stack is abandoned by the shim |
| `aarch64/src/trap.rs` `resume_el0_with_notes` (fn + 2 blocks) | fn ×1, block ×2 | the trampoline's Rust half, entered on the proc's own kstack below the frame: `deliver_notes` (`&mut *frame`) then `trap_return`.  The fn is `#[unsafe(no_mangle)]` because trap.S branches to the symbol; its `# Safety` section states the kstack ownership.  The trap.S extern block gains one item (`resume_el0_notes_exec`), still one extern block |
| `aarch64/src/trap.S` `resume_el0_notes_exec` | symbol ×1 | `mov sp, x0; b resume_el0_with_notes` — the two-instruction SP handoff from the scheduler stack to the proc's own kstack just below its frame; it never returns (the Rust half erets or swtches back to `sched_context`).  No memory operand; supersedes the "trap.S byte-untouched" note for this one symbol |

On top of the M.3 delta this adds three aarch64 blocks (one in `proc.rs`, two
in `trap.rs`) and one unsafe fn; the extern-block count is unchanged.  Host
tests add no unsafe: `pick_next_from` is driven over a private `RunQueues`
with a table-resident mock.  The live in-guest check (`synctest`'s `first_run`
module) is a userland example outside the audited crates; its two naked
syscall stubs and note-handler stub each carry a `# Safety` section.

## VirtIO-Sound + `#V` live wiring delta — arch hypervisor probes (2026-12-12)

The portable `#A`/`#V` wiring (`port/src/devaudio.rs`, `devvm.rs`,
`virtio.rs`, `namec.rs`, `dat.rs`, `attach.rs`) is `#![forbid(unsafe_code)]`
safe code.  The x86_64 probe reads CPUID through the audited
`x86_64/src/cpu.rs::cpuid` wrapper and adds no unsafe token; aarch64's new
`aarch64/src/vmm.rs` adds three `mrs` blocks, each carrying its SAFETY
comment.

| File + identifier | Kind | Wrapper / invariant |
|---|---|---|
| `aarch64/src/vmm.rs::current_el` | block ×1 | `mrs x, CurrentEL` — a read-only EL1-accessible system register; one output register, no memory operand |
| `aarch64/src/vmm.rs::id_aa64pfr0_el1` | block ×1 | `mrs x, ID_AA64PFR0_EL1` — read-only feature register, same contract |
| `aarch64/src/vmm.rs::id_aa64mmfr1_el1` | block ×1 | `mrs x, ID_AA64MMFR1_EL1` — read-only feature register, same contract |

Counts: aarch64 lint-visible blocks 193 → 196 (+3 `// SAFETY:`
annotations); x86_64 unchanged.  No new unsafe fn, unsafe impl or extern
block; guest-memory copies go through the safe `port::attach::ring_*`
word hooks, never a raw alias in `port/`.

## Plan 06-14 delta — `BulkPage` sealed-frame demand pager (DIST-16, 2026-12-13)

The new safe halves add **zero** unsafe sites: `ds/src/aead_pager.rs` carries
`#![forbid(unsafe_code)]` (the `AeadBackingTable` CAS is three `AtomicU64`
words, never a transmuted ticket) and `port/src/pager_bridge.rs` carries
`#![forbid(unsafe_code)]` (the bridge stages, drains and materializes through
`&[u8; 4096]` and the `ArchFaultCommit` trait).  `ds/` still has exactly the
two owner-approved unsafe modules (`tpht`, `setops_simd`) and `port/` exactly
the four named floors; no third/fifth module entered either crate.

The pager's audited architecture sites:

| File + identifier | Kind | Wrapper / invariant |
|---|---|---|
| `aarch64/src/aead_fault.rs::commit_locked` | unsafe fn ×1 | runs only under `fpu::with_simd`; `dst_kaddr` is a live 4 KiB direct-map frame, `plain` is a 4 KiB array, each 64-byte line is in bounds of both |
| `aarch64/src/aead_fault.rs` line loop (hot / streamed) | block ×2 | `ldp q0..q3` from `plain`; `stp` (hot line) or `stnp` (streamed) to the frame; 16-byte pair alignment from the 64-byte line |
| `aarch64/src/aead_fault.rs` barrier + scrub | block ×1 | `dmb ish` and `eor v0..v5`; no memory operand |
| `aarch64/src/aead_fault.rs::commit_page` | unsafe fn ×1 | the safe-section wrapper; `_simd` proves the user vector state is parked |
| `aarch64/src/aead_fault.rs::sync_icache_user` | block ×5 | CTR_EL0 read, `dc cvau`, `dsb ish`, `ic ivau`, `dsb ish`+`isb`; the caller owns a live user mapping |
| `aarch64/src/aead_fault.rs::KernelFrames` | block ×3 | `KZERO+pa` alias over a frame the ingress/fault path reserved |
| `x86_64/src/aead_fault.rs::commit_sse2` | unsafe fn ×1 | same frame contract; `MOVDQU`/`MOVNTDQ`, 16-byte line chunks |
| `x86_64/src/aead_fault.rs::commit_sse2` loop + scrub | block ×3 | each operand names 16 bytes inside the caller's 64-byte line; `sfence` + `pxor xmm0..5` |
| `x86_64/src/aead_fault.rs::commit_avx2` | unsafe fn ×1 | CPUID-gated (`fpu::avx2_enabled`); `VMOVDQU`/`VMOVNTDQ`, 32-byte operands |
| `x86_64/src/aead_fault.rs::commit_avx2` loop + scrub | block ×3 | as above; `sfence` + `vpxor ymm0..5` |
| `x86_64/src/aead_fault.rs::commit_page` | unsafe fn ×1 | `fpu::with_simd` wrapper with the AVX2/SSE2/scalar CPUID choice (`qemu64` takes SSE2) |
| `x86_64/src/aead_fault.rs::KernelFrames` | block ×3 | `phys_ptr_mut` over a frame the ingress/fault path reserved |

Counts: aarch64 lint-visible blocks +13 and unsafe fns +2; x86_64 lint-visible
blocks +11 and unsafe fns +2.  Every site carries a `// SAFETY:` comment, so
the workspace `undocumented_unsafe_blocks = deny` lint stays green on both
architectures.  The two host pins (`port/tests/aead_pager_test.rs`) and the
migd adapter (`DsAeadPager`) use safe frame buffers only; the in-guest
`pager_bridge::selftest` runs the audited routines on two real kernel frames
on every `dev_exec` boot.

### Plan 06-15 delta — mounted exec over `BulkPage` (2026-12-13)

**Zero new unsafe.**  The follow-up routes `#m` exec images through the same
audited routines: `ArchFaultCommit::alloc_cipher_frame`/`free_cipher_frame`
call the safe `pagealloc` interface, the in-place materializer reuses
`commit_page`, and the three host pins (`aead_pager_test.rs` now carries
pins 6, 7 and the pin-8 exportfs/staging/drain pin) are safe frame buffers.
No block, unsafe fn, unsafe impl or extern block changed the counts above;
`ds/`, `port/` and `crypto/` remain at their approved floors.
## VirtIO-GPU scanout resize delta (2026-12-13)

The scanout path adds no unsafe site.  `port/src/devgpu.rs`, `devdraw.rs`,
and `virtio.rs` remain `#![forbid(unsafe_code)]`.  The existing `GpuDmaPages` copy blocks in
`aarch64/src/platform/virt/pci.rs` keep their SAFETY contracts: each scanout
owns its mapped frames until `SET_SCANOUT(0)` and `RESOURCE_UNREF` complete;
only then are those frames returned to `pagealloc`.  Replacement pages are
allocated before the old resource is retired, partial allocation failure
returns every frame already obtained, and a failed replacement remains owned
for retry rather than being freed while the device may still reference it.
The stale `KZERO+PA` mappings are never used after retirement and need no new
raw-pointer operation.

The VirtIO-input bind adds two audited `SyncUnsafeCell` dereferences in the
same file: discovery publishes the two-device array plus ECAM mapping once,
and the boot-context bind reads it once.  Both carry concrete SAFETY comments.
MMIO remains behind `EcamCfg`/`Regs`/`VolatileMem`; event records, keymaps,
absolute scaling, and the fixed mouse queue are safe code and add no raw
pointer site.  Counts: aarch64 lint-visible blocks 196 → 198 (+2 `// SAFETY:`
annotations); x86_64 and the portable crates are unchanged.

The deferred display-event wake uses an `IrqSpinLock` around the device-config
register seam and adds no unsafe operation.  The aarch64 heap extent supplier
needed by large preserved framebuffer resizes adds two blocks:
`pagealloc::heap_extent` zeroes each exclusively owned frame after
`map_kernel_alias` maps it at `KZERO+PA`, and
`allocator::heap_grows_from_the_page_allocator` constructs the `Block` covering
that contiguous, mapped run.  Mapping failure returns every frame before the
block is published.  Counts: aarch64 lint-visible blocks 198 → 200 (+2
`// SAFETY:` annotations); x86_64 and the portable crates are unchanged.

</details>

## General-purpose live process migration delta (Wave 1/2, 2026-12-18)

The migration backends add **27** audited blocks: 21 in `aarch64/` (20 in
`proc_mig.rs`, 1 in `proc.rs`) and 6 in `x86_64/` (4 in `proc_mig.rs`,
1 in `aead_fault.rs`, 1 in `proc.rs`).  No new unsafe fn, unsafe impl,
extern block, trait, attribute or fn pointer type is added; the widened
`x86_64/src/proc.rs::first_entry` visibility changes no site.  The portable
crates (`port/`, `ds/`, `crypto/`, `migd/`, `migctl/`, `migwork/`) remain
`#![forbid(unsafe_code)]` and add zero unsafe sites.

| File:line | Target Arch | Invariant & Safety Justification |
|---|---|---|
| `aarch64/src/proc_mig.rs:609` | `aarch64` | `read_phys_page` copies exactly one 4 KiB resident frozen frame through its `KZERO+PA` read/write alias into a disjoint caller page. |
| `aarch64/src/proc_mig.rs:895` | `aarch64` | `install_private_page` copies exactly one 4 KiB page through the `KZERO+PA` alias of a freshly allocated, exclusively owned frame. |
| `aarch64/src/proc_mig.rs:973` | `aarch64` | `plant_thread_frame` writes one `TrapFrame` at `kstack_top - sizeof(TrapFrame)` inside the frozen off-CPU container's mapped top kernel-stack page; the container is exclusively owned by this restore. |
| `aarch64/src/proc_mig.rs:1457` | `aarch64` | `reap_created_sibling` dereferences the frozen sibling marked `Moribund` under `PROC_TABLE`; the slot is not reused until `free_dead_slot` runs after `unwind_frozen_member` outside the lock. |
| `aarch64/src/proc_mig.rs:2038` | `aarch64` | `read_proc_mem` views exactly one 4 KiB resident frame through its `KZERO+PA` alias into a disjoint destination page while the process is frozen. |
| `aarch64/src/proc_mig.rs:2280` | `aarch64` | `restore_proc_snap` reads the frozen leader container pointer resolved under `PROC_TABLE`; the container is off-CPU and owned by the serialized restore, with no table lock held. |
| `aarch64/src/proc_mig.rs:2522` | `aarch64` | `restore_proc_snap` mutates the freshly allocated frozen sibling container pointer; it is off-CPU, never enqueued and owned by this restore. |
| `aarch64/src/proc_mig.rs:2507` | `aarch64` | `restore_proc_snap` mutably borrows the frozen leader container for `rfmem_join`; the table slot is frozen and no lock is held. |
| `aarch64/src/proc_mig.rs:2508` | `aarch64` | `restore_proc_snap` mutably borrows the distinct frozen sibling slot for `rfmem_join`; the two `PROC_TABLE` slots are distinct and off-CPU. |
| `aarch64/src/proc_mig.rs:2522` | `aarch64` | `restore_proc_snap` mutably borrows the frozen sibling container being constructed off-CPU for `rfork_share_mapping`; the leader frame is pinned by the frozen group's mapping record. |
| `aarch64/src/proc_mig.rs:2527` | `aarch64` | `restore_proc_snap` mutably borrows the frozen sibling container for `restore_one_thread`; its fields are exclusively owned while frozen in `PROC_TABLE`. |
| `aarch64/src/proc_mig.rs:2533` | `aarch64` | `restore_proc_snap` mutably borrows the frozen leader container to install its groups and thread state; it is off-CPU and owned by this restore. |
| `aarch64/src/proc_mig.rs:2561` | `aarch64` | `restore_proc_snap` rollback mutably borrows the frozen leader container resolved by pid to leave its `RFMEM` family; no table lock is held and the container is off-CPU. |
| `aarch64/src/proc_mig.rs:2662` | `aarch64` | `write_proc_mem` copies exactly one 4 KiB page through the `KZERO+PA` alias of a freshly allocated exclusively owned frame. |
| `aarch64/src/proc_mig.rs:2679` | `aarch64` | `write_proc_mem` mutably borrows the frozen container pointer for its serialized mapping-log update; the container is off-CPU and cannot be reaped while `MIG_MUTATE` serializes container writes. |
| `aarch64/src/proc_mig.rs:2762` | `aarch64` | `stage_aead_page` copies exactly one 4 KiB ciphertext page through the `KZERO+PA` alias of a freshly allocated exclusively owned frame. |
| `aarch64/src/proc_mig.rs:2874` | `aarch64` | `reap_frozen_group` dereferences each frozen off-CPU member pointer after it was marked `Moribund` under `PROC_TABLE`; the slot is not reused until `free_dead_slot` after `unwind_frozen_member` outside the lock. |
| `aarch64/src/proc_mig.rs:2913` | `aarch64` | `map_proc_user` dereferences the frozen migration container's pagealloc'd root table for `map_to` (temp-recursive inactive-table dance); the container is off-CPU and its construction invariant keeps the root allocated. |
| `aarch64/src/proc_mig.rs:2925` | `aarch64` | `zeroize_and_release_frame` volatile-zeroes the retired frame through its `KZERO+PA` alias before returning the frame to the allocator. |
| `aarch64/src/proc_mig.rs:3004` | `aarch64` | `unwind_frozen_member` dereferences the frozen container's pagealloc'd root table to free its intermediate user tables after every leaf was cleared. |
| `aarch64/src/proc.rs:3052` | `aarch64` | `park_if_frozen_el0` switches to this CPU's seeded scheduler context with the frozen proc's `PROC_TABLE`-resident context; no lock is held, IRQs are masked, and `blocked_in_kernel` is false. |
| `x86_64/src/proc_mig.rs:160` | `x86_64` | `zeroize_and_free_page` zeroes exactly one owned 4 KiB frame removed from every table, log and stage before freeing it. |
| `x86_64/src/proc_mig.rs:168` | `x86_64` | `write_frame` copies one validated 4 KiB page into a freshly allocated exclusively owned frame through its kernel alias. |
| `x86_64/src/proc_mig.rs:176` | `x86_64` | `read_frame_into` reads exactly one resident or owned 4 KiB frame through its kernel alias into the caller's slice under the frozen-proc/no-evict discipline. |
| `x86_64/src/proc_mig.rs:1664` | `x86_64` | `plant_thread_frame` writes one `Ureg` into the frozen migration container's recorded top kernel-stack page at `top_pa + PAGE_SIZE - sizeof(Ureg)`; the 184-byte range is aligned inside that page and exclusively owned under `MIG_MUTATE` until first ring-3 entry. |
| `x86_64/src/aead_fault.rs:240` | `x86_64` | `decrypt_mig_page` commits the decrypted plaintext into the staged, exclusively owned 4 KiB frame via `commit_page`; `plain` is a disjoint stack page. |
| `x86_64/src/proc.rs:4056` | `x86_64` | `park_frozen_ret_boundary` switches from the frozen syscall-return boundary using the proc's `PROC_TABLE`-resident context and the CPU's seeded `sched_context()`; no lock is held and `blocked_in_kernel` is false. |

Existing sites whose lines moved or whose rows are refreshed by the merge:
`aarch64/src/proc_mig.rs:644` (`collect_threads` 280-byte frame copy),
`aarch64/src/proc_mig.rs:106` (`with_leaf`), `x86_64/src/proc_mig.rs:367`
(`leaf_at`), `x86_64/src/proc_mig.rs:727` (`capture_member_thread` 184-byte
saved `Ureg` copy from a frozen member's off-CPU kstack).

## Self-hosting P0 integration delta (Wave 1/2, 2026-12-18)

This integration adds **7** audited blocks (4 in
`sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs`, 3 in
`sys/src/libstd_r9/tests/stdsuite/process.rs`) and removes **1** block in
`aarch64/src/exec.rs` (the two eager-stack copy blocks in `seed_user_pages`
coalesce into the one `write_stack_bytes` block), net **+6** blocks.  No
unsafe fn, impl, extern block, trait, attribute or fn pointer type is added
or removed.

`x86_64/` adds **zero** new unsafe sites: the five blocks in
`x86_64/src/exec.rs` and five in `x86_64/src/syscall.rs` move lines only and
their contents are unchanged.  `aarch64/src/syscall.rs` likewise adds zero
unsafe sites (its single `sem_word` block moves to line 1361).
`sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs`,
`sys/src/libstd_r9/examples/compilerprobe/src/{lib,main}.rs` and the new
`tools/r9-toolchain/crates/r9-procmacro-srv` crate carry
`#![forbid(unsafe_code)]` and contribute zero sites.  Every unsafe block in
the touched files carries a `// SAFETY:` comment.

| File:line | Target Arch | Invariant & Safety Justification |
|---|---|---|
| `aarch64/src/exec.rs:957` | `aarch64` | Tos `cyclefreq` write: `map_one_user_page` installed the writable kernel alias at `KZERO+pa` for the Tos page; the 8-byte field at offset 40 lies inside the 88-byte Tos at the foot of that page. |
| `aarch64/src/exec.rs:1023` | `aarch64` | `write_stack_bytes` copy: the mapping record names a page `map_one_user_page` mapped r/w at `KZERO+pa`; `(at - page) + n <= PAGE_SIZE_4K` stays within that page alias; the source is an owned non-overlapping kernel slice. Consolidates the two former `seed_user_pages` copy blocks (net -1 block). |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:275` | both | `segdetach(base)` on the failed `base.checked_add(stack)` cleanup path: the segment was attached a line ago and no pointer into it was taken. |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:277` | both | `Packet::free(packet)` on the same cleanup path: no thread was made, so this process is the packet's last owner. |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:290` | both | `segdetach(base)` on the failed `base.checked_sub(page)` guard-base cleanup path: the segment was attached a line ago and no pointer into it was taken. |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:292` | both | `Packet::free(packet)` on the same cleanup path: no thread was made, so this process is the packet's last owner. |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:321` | both | `rfork_stack(..., top, ...)` (`top` argument at line 324): `top` is the checked `base + stack`, page-rounded and 16-byte aligned, with the attached segment below `USTACKTOP`; the flags carry `RFPROC|RFMEM|RFNOWAIT|RFSTACK`; `thread_entry` takes the packet and never returns; no lock is held across the call. |
| `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:334` | both | `segdetach(guard_base)` after the fork: the guard was attached at the verified address and no pointer into it was taken on this side. |
| `sys/src/libstd_r9/tests/stdsuite/process.rs:320` | both | Test-only `std::env::set_var("path", ...)`: the test process has one thread and nothing else reads or writes the environment while it changes. |
| `sys/src/libstd_r9/tests/stdsuite/process.rs:324` | both | Test-only `std::env::set_var("path", value)` restore in the same single-threaded test process. |
| `sys/src/libstd_r9/tests/stdsuite/process.rs:326` | both | Test-only `std::env::remove_var("path")` restore in the same single-threaded test process. |

Existing sites whose lines moved or whose rows are refreshed by this
integration:

- `aarch64/src/exec.rs:616,1048,1084,1100,1110,1138` (shifted only) and
  `aarch64/src/syscall.rs:1361` (shifted only).
- `x86_64/src/exec.rs:661,992,1815,1818,1924` and
  `x86_64/src/syscall.rs:201,216,1397,2988,3965` (shifted only; zero new or
  modified blocks).
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs:140,265,304,306,331,337,347,363,374,388,417,451,483,487,547,579,609,636,658,667,678`
  (shifted existing blocks), plus moved `F`/`I`/`A` refs
  `F:136,187,358,480`, `I:121,125`, `A:76`.
- `sys/src/libstd_r9/tests/stdsuite/process.rs:488,505,527,561,588`
  (existing test `fork` blocks, lines refreshed).

## rio + GPUI full-scene rendering delta (2026-12-24)

The rio + GPUI full-scene program adds **zero** new unsafe sites. All new
`r9-gpui`/rio code is safe Rust (`r9-gpui` remains `#![forbid(unsafe_code)]`);
the edits in `drivers/src/display/*` (VOP2/present/SimpleFB), `aarch64/src/platform/orangepi5pro/*`
(HDMI/Mali/board scanout glue), and existing `port`-owned surfaces are safe-code
changes to existing audited paths. `port/src/devgpu.rs` and `port/src/devdraw.rs`
were not modified. Full-scene claims, host mocks, packet oracles, and pending
physical gates are recorded in `docs/rio-gpui-full-scene/VERIFICATION.md`.


## Mesh telemetry / RBAC quotas / meshviz delta (2026-12-26)

The mesh-telemetry M0–M3/M5 host slice adds **zero** new `unsafe` blocks, `unsafe fn`, `impl` blocks, extern blocks, or raw transmutations. New modules `ds/src/rate_ring.rs`, `ds/src/gcra.rs`, `port/src/mesh_stats.rs`, `port/src/quota_enforcer.rs`, `sys/src/lib/r9-rbac/src/quota.rs`, and the meshviz/r9-infer additions carry `#![forbid(unsafe_code)]` (or inherit the crate/module forbid), using only safe atomics, slices, and explicit little-endian byte codecs. The `port/src/exportfs.rs` change is safe code only (compound format propagation, volatility capture, and `SimpleVfs` test format recording); `fossil/src/rbac.rs` and `r9-rbac` full-u64 policy sequence changes are safe code only. Live mesh service, export pacing enforcement, sealed probe transport, production meshviz presentation, QEMU, and physical display/network gates are not implemented in this slice and carry no safety claims.


## Mesh telemetry/RBAC M6 update (2026-12-27)

The M6 live wiring and QEMU gate add **zero** new unsafe blocks, functions,
impls, extern blocks, traits, attributes or function-pointer types. All touched
code (`port/src/{exportfs,quota_enforcer,forward,mesh}.rs`,
`sys/src/lib/r9-rbac/src/quota.rs`, `r9term-proto/src/mux.rs`,
`meshviz/src/main.rs`, and the gate scripts/fixtures) remains safe Rust under
the existing crate/module `#![forbid(unsafe_code)]` boundaries, with explicit
little-endian codecs and safe atomics/slices only. QEMU evidence is recorded
in `docs/mesh-telemetry/VERIFICATION.md` §10; it proves aarch64 HVF guest
integration only, not physical hardware or display correctness.


## Mesh telemetry/RBAC M4.3/M5/M6.2 follow-up (2026-12-27)

The follow-up adds **zero** new `unsafe` blocks, `unsafe fn`, `impl` blocks,
extern blocks, traits, attributes, or function-pointer types. Changed Rust
stays safe under existing crate/module `#![forbid(unsafe_code)]` boundaries:
`port/src/{devmnt,aead_loop}.rs` (reclaim-token refresh and Noise rebind),
`port/tests/exportfs_rbac_reclaim.rs` (adoption/fresh-token regression),
`sys/src/libstd_r9/examples/discover/src/main.rs` (single mount-ctl write),
`sys/src/libstd_r9/examples/r9-infer/tests/vfs.rs` (production serve CLI
capability/scope/fail-closed tests), and
`sys/src/libstd_r9/examples/meshviz/{src/main.rs,tests/stress.rs}` (probe
soak and network-overhead percentile budgeting). QEMU evidence in
`docs/mesh-telemetry/VERIFICATION.md` §11 proves aarch64 HVF integration only;
no physical, x86_64 QEMU, or fleet safety claim is made.

## Follow-up durable quota, idempotent mutation, mobility, and gate delta (2026-12-31 / 2027-01-01)

The `06-17`..`06-24` follow-up changes add **zero** new `unsafe` blocks,
`unsafe fn` definitions, unsafe impls, unsafe extern blocks, unsafe traits,
unsafe attributes, or function-pointer types. Every new or substantially
expanded follow-up module remains under an existing `#![forbid(unsafe_code)]`
crate or module boundary, verified by a direct source scan of the changed
files and module declarations:

- `port`: `operation.rs`, `operation_journal.rs`, `domain_quota.rs`,
  `quota_transport.rs`, `quota_runtime.rs`, `migration_wire.rs`,
  `reclaim_batch.rs`, and the certified/export migration lifecycle additions
  stay under `port/src/lib.rs`'s module-level `#[forbid(unsafe_code)]`
  declarations; no new `unsafe` token was added.
- `sys/src/lib/r9-domstate` (`lib.rs` crate-level `#![forbid(unsafe_code)]`):
  canonical records, digest helpers, client migration methods, and tests add
  zero sites.
- `sys/src/libstd_r9/examples/domstate` (`lib.rs`/`main.rs` crate-level
  `#![forbid(unsafe_code)]`): consensus core, service/state machine, storage,
  transport/wire, live gate entrypoints, and `tests/multinode.rs` add zero
  sites.
- `sys/src/libstd_r9/examples/migd/src/domstate.rs` and `lib.rs`/`main.rs`
  (`#![forbid(unsafe_code)]`) and `factotum/src/proto/migration.rs`
  (`#![forbid(unsafe_code)]`) add zero sites; the new ticketed engine and
  transaction are safe code.
- `port/tests/{domstate_integration,certified_live_swap,certified_multipath,
  operation_journal,durability_barrier,compound_quota}.rs`, the standalone
  domstate integration targets, `gates/mesh/domstate-multinode.py`, and the
  shell/expect gate drivers are test/harness code only and add no production
  unsafe sites. The Python and shell drivers add no Rust surface.

This delta records a source scan, not a full regeneration of the
tree-sitter inventory in this environment; the existing audited architecture/
SIMD floors and their counts above are unchanged. No new unsafe-holding module
is introduced, and no new safety claim is derived from host or QEMU gate runs.
