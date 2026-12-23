//! NUMA topology and domain map foundations (P4B; spec §9).
//!
//! Firmware parsing lives in architecture code; this module is the safe,
//! shared representation of memory domains, CPU affinity and PFN ranges used
//! by `port::palloc` and the fault allocation paths.  Single-domain systems
//! use domain 0 with every CPU and managed PFN mapped to it.

use alloc::vec::Vec;

/// A local memory domain identifier (firmware proximity domain).
pub type DomainId = u16;

/// The fallback single-domain id.
pub const DEFAULT_DOMAIN: DomainId = 0;

/// One inclusive-start, exclusive-end physical frame range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PfnRange {
    /// First frame number in the range.
    pub start: u32,
    /// One past the last frame number in the range.
    pub end: u32,
}

impl PfnRange {
    /// Build a non-empty range, or `None` when `start >= end`.
    pub const fn new(start: u32, end: u32) -> Option<PfnRange> {
        if start < end { Some(PfnRange { start, end }) } else { None }
    }

    /// True when `pfn` lies in `[start, end)`.
    pub const fn contains(&self, pfn: u32) -> bool {
        pfn >= self.start && pfn < self.end
    }

    /// True when the range holds no frames.
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// Number of frames in the range.
    pub const fn len(&self) -> u32 {
        self.end - self.start
    }
}

/// One memory domain's PFN ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NumaDomain {
    /// Domain id.
    pub id: DomainId,
    /// Local memory ranges belonging to this domain.
    pub ranges: Vec<PfnRange>,
}

/// A disjoint, sorted PFN span owned by one domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainSpan {
    /// The frames in the span.
    pub range: PfnRange,
    /// The domain owning every frame in the span.
    pub domain: DomainId,
}

/// The SLIT relative-distance matrix (ACPI SLIT / firmware locality table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slit {
    /// Number of localities (proximity domains) on a side of the matrix.
    pub count: usize,
    /// Row-major `count * count` distance bytes.
    pub distances: Vec<u8>,
}

impl Slit {
    /// Build a validated SLIT matrix.
    pub fn new(count: usize, distances: Vec<u8>) -> Option<Slit> {
        let cells = count.checked_mul(count)?;
        if count == 0 || distances.len() != cells {
            return None;
        }
        Some(Slit { count, distances })
    }

    /// Distance from `from` to `to`, when both are matrix localities.
    pub fn distance(&self, from: DomainId, to: DomainId) -> Option<u8> {
        let from = usize::from(from);
        let to = usize::from(to);
        if from >= self.count || to >= self.count {
            return None;
        }
        self.distances.get(from * self.count + to).copied()
    }
}

/// Firmware-derived or simulated local machine topology.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NumaTopology {
    /// Domains in discovery order (domain 0 fallback when none).
    pub domains: Vec<NumaDomain>,
    /// CPU index to local domain.
    pub cpu_domains: Vec<DomainId>,
    /// Optional relative-distance matrix used to order remote fallback.
    pub slit: Option<Slit>,
}

impl NumaTopology {
    /// Build a topology from domains and the per-CPU domain map.
    pub fn new(domains: Vec<NumaDomain>, cpu_domains: Vec<DomainId>) -> NumaTopology {
        NumaTopology { domains, cpu_domains, slit: None }
    }

    /// Attach a validated SLIT distance matrix.
    pub fn with_slit(mut self, slit: Slit) -> NumaTopology {
        self.slit = Some(slit);
        self
    }

    /// The single-domain fallback covering managed PFNs `0..frames` and
    /// `cpus` CPUs.
    pub fn single_domain(frames: u32, cpus: usize) -> NumaTopology {
        let domains = if frames == 0 {
            Vec::new()
        } else {
            alloc::vec![NumaDomain {
                id: DEFAULT_DOMAIN,
                ranges: alloc::vec![PfnRange { start: 0, end: frames }],
            }]
        };
        NumaTopology {
            domains,
            cpu_domains: alloc::vec![DEFAULT_DOMAIN; cpus],
            slit: None,
        }
    }

    /// True when the topology describes no distinct local placement (empty or
    /// only the default domain 0), so callers keep the single-domain path.
    pub fn is_single_domain(&self) -> bool {
        self.domains.is_empty()
            || (self.domains.len() == 1 && self.domains[0].id == DEFAULT_DOMAIN)
    }

    /// The local domain for `cpu`, falling back to domain 0.
    pub fn domain_of_cpu(&self, cpu: usize) -> DomainId {
        self.cpu_domains.get(cpu).copied().unwrap_or(DEFAULT_DOMAIN)
    }

