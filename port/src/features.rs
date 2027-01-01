//! Negotiated 9P2000.aead feature bits (locked specification §2).
//!
//! The bit registry is shared by kernel and userland codecs.  P0 advertises
//! no feature: [`IMPLEMENTED_FEATURES`] stays zero until each landing phase
//! supplies its implementation.

/// The 32-bit little-endian feature mask carried by version tails.
pub type FeatureMask = u32;

/// Datagram sliding-window Metadata/BulkPage semantics.
pub const FEAT_DATAGRAM_WINDOW: FeatureMask = 1 << 0;
/// Reliable BulkPage ACK/NACK and exact-byte retransmission.
pub const FEAT_SACK_NACK: FeatureMask = 1 << 1;
/// BulkPage route affinity and same-session failover.
pub const FEAT_MULTIPATH: FeatureMask = 1 << 2;
/// `Tfault_event` / `Rfault_ack` subscriptions.
pub const FEAT_RAS_CALLBACKS: FeatureMask = 1 << 3;
/// Authority-bound per-response page digest manifests.
pub const FEAT_PAGE_MANIFEST: FeatureMask = 1 << 4;
/// Generation-fenced burst writes and durable `Tsync`.
pub const FEAT_BURST_FENCED_WRITES: FeatureMask = 1 << 5;
/// Durable operation IDs and backend reconciliation for AEAD mutations.
pub const FEAT_OPERATION_ID: FeatureMask = 1 << 6;

/// Every defined feature bit.
pub const FEAT_KNOWN: FeatureMask = FEAT_DATAGRAM_WINDOW
    | FEAT_SACK_NACK
    | FEAT_MULTIPATH
    | FEAT_RAS_CALLBACKS
    | FEAT_PAGE_MANIFEST
    | FEAT_BURST_FENCED_WRITES
    | FEAT_OPERATION_ID;

/// The bits the current build actually implements.  Phases flip their own
/// bits only when the feature is present and gated; P0 advertises none.
pub const IMPLEMENTED_FEATURES: FeatureMask = 0;

/// The frozen certified multipath server offer (06-16): fenced writes,
/// datagram window, SACK/NACK and multipath (`0x27`).
pub const CERTIFIED_SERVER_FEATURES: FeatureMask = FEAT_BURST_FENCED_WRITES
    | FEAT_DATAGRAM_WINDOW
    | FEAT_SACK_NACK
    | FEAT_MULTIPATH;

/// Certified offer with the durable operation journal available.
pub const CERTIFIED_SERVER_FEATURES_OPERATION_ID: FeatureMask =
    CERTIFIED_SERVER_FEATURES | FEAT_OPERATION_ID;

/// True when every prerequisite of each set bit is present.
pub fn prerequisites_satisfied(mask: FeatureMask) -> bool {
    if mask & FEAT_SACK_NACK != 0 && mask & FEAT_DATAGRAM_WINDOW == 0 {
        return false;
    }
    if mask & FEAT_MULTIPATH != 0
        && mask & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
            != (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
    {
        return false;
    }
    true
}

/// Clear every dependent bit whose prerequisites are absent, and ignore
/// unknown bits.  The result is always a subset of [`FEAT_KNOWN`].
pub fn dependency_closure(mut mask: FeatureMask) -> FeatureMask {
    mask &= FEAT_KNOWN;
    loop {
        let before = mask;
        if mask & FEAT_SACK_NACK != 0 && mask & FEAT_DATAGRAM_WINDOW == 0 {
            mask &= !FEAT_SACK_NACK;
        }
        if mask & FEAT_MULTIPATH != 0
            && mask & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                != (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
        {
            mask &= !FEAT_MULTIPATH;
        }
        if mask == before {
            return mask;
        }
    }
}

/// The server's answer: the intersection of both offers followed by the
/// dependency closure.  Unknown bits can never be enabled.
pub fn negotiate(client_offer: FeatureMask, server_supported: FeatureMask) -> FeatureMask {
    dependency_closure(client_offer & server_supported)
}

/// Why a policy negotiation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeaturePolicyError {
    /// A required bit is unknown to this build.
    UnknownRequired(FeatureMask),
    /// The required mask is not a subset of the client's offer.
    RequiredNotOffered(FeatureMask),
    /// The peer answered without one or more required features.
    RequiredMissing(FeatureMask),
}

/// Client-side mount policy: the bits offered and the bits required for the
/// mount to proceed.  Default is all zero (legacy-compatible).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeaturePolicy {
    /// Bits offered in `Tversion`.
    pub offer: FeatureMask,
    /// Bits that must be present in the negotiated mask.
    pub required: FeatureMask,
}

impl FeaturePolicy {
    /// Legacy policy: no offer, no requirement.
    pub const fn legacy() -> FeaturePolicy {
        FeaturePolicy { offer: 0, required: 0 }
    }

