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

/// Firmware-derived or simulated local machine topology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumaTopology {
    /// Domains in discovery order (domain 0 fallback when none).
    pub domains: Vec<NumaDomain>,
    /// CPU index to local domain.
    pub cpu_domains: Vec<DomainId>,
}

impl NumaTopology {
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
        NumaTopology { domains, cpu_domains: alloc::vec![DEFAULT_DOMAIN; cpus] }
    }

    /// The local domain for `cpu`, falling back to domain 0.
    pub fn domain_of_cpu(&self, cpu: usize) -> DomainId {
        self.cpu_domains.get(cpu).copied().unwrap_or(DEFAULT_DOMAIN)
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
    pub fn preference_order(&self, local: DomainId) -> Vec<DomainId> {
        let mut out = Vec::with_capacity(self.domains.len());
        if self.domains.iter().any(|domain| domain.id == local) {
            out.push(local);
        }
        for domain in &self.domains {
            if domain.id != local {
                out.push(domain.id);
            }
        }
        if !out.contains(&DEFAULT_DOMAIN) {
            out.push(DEFAULT_DOMAIN);
        }
        out
    }
}