    /// The consumer-domain placement hint for `cpu`: `None` on a
    /// single-domain machine, `Some(domain)` when locality can differ.
    pub fn consumer_hint(&self, cpu: usize) -> DomainHint {
        if self.is_single_domain() {
            DomainHint::NONE
        } else {
            DomainHint::new(self.domain_of_cpu(cpu))
        }
    }

    /// The domain owning `pfn`, falling back to domain 0.
    pub fn domain_of_pfn(&self, pfn: u32) -> DomainId {
        for domain in &self.domains {
            if domain.ranges.iter().any(|range| range.contains(pfn)) {
                return domain.id;
            }
        }
        DEFAULT_DOMAIN
    }

    /// Domain ids in local-first preference order starting at `local`.
    ///
    /// With a SLIT matrix the remaining domains are ordered by distance from
    /// `local` (stable, preserving discovery order on ties); without one they
    /// keep discovery order.  Domain 0 is appended when not discovered.
    pub fn preference_order(&self, local: DomainId) -> Vec<DomainId> {
        let mut out = Vec::with_capacity(self.domains.len() + 1);
        if self.domains.iter().any(|domain| domain.id == local) {
            out.push(local);
        }
        let mut rest: Vec<DomainId> = Vec::with_capacity(self.domains.len());
        for domain in &self.domains {
            if domain.id != local {
                rest.push(domain.id);
            }
        }
        if let Some(slit) = &self.slit {
            rest.sort_by_key(|&id| slit.distance(local, id).unwrap_or(u8::MAX));
        }
        out.extend(rest);
        if !out.contains(&DEFAULT_DOMAIN) {
            out.push(DEFAULT_DOMAIN);
        }
        out
    }

    /// Normalised, sorted, disjoint PFN spans: on overlapping firmware ranges
    /// the first domain in discovery order wins, and adjacent spans of the
    /// same domain merge.  Gaps remain unclaimed (callers treat them as
    /// domain 0).
    pub fn domain_spans(&self) -> Vec<DomainSpan> {
        let mut accepted: Vec<DomainSpan> = Vec::new();
        for domain in &self.domains {
            for range in &domain.ranges {
                if range.start >= range.end {
                    continue;
                }
                let mut pieces = alloc::vec![DomainSpan { range: *range, domain: domain.id }];
                for span in &accepted {
                    let mut next = Vec::new();
                    for piece in pieces {
                        if span.range.end <= piece.range.start || span.range.start >= piece.range.end {
                            next.push(piece);
                            continue;
                        }
                        if piece.range.start < span.range.start {
                            next.push(DomainSpan {
                                range: PfnRange { start: piece.range.start, end: span.range.start },
                                domain: piece.domain,
                            });
                        }
                        if span.range.end < piece.range.end {
                            next.push(DomainSpan {
                                range: PfnRange { start: span.range.end, end: piece.range.end },
                                domain: piece.domain,
                            });
                        }
                    }
                    pieces = next;
                }
                for piece in pieces {
                    if piece.range.start < piece.range.end {
                        accepted.push(piece);
                    }
                }
                sort_merge_spans(&mut accepted);
            }
        }
        accepted
    }
}

fn sort_merge_spans(spans: &mut Vec<DomainSpan>) {
    spans.sort_unstable_by_key(|span| span.range.start);
    let mut merged: Vec<DomainSpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = merged.last_mut()
            && last.domain == span.domain
            && last.range.end >= span.range.start
        {
            last.range.end = last.range.end.max(span.range.end);
            continue;
        }
        merged.push(span);
    }
    *spans = merged;
}

/// A consumer-domain placement hint threaded through fault-time allocation
/// and page materialization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DomainHint(pub Option<DomainId>);

impl DomainHint {
    /// No placement preference (single-domain or non-fault path).
    pub const NONE: DomainHint = DomainHint(None);

    /// Prefer `domain` when a frame is allocated.
    pub const fn new(domain: DomainId) -> DomainHint {
        DomainHint(Some(domain))
    }

    /// Build a hint from an optional domain.
    pub const fn from_option(domain: Option<DomainId>) -> DomainHint {
        DomainHint(domain)
    }

    /// The hinted domain, if any.
    pub const fn domain(self) -> Option<DomainId> {
        self.0
    }

    /// True when no domain was hinted.
    pub const fn is_none(self) -> bool {
        self.0.is_none()
    }

    /// Resolve the hint to `fallback` when absent.
    pub const fn unwrap_or(self, fallback: DomainId) -> DomainId {
        match self.0 {
            Some(domain) => domain,
            None => fallback,
        }
    }
}