    /// Validate a policy locally before it reaches the wire.
    pub fn validate(self) -> Result<FeaturePolicy, FeaturePolicyError> {
        if self.required & !FEAT_KNOWN != 0 || self.offer & !FEAT_KNOWN != 0 {
            return Err(FeaturePolicyError::UnknownRequired((self.required | self.offer) & !FEAT_KNOWN));
        }
        if self.required & !self.offer != 0 {
            return Err(FeaturePolicyError::RequiredNotOffered(self.required & !self.offer));
        }
        if !prerequisites_satisfied(self.offer) {
            return Err(FeaturePolicyError::RequiredNotOffered(
                self.offer & !dependency_closure(self.offer),
            ));
        }
        Ok(self)
    }

    /// Apply the server's reply to this policy.
    pub fn accept(self, server_reply: FeatureMask) -> Result<FeatureMask, FeaturePolicyError> {
        let negotiated = dependency_closure(server_reply & self.offer);
        let missing = self.required & !negotiated;
        if missing != 0 {
            return Err(FeaturePolicyError::RequiredMissing(missing));
        }
        Ok(negotiated)
    }
}

/// Explicit certified client policy: a non-datagram (legacy/plain/TCP)
/// certified mount keeps the fenced-writes-only offer and never requires or
/// offers multipath; an explicitly datagram-capable mount offers
/// [`CERTIFIED_SERVER_FEATURES`] and requires multipath (with its dependency
/// closure) only when `require_multipath` is set.
pub fn certified_client_policy(
    require_multipath: bool,
    datagram_capable: bool,
) -> Result<FeaturePolicy, FeaturePolicyError> {
    if require_multipath && !datagram_capable {
        return Err(FeaturePolicyError::RequiredNotOffered(FEAT_MULTIPATH));
    }
    let policy = if datagram_capable {
        FeaturePolicy {
            offer: CERTIFIED_SERVER_FEATURES,
            required: if require_multipath {
                FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH
            } else {
                0
            },
        }
    } else {
        FeaturePolicy { offer: FEAT_BURST_FENCED_WRITES, required: 0 }
    };
    policy.validate()
}

/// Validate the certified multipath mount invariants after feature
/// negotiation and route installation.  Returns the dependency-closed
/// negotiated mask; never reports multipath without explicit datagram
/// transport and installed authenticated routes.
pub fn validate_certified_multipath(
    negotiated: FeatureMask,
    datagram_mesh: bool,
    routes_installed: bool,
    required: bool,
) -> Result<FeatureMask, FeaturePolicyError> {
    let mask = dependency_closure(negotiated);
    let multipath = mask & FEAT_MULTIPATH != 0;
    if required {
        let needed = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;
        let missing = needed & !mask;
        if missing != 0 {
            return Err(FeaturePolicyError::RequiredMissing(missing));
        }
    }
    let claims_multipath = required || multipath || negotiated & FEAT_MULTIPATH != 0;
    if claims_multipath && !datagram_mesh {
        return Err(FeaturePolicyError::RequiredNotOffered(FEAT_MULTIPATH));
    }
    if claims_multipath && !routes_installed {
        return Err(FeaturePolicyError::RequiredMissing(FEAT_MULTIPATH));
    }
    Ok(mask)
}

/// Server-side policy: the features this endpoint supports.  Default is
/// zero so a P0 server never claims a future feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerFeaturePolicy {
    /// Bits advertised as supported.
    pub supported: FeatureMask,
}

impl ServerFeaturePolicy {
    /// The current build's default server policy.
    pub const fn current() -> ServerFeaturePolicy {
        ServerFeaturePolicy { supported: IMPLEMENTED_FEATURES }
    }

