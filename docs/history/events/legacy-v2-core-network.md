# Legacy v2: full-tree userspace and a real network stack

> **Status:** Complete historical feature event; the tap/L2 verdict moved into the later x86_64 system event.
> **Planning and execution:** 2026-11-04 to 2026-11-06.
> **Milestone boundary:** legacy v2.0 phases 6–8; remaining v2.0 work was subsumed into v2.1 on 2026-11-06.
> **Verified against:** r9 `19f61ed1` and the 2026-11-06 verification ledger.

## Driving plan and event boundary

After the first shell, the project needed more than a small command subset: a broad Harvey userspace and a Plan 9-compatible `/net`. Three tracks landed together: full-tree userspace libraries/core tiers, PCI/ECAM and virtio-net/devether, and a devip-compatible TCP/IP path. The network work deliberately built loopback and null mediums before Ethernet so protocol behavior could be debugged without a NIC.

This event closes only the executed v2.0 core. The unstarted service, GUI, authentication, and desktop plans were not marked complete here; they were re-keyed to x86_64 in the following system event.

## Execution and actual outcome

- Expanded userspace from the shell subset into tiered libraries and core commands, with donor and r9 execution ledgers and anti-staleness checks.
- Added data-driven PCI/ECAM discovery, virtio-net, and `devether`, with host packet captures proving real ARP and bidirectional traffic.
- Implemented the `#I` tree and devip-style conversations over `smoltcp`: UDP, TCP, ICMP/ICMPv6, ARP, routes, ndb, netlog, and waker/deadline integration.
- Exercised loopback ping/UDP/TCP, static addressing, unmodified `ipconfig` DHCP, IPv6 neighbor discovery, AAN drop/resume, and bidirectional TCP soak.
- Kept slirp evidence explicitly labeled **NOT-L2-TRUTH**. The 64-round CI-scale and 8-round override soak passed; the 4,096-round sustained run and tap verdict were deferred rather than implied.
- Advanced r9 through push-before-pin to `19f61ed1`; hosted runs `42171968459` and `42173127408` passed both boot and network smoke jobs.

The closing verifier reran 152 port tests and 74 xtask tests and inspected retained GICv2/TCG and GICv3/HVF captures. It also recorded that `async` was enabled beyond the original `smoltcp` feature list because the waker methods required it, an explicit rather than hidden dependency deviation.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | 226 tests rerun by the verifier, contract and packet-classifier checks | Review findings remained open even though the phase's must-haves passed. |
| QEMU aarch64 | Loopback, static, DHCP, IPv6, AAN, and slirp TCP flows on both GIC generations | Slirp cannot prove tap/bridge L2 behavior. |
| QEMU x86_64 | Not the focus of this event | x86_64 arrived in the next event. |
| Minimega | No native r9 scenario claim | Packet captures were standalone-QEMU evidence. |
| Physical | No tap/bridge or board proof | The sustained 4,096-round run and tap verdict remained unexecuted here. |
| CI | Two hosted runs green for boot and net smoke | CI did not run the long sustained soak by design. |

The verification ledger's 36/36 score did not erase the code review. FIN-close, semaphore wake, and multi-waiter RX issues remained tracked because the gate shapes did not exercise them. They fed the later kernel flush-out rather than being rewritten as non-issues.

## Deferrals and superseding decisions

- `NETIP-08` moved to the joint later acceptance gate; it was not satisfied by slirp.
- The v2.0 service, GUI, auth, and desktop phases were never started. They were inherited and re-keyed into v2.1 rather than backfilled as completed v2.0 work.
- `smoltcp` remained an implementation choice, not a claim of devip byte-for-byte equivalence in every detail. The contract records divergences and the closed syscall table was later amended only through explicit decisions.

## Current documentation

- [Networking and services](../../architecture/networking.md)
- [devip contract](../../devip-contract.md)
- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Testing and CI](../../development/testing-and-ci.md)

## Original records

- [Legacy roadmap and v2.0/v2.1 boundary](../../../.planning/legacy/ROADMAP.md)
- [devip closing verification](../../../.planning/legacy/milestones/v2.0-phases/08-r9-tcp-ip-path-devip-compatible-net/08-VERIFICATION.md)
- [devip evidence index](../../../.planning/legacy/milestones/v2.0-phases/08-r9-tcp-ip-path-devip-compatible-net/08-EVIDENCE.md)
- [Userspace wave verification](../../../.planning/legacy/milestones/v2.0-phases/06-full-tree-userspace-wave-0-libraries-core-tiers/06-VERIFICATION.md)
- [virtio-net verification](../../../.planning/legacy/milestones/v2.0-phases/07-r9-pci-ecam-virtio-net-devether/07-VERIFICATION.md)