    /// Answer a client offer.
    pub fn negotiate(self, client_offer: FeatureMask) -> FeatureMask {
        negotiate(client_offer, self.supported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closure_clears_dependents_without_prerequisites() {
        assert_eq!(dependency_closure(FEAT_MULTIPATH), 0);
        assert_eq!(dependency_closure(FEAT_SACK_NACK), 0);
        assert_eq!(
            dependency_closure(FEAT_MULTIPATH | FEAT_SACK_NACK | FEAT_DATAGRAM_WINDOW),
            FEAT_MULTIPATH | FEAT_SACK_NACK | FEAT_DATAGRAM_WINDOW
        );
        assert_eq!(dependency_closure(FEAT_MULTIPATH | FEAT_DATAGRAM_WINDOW), FEAT_DATAGRAM_WINDOW);
        assert_eq!(dependency_closure(0xFFFF_FFFF), FEAT_KNOWN);
    }

    #[test]
    fn negotiation_intersects_and_respects_required() {
        let server = ServerFeaturePolicy { supported: FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS };
        let mask = server.negotiate(FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS | FEAT_MULTIPATH);
        assert_eq!(mask, FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS);
        let policy = FeaturePolicy {
            offer: FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS,
            required: FEAT_RAS_CALLBACKS,
        };
        assert_eq!(policy.accept(mask), Ok(mask));
        assert_eq!(
            policy.accept(FEAT_DATAGRAM_WINDOW),
            Err(FeaturePolicyError::RequiredMissing(FEAT_RAS_CALLBACKS))
        );
    }

    #[test]
    fn certified_server_offer_is_the_frozen_0x27_closure() {
        assert_eq!(CERTIFIED_SERVER_FEATURES, 0x27);
        assert_eq!(
            CERTIFIED_SERVER_FEATURES,
            FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH
        );
        assert_eq!(dependency_closure(CERTIFIED_SERVER_FEATURES), CERTIFIED_SERVER_FEATURES);
        assert!(prerequisites_satisfied(CERTIFIED_SERVER_FEATURES));
        assert_eq!(IMPLEMENTED_FEATURES, 0);
    }

    #[test]
    fn certified_client_policy_preserves_legacy_and_gates_multipath() {
        let legacy = certified_client_policy(false, false).expect("legacy policy");
        assert_eq!(legacy, FeaturePolicy { offer: FEAT_BURST_FENCED_WRITES, required: 0 });
        assert_eq!(legacy.accept(FEAT_BURST_FENCED_WRITES), Ok(FEAT_BURST_FENCED_WRITES));
        assert_eq!(legacy.accept(FEAT_MULTIPATH), Ok(0));

        let optional = certified_client_policy(false, true).expect("optional datagram policy");
        assert_eq!(optional, FeaturePolicy { offer: CERTIFIED_SERVER_FEATURES, required: 0 });

        let required = certified_client_policy(true, true).expect("required multipath policy");
        let required_closure = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;
        assert_eq!(
            required,
            FeaturePolicy { offer: CERTIFIED_SERVER_FEATURES, required: required_closure }
        );
        assert_eq!(
            certified_client_policy(true, false),
            Err(FeaturePolicyError::RequiredNotOffered(FEAT_MULTIPATH)),
            "multipath cannot be required without explicit datagram transport"
        );

        let server = ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES };
        assert_eq!(server.negotiate(required.offer), CERTIFIED_SERVER_FEATURES);
        assert_eq!(required.accept(CERTIFIED_SERVER_FEATURES), Ok(CERTIFIED_SERVER_FEATURES));
        assert_eq!(optional.accept(FEAT_BURST_FENCED_WRITES), Ok(FEAT_BURST_FENCED_WRITES));
        assert_eq!(
            required.accept(FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW),
            Err(FeaturePolicyError::RequiredMissing(FEAT_SACK_NACK | FEAT_MULTIPATH))
        );
    }

    #[test]
    fn certified_multipath_validation_fails_closed() {
        let mp = CERTIFIED_SERVER_FEATURES;
        assert_eq!(validate_certified_multipath(0, false, false, false), Ok(0));
        assert_eq!(
            validate_certified_multipath(FEAT_BURST_FENCED_WRITES, false, false, false),
            Ok(FEAT_BURST_FENCED_WRITES)
        );
        assert_eq!(validate_certified_multipath(mp, true, true, true), Ok(mp));
        assert_eq!(
            validate_certified_multipath(
                FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK,
                true,
                true,
                false
            ),
            Ok(FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK),
            "optional non-multipath mounts succeed without FEAT_MULTIPATH"
        );

        assert_eq!(
            validate_certified_multipath(mp, false, true, false),
            Err(FeaturePolicyError::RequiredNotOffered(FEAT_MULTIPATH)),
            "never claim TCP multipath"
        );
        assert_eq!(
            validate_certified_multipath(mp, true, false, false),
            Err(FeaturePolicyError::RequiredMissing(FEAT_MULTIPATH)),
            "no multipath claim without authenticated routes"
        );
        assert_eq!(
            validate_certified_multipath(FEAT_BURST_FENCED_WRITES, true, true, true),
            Err(FeaturePolicyError::RequiredMissing(
                FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH
            ))
        );
        assert_eq!(
            validate_certified_multipath(mp, false, true, true),
            Err(FeaturePolicyError::RequiredNotOffered(FEAT_MULTIPATH))
        );
        assert_eq!(
            validate_certified_multipath(mp, true, false, true),
            Err(FeaturePolicyError::RequiredMissing(FEAT_MULTIPATH))
        );
        assert_eq!(
            validate_certified_multipath(FEAT_MULTIPATH | FEAT_BURST_FENCED_WRITES, true, true, false),
            Ok(FEAT_BURST_FENCED_WRITES),
            "dependency closure stays authoritative"
        );
        assert_eq!(
            validate_certified_multipath(mp | (1 << 31), true, true, true),
            Ok(mp),
            "unknown bits are stripped"
        );
    }
}
